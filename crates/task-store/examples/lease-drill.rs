//! Two-device acceptance fixture. Only connects to an explicitly provisioned
//! test database on a Unix socket. Never uses the application's credentials.
use anyhow::{bail, ensure, Context, Result};
use postgres::{Config, NoTls};
use serde_json::json;
use std::io::Write;
use task_store::{
    postgres::{Placement, Resolution, Start, Store},
    LeaseStore, ReceiptStore,
};

const JOB: &str = "isolated-transfer";
fn main() -> Result<()> {
    let mode = std::env::args().nth(1).context("missing_drill_step")?;
    let socket = std::env::var("APP_TEST_POSTGRES_SOCKET")?;
    ensure!(socket.starts_with('/'), "test_socket_required");
    let mut db = Config::new()
        .host(&socket)
        .user("postgres")
        .dbname("lease_drill")
        .connect(NoTls)?;
    ensure!(db.query_one("SELECT current_database()='lease_drill' AND inet_server_addr() IS NULL AND to_regclass('public.drill_fixture') IS NOT NULL",&[])?.get::<_,bool>(0),"missing_isolation_marker");
    if mode == "prepare" {
        ensure!(
            db.query_one("SELECT to_regnamespace('agent_queue') IS NULL", &[])?
                .get::<_, bool>(0),
            "fixture_not_empty"
        );
        Store::migrate(&mut db)?;
    }
    let host = match mode.as_str() {
        "prepare" | "busy" | "take" | "resume" | "verify" => "origin",
        "hold" | "stale" | "finish" => "peer",
        _ => bail!("unknown_drill_step"),
    };
    if mode == "verify" {
        let row = db.query_one("SELECT state,generation,(SELECT count(*) FROM agent_queue.effects WHERE job=$1 AND phase='recorded' AND attempt=1) FROM agent_queue.jobs WHERE id=$1",&[&JOB])?;
        ensure!(
            row.get::<_, &str>(0) == "complete"
                && row.get::<_, i64>(1) == 3
                && row.get::<_, i64>(2) == 2
        );
    }
    let mut store = Store::new(db, "isolated", host, 12)?;
    match mode.as_str() {
        "prepare" => store.enqueue(JOB, Placement::Portable, "{}")?,
        "hold" => {
            let lease = store.claim()?.context("missing_job")?;
            ensure!(lease.generation == 1 && lease.id == JOB);
            let Start::Acquired(effect) = store.begin(&lease, "recorded")? else {
                bail!("expected_effect")
            };
            store.receipt(&effect, "fixture", Some(&json!({"committed":true})))?;
            ensure!(matches!(
                store.begin(&lease, "unknown")?,
                Start::Acquired(_)
            ));
            ensure!(store.renew(JOB, lease.generation)?);
            println!("leased");
            std::io::stdout().flush()?;
            let mut line = String::new();
            ensure!(std::io::stdin().read_line(&mut line)? > 0 && line.trim() == "disconnected");
            ensure!(
                store.renew(JOB, lease.generation).is_err(),
                "transport_still_available"
            );
        }
        "busy" | "verify" => ensure!(store.claim()?.is_none()),
        "take" => {
            let lease = store.claim()?.context("not_expired")?;
            ensure!(lease.generation == 2 && lease.id == JOB);
            ensure!(
                matches!(store.begin(&lease,"recorded")?,Start::Recorded(v) if v["committed"]==true)
            );
            ensure!(matches!(store.begin(&lease, "unknown")?, Start::Reconcile));
            ensure!(store.complete(&lease).is_err());
            store.reconcile(
                &lease,
                "unknown",
                Resolution::Applied {
                    source: "fixture",
                    projection: &json!({"confirmed":true}),
                },
            )?;
            store.checkpoint(JOB, lease.generation, r#"{"position":2}"#)?;
        }
        "stale" => {
            ensure!(!store.renew(JOB, 1)?);
            ensure!(store.checkpoint(JOB, 1, "{}").is_err());
            ensure!(!store.resume(JOB, 2)?);
        }
        "resume" => {
            ensure!(store.resume(JOB, 2)?);
            ensure!(!store.resume(JOB, 2)?);
        }
        "finish" => {
            let lease = store.claim()?.context("missing_checkpoint")?;
            ensure!(
                lease.id == JOB
                    && lease.generation == 3
                    && lease.checkpoint == Some(json!({"position":2}))
            );
            ensure!(
                matches!(store.begin(&lease,"unknown")?,Start::Recorded(v) if v["confirmed"]==true)
            );
            store.complete(&lease)?;
        }
        _ => bail!("unknown_drill_step"),
    }
    println!("pass {mode} {}", std::env::consts::ARCH);
    Ok(())
}
