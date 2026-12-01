use aws_lc_rs::cipher::{DecryptionContext, PaddedBlockDecryptingKey, UnboundCipherKey, AES_256};
use aws_lc_rs::iv::FixedLength;
use axum::http::{HeaderMap, StatusCode};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use sha2::{Digest, Sha256};

const SIGNATURE_HEADER: &str = "x-lark-signature";
const TIMESTAMP_HEADER: &str = "x-lark-request-timestamp";
const NONCE_HEADER: &str = "x-lark-request-nonce";
const TIMESTAMP_TOLERANCE_SECONDS: u64 = 300;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum WebhookBody {
    Challenge(String),
    Event(Value),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WebhookError {
    Signature,
    Token,
    Json,
    Ciphertext,
}

impl WebhookError {
    pub(super) fn response(self) -> (StatusCode, &'static str) {
        match self {
            Self::Signature => (StatusCode::FORBIDDEN, "signature_invalid"),
            Self::Token => (StatusCode::FORBIDDEN, "token_mismatch"),
            Self::Json => (StatusCode::BAD_REQUEST, "invalid_json"),
            Self::Ciphertext => (StatusCode::BAD_REQUEST, "encrypted_event_invalid"),
        }
    }
}

pub(super) fn decode(
    headers: &HeaderMap,
    raw_body: &[u8],
    encrypt_key: &str,
    expected_token: &str,
    now_seconds: u64,
) -> Result<WebhookBody, WebhookError> {
    let signed = headers.contains_key(SIGNATURE_HEADER);
    if encrypt_key.is_empty() || (!signed && expected_token.is_empty()) {
        return Err(WebhookError::Signature);
    }
    if signed {
        validate_signature(headers, raw_body, encrypt_key, now_seconds)?;
    }

    let decoding_error = |error| {
        if signed {
            error
        } else {
            WebhookError::Signature
        }
    };
    let body: Value =
        serde_json::from_slice(raw_body).map_err(|_| decoding_error(WebhookError::Json))?;
    let encrypted = body.get("encrypt");
    if !signed && encrypted.is_none() {
        return Err(WebhookError::Signature);
    }
    let body = match encrypted {
        Some(ciphertext) => ciphertext
            .as_str()
            .ok_or(WebhookError::Ciphertext)
            .and_then(|ciphertext| decrypt_json(ciphertext, encrypt_key))
            .map_err(decoding_error)?,
        None => body,
    };

    if body.get("type").and_then(Value::as_str) == Some("url_verification") {
        let challenge = body
            .get("challenge")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| decoding_error(WebhookError::Json))?;
        validate_token(body.get("token"), expected_token).map_err(decoding_error)?;
        return Ok(WebhookBody::Challenge(challenge.to_owned()));
    }
    // The provider can omit signature headers for the encrypted URL
    // verification round trip. Message delivery always requires a signature.
    if !signed {
        return Err(WebhookError::Signature);
    }
    validate_token(body.pointer("/header/token"), expected_token)?;
    Ok(WebhookBody::Event(body))
}

fn validate_signature(
    headers: &HeaderMap,
    raw_body: &[u8],
    encrypt_key: &str,
    now_seconds: u64,
) -> Result<(), WebhookError> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .ok_or(WebhookError::Signature)
    };
    let timestamp = header(TIMESTAMP_HEADER)?;
    let nonce = header(NONCE_HEADER)?;
    let signature = header(SIGNATURE_HEADER)?;
    let sent_at: u64 = timestamp.parse().map_err(|_| WebhookError::Signature)?;
    if sent_at.abs_diff(now_seconds) > TIMESTAMP_TOLERANCE_SECONDS {
        return Err(WebhookError::Signature);
    }
    let mut digest = Sha256::new();
    digest.update(timestamp.as_bytes());
    digest.update(nonce.as_bytes());
    digest.update(encrypt_key.as_bytes());
    digest.update(raw_body);
    let expected = format!("{:x}", digest.finalize());
    let signature = signature.to_ascii_lowercase();
    aws_lc_rs::constant_time::verify_slices_are_equal(expected.as_bytes(), signature.as_bytes())
        .map_err(|_| WebhookError::Signature)
}

fn decrypt_json(ciphertext: &str, encrypt_key: &str) -> Result<Value, WebhookError> {
    let mut decoded = STANDARD
        .decode(ciphertext)
        .map_err(|_| WebhookError::Ciphertext)?;
    if decoded.len() < 32 {
        return Err(WebhookError::Ciphertext);
    }
    let (iv, ciphertext) = decoded.split_at_mut(16);
    let iv: &[u8; 16] = (&*iv).try_into().map_err(|_| WebhookError::Ciphertext)?;
    let digest = Sha256::digest(encrypt_key.as_bytes());
    let key = UnboundCipherKey::new(&AES_256, &digest).map_err(|_| WebhookError::Ciphertext)?;
    let key = PaddedBlockDecryptingKey::cbc_pkcs7(key).map_err(|_| WebhookError::Ciphertext)?;
    let plaintext = key
        .decrypt(ciphertext, DecryptionContext::Iv128(FixedLength::from(iv)))
        .map_err(|_| WebhookError::Ciphertext)?;
    serde_json::from_slice(plaintext).map_err(|_| WebhookError::Ciphertext)
}

fn validate_token(token: Option<&Value>, expected: &str) -> Result<(), WebhookError> {
    if expected.is_empty() {
        return Ok(());
    }
    let token = token.and_then(Value::as_str).ok_or(WebhookError::Token)?;
    aws_lc_rs::constant_time::verify_slices_are_equal(token.as_bytes(), expected.as_bytes())
        .map_err(|_| WebhookError::Token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ENCRYPT_KEY: &str = "fixture-encryption";
    const TOKEN: &str = "fixture-token";
    const NOW: u64 = 1_700_000_000;
    // CBC fixtures include the IV followed by the ciphertext. Generated
    // independently with the provider's documented wire format.
    const CHALLENGE: &str = "MDEyMzQ1Njc4OWFiY2RlZiNQl7lQOWq6RcRvTtOdaqUXS9sBr+SleheICrulOZXDaVx6a6DiyYdHZLK74pYgTLCCZ61Ifc9Bsnceyd11sL9K68dEDt4G9ampt7q7dUTpsZMQjlvsksr5r09HwEqRag==";
    const EVENT: &str = "MDEyMzQ1Njc4OWFiY2RlZuqqbTfmN549jz68iE+WQ4GDj9sUWlPtLFuClNhrzhMS07qjh+PPdT71hjzPyl0Mit3c40/CBal/auxpOJ1V0EbMfhIODFg0kH9wchuKLhMmH+jv7zgr31VV4O50XzwSulpN8ifPEGtuQ59AoZnRNDfQE4le45aM32fg7QRZc9sQZXMmqYdBiPYUXLSTJ33EZp34uk/WEpHbDLBu6/kSx8hhUch2PnqHuUEWPP1hekfl";

    fn headers(body: &[u8], timestamp: u64) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let timestamp = timestamp.to_string();
        let mut digest = Sha256::new();
        digest.update(format!("{timestamp}fixture-nonce{ENCRYPT_KEY}"));
        digest.update(body);
        headers.insert(TIMESTAMP_HEADER, timestamp.parse().unwrap());
        headers.insert(NONCE_HEADER, "fixture-nonce".parse().unwrap());
        headers.insert(
            SIGNATURE_HEADER,
            format!("{:x}", digest.finalize()).parse().unwrap(),
        );
        headers
    }

    #[test]
    fn encrypted_url_verification_uses_its_token() {
        let body = json!({ "encrypt": CHALLENGE }).to_string();
        let unsigned = HeaderMap::new();
        assert_eq!(
            decode(&unsigned, body.as_bytes(), ENCRYPT_KEY, TOKEN, NOW),
            Ok(WebhookBody::Challenge("verify-fixture".to_owned()))
        );
        for token in ["wrong-token", ""] {
            assert_eq!(
                decode(&unsigned, body.as_bytes(), ENCRYPT_KEY, token, NOW),
                Err(WebhookError::Signature)
            );
        }
    }

    #[test]
    fn encrypted_message_requires_valid_signature_and_token() {
        let body = json!({ "encrypt": EVENT }).to_string();
        let body = body.as_bytes();
        let signed = headers(body, NOW);
        let WebhookBody::Event(event) = decode(&signed, body, ENCRYPT_KEY, TOKEN, NOW).unwrap()
        else {
            panic!("expected an event");
        };
        assert_eq!(event["header"]["event_id"], "fixture-event");
        assert_eq!(event["event"]["message"]["content"], "检测回调");
        assert_eq!(
            decode(&HeaderMap::new(), body, ENCRYPT_KEY, TOKEN, NOW),
            Err(WebhookError::Signature)
        );
        assert_eq!(
            decode(&signed, body, ENCRYPT_KEY, "wrong-token", NOW),
            Err(WebhookError::Token)
        );
        assert_eq!(
            decode(&headers(body, NOW - 301), body, ENCRYPT_KEY, TOKEN, NOW),
            Err(WebhookError::Signature)
        );
    }

    #[test]
    fn signed_plain_events_remain_supported_and_changed_bytes_are_rejected() {
        let body = br#"{"header":{"token":"fixture-token","event_id":"plain"}}"#;
        let signed = headers(body, NOW);
        assert!(matches!(
            decode(&signed, body, ENCRYPT_KEY, TOKEN, NOW),
            Ok(WebhookBody::Event(_))
        ));
        let changed = br#"{"header":{"token":"fixture-token","event_id":"changed"}}"#;
        assert_eq!(
            decode(&signed, changed, ENCRYPT_KEY, TOKEN, NOW),
            Err(WebhookError::Signature)
        );
    }
}
