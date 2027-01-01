//! Optional Linux catalog accelerator. Only file IDs are kept, never result
//! bodies. The operation files are authoritative. Any event (including overflow
//! or loss of the watch) invalidates the whole window. Other platforms and
//! hosts without a working watch continue using the streaming scan.
use super::{SkillOperation, SkillOperationStore};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Window {
    events: File,
    started: Instant,
    device: u64,
    inode: u64,
    limit: usize,
    active: Option<String>,
    recent: Vec<String>,
}

// One bounded display window for the process. Replacement never changes the
// requested result count. Lifecycle queries always bypass this cache.
static WINDOW: Mutex<Option<Window>> = Mutex::new(None);

impl Window {
    fn begin(root: &Path, limit: usize) -> Option<Self> {
        let path = CString::new(root.as_os_str().as_bytes()).ok()?;
        let meta = fs::symlink_metadata(root).ok()?;
        if !meta.is_dir() {
            return None;
        }
        // SAFETY: no pointer arguments. On success we own this descriptor.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: a fresh successful descriptor, transferred exactly once.
        let events = unsafe { File::from_raw_fd(fd) };
        let flags = libc::IN_ONLYDIR
            | libc::IN_DONT_FOLLOW
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_MODIFY
            | libc::IN_CLOSE_WRITE
            | libc::IN_ATTRIB
            | libc::IN_MOVE_SELF
            | libc::IN_DELETE_SELF;
        // SAFETY: events and the NUL-terminated path both outlive this call.
        if unsafe { libc::inotify_add_watch(events.as_raw_fd(), path.as_ptr(), flags) } < 0 {
            return None;
        }
        Some(Self {
            events,
            started: Instant::now(),
            device: meta.dev(),
            inode: meta.ino(),
            limit,
            active: None,
            recent: Vec::new(),
        })
    }

    fn unchanged(&mut self, root: &Path) -> bool {
        // Periodically rescan even when a mounted filesystem misses events.
        self.started.elapsed() < Duration::from_secs(30)
            && fs::symlink_metadata(root)
                .is_ok_and(|m| m.is_dir() && m.dev() == self.device && m.ino() == self.inode)
            && matches!(self.events.read(&mut [0; 4096]), Err(e) if e.kind() == ErrorKind::WouldBlock)
    }

    fn load(
        &mut self,
        store: &SkillOperationStore,
    ) -> Option<(Option<SkillOperation>, Vec<SkillOperation>)> {
        if !self.unchanged(store.root()) {
            return None;
        }
        let recent = self
            .recent
            .iter()
            .map(|id| store.get_unlocked(id))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let active = self
            .active
            .as_deref()
            .map(|id| store.get_unlocked(id))
            .transpose()
            .ok()?;
        self.unchanged(store.root()).then_some((active, recent))
    }
}

pub(super) struct Scan(Option<Window>);

impl Scan {
    pub(super) fn start(store: &SkillOperationStore, limit: usize) -> Self {
        Self(if (1..=64).contains(&limit) {
            Window::begin(store.root(), limit)
        } else {
            None
        })
    }

    pub(super) fn finish(
        self,
        root: &Path,
        active: Option<&SkillOperation>,
        recent: &[SkillOperation],
    ) {
        let Some(mut window) = self.0 else { return };
        if !window.unchanged(root) {
            return;
        }
        window.active = active.map(|op| op.operation_id.clone());
        window.recent = recent.iter().map(|op| op.operation_id.clone()).collect();
        if let Ok(mut slot) = WINDOW.lock() {
            *slot = Some(window);
        }
    }
}

pub(super) fn lookup(
    store: &SkillOperationStore,
    limit: usize,
) -> Option<(Option<SkillOperation>, Vec<SkillOperation>)> {
    let mut slot = WINDOW.lock().ok()?;
    let window = slot.as_mut()?;
    if window.limit != limit {
        return None;
    }
    let result = window.load(store);
    if result.is_none() {
        *slot = None;
    }
    result
}
