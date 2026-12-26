use super::*;
#[test]
fn semantic_pin_bounds_and_local_only() {
    let root = std::env::temp_dir().join(format!("semantic-pin-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    assert_eq!(
        LocalModel::selected(&root).unwrap().profile(),
        local_hash_profile()
    );
    let data=serde_json::json!({"schema_version":1,"contexts":[["train","rail","列车"],["boat","ship","轮船"]]}).to_string();
    let key = format!("{:x}", Sha256::digest(data.as_bytes()));
    let pin = root.join("semantic.sha256");
    std::fs::write(&pin, "../invalid").unwrap();
    assert!(LocalModel::selected(&root).is_err());
    std::fs::write(&pin, &key).unwrap();
    let file = root.join(format!("semantic-{key}.json"));
    std::fs::write(&file, &data).unwrap();
    let model = LocalModel::selected(&root).unwrap();
    let lookup = |text: &str| {
        model
            .encode(text, EmbeddingPurpose::Query, "one")
            .unwrap()
            .vector
    };
    assert!(cosine_similarity(&lookup("列车"), &lookup("rail")) > 0.99);
    assert_eq!(cosine_similarity(&lookup("列车"), &lookup("ship")), 0.0);
    assert_eq!(lookup("unseen"), vec![0.0; 2]);
    assert!(model.encode("boat", EmbeddingPurpose::Query, "").is_err());
    assert!(model
        .embed(EmbeddingRequest {
            text: "train",
            principal_id: "one",
            purpose: EmbeddingPurpose::Query,
            outbound_policy: EmbeddingOutboundPolicy::RemoteAllowed
        })
        .is_err());
    std::fs::write(&file, "{}").unwrap();
    assert!(LocalModel::selected(&root).is_err());
    std::fs::write(&file, vec![0; MAX_BYTES + 1]).unwrap();
    assert!(LocalModel::selected(&root).is_err());
    #[cfg(unix)]
    {
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&pin, &file).unwrap();
        assert!(LocalModel::selected(&root).is_err());
    }
    std::fs::remove_dir_all(root).unwrap();
}
