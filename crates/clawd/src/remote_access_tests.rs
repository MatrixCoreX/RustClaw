use super::*;

fn profile() -> RelayProfile {
    let mut key = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20".to_vec();
    key.extend_from_slice(&[42; 32]);
    RelayProfile {
        host: "relay.example.test".into(),
        ssh_port: 2224,
        username: "agent-relay".into(),
        forward_port: 18078,
        public_url: "https://remote.example.test".into(),
        host_key: format!(
            "ssh-ed25519 {}",
            base64::engine::general_purpose::STANDARD.encode(key)
        ),
    }
}

#[test]
fn relay_profile_rejects_options_unsafe_urls_and_injected_key_lines() {
    let valid = profile();
    assert!(valid.validate());
    for host in ["-oProxyCommand", "localhost;ls", "bad host", "a..test"] {
        assert!(!RelayProfile {
            host: host.into(),
            ..valid.clone()
        }
        .validate());
    }
    for public_url in [
        "http://example.test",
        "https://user@example.test",
        "https://example.test/path",
        "javascript:example.test",
        "https://example.test#extra",
    ] {
        assert!(!RelayProfile {
            public_url: public_url.into(),
            ..valid.clone()
        }
        .validate());
    }
    assert!(!RelayProfile {
        host_key: format!("{}\nother-key", valid.host_key),
        ..valid
    }
    .validate());
}

#[tokio::test]
async fn save_and_reload_stay_disabled_until_explicit_enable() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("remote");
    let mut access = RemoteAccess::new(folder.clone(), None);
    assert!(!access.status().settings.enabled);
    let saved = Settings {
        enabled: false,
        profile: Some(profile()),
    };
    assert!(access.update(saved.clone()).await.is_ok());
    let mut reload = RemoteAccess::new(folder, None);
    assert_eq!(reload.status().settings.profile, saved.profile);
    assert_eq!(
        reload
            .update(Settings {
                enabled: true,
                ..saved
            })
            .await,
        Err("remote_access_web_proxy_required")
    );
    assert!(!reload.status().settings.enabled);
}
