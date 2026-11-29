#[derive(Default, Serialize, Deserialize)]
struct DeviceOverviewRow {
    id: String,
    observed_at: i64,
    transport_status: String,
    runtime_status: Option<String>,
    release_tag: Option<String>,
    system_available_bytes: Option<u64>,
    workspace_available_bytes: Option<u64>,
    backup_status: Option<String>,
    backup_at: Option<u64>,
    network_status: Option<String>,
    last_heartbeat_at: Option<u64>,
    media_capability_advertised: Option<bool>,
}

#[derive(Deserialize)]
struct DeviceOverviewSnapshot {
    schema_version: u32,
    devices: Vec<DeviceOverviewRow>,
}

fn device_overview_token(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

fn read_peer_overview(path: &Path, now: i64) -> Vec<DeviceOverviewRow> {
    let Some(bytes) = fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() <= 32_768)
        .and_then(|_| fs::File::open(path).ok())
        .and_then(|file| {
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(32_769).read_to_end(&mut bytes).ok()?;
            Some(bytes)
        })
    else {
        return Vec::new();
    };
    let Ok(snapshot) = serde_json::from_slice::<DeviceOverviewSnapshot>(&bytes) else {
        return Vec::new();
    };
    if snapshot.schema_version != 1 || snapshot.devices.len() > 8 {
        return Vec::new();
    }
    let mut ids = std::collections::HashSet::new();
    snapshot
        .devices
        .into_iter()
        .filter_map(|mut row| {
            if row.id == "local"
                || !device_overview_token(&row.id, 32)
                || !ids.insert(row.id.clone())
                || row.observed_at <= 0
                || row.observed_at > now.saturating_add(60)
                || !matches!(row.transport_status.as_str(), "reachable" | "unavailable")
            {
                return None;
            }
            if now.saturating_sub(row.observed_at) > 300 {
                row.transport_status = "stale".into();
            }
            for value in [
                &mut row.release_tag,
                &mut row.runtime_status,
                &mut row.backup_status,
                &mut row.network_status,
            ] {
                if value
                    .as_deref()
                    .is_some_and(|token| !device_overview_token(token, 80))
                {
                    *value = None;
                }
            }
            // Old peers report transport, release and host telemetry. A reported
            // flag alone does not establish that the live app has granted a lease.
            row.media_capability_advertised = None;
            Some(row)
        })
        .collect()
}

fn local_device_overview(state: &AppState, now: i64) -> DeviceOverviewRow {
    let root = &state.skill_rt.workspace_root;
    let capacity = |path: &Path| storage_capacity_bytes(path).and_then(|(_, available)| available);
    let backup = read_operator_status_projection(
        &root.join("data/runtime-checkpoint-status.json"),
        &["status", "remote_verified_at_ts", "created_at_ts"],
    )
    .unwrap_or(Value::Null);
    let status = backup["status"].as_str();
    let backup_at = matches!(
        status,
        Some("verified" | "verified_remote" | "verified_local_remote_failed")
    )
    .then(|| {
        backup["remote_verified_at_ts"]
            .as_u64()
            .or_else(|| backup["created_at_ts"].as_u64())
    })
    .flatten();
    let release_tag = fs::read_to_string(root.join(".release-tag"))
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| device_overview_token(value, 80));
    let network = read_nni_config(state).ok();
    let advertised = if network.as_ref().is_some_and(|config| config.joined) {
        nni_current_worker_capabilities(state).map(|capabilities| {
            capabilities
                .capability_refs
                .iter()
                .any(|reference| reference == "media_download.download")
        })
    } else {
        Some(false)
    };
    DeviceOverviewRow {
        id: "local".into(),
        observed_at: now,
        transport_status: "reachable".into(),
        runtime_status: Some("active".into()),
        release_tag: release_tag.or_else(|| Some(env!("CARGO_PKG_VERSION").into())),
        system_available_bytes: capacity(root.ancestors().last().unwrap_or(root)),
        workspace_available_bytes: capacity(root),
        backup_status: status.map(str::to_owned),
        backup_at,
        network_status: network.as_ref().map(|config| {
            if config.joined {
                "joined"
            } else {
                "not_joined"
            }
            .into()
        }),
        last_heartbeat_at: network.and_then(|config| config.last_heartbeat_at_ts),
        media_capability_advertised: advertised,
    }
}

async fn device_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    if let Err(response) = require_ui_admin(&state, &headers) {
        return response;
    }
    match tokio::task::spawn_blocking(move || {
        let now = now_unix_seconds();
        let mut rows = vec![local_device_overview(&state, now)];
        rows.extend(read_peer_overview(
            &state
                .skill_rt
                .workspace_root
                .join("data/device-overview-snapshots.json"),
            now,
        ));
        json!({"schema_version":1,"devices":rows})
    })
    .await
    {
        Ok(value) => crate::api_ok(value),
        Err(_) => crate::api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "device_overview_unavailable",
        ),
    }
}

#[cfg(test)]
#[test]
fn device_overview_marks_old_peers_stale_and_hides_unspecified_capabilities() -> anyhow::Result<()>
{
    let root = tempfile::tempdir()?;
    let path = root.path().join("peers.json");
    fs::write(&path, br#"{"schema_version":1,"devices":[
      {"id":"board","observed_at":700,"transport_status":"reachable","media_capability_advertised":true},
      {"id":"local","observed_at":1000,"transport_status":"reachable"},
      {"id":"future","observed_at":2000,"transport_status":"reachable"}]}"#)?;
    let peers = read_peer_overview(&path, 1001);
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].transport_status, "stale");
    assert!(peers[0].media_capability_advertised.is_none());
    Ok(())
}
