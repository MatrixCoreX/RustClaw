//! Explicitly separate the non-idempotent test service from the real local
//! mutation ledger. An extra INSERT is observable even with the same key.
use super::*;
use rusqlite::Connection;
use serde_json::json;
use std::time::Instant;

const TASK: &str = "isolated-write";
const FINGERPRINT: &str = "fixture:append:one";

fn begin(pool: &crate::db_init::DbPool) -> BeginTaskMutationOutcome {
    begin_task_mutation(
        pool,
        TEST_WORKER_ID,
        TEST_CLAIM_ATTEMPT,
        TASK,
        FINGERPRINT,
        "fixture:append",
    )
    .expect("inspect mutation ledger")
}

fn service_write(root: &Path, lease: &TaskMutationLease) {
    let service = Connection::open(root.join("service.sqlite")).unwrap();
    service
        .execute(
            "CREATE TABLE IF NOT EXISTS writes (request_key TEXT NOT NULL)",
            [],
        )
        .unwrap();
    service
        .execute(
            "INSERT INTO writes VALUES (?1)",
            [&lease.record.idempotency_key],
        )
        .unwrap();
}

// Invoked as a separate OS process for the restart case. There is no
// in-memory continuation or returned lease across that boundary.
#[test]
fn mutation_matrix_process_fixture() {
    let Some(root) = std::env::var_os("APP_TEST_MUTATION_FIXTURE") else {
        return;
    };
    let root = PathBuf::from(root);
    assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    assert!(root
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("agent-runtime-task-mutation-ledger-"));
    assert_eq!(
        std::fs::canonicalize(&root).unwrap(),
        std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(root.file_name().unwrap())
    );
    let pool = file_pool(&root.join("tasks.sqlite"));
    let mut lease = acquired(begin(&pool));
    start_task_mutation_attempt(&pool, &mut lease).unwrap();
    service_write(&root, &lease);
}

fn run_scenario(scenario: &str) -> serde_json::Value {
    let dir = TempDir::new();
    let db = dir.0.join("tasks.sqlite");
    let pool = file_pool(&db);
    insert_active_task(&pool, TASK);
    let start = Instant::now();
    let mut checks = 0;

    if scenario == "restart" {
        drop(pool);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["mutation_matrix_process_fixture", "--test-threads=1"])
            .env("APP_TEST_MUTATION_FIXTURE", &dir.0)
            .output()
            .unwrap();
        assert!(output.status.success() && dir.0.join("service.sqlite").is_file());
    } else {
        let mut lease = acquired(begin(&pool));
        if scenario == "resource_recovery" {
            let permits = tokio::sync::Semaphore::new(0);
            assert!(permits.try_acquire().is_err());
            assert!(!dir.0.join("service.sqlite").exists());
            permits.add_permits(1);
            let _permit = permits.try_acquire().unwrap();
            start_task_mutation_attempt(&pool, &mut lease).unwrap();
            service_write(&dir.0, &lease);
        } else {
            start_task_mutation_attempt(&pool, &mut lease).unwrap();
            service_write(&dir.0, &lease);
        }
        if matches!(scenario, "lost_receipt" | "unresolved") {
            mark_task_mutation_uncertain(&pool, &lease).unwrap();
        } else {
            record_task_mutation_receipt(&pool, &lease, "external-row-1", Some(&json!({"row":1})))
                .unwrap();
            if scenario == "verifier_unavailable" {
                checks += 1;
                record_task_mutation_verification(
                    &pool,
                    &lease,
                    &json!({"status":"inconclusive"}),
                    false,
                )
                .unwrap();
                assert!(
                    matches!(begin(&pool), BeginTaskMutationOutcome::ReplaySuppressed(r)
                    if r.phase==TaskMutationPhase::VerificationPending)
                );
            } else {
                record_task_mutation_verification(
                    &pool,
                    &lease,
                    &json!({"status":"verified"}),
                    true,
                )
                .unwrap();
            }
            checks += 1;
            commit_task_mutation(&pool, &lease).unwrap();
        }
    }
    let pool = file_pool(&db);
    let service = Connection::open(dir.0.join("service.sqlite")).unwrap();
    let count = || {
        service
            .query_row("SELECT COUNT(*) FROM writes", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    };
    if matches!(scenario, "lost_receipt" | "unresolved" | "restart") {
        let BeginTaskMutationOutcome::ReconciliationRequired(record) = begin(&pool) else {
            panic!("response loss must not replay the mutation")
        };
        let observed: i64 = service
            .query_row(
                "SELECT COUNT(*) FROM writes WHERE request_key=?1",
                [&record.idempotency_key],
                |row| row.get(0),
            )
            .unwrap();
        let unknown = scenario == "unresolved";
        let (verdict, projection) = if unknown {
            (
                TaskMutationReconciliation::StillUnknown,
                json!({"disposition":"still_unknown"}),
            )
        } else {
            assert_eq!(observed, 1);
            (
                TaskMutationReconciliation::Applied,
                json!({"disposition":"applied","receipt_ref":"external-row-1"}),
            )
        };
        let result = reconcile_task_mutation(
            &pool,
            TEST_WORKER_ID,
            TEST_CLAIM_ATTEMPT,
            TASK,
            &record.fingerprint_hash,
            verdict,
            &projection,
        )
        .unwrap();
        match result {
            ReconcileTaskMutationOutcome::Reconciled(lease) if !unknown => {
                checks += 1;
                commit_task_mutation(&pool, &lease).unwrap();
            }
            ReconcileTaskMutationOutcome::Waiting(_) if unknown => {}
            _ => panic!("unexpected reconciliation"),
        }
    }
    let success = matches!(begin(&pool), BeginTaskMutationOutcome::ReplaySuppressed(r)
                            if r.phase==TaskMutationPhase::Committed);
    if success {
        service
            .execute("CREATE TABLE deliveries (task TEXT)", [])
            .unwrap();
        if scenario != "delivery_pending" {
            service
                .execute("INSERT INTO deliveries VALUES (?1)", [TASK])
                .unwrap();
        }
    } else {
        for _ in 0..3 {
            assert!(matches!(
                begin(&pool),
                BeginTaskMutationOutcome::ReconciliationRequired(_)
            ));
        }
    }
    assert_eq!(success, scenario != "unresolved");
    assert_eq!(count(), 1);
    let delivered = if success {
        service
            .query_row("SELECT COUNT(*) FROM deliveries", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
    } else {
        0
    };
    assert_eq!(
        delivered,
        i64::from(success && scenario != "delivery_pending")
    );
    json!({"scenario":scenario,"elapsed_us":start.elapsed().as_micros(),"external_writes":count(),
        "duplicate_writes":count()-1,"task_succeeded":success,"verification_attempts":checks,
        "verified":checks>0 && success,"fixture_deliveries":delivered})
}

#[test]
fn mutation_matrix_counts_real_external_rows_and_keeps_unknown_waiting() {
    for scenario in [
        "normal",
        "lost_receipt",
        "verifier_unavailable",
        "restart",
        "resource_recovery",
        "unresolved",
        "delivery_pending",
    ] {
        if std::env::var("APP_TEST_RECOVERY_SCENARIO").is_ok_and(|selected| selected != scenario) {
            continue;
        }
        let result = run_scenario(scenario);
        assert_eq!(result["duplicate_writes"], 0);
        println!("RECOVERY_SAMPLE {result}");
    }
}
