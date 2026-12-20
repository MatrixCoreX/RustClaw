use super::nni_history::*;
use serde_json::json;

#[test]
fn history_handles_rotation_concurrent_writers_and_selective_reset() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("nni.log");
    let req = "request_record";
    let err = "heartbeat_error_record";
    std::fs::write(&path, b"invalid\n").unwrap();
    append(&path, err, json!({})).unwrap();
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..8 {
                    append(&path, req, json!({})).unwrap();
                }
            });
        }
    });
    let rows = read(&path, req).unwrap();
    assert_eq!(rows.len(), 32);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["id"], i + 2);
    }
    let initial = std::fs::read(&path).unwrap();
    append(&path, "signature_helper_result", json!({})).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), initial);
    let trace = path.with_extension("signature.log");
    std::fs::File::open(&trace).unwrap();
    std::fs::write(&trace, vec![0; 4 * 1024 * 1024]).unwrap();
    append(&path, "signature_helper_result", json!({})).unwrap();
    assert!(path.with_extension("signature.previous.log").exists());
    clear(&path, &[req]).unwrap();
    assert!(read(&path, req).unwrap().is_empty());
    assert_eq!(read(&path, err).unwrap().len(), 1);
    assert!(std::fs::read(&path).unwrap().starts_with(b"invalid\n"));
    std::fs::write(&path, b"").unwrap();
    assert!(read(&path, err).unwrap().is_empty());
}
