// The caller supplies only the certificate chain and signature. The task and
// device are authoritative database values, never fields copied from the proof.
use crate::{store::EnrollmentChallenge, ApiError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub chain: Vec<String>,
    pub signature: String,
}

pub fn nonce(task: &EnrollmentChallenge) -> String {
    hex::encode(Sha256::digest(task.challenge.as_bytes()))
}

fn unavailable() -> ApiError {
    ApiError::service_unavailable(
        "android_proof_unavailable",
        "proxy.android_proof_unavailable",
    )
}

fn denied() -> ApiError {
    ApiError::forbidden("android_proof_rejected", "proxy.android_proof_rejected")
}

#[cfg(unix)]
async fn exchange(socket: &Path, bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(socket).await?;
    stream.write_all(bytes).await?;
    stream.shutdown().await?;
    let mut reply = Vec::new();
    stream.take(8).read_to_end(&mut reply).await?;
    Ok(reply)
}

#[cfg(not(unix))]
async fn exchange(_: &Path, _: &[u8]) -> std::io::Result<Vec<u8>> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub async fn verify(
    socket: &Path,
    task: &EnrollmentChallenge,
    proof: Option<Proof>,
) -> Result<(), ApiError> {
    let proof = proof.ok_or_else(denied)?;
    if !(3..=7).contains(&proof.chain.len())
        || proof.chain.iter().any(|c| c.is_empty() || c.len() > 22000)
        || !(1..=128).contains(&proof.signature.len())
    {
        return Err(denied());
    }
    let payload = serde_json::to_vec(&serde_json::json!({
        "purpose":"llm","device_pubkey":task.device_pubkey,"nonce":nonce(task),
        "challenge":task.challenge,"proof":proof
    }))
    .map_err(|_| denied())?;
    if payload.len() > 56 * 1024 {
        return Err(denied());
    }
    static POOL: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(32);
    let _permit = POOL.try_acquire().map_err(|_| unavailable())?;
    let result = tokio::time::timeout(
        std::time::Duration::from_millis(4500),
        exchange(socket, &payload),
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    match result.as_slice() {
        b"OK\n" => Ok(()),
        b"DENY\n" => Err(denied()),
        _ => Err(unavailable()),
    }
}
