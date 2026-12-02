use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

const SSH: &str = "/usr/bin/ssh";
const KEYGEN: &str = "/usr/bin/ssh-keygen";
const HOST_ALIAS: &str = "configured-relay";
static CONTROL: OnceLock<Mutex<RemoteAccess>> = OnceLock::new();

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RelayProfile {
    pub host: String,
    pub ssh_port: u16,
    pub username: String,
    pub forward_port: u16,
    pub public_url: String,
    pub host_key: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    pub enabled: bool,
    pub profile: Option<RelayProfile>,
}

#[derive(Serialize)]
pub(crate) struct Status {
    settings: Settings,
    public_key: Option<String>,
    state: &'static str,
    ssh_available: bool,
}

pub(crate) struct RemoteAccess {
    directory: PathBuf,
    local_port: Option<u16>,
    settings: Settings,
    child: Option<Child>,
    socket: Option<tempfile::TempDir>,
    retry: Instant,
    replace_after: Option<Instant>,
    state: &'static str,
}

fn ssh_available() -> bool {
    cfg!(unix) && Path::new(SSH).is_file() && Path::new(KEYGEN).is_file()
}

fn dns_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 253
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn ed25519_public_key(line: &str) -> Option<String> {
    let (algorithm, encoded) = line.split_once(' ')?;
    if algorithm != "ssh-ed25519" || encoded.len() != 68 {
        return None;
    }
    let blob = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let prefix = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20";
    (blob.len() == prefix.len() + 32 && blob.starts_with(prefix)).then(|| line.to_string())
}

impl RelayProfile {
    fn validate(&self) -> bool {
        let valid_url = self.public_url.starts_with("https://")
            && reqwest::Url::parse(&self.public_url).is_ok_and(|url| {
                url.scheme() == "https"
                    && url
                        .domain()
                        .is_some_and(|host| host.contains('.') && dns_name(host))
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && self.public_url.bytes().all(|byte| byte.is_ascii_graphic())
            });
        dns_name(&self.host)
            && self.ssh_port > 0
            && self.forward_port >= 1024
            && !self.username.is_empty()
            && self.username.len() <= 32
            && self.username.as_bytes()[0].is_ascii_lowercase()
            && self
                .username
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
            && ed25519_public_key(&self.host_key).is_some()
            && valid_url
    }
}

impl RemoteAccess {
    fn new(directory: PathBuf, local_port: Option<u16>) -> Self {
        let mut controller = Self {
            directory,
            local_port,
            settings: Settings::default(),
            child: None,
            socket: None,
            retry: Instant::now(),
            replace_after: None,
            state: "disabled",
        };
        match std::fs::read(controller.directory.join("settings.json")) {
            Ok(raw) => match serde_json::from_slice::<Settings>(&raw) {
                Ok(settings) if controller.valid_settings(&settings) => {
                    controller.settings = settings
                }
                _ => controller.state = "configuration_invalid",
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(_) => controller.state = "configuration_invalid",
        }
        controller
    }

    fn valid_settings(&self, settings: &Settings) -> bool {
        settings.profile.as_ref().is_none_or(RelayProfile::validate)
            && (!settings.enabled || settings.profile.is_some())
    }

    pub(crate) fn status(&self) -> Status {
        let public_key = std::fs::read_to_string(self.directory.join("device.pub"))
            .ok()
            .and_then(|text| ed25519_public_key(text.trim()));
        Status {
            settings: self.settings.clone(),
            public_key,
            state: self.state,
            ssh_available: ssh_available(),
        }
    }

    pub(crate) async fn make_key(&self) -> anyhow::Result<()> {
        if !ssh_available() {
            anyhow::bail!("ssh_unavailable");
        }
        if self.directory.join("device").is_file() && self.status().public_key.is_some() {
            return Ok(());
        }
        crate::ensure_private_runtime_directory(&self.directory)?;
        let generation = tempfile::tempdir_in(&self.directory)?;
        let key = generation.path().join("device");
        let mut command = Command::new(KEYGEN);
        command
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"])
            .arg(&key)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if !tokio::time::timeout(Duration::from_secs(10), command.status())
            .await??
            .success()
        {
            anyhow::bail!("key_generation_failed");
        }
        std::fs::rename(&key, self.directory.join("device"))?;
        std::fs::rename(key.with_extension("pub"), self.directory.join("device.pub"))?;
        Ok(())
    }

    pub(crate) async fn update(&mut self, settings: Settings) -> Result<(), &'static str> {
        if !self.valid_settings(&settings) {
            return Err("remote_access_invalid_profile");
        }
        if settings.enabled {
            if self.local_port.is_none() {
                return Err("remote_access_web_proxy_required");
            }
            if !ssh_available()
                || !self.directory.join("device").is_file()
                || self.status().public_key.is_none()
            {
                return Err("remote_access_key_required");
            }
        }
        let write = || -> anyhow::Result<()> {
            crate::ensure_private_runtime_directory(&self.directory)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
            serde_json::to_writer(&mut file, &settings)?;
            file.write_all(b"\n")?;
            file.as_file().sync_all()?;
            file.persist(self.directory.join("settings.json"))?;
            Ok(())
        };
        write().map_err(|_| "remote_access_save_failed")?;
        self.settings = settings;
        self.retry = Instant::now();
        // Let a response sent through the old tunnel reach the browser before closing it.
        self.replace_after = self
            .child
            .as_ref()
            .map(|_| self.retry + Duration::from_secs(1));
        self.state = if self.settings.enabled {
            "connecting"
        } else if self.child.is_some() {
            "closing"
        } else {
            "disabled"
        };
        Ok(())
    }

    fn start(&mut self, profile: &RelayProfile, port: u16) -> anyhow::Result<()> {
        let mut known_hosts = tempfile::NamedTempFile::new_in(&self.directory)?;
        writeln!(known_hosts, "{HOST_ALIAS} {}", profile.host_key)?;
        let known_hosts = known_hosts.persist(self.directory.join("known_hosts"))?;
        drop(known_hosts);
        let socket = tempfile::Builder::new()
            .prefix("agent-relay-")
            .tempdir_in("/tmp")?;
        let mut command = Command::new(SSH);
        command
            .args(["-F", "/dev/null", "-NT", "-M", "-S"])
            .arg(socket.path().join("control"))
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "IdentityAgent=none",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "GlobalKnownHostsFile=/dev/null",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ConnectTimeout=8",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=2",
                "-o",
                "UpdateHostKeys=no",
                "-o",
                "HostKeyAlgorithms=ssh-ed25519",
                "-o",
                "ForwardAgent=no",
                "-o",
                "ForwardX11=no",
                "-o",
                "ControlPersist=no",
            ])
            .arg("-o")
            .arg(format!("HostKeyAlias={HOST_ALIAS}"))
            .arg("-o")
            .arg(format!(
                "UserKnownHostsFile=\"{}\"",
                self.directory.join("known_hosts").display()
            ))
            .arg("-i")
            .arg(self.directory.join("device"))
            .arg("-p")
            .arg(profile.ssh_port.to_string())
            .arg("-l")
            .arg(&profile.username)
            .arg("-R")
            .arg(format!(
                "127.0.0.1:{}:127.0.0.1:{port}",
                profile.forward_port
            ))
            .arg("--")
            .arg(&profile.host)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        {
            let parent = std::process::id();
            // Set the child death signal before exec and cover a parent exit during spawn.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0
                        || libc::getppid() as u32 != parent
                    {
                        return Err(io::Error::other("remote_access_parent_unavailable"));
                    }
                    Ok(())
                });
            }
        }
        self.child = Some(command.spawn()?);
        self.socket = Some(socket);
        Ok(())
    }

    async fn tick(&mut self) {
        if let Some(replace_after) = self.replace_after {
            if Instant::now() < replace_after {
                return;
            }
            if let Some(mut child) = self.child.take() {
                let _ = child.kill().await;
            }
            self.socket = None;
            self.replace_after = None;
        }
        if !self.settings.enabled {
            if self.state != "configuration_invalid" {
                self.state = "disabled";
            }
            return;
        }
        if let Some(child) = &mut self.child {
            if matches!(child.try_wait(), Ok(None)) {
                if self
                    .socket
                    .as_ref()
                    .is_some_and(|s| s.path().join("control").exists())
                {
                    self.state = "connected";
                }
                return;
            }
            self.child = None;
            self.socket = None;
            self.retry = Instant::now() + Duration::from_secs(15);
            self.state = "retrying";
        }
        let (Some(profile), Some(port)) = (self.settings.profile.clone(), self.local_port) else {
            self.state = "web_proxy_required";
            return;
        };
        if Instant::now() >= self.retry {
            self.state = "connecting";
            if self.start(&profile, port).is_err() {
                self.state = "retrying";
                self.retry = Instant::now() + Duration::from_secs(15);
            }
        }
    }
}

pub(crate) fn control() -> Option<&'static Mutex<RemoteAccess>> {
    CONTROL.get()
}

pub(crate) fn start(workspace: &Path, local_port: Option<u16>) {
    let directory =
        claw_core::workspace_state::workspace_state_root(workspace).join("remote-access");
    if CONTROL
        .set(Mutex::new(RemoteAccess::new(directory, local_port)))
        .is_err()
    {
        return;
    }
    tokio::spawn(async {
        let mut interval = tokio::time::interval(Duration::from_secs(3));
        while let Some(controller) = control() {
            interval.tick().await;
            controller.lock().await.tick().await;
        }
    });
}

#[cfg(test)]
mod tests {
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
}
