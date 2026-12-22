use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::num::NonZeroU64;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::Arc;

use notify::{event::ModifyKind, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use same_file::Handle;

use crate::contract::{FileChange, WatchId};

const WATCH_LIMIT: usize = 8;
const EVENT_LIMIT: usize = 64;

#[derive(Default)]
pub(crate) struct Pool {
    session: Option<NonZeroU64>,
    serial: u64,
    watches: BTreeMap<u64, Directory>,
}

impl Pool {
    pub(crate) fn open(&mut self, alias: &str) -> io::Result<WatchId> {
        self.open_with(alias, |key| std::env::var_os(key).map(PathBuf::from))
    }

    fn open_with(
        &mut self,
        alias: &str,
        lookup: impl FnOnce(&str) -> Option<PathBuf>,
    ) -> io::Result<WatchId> {
        if alias.len() > 32
            || !alias.starts_with(|c: char| c.is_ascii_lowercase())
            || !alias
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(denied());
        }
        let configured = lookup(&format!(
            "PREBIND_SERVICES_WATCH_{}",
            alias.to_ascii_uppercase()
        ))
        .ok_or_else(denied)?;
        if self.watches.len() >= WATCH_LIMIT {
            return Err(io::Error::other("directory watch limit reached"));
        }
        let serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| io::Error::other("directory watch IDs exhausted"))?;
        let session = match self.session {
            Some(session) => session,
            None => {
                let mut random = [0; 8];
                getrandom::fill(&mut random)
                    .map_err(|_| io::Error::other("directory watch session unavailable"))?;
                NonZeroU64::new(u64::from_ne_bytes(random))
                    .ok_or_else(|| io::Error::other("directory watch session unavailable"))?
            }
        };
        let watch = Directory::open(configured)?;
        self.session = Some(session);
        self.serial = serial;
        self.watches.insert(serial, watch);
        Ok(WatchId {
            session: session.get(),
            serial,
        })
    }

    pub(crate) fn poll(&mut self, id: WatchId) -> io::Result<Option<FileChange>> {
        self.check(id)?;
        let result = self.watches[&id.serial].poll();
        if result.is_err() {
            self.watches.remove(&id.serial);
        }
        result
    }

    pub(crate) fn close(&mut self, id: WatchId) -> io::Result<()> {
        self.check(id)?;
        self.watches.remove(&id.serial);
        Ok(())
    }

    fn check(&self, id: WatchId) -> io::Result<()> {
        if self
            .session
            .is_some_and(|session| id.session == session.get())
            && self.watches.contains_key(&id.serial)
        {
            Ok(())
        } else {
            Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "unknown directory watch",
            ))
        }
    }
}

struct Directory {
    _watcher: RecommendedWatcher,
    configured: PathBuf,
    identity: Handle,
    queue: Queue,
}

impl Directory {
    fn open(configured: PathBuf) -> io::Result<Self> {
        let identity = identity(&configured).map_err(|_| denied())?;
        let root = configured.canonicalize().map_err(|_| denied())?;
        validate(&root).map_err(|_| denied())?;
        let (sender, queue) = Queue::channel();
        let watch_root = root.clone();
        let mut watcher = notify::recommended_watcher(move |event| sender.event(&root, event))
            .map_err(|_| unavailable())?;
        watcher
            .watch(&watch_root, RecursiveMode::NonRecursive)
            .map_err(|_| unavailable())?;
        let directory = Self {
            _watcher: watcher,
            configured,
            identity,
            queue,
        };
        directory.check_identity()?;
        Ok(directory)
    }

    fn check_identity(&self) -> io::Result<()> {
        if identity(&self.configured).is_ok_and(|current| current == self.identity) {
            Ok(())
        } else {
            Err(unavailable())
        }
    }

    fn poll(&self) -> io::Result<Option<FileChange>> {
        self.check_identity()?;
        self.queue.poll()
    }
}

fn identity(path: &Path) -> io::Result<Handle> {
    validate(path)?;
    Handle::from_path(path)
}

fn validate(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(denied());
    }
    // Windows verbatim paths do not report parent components, so scan the raw string too.
    if path
        .as_os_str()
        .as_encoded_bytes()
        .split(|byte| matches!(byte, b'\\' | b'/'))
        .any(|element| element == b"..")
    {
        return Err(denied());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;

        if !matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err(denied());
        }
    }
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) => {
                current.push(component);
                continue;
            }
            Component::RootDir => {}
            Component::Normal(_) =>
            {
                #[cfg(windows)]
                if component.as_os_str().as_encoded_bytes().contains(&b':') {
                    return Err(denied());
                }
            }
            _ => return Err(denied()),
        }
        current.push(component);
        let meta = fs::symlink_metadata(&current)?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(denied());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE_POINT: u32 = 0x400;
            if meta.file_attributes() & REPARSE_POINT != 0 {
                return Err(denied());
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Signals {
    rescan: AtomicBool,
    failed: AtomicBool,
}

struct Queue {
    signals: Arc<Signals>,
    receiver: Receiver<FileChange>,
}

struct Publisher {
    signals: Arc<Signals>,
    sender: SyncSender<FileChange>,
}

impl Queue {
    fn channel() -> (Publisher, Self) {
        let (sender, receiver) = mpsc::sync_channel(EVENT_LIMIT);
        let signals = Arc::new(Signals::default());
        (
            Publisher {
                signals: Arc::clone(&signals),
                sender,
            },
            Self { signals, receiver },
        )
    }

    fn poll(&self) -> io::Result<Option<FileChange>> {
        if self.signals.failed.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        if self.signals.rescan.swap(false, Ordering::AcqRel) {
            for _ in 0..EVENT_LIMIT {
                match self.receiver.try_recv() {
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Err(unavailable()),
                }
            }
            if self.signals.failed.load(Ordering::Acquire) {
                return Err(unavailable());
            }
            return Ok(Some(change("rescan", "")));
        }
        let event = match self.receiver.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => return Err(unavailable()),
        };
        if self.signals.failed.load(Ordering::Acquire) {
            Err(unavailable())
        } else {
            Ok(event)
        }
    }
}

impl Publisher {
    fn event(&self, root: &Path, event: notify::Result<Event>) {
        if self.signals.failed.load(Ordering::Acquire) {
            return;
        }
        let Ok(event) = event else {
            self.signals.failed.store(true, Ordering::Release);
            return;
        };
        if matches!(
            event.kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
        ) && event.paths.iter().take(2).any(|path| path == root)
        {
            self.signals.failed.store(true, Ordering::Release);
            return;
        }
        if event.need_rescan() {
            self.rescan();
            return;
        }
        let kind = match event.kind {
            EventKind::Access(_) => return,
            EventKind::Create(_) => "create",
            EventKind::Remove(_) => "remove",
            EventKind::Modify(ModifyKind::Name(_)) | EventKind::Any | EventKind::Other => {
                self.rescan();
                return;
            }
            EventKind::Modify(_) => "modify",
        };
        let [path] = event.paths.as_slice() else {
            self.rescan();
            return;
        };
        let Ok(child) = path.strip_prefix(root) else {
            self.rescan();
            return;
        };
        let mut components = child.components();
        let Some(Component::Normal(name)) = components.next() else {
            self.rescan();
            return;
        };
        if components.next().is_some() {
            return;
        }
        let Some(name) = (name.len() <= 255).then(|| name.to_str()).flatten() else {
            self.rescan();
            return;
        };
        if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
            self.rescan();
            return;
        }
        if let Err(TrySendError::Full(_)) = self.sender.try_send(change(kind, name)) {
            self.rescan();
        }
    }

    fn rescan(&self) {
        self.signals.rescan.store(true, Ordering::Release);
    }
}

fn change(kind: &str, name: &str) -> FileChange {
    FileChange {
        kind: kind.into(),
        name: name.into(),
    }
}

fn denied() -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        "directory watch denied by policy",
    )
}

fn unavailable() -> io::Error {
    io::Error::other("directory watch unavailable")
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::time::{Duration, Instant};

    use notify::event::{CreateKind, Flag, RemoveKind, RenameMode};

    use super::*;

    fn open(pool: &mut Pool, root: &Path) -> io::Result<WatchId> {
        pool.open_with("source_2", |key| {
            assert_eq!(key, "PREBIND_SERVICES_WATCH_SOURCE_2");
            Some(root.into())
        })
    }

    fn await_change(pool: &mut Pool, id: WatchId, kind: &str, name: &str) -> io::Result<()> {
        let expected = change(kind, name);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if pool.poll(id)?.as_ref() == Some(&expected) {
                return Ok(());
            }
            assert!(Instant::now() < deadline, "missing {expected:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn real_watch_reports_child_changes_and_closes_on_replaced_root() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?.join("watch");
        fs::create_dir(&root)?;
        fs::create_dir(root.join("nested"))?;
        fs::write(root.join("existing"), b"initial")?;
        let mut pool = Pool::default();
        let id = open(&mut pool, &root)?;
        assert_ne!(id.session, 0);
        assert!(pool.poll(id)?.is_none());

        fs::write(root.join("created"), b"one")?;
        await_change(&mut pool, id, "create", "created")?;
        OpenOptions::new()
            .append(true)
            .open(root.join("existing"))?
            .write_all(b"two")?;
        await_change(&mut pool, id, "modify", "existing")?;
        fs::remove_file(root.join("created"))?;
        await_change(&mut pool, id, "remove", "created")?;

        fs::write(root.join("nested/private"), b"nested")?;
        let deadline = Instant::now() + Duration::from_millis(150);
        while Instant::now() < deadline {
            if let Some(event) = pool.poll(id)? {
                assert_ne!(event.name, "private");
                assert!(!event.name.contains(['/', '\\']));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::rename(&root, root.with_file_name("moved"))?;
        fs::create_dir(&root)?;
        assert_eq!(
            pool.poll(id).unwrap_err().to_string(),
            "directory watch unavailable"
        );
        assert_eq!(
            pool.poll(id).unwrap_err().to_string(),
            "unknown directory watch"
        );
        Ok(())
    }

    #[test]
    fn denies_unconfigured_aliases_bad_paths_stale_and_foreign_ids_and_caps_watches(
    ) -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().canonicalize()?;
        let mut pool = Pool::default();
        for alias in [
            "",
            "UPPER",
            "7begins",
            "a-b",
            "é",
            "a/b",
            "a\\b",
            "a=b",
            &"a".repeat(33),
        ] {
            assert_eq!(
                pool.open_with(alias, |_| panic!("invalid alias reached policy lookup"))
                    .unwrap_err()
                    .kind(),
                ErrorKind::PermissionDenied
            );
        }
        assert_eq!(
            pool.open_with("absent", |_| None).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            open(&mut pool, Path::new("relative")).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        // Windows verbatim paths normalize `..` away during `join`, so build the
        // probe as a raw string to keep a literal parent element on every platform.
        let mut probe = root.as_os_str().to_os_string();
        probe.push(format!("{}..", std::path::MAIN_SEPARATOR));
        assert!(validate(Path::new(&probe)).is_err());
        fs::write(root.join("file"), b"not a directory")?;
        assert_eq!(
            open(&mut pool, &root.join("file")).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        #[cfg(unix)]
        {
            let actual = root.join("actual");
            fs::create_dir_all(actual.join("child"))?;
            let alias = root.join("symlink");
            std::os::unix::fs::symlink(&actual, &alias)?;
            assert_eq!(
                open(&mut pool, &alias).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
            assert_eq!(
                open(&mut pool, &alias.join("child")).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
        #[cfg(windows)]
        {
            assert!(validate(Path::new(r"\\server\share\directory")).is_err());
            assert!(validate(Path::new(r"\\?\UNC\server\share\directory")).is_err());
            assert!(validate(&root.join("stream:another")).is_err());
        }
        let ids = (0..WATCH_LIMIT)
            .map(|_| open(&mut pool, &root))
            .collect::<io::Result<Vec<_>>>()?;
        assert!(open(&mut pool, &root)
            .unwrap_err()
            .to_string()
            .contains("watch limit"));
        let live = ids[0];
        let foreign = WatchId {
            session: live.session ^ 1,
            ..live
        };
        assert_eq!(
            pool.poll(foreign).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            pool.close(foreign).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        pool.close(live)?;
        assert_eq!(
            pool.poll(live).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            pool.close(live).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        let next = open(&mut pool, &root)?;
        assert_eq!(next.session, live.session);
        assert!(next.serial > ids.last().unwrap().serial);
        Ok(())
    }

    #[test]
    fn queue_coalesces_loss_and_sanitizes_events_without_exposing_paths() -> io::Result<()> {
        let (send, recv) = Queue::channel();
        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        let created = || Event::new(EventKind::Create(CreateKind::Any));
        for _ in 0..EVENT_LIMIT {
            send.event(root, Ok(created().add_path(root.join("file"))));
        }
        assert!(!recv.signals.rescan.load(Ordering::Acquire));
        send.event(root, Ok(created().add_path(root.join("file"))));
        assert_eq!(recv.poll()?, Some(change("rescan", "")));
        assert_eq!(recv.poll()?, None);
        send.event(root, Ok(created().add_path(root.join("sub/hidden"))));
        assert_eq!(recv.poll()?, None);
        for invalid in [
            created(),
            created().add_path(root.join("a".repeat(256))),
            created().add_path(root.join("bad\nname")),
            created().add_path(root.with_file_name("outside")),
            Event::new(EventKind::Other).set_flag(Flag::Rescan),
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                .add_path(root.join("old"))
                .add_path(root.join("new")),
        ] {
            send.event(root, Ok(invalid));
            assert_eq!(recv.poll()?, Some(change("rescan", "")));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            send.event(
                root,
                Ok(created().add_path(root.join(std::ffi::OsStr::from_bytes(b"\xff")))),
            );
            assert_eq!(recv.poll()?, Some(change("rescan", "")));
        }
        send.event(root, Ok(created().add_path(root.join("safe"))));
        assert_eq!(recv.poll()?, Some(change("create", "safe")));
        send.event(
            root,
            Ok(Event::new(EventKind::Remove(RemoveKind::Folder)).add_path(root.into())),
        );
        assert_eq!(
            recv.poll().unwrap_err().to_string(),
            "directory watch unavailable"
        );

        let (send, recv) = Queue::channel();
        send.event(root, Err(notify::Error::generic("private backend details")));
        assert_eq!(
            recv.poll().unwrap_err().to_string(),
            "directory watch unavailable"
        );
        Ok(())
    }
}
