use super::*;
#[test]
fn critical_reserve_preserves_control_plane_space_and_unknown_probes_fail_closed() {
    assert_eq!(
        volume("fixture", Some(GIB / 4), Some(100 * GIB)).state,
        "critical"
    );
    assert_eq!(
        volume("fixture", Some(2 * GIB), Some(100 * GIB)).state,
        "warning"
    );
    assert_eq!(
        volume("fixture", Some(10 * GIB), Some(100 * GIB)).state,
        "normal"
    );
    assert_eq!(
        volume("fixture", None, Some(100 * GIB)).state,
        "unavailable"
    );
    assert_eq!(volume("fixture", Some(0), Some(0)).state, "unavailable");
}
#[test]
fn small_disks_keep_absolute_reserve_and_large_disks_scale_it() {
    assert!(volume("fixture", Some(GIB), Some(10 * GIB)).critical_reserve_bytes >= GIB / 2);
    assert!(volume("fixture", Some(10 * GIB), Some(1000 * GIB)).critical_reserve_bytes >= 10 * GIB);
}

#[test]
fn temporary_volume_reports_quota_exhaustion_despite_available_filesystem_space() {
    let normal = volume("temporary", Some(4 * GIB), Some(10 * GIB));
    let failed = apply_temporary_probe(
        normal.clone(),
        Err(io::Error::from(io::ErrorKind::QuotaExceeded)),
    );
    assert_eq!(failed.state, "critical");
    assert_eq!(failed.available_bytes, Some(0));
    assert_eq!(failed.error_code.as_deref(), Some("storage_quota_exceeded"));
    let recovered = apply_temporary_probe(normal, Ok(()));
    assert_eq!(recovered.state, "normal");
    assert_eq!(recovered.available_bytes, Some(4 * GIB));
}

#[test]
fn a_small_dedicated_temporary_volume_can_admit_writes() {
    let capacity = 496 * 1024 * 1024;
    assert_eq!(
        volume("temporary", Some(capacity), Some(capacity)).state,
        "normal",
    );
    assert_eq!(
        volume("temporary", Some(capacity / 20), Some(capacity)).state,
        "critical",
    );
}

#[test]
fn system_disk_is_monitored_independently_of_the_configured_temporary_directory() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let snapshot = collect(&state);
    assert!(snapshot
        .volumes
        .iter()
        .any(|volume| volume.role == "system"));
    assert!(snapshot
        .volumes
        .iter()
        .any(|volume| volume.role == "workspace"));
}

#[test]
fn database_probes_do_not_borrow_busy_connections_or_cache_free_space() {
    let mut state = crate::AppState::test_default_with_fixture_provider();
    let storage = tempfile::tempdir().unwrap();
    let pool = |name: &str| {
        crate::db_init::test_pool_builder(1)
            .connection_timeout(std::time::Duration::from_millis(150))
            .build(r2d2_sqlite::SqliteConnectionManager::file(
                storage.path().join(name),
            ))
            .unwrap()
    };
    state.core.db = pool("tasks.db");
    state.core.audit_db = pool("audit.db");
    state.core.database_volumes = database_volumes(&state.core.db, &state.core.audit_db).unwrap();
    let _primary = state.core.db.get().unwrap();
    let _audit = state.core.audit_db.get().unwrap();
    let observed = refresh(&state);
    for role in ["database", "audit_database"] {
        let row = observed.volumes.iter().find(|v| v.role == role).unwrap();
        assert!(row.total_bytes.is_some() && row.available_bytes.is_some());
        assert!(row.error_code.is_none());
    }

    // A path becoming inaccessible must still fail closed even after success.
    std::sync::Arc::make_mut(&mut state.core.database_volumes)[1] =
        Some(storage.path().join("missing"));
    let missing = refresh(&state);
    let row = missing
        .volumes
        .iter()
        .find(|v| v.role == "audit_database")
        .unwrap();
    assert_eq!(row.state, "unavailable");
    assert!(!missing.write_admission);
}

#[test]
fn memory_only_databases_are_not_reported_as_separate_volumes() {
    let primary = crate::db_init::test_pool();
    let audit = crate::db_init::test_audit_pool();
    let paths = database_volumes(&primary, &audit).unwrap();
    assert!(paths.iter().all(Option::is_none));
}
