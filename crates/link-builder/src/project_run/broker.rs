use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use interprocess::local_socket::{
    prelude::*, GenericNamespaced, Listener, ListenerNonblockingMode, ListenerOptions, Stream,
};
use link::distribution::{self, DevSession, Lock};

use crate::{install, invalid};

const DEADLINE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(5);
const BINARY: u32 = 1 << 31;

#[derive(Eq, PartialEq)]
pub(super) struct Selection {
    generation: String,
    lock_pin: String,
    relative: String,
    executable: PathBuf,
    pin: String,
}

impl Selection {
    pub(super) fn new(
        project: &install::Project,
        lock: Option<Lock>,
        name: &str,
        host: &str,
    ) -> io::Result<Self> {
        if !project.profile()?.aot() {
            return Err(invalid("--persist requires a Lite or Micro project"));
        }
        let lock = lock.ok_or_else(|| invalid("--persist requires an installed provider"))?;
        let entry = lock
            .index
            .entries
            .into_iter()
            .find(|entry| entry.name == name || entry.aliases.iter().any(|alias| alias == name))
            .ok_or_else(|| invalid("--persist provider is not installed"))?;
        let raw = lock_bytes(&project.root)?;
        let current: Lock = link::serde_json::from_slice(&raw)?;
        current.validate(host)?;
        if lock.generation != current.generation {
            return Err(invalid(
                "installed generation changed during dev preparation",
            ));
        }
        Ok(Self {
            generation: lock.generation,
            lock_pin: distribution::hash(&raw),
            executable: distribution::asset(&project.root, Path::new(&entry.path))?,
            relative: entry.path,
            pin: entry.sha256,
        })
    }

    fn verify(&self, root: &Path) -> io::Result<()> {
        if distribution::hash(&lock_bytes(root)?) != self.lock_pin
            || distribution::asset(root, Path::new(&self.relative))? != self.executable
            || link::digest(&self.executable)? != self.pin
        {
            return Err(invalid(
                "installed generation or provider changed during dev build",
            ));
        }
        Ok(())
    }
}

fn lock_bytes(root: &Path) -> io::Result<Vec<u8>> {
    distribution::read_asset(root, Path::new("link.lock"), distribution::MAX_LOCK)
}

#[derive(Default)]
pub(super) struct Broker {
    active: Option<Active>,
    idle: Option<(Selection, DevSession)>,
}

struct Active {
    selection: Selection,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<DevSession>,
}

impl Broker {
    pub(super) fn revoke(&mut self) {
        if let Some(active) = self.active.take() {
            active.stop.store(true, Ordering::Release);
            self.idle = active
                .worker
                .join()
                .ok()
                .map(|session| (active.selection, session));
        }
    }

    pub(super) fn launch(
        &mut self,
        root: &Path,
        selection: Selection,
        command: &mut Command,
        previous: &mut Option<Child>,
    ) -> io::Result<Child> {
        selection.verify(root)?;
        let endpoint = Endpoint::new(&selection)?;
        let same = self
            .active
            .as_ref()
            .is_some_and(|active| active.selection == selection)
            || self
                .idle
                .as_ref()
                .is_some_and(|(previous, _)| previous == &selection);
        let replacement = (!same)
            .then(|| DevSession::spawn(&selection.executable, &selection.pin))
            .transpose()?;
        super::stop(previous);
        self.revoke();
        let idle = self
            .idle
            .take()
            .and_then(|(_, mut session)| session.healthy().then_some(session));
        let session = match replacement.or(idle) {
            Some(session) => session,
            None => DevSession::spawn(&selection.executable, &selection.pin)?,
        };
        let mut child = command.stdin(Stdio::piped()).spawn()?;
        let result =
            endpoint
                .start(child.id(), selection, session)
                .and_then(|(active, descriptor)| {
                    self.active = Some(active);
                    child
                        .stdin
                        .take()
                        .expect("piped child stdin")
                        .write_all(descriptor.as_bytes())
                });
        if let Err(error) = result {
            super::stop(&mut Some(child));
            self.revoke();
            return Err(error);
        }
        Ok(child)
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.revoke();
    }
}

struct Endpoint {
    listener: Listener,
    token: String,
    descriptor: String,
}

fn nonce() -> io::Result<String> {
    use std::fmt::Write as _;
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| io::Error::other("could not create dev lease"))?;
    let mut hex = String::with_capacity(64);
    for byte in random {
        write!(&mut hex, "{byte:02x}").expect("write to String");
    }
    Ok(hex)
}

impl Endpoint {
    fn new(selection: &Selection) -> io::Result<Self> {
        let name = format!("link-dev-{}", nonce()?);
        let token = nonce()?;
        let descriptor = format!(
            "link-dev-v1\n{name}\n{token}\n{}\n{}\n{}\n",
            selection.relative, selection.pin, selection.lock_pin
        );
        if descriptor.len() > 1024 || selection.relative.contains(['\r', '\n']) {
            return Err(invalid("invalid dev lease descriptor"));
        }
        let listener = ListenerOptions::new()
            .name(name.to_ns_name::<GenericNamespaced>()?)
            .nonblocking(ListenerNonblockingMode::Both)
            .create_sync()
            .map_err(|error| {
                io::Error::new(error.kind(), "could not create private dev endpoint")
            })?;
        Ok(Self {
            listener,
            token,
            descriptor,
        })
    }

    fn start(
        self,
        pid: u32,
        selection: Selection,
        mut session: DevSession,
    ) -> io::Result<(Active, String)> {
        let Self {
            listener,
            token,
            descriptor,
        } = self;
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let worker = thread::Builder::new()
            .name("link-dev-broker".into())
            .spawn(move || {
                while !cancelled.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok(mut stream) => {
                            if stream.peer_creds().ok().and_then(|creds| creds.pid())
                                == Some(pid as _)
                                && !cancelled.load(Ordering::Acquire)
                            {
                                let _ = serve(&mut stream, &token, &mut session, &cancelled);
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(POLL),
                        Err(error) if error.kind() == ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                session
            })?;
        Ok((
            Active {
                selection,
                stop,
                worker,
            },
            descriptor,
        ))
    }
}

fn cancelled(stop: &AtomicBool, deadline: Option<Instant>) -> io::Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(ErrorKind::ConnectionAborted.into())
    } else if deadline.is_some_and(|end| Instant::now() >= end) {
        Err(ErrorKind::TimedOut.into())
    } else {
        Ok(())
    }
}

fn read_exact(
    stream: &mut impl Read,
    mut bytes: &mut [u8],
    stop: &AtomicBool,
    deadline: &mut Option<Instant>,
) -> io::Result<()> {
    while !bytes.is_empty() {
        cancelled(stop, *deadline)?;
        match stream.read(bytes) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                deadline.get_or_insert_with(|| Instant::now() + DEADLINE);
                bytes = &mut bytes[n..];
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(POLL),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn send(stream: &mut impl Write, body: &[u8], binary: bool, stop: &AtomicBool) -> io::Result<()> {
    if body.is_empty() || body.len() > link::MAX_FRAME - 4 {
        return Err(invalid("invalid dev broker frame length"));
    }
    let size = body.len() as u32 | if binary { BINARY } else { 0 };
    let deadline = Some(Instant::now() + DEADLINE);
    for mut bytes in [size.to_le_bytes().as_slice(), body] {
        while !bytes.is_empty() {
            cancelled(stop, deadline)?;
            match stream.write(bytes) {
                Ok(0) => thread::sleep(POLL),
                Ok(n) => bytes = &bytes[n..],
                Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn serve(
    stream: &mut Stream,
    token: &str,
    session: &mut DevSession,
    stop: &AtomicBool,
) -> io::Result<()> {
    let mut received = [0; 64];
    read_exact(
        stream,
        &mut received,
        stop,
        &mut Some(Instant::now() + DEADLINE),
    )?;
    if received
        .iter()
        .zip(token.bytes())
        .fold(0, |diff, (left, right)| diff | (*left ^ right))
        != 0
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    if !session.healthy() {
        return Err(ErrorKind::BrokenPipe.into());
    }
    send(stream, session.hello(), false, stop)?;
    loop {
        let mut prefix = [0; 4];
        let mut deadline = None;
        read_exact(stream, &mut prefix, stop, &mut deadline)?;
        let tag = u32::from_le_bytes(prefix);
        let size = (tag & !BINARY) as usize;
        if tag & BINARY == 0 || !(5..=link::MAX_FRAME - 4).contains(&size) {
            return Err(invalid("invalid dev broker typed frame"));
        }
        let mut body = vec![0; size];
        read_exact(stream, &mut body, stop, &mut deadline)?;
        if body[0] > 1 {
            return Err(invalid("invalid dev broker request tag"));
        }
        cancelled(stop, None)?;
        let reply = session.exchange(body)?;
        send(stream, &reply, true, stop)?;
    }
}
