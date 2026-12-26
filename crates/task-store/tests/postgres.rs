#![cfg(feature = "postgres")]
use postgres::{Client, NoTls};
use std::sync::{Arc, Barrier};
use task_store::{
    postgres::{Placement, Resolution, Start, Store},
    LeaseStore, ReceiptStore,
};

fn local() -> Client {
    let dsn = std::env::var("APP_TEST_POSTGRES_SOCKET")
        .expect("supply the disposable PostgreSQL socket directory");
    assert!(dsn.starts_with('/'));
    let mut cfg = postgres::Config::new();
    cfg.host(&dsn)
        .user("postgres")
        .dbname("lease_test")
        .connect(NoTls)
        .unwrap()
}

#[test]
fn postgres_exclusion_takeover_receipts_and_placement() {
    let mut db = local();
    Store::migrate(&mut db).unwrap();
    Store::migrate(&mut db).unwrap();
    let mut setup = Store::new(local(), "w0", "h1", 60).unwrap();
    setup.enqueue("shared", Placement::Portable, "{}").unwrap();
    let ready = Arc::new(Barrier::new(2));
    let mut threads = Vec::new();
    for host in ["h1", "h2"] {
        let gate = ready.clone();
        threads.push(std::thread::spawn(move || {
            let mut store = Store::new(local(), host, host, 60).unwrap();
            gate.wait();
            let claim = store.claim().unwrap();
            (store, claim)
        }));
    }
    let mut pair = threads
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect::<Vec<_>>();
    pair.sort_by_key(|(_, claim)| claim.is_none());
    let (mut original, claim) = pair.remove(0);
    let claim = claim.unwrap();
    let (mut other, second) = pair.remove(0);
    assert!(second.is_none());
    let generation = claim.generation;
    assert!(original.renew("shared", generation).unwrap());
    let Start::Acquired(attempt) = original.begin(&claim, "change").unwrap() else {
        panic!()
    };
    let mut effects = 0;
    effects += 1;
    original
        .receipt(&attempt, "confirmed", Some(&serde_json::json!({"ok":true})))
        .unwrap();
    let Start::Acquired(unknown) = original.begin(&claim, "uncertain").unwrap() else {
        panic!()
    };
    db.execute("UPDATE agent_queue.jobs SET expires_at=clock_timestamp()-interval '1 second' WHERE id='shared'",&[]).unwrap();
    assert!(!original.renew("shared", generation).unwrap());
    assert!(original.receipt(&unknown, "late", None).is_err());
    assert!(original.checkpoint("shared", generation, "{}").is_err());
    let taken = other.claim().unwrap().unwrap();
    assert_eq!(taken.generation, generation + 1);
    assert!(original.checkpoint("shared", generation, "{}").is_err());
    match other.begin(&taken, "change").unwrap() {
        Start::Acquired(_) => effects += 1,
        Start::Recorded(v) => assert_eq!(v["ok"], true),
        _ => panic!(),
    }
    assert_eq!(effects, 1);
    assert!(matches!(
        other.begin(&taken, "uncertain").unwrap(),
        Start::Reconcile
    ));
    other
        .checkpoint("shared", taken.generation, r#"{"position":4}"#)
        .unwrap();
    setup.enqueue("pinned", Placement::Host, "{}").unwrap();
    let mut foreign = Store::new(local(), "w3", "h3", 60).unwrap();
    assert!(foreign.claim().unwrap().is_none());
    let pinned = setup.claim().unwrap().unwrap();
    assert_eq!(pinned.id, "pinned");
    db.execute("UPDATE agent_queue.jobs SET expires_at=clock_timestamp()-interval '1 second' WHERE id='pinned'",&[]).unwrap();
    assert!(foreign.claim().unwrap().is_none());
    assert_eq!(setup.claim().unwrap().unwrap().generation, 2);
    assert!(setup.resume("shared", taken.generation).unwrap());
    assert!(!setup.resume("shared", taken.generation).unwrap());
    let resumed = foreign.claim().unwrap().unwrap();
    assert_eq!(resumed.checkpoint.as_ref().unwrap()["position"], 4);
    let restored = resumed;
    assert!(foreign.complete(&restored).is_err());
    foreign
        .reconcile(&restored, "uncertain", Resolution::StillUnknown)
        .unwrap();
    assert!(matches!(
        foreign.begin(&restored, "uncertain").unwrap(),
        Start::Reconcile
    ));
    foreign
        .reconcile(
            &restored,
            "uncertain",
            Resolution::Applied {
                source: "observed",
                projection: &serde_json::json!({"ok":true}),
            },
        )
        .unwrap();
    assert!(matches!(
        foreign.begin(&restored, "uncertain").unwrap(),
        Start::Recorded(_)
    ));
    let Start::Acquired(stale) = foreign.begin(&restored, "retry").unwrap() else {
        panic!()
    };
    foreign
        .reconcile(&restored, "retry", Resolution::NotApplied)
        .unwrap();
    let Start::Acquired(retry) = foreign.begin(&restored, "retry").unwrap() else {
        panic!()
    };
    assert!(foreign.receipt(&stale, "invalid", None).is_err());
    foreign.receipt(&retry, "current", None).unwrap();
    foreign.complete(&restored).unwrap();
    use sha2::{Digest, Sha256};
    let key = format!("{:x}", Sha256::digest(b"verified"));
    setup
        .enqueue("asset", Placement::Artifact(&key), "{}")
        .unwrap();
    assert!(foreign.verify_artifact(&key, b"wrong").is_err());
    assert!(foreign.claim().unwrap().is_none());
    foreign.verify_artifact(&key, b"verified").unwrap();
    let asset = foreign.claim().unwrap().unwrap();
    assert_eq!(asset.id, "asset");
    foreign.complete(&asset).unwrap();
    db.batch_execute("UPDATE agent_queue.schema_version SET version=999")
        .unwrap();
    assert!(Store::migrate(&mut db).is_err());
    db.batch_execute("UPDATE agent_queue.schema_version SET version=2")
        .unwrap();
}
