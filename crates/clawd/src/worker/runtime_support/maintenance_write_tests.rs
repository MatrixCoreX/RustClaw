use super::*;
use rusqlite::ffi;

fn failure(code: i32) -> anyhow::Error {
    anyhow::Error::new(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None))
        .context("fixture")
}

#[test]
fn maintenance_retries_only_transient_sqlite_errors() {
    let mut calls = 0;
    let result = write("fixture", || {
        calls += 1;
        match calls {
            1 => Err(failure(ffi::SQLITE_BUSY_SNAPSHOT)),
            2 => Err(failure(ffi::SQLITE_LOCKED)),
            _ => Ok(42),
        }
    });
    assert_eq!(result.unwrap(), 42);
    let mut calls = 0;
    let error = write::<()>("fixture", || {
        calls += 1;
        Err(failure(ffi::SQLITE_FULL))
    })
    .unwrap_err();
    assert_eq!(calls, 1);
    assert_eq!(
        tick_error_detail(&error).sqlite_extended_code,
        Some(ffi::SQLITE_FULL)
    );
}

#[test]
fn maintenance_contention_stops_with_original_error_and_no_write() {
    let path = std::env::temp_dir().join(format!("maintenance-{}.db", uuid::Uuid::new_v4()));
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE items(id INTEGER); INSERT INTO items VALUES(1); BEGIN IMMEDIATE",
        )
        .unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.busy_timeout(Duration::ZERO).unwrap();
    let error = execute(&other, "fixture", "DELETE FROM items", &[]).unwrap_err();
    assert_eq!(
        tick_error_detail(&error).error_code,
        "background_database_busy"
    );
    writer.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        execute(&other, "fixture", "DELETE FROM items", &[]).unwrap(),
        1
    );
    drop(other);
    drop(writer);
    std::fs::remove_file(path).unwrap();
}
