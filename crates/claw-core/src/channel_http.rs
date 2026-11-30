use hmac::{Hmac, Mac};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const CHANNEL_ACCESS_HEADER: &str = "x-agent-channel-access";
const CHANNEL_ACCESS_KEY: &str = "channel-access.key";

fn access_key_path(workspace: &Path) -> PathBuf {
    workspace.join(".pids").join(CHANNEL_ACCESS_KEY)
}

/// The host publishes a fresh credential atomically before starting its internal listener.
pub fn publish_channel_access_key(workspace: &Path) -> anyhow::Result<()> {
    let path = access_key_path(workspace);
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> std::io::Result<()> {
        let mut file = options.open(&temporary)?;
        write!(file, "{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result?;
    Ok(())
}

fn access_key(workspace: &Path) -> Option<String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(access_key_path(workspace)).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() != 64 {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return None;
        }
    }
    let mut value = String::new();
    file.take(65).read_to_string(&mut value).ok()?;
    valid_key(&value).then_some(value)
}

fn valid_key(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn verify_channel_access(workspace: &Path, supplied: &str) -> bool {
    if !valid_key(supplied) {
        return false;
    }
    let Some(expected) = access_key(workspace) else {
        return false;
    };
    let key_mac = |key: &str| {
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("HMAC key");
        mac.update(b"channel-access-v1");
        mac
    };
    key_mac(&expected).verify_slice(&key_mac(supplied).finalize().into_bytes()).is_ok()
}

/// Keep the host credential on direct loopback requests to the private channel API.
pub fn channel_control_post(client: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
    let request = client.post(url);
    let local_control = reqwest::Url::parse(url).ok().is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.path().starts_with("/v1/internal/channel/")
            && match url.host() {
                Some(url::Host::Ipv4(addr)) => addr.is_loopback(),
                Some(url::Host::Ipv6(addr)) => addr.is_loopback(),
                Some(url::Host::Domain(name)) => name == "localhost",
                None => false,
            }
    });
    if local_control {
        if let Some(key) = std::env::current_dir().ok().and_then(|root| access_key(&root)) {
            let mut value = reqwest::header::HeaderValue::from_str(&key).expect("hex credential");
            value.set_sensitive(true);
            return request.header(CHANNEL_ACCESS_HEADER, value);
        }
    }
    request
}

/// Build the client used for exact internal core API endpoints. Platform API
/// and media-download traffic use separate clients with their own policies.
pub fn core_api_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
}

#[cfg(test)]
#[path = "channel_http_tests.rs"]
mod tests;
