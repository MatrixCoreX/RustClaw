// A host-scoped kernel reservation survives neither crashes nor restarts.
// No PID file, mutable path, chosen API port or workspace determines the lock.
#[cfg(target_os = "linux")]
fn reserve(name: &[u8]) -> std::io::Result<std::os::unix::net::UnixDatagram> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name)?)
}

#[cfg(target_os = "linux")]
fn acquire() -> std::io::Result<impl Sized> {
    reserve(b"agent-runtime.primary-daemon.v1")
}

#[cfg(not(target_os = "linux"))]
fn acquire() -> std::io::Result<impl Sized> {
    // No network traffic is sent or processed. The bound port is released on exit.
    std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 18787))
}

pub(crate) fn acquire_for_daemon(is_daemon: bool) -> anyhow::Result<Option<impl Sized>> {
    is_daemon.then(acquire).transpose().map_err(|err| {
        if err.kind() == std::io::ErrorKind::AddrInUse {
            anyhow::anyhow!("agent_instance_already_running: stop the existing agent before starting another")
        } else {
            anyhow::anyhow!("agent_instance_lock_failed: {err}")
        }
    })
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn nni_agent_instance_excludes_second_daemon_and_releases_on_drop() {
    let name = format!("agent-runtime.test.{}", uuid::Uuid::new_v4());
    let guard = reserve(name.as_bytes()).unwrap();
    assert_eq!(
        reserve(name.as_bytes()).unwrap_err().kind(),
        std::io::ErrorKind::AddrInUse
    );
    drop(guard);
    assert!(reserve(name.as_bytes()).is_ok());
}
