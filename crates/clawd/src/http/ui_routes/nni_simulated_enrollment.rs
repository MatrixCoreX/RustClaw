// Stable across local accounts, workspaces and agent reinstalls. This identifier
// is a signal for duplicate rewards. It cannot prove execution on a hostile OS.
fn nni_fingerprint_from_id(raw: &str) -> Option<String> {
    use hmac::{Hmac, Mac};
    let normalized = raw.trim().replace('-', "");
    if normalized.len() != 32 || !normalized.bytes().all(|v| v.is_ascii_hexdigit()) {
        return None;
    }
    let bits = hex::decode(normalized).ok()?;
    if bits.iter().all(|v| *v == 0) || bits.iter().all(|v| *v == 255) {
        return None;
    }
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&bits).ok()?;
    mac.update(b"nni-simulated-reward-device-v1");
    Some(hex::encode(mac.finalize().into_bytes()))
}

#[cfg(target_os = "linux")]
async fn nni_simulated_fingerprint() -> Option<String> {
    for file in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(raw) = tokio::fs::read_to_string(file).await {
            if let Some(id) = nni_fingerprint_from_id(&raw) {
                return Some(id);
            }
        }
    }
    None
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
async fn nni_simulated_fingerprint() -> Option<String> {
    #[cfg(target_os = "macos")]
    let (program, args, field) = (
        "/usr/sbin/ioreg",
        &["-rd1", "-c", "IOPlatformExpertDevice"][..],
        "IOPlatformUUID",
    );
    #[cfg(target_os = "windows")]
    let (program, args, field) = (
        "reg.exe",
        &[
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ][..],
        "MachineGuid",
    );
    let output = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new(program)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let field_value = text
        .lines()
        .find(|line| line.contains(field))?
        .split_whitespace()
        .last()?;
    nni_fingerprint_from_id(field_value.trim_matches('"'))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
async fn nni_simulated_fingerprint() -> Option<String> {
    None
}

const NNI_SIM_HEARTBEAT_PREFIX: &str = "nni-sim-heartbeat-v1:";

// Held in memory for the process lifetime. Never exposed via device/action.
// An independent second signature prevents replay of generic device signatures.
// This is a self-generated session key, not remote attestation.
fn nni_agent_session_key() -> &'static k256::ecdsa::SigningKey {
    use k256::elliptic_curve::Generate;
    static KEY: std::sync::OnceLock<k256::ecdsa::SigningKey> = std::sync::OnceLock::new();
    KEY.get_or_init(k256::ecdsa::SigningKey::generate)
}

fn nni_agent_session_public() -> String {
    hex::encode(
        nni_agent_session_key()
            .verifying_key()
            .to_sec1_point(true)
            .as_bytes(),
    )
}

fn nni_session_signature(
    operation: &str,
    request: &NniRemoteHeartbeatRequest,
    challenge: &str,
) -> Result<Option<String>, &'static str> {
    use k256::ecdsa::signature::Signer;
    if !challenge.starts_with(NNI_SIM_HEARTBEAT_PREFIX) {
        return Ok(None);
    }
    let error = "nni_simulated_heartbeat_challenge_invalid";
    let fingerprint = request.simulated_fingerprint.as_deref().ok_or(error)?;
    let session = nni_agent_session_public();
    if operation != "heartbeat" || request.agent_session_pubkey.as_deref() != Some(session.as_str())
    {
        return Err(error);
    }
    let expected = format!(
        "{NNI_SIM_HEARTBEAT_PREFIX}{}:{fingerprint}:{session}:",
        request.device_pubkey
    );
    let nonce = challenge.strip_prefix(expected.as_str()).ok_or(error)?;
    if nonce.len() != 64 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(error);
    }
    let signature: k256::ecdsa::Signature = nni_agent_session_key().sign(challenge.as_bytes());
    Ok(Some(hex::encode(signature.to_bytes())))
}

// Validate the scope before the UI is asked to sign an enrollment challenge.
fn nni_simulated_join_matches(
    data: &Value,
    device: &str,
    owner: Option<&str>,
    fingerprint: Option<&str>,
) -> bool {
    let Some(id) = data.get("task_id").and_then(Value::as_str) else {
        return false;
    };
    if !id.starts_with("nni-join-sim-") {
        return true;
    }
    let (Some(owner), Some(fingerprint)) = (owner, fingerprint) else {
        return false;
    };
    let Some(payload) = data
        .get("challenge")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return false;
    };
    payload["schema_version"] == 1
        && payload["action"] == "bind_asset_owner"
        && payload["server_identity"] == "nni-server-v1"
        && payload["task_id"] == id
        && payload["device_pubkey"] == device
        && payload["asset_owner_pubkey"] == owner
        && payload["simulated_fingerprint"] == fingerprint
        && data["owner_signature_required"] == true
        && data["asset_owner_pubkey"] == owner
        && data["device_pubkey"] == device
}
