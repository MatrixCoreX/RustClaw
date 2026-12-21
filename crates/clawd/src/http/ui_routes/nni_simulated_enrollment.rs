// Only the simulator uses this route. The trust anchor never lives in the agent.
const NNI_SIMULATED_ENROLL: &str = "join/simulated";
const NNI_WITNESS_UNAVAILABLE: &str = "nni_agent_proof_unavailable";

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct NniRuntimeProof {
    witness: String,
    signature: String,
}

fn nni_proof_message(
    node: &str,
    operation: &str,
    device: &str,
    task: &str,
    challenge: &str,
) -> Result<String, &'static str> {
    let (prefix, nonce) = match operation {
        NNI_SIMULATED_ENROLL => (
            "nni-sim-",
            challenge.strip_prefix("nni-simulated-enrollment-v1:"),
        ),
        "heartbeat" => ("nni-heartbeat-", Some(challenge)),
        _ => return Err("nni_agent_proof_scope_invalid"),
    };
    let hex = |s: &str, n| {
        s.len() == n
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    if normalize_nni_node_url(node).as_deref() != Ok(node)
        || !hex(device, 128)
        || !task.strip_prefix(prefix).is_some_and(|id| hex(id, 32))
        || !nonce.is_some_and(|v| hex(v, 64))
    {
        return Err("nni_agent_proof_challenge_invalid");
    }
    Ok(format!(
        "nni-runtime-v1\n{node}\n{operation}\n{device}\n{task}\n{challenge}\n"
    ))
}

#[cfg(unix)]
async fn nni_read_runtime_proof(
    path: &Path,
    message: &str,
) -> Result<NniRuntimeProof, &'static str> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let exchange = async {
        let mut stream = tokio::net::UnixStream::connect(path).await?;
        stream.write_all(message.as_bytes()).await?;
        stream.shutdown().await?;
        let mut bytes = Vec::new();
        stream.take(513).read_to_end(&mut bytes).await?;
        Ok::<_, std::io::Error>(bytes)
    };
    let bytes = tokio::time::timeout(Duration::from_secs(3), exchange)
        .await
        .map_err(|_| NNI_WITNESS_UNAVAILABLE)?
        .map_err(|_| NNI_WITNESS_UNAVAILABLE)?;
    if bytes.len() > 512 {
        return Err(NNI_WITNESS_UNAVAILABLE);
    }
    let proof: NniRuntimeProof =
        serde_json::from_slice(&bytes).map_err(|_| NNI_WITNESS_UNAVAILABLE)?;
    if proof.witness.len() != 64
        || !proof.witness.bytes().all(|b| b.is_ascii_hexdigit())
        || !is_nni_pubkey_hex(&proof.signature)
    {
        return Err(NNI_WITNESS_UNAVAILABLE);
    }
    Ok(proof)
}

async fn nni_runtime_proof(message: &str) -> Result<NniRuntimeProof, &'static str> {
    #[cfg(unix)]
    {
        let path = std::env::var_os("NNI_AGENT_WITNESS_SOCKET")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(NNI_WITNESS_UNAVAILABLE)?;
        nni_read_runtime_proof(&path, message).await
    }
    #[cfg(not(unix))]
    {
        let _ = message;
        Err(NNI_WITNESS_UNAVAILABLE)
    }
}

async fn nni_enroll_simulator(
    state: &AppState,
    node: &str,
    device: &str,
) -> Result<(), &'static str> {
    if !is_nni_pubkey_hex(device) {
        return Err("nni_device_pubkey_invalid");
    }
    let request = NniRemoteHeartbeatRequest {
        device_pubkey: device.to_ascii_lowercase(),
        client_user_key: NNI_CONTROL_CLIENT_ID.to_owned(),
        worker_capabilities: None,
        work_report: None,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        nni_signed_exchange(state, node, NNI_SIMULATED_ENROLL, &request),
    )
    .await
    .map_err(|_| "nni_simulated_enrollment_pending")?
    .map_err(|e| match e.code.as_str() {
        "nni_simulated_device_blocked" | "nni_simulated_witness_bound" => {
            "nni_simulated_device_blocked"
        }
        "nni_agent_proof_rejected" | "nni_agent_proof_unavailable" => NNI_WITNESS_UNAVAILABLE,
        _ => "nni_simulated_enrollment_pending",
    })?;
    if result.get("device_pubkey").and_then(Value::as_str) != Some(request.device_pubkey.as_str())
        || !matches!(
            result.get("status").and_then(Value::as_str),
            Some("simulated_allowlisted" | "already_allowlisted")
        )
    {
        return Err("nni_simulated_enrollment_pending");
    }
    Ok(())
}

async fn nni_enroll_new_simulator(state: &AppState, payload: &Value) -> &'static str {
    let config = read_nni_runtime_config(state).ok();
    let node = config.as_ref().and_then(|c| {
        c.selected_node_url
            .as_ref()
            .or_else(|| c.remote_nodes.first())
    });
    let Some(node) = node else {
        return "nni.device_action.simulation_no_node";
    };
    let key = payload
        .get("pubkey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match nni_enroll_simulator(state, node, key).await {
        Ok(()) => "nni.device_action.simulation_allowlisted",
        Err("nni_simulated_device_blocked") => "nni.device_action.simulation_blocked",
        Err(NNI_WITNESS_UNAVAILABLE) => "nni.device_action.simulation_unverified",
        Err(_) => "nni.device_action.simulation_pending",
    }
}
