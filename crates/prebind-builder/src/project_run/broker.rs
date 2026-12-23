use std::collections::BTreeSet;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use interprocess::local_socket::{
    prelude::*, GenericNamespaced, Listener, ListenerNonblockingMode, ListenerOptions, Stream,
};
use prebind::distribution::{self, DevSession, Lock};
use toml_edit::{DocumentMut, Item};

use crate::{install, invalid};

const DEADLINE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(5);
const BINARY: u32 = 1 << 31;
const MAX_DESCRIPTOR: usize = 4096;
pub(super) const MAX_PROVIDERS: usize = 8;

#[derive(Eq, PartialEq)]
pub(super) struct Selection {
    generation: String,
    lock_pin: String,
    relative: String,
    executable: PathBuf,
    pin: String,
}

impl Selection {
    pub(super) fn resolve(
        project: &install::Project,
        lock: Option<Lock>,
        names: &[&str],
        host: &str,
    ) -> io::Result<Vec<Self>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        if !project.profile()?.aot() {
            return Err(invalid("--persist requires a Lite or Micro project"));
        }
        let lock = lock.ok_or_else(|| invalid("--persist requires an installed provider"))?;
        let raw = lock_bytes(&project.root)?;
        let current: Lock = prebind::serde_json::from_slice(&raw)?;
        current.validate(host)?;
        if lock.generation != current.generation {
            return Err(invalid(
                "installed generation changed during dev preparation",
            ));
        }
        let lock_pin = distribution::hash(&raw);
        let mut seen = BTreeSet::new();
        let selections = names
            .iter()
            .map(|&name| {
                let entry = lock
                    .index
                    .entries
                    .iter()
                    .find(|entry| {
                        entry.name == name || entry.aliases.iter().any(|alias| alias == name)
                    })
                    .ok_or_else(|| invalid("--persist provider is not installed"))?;
                if !seen.insert(&entry.name) {
                    return Err(invalid(format!(
                        "--persist selects the same canonical provider twice: {}",
                        entry.name
                    )));
                }
                if entry.bundle_sha256.is_some() {
                    return Err(invalid(format!(
                        "--persist does not support bundled providers yet: {}",
                        entry.name
                    )));
                }
                Ok(Self {
                    generation: lock.generation.clone(),
                    lock_pin: lock_pin.clone(),
                    executable: distribution::asset(&project.root, Path::new(&entry.path))?,
                    relative: entry.path.clone(),
                    pin: entry.sha256.clone(),
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        if selections.len() > 1 {
            check_sdk(project, selections.len())?;
        }
        Ok(selections)
    }

    fn verify(&self, root: &Path, lock_pin: &str) -> io::Result<()> {
        if lock_pin != self.lock_pin
            || distribution::asset(root, Path::new(&self.relative))? != self.executable
            || prebind::digest(&self.executable)? != self.pin
        {
            return Err(invalid(
                "installed generation or provider changed during dev build",
            ));
        }
        Ok(())
    }
}

fn check_sdk(project: &install::Project, count: usize) -> io::Result<()> {
    let mut deps = project.dev_metadata()["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| {
            package["manifest_path"].as_str().is_some_and(|path| {
                Path::new(path)
                    .canonicalize()
                    .is_ok_and(|path| path == project.manifest)
            })
        })
        .flat_map(|package| package["dependencies"].as_array().into_iter().flatten())
        .filter(|dep| dep["name"] == "prebind-lite" && dep["kind"].is_null());
    let path = deps
        .next()
        .and_then(|dep| dep["path"].as_str())
        .map(Path::new)
        .filter(|path| path.is_absolute() && deps.next().is_none())
        .ok_or_else(|| {
            invalid("multiple --persist selections require an identifiable local Prebind Lite SDK")
        })?;
    let manifest = path.join("Cargo.toml");
    let bytes =
        crate::cache::read_bounded(&manifest, prebind_codegen::MAX_INPUT).map_err(|error| {
            invalid(format!(
                "could not read the local Prebind Lite SDK manifest: {error}"
            ))
        })?;
    let doc = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.parse::<DocumentMut>().ok())
        .ok_or_else(|| invalid("invalid local Prebind Lite SDK manifest"))?;
    let package = doc.get("package").and_then(Item::as_table_like);
    if package.and_then(|p| p.get("name")).and_then(Item::as_str) != Some("prebind-lite") {
        return Err(invalid("expected a local Prebind Lite SDK manifest"));
    }
    let limit = package
        .and_then(|p| p.get("metadata"))
        .and_then(|metadata| metadata.get("prebind"))
        .and_then(|table| table.get("dev-lease-limit"))
        .and_then(Item::as_integer)
        .and_then(|limit| usize::try_from(limit).ok());
    if limit.is_none_or(|limit| limit < count) {
        return Err(invalid(format!(
            "the local Prebind Lite SDK must advertise dev-lease-limit of at least {count}; update the SDK or select fewer --persist providers"
        )));
    }
    Ok(())
}

fn lock_bytes(root: &Path) -> io::Result<Vec<u8>> {
    distribution::read_asset(root, Path::new("prebind.lock"), distribution::MAX_LOCK)
}

#[derive(Default)]
pub(super) struct Broker {
    active: Vec<Active>,
    idle: Vec<(Selection, DevSession)>,
}

struct Active {
    selection: Selection,
    stop: Arc<AtomicBool>,
    session: Arc<Mutex<DevSession>>,
    worker: JoinHandle<()>,
}

impl Active {
    fn healthy(&self) -> bool {
        self.session
            .lock()
            .is_ok_and(|mut session| session.healthy())
    }
}

impl Broker {
    pub(super) fn revoke(&mut self) {
        for active in &self.active {
            active.stop.store(true, Ordering::Release);
        }
        for active in self.active.drain(..) {
            if active.worker.join().is_ok() {
                if let Some(session) =
                    Arc::into_inner(active.session).and_then(|lock| lock.into_inner().ok())
                {
                    self.idle.push((active.selection, session));
                }
            }
        }
    }

    pub(super) fn launch(
        &mut self,
        root: &Path,
        selections: Vec<Selection>,
        command: &mut Command,
        previous: &mut Option<Child>,
    ) -> io::Result<Child> {
        let lock_pin = distribution::hash(&lock_bytes(root)?);
        for selection in &selections {
            selection.verify(root, &lock_pin)?;
        }
        let mut descriptor = String::new();
        let mut prepared = Vec::with_capacity(selections.len());
        for selection in selections {
            let (endpoint, record) = Endpoint::new(&selection)?;
            if record.len() > MAX_DESCRIPTOR - descriptor.len() {
                return Err(invalid("dev lease descriptors exceed size limit"));
            }
            descriptor.push_str(&record);
            let healthy = self
                .active
                .iter()
                .any(|active| active.selection == selection && active.healthy())
                || self
                    .idle
                    .iter_mut()
                    .any(|(previous, session)| previous == &selection && session.healthy());
            let replacement = (!healthy)
                .then(|| DevSession::spawn(&selection.executable, &selection.pin))
                .transpose()?;
            prepared.push((selection, endpoint, replacement));
        }
        super::stop(previous);
        self.revoke();
        let mut idle = std::mem::take(&mut self.idle);
        let prepared = prepared
            .into_iter()
            .map(|(selection, endpoint, replacement)| {
                let session = if let Some(session) = replacement {
                    session
                } else if let Some(index) =
                    idle.iter().position(|(previous, _)| previous == &selection)
                {
                    idle.swap_remove(index).1
                } else {
                    return Err(invalid("persistent provider was lost during dev handoff"));
                };
                Ok((selection, endpoint, session))
            })
            .collect::<io::Result<Vec<_>>>()?;
        drop(idle);
        let mut child = command.stdin(Stdio::piped()).spawn()?;
        let result = (|| {
            for (selection, endpoint, session) in prepared {
                self.active
                    .push(endpoint.start(child.id(), selection, session)?);
            }
            child
                .stdin
                .take()
                .expect("piped child stdin")
                .write_all(descriptor.as_bytes())
        })();
        if let Err(error) = result {
            super::stop(&mut Some(child));
            self.revoke();
            self.idle.clear();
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
    fn new(selection: &Selection) -> io::Result<(Self, String)> {
        let name = format!("prebind-dev-{}", nonce()?);
        let token = nonce()?;
        let descriptor = format!(
            "prebind-dev-v1\n{name}\n{token}\n{}\n{}\n{}\n",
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
        Ok((Self { listener, token }, descriptor))
    }

    fn start(self, pid: u32, selection: Selection, session: DevSession) -> io::Result<Active> {
        let Self { listener, token } = self;
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let session = Arc::new(Mutex::new(session));
        let comm = session.clone();
        let worker = thread::Builder::new()
            .name("prebind-dev-broker".into())
            .spawn(move || {
                while !cancelled.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok(mut stream) => {
                            if stream.peer_creds().ok().and_then(|creds| creds.pid())
                                == Some(pid as _)
                                && !cancelled.load(Ordering::Acquire)
                            {
                                let _ = serve(&mut stream, &token, &comm, &cancelled);
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(POLL),
                        Err(error) if error.kind() == ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Active {
            selection,
            stop,
            session,
            worker,
        })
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
    if body.is_empty() || body.len() > prebind::MAX_FRAME - 4 {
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
    session: &Mutex<DevSession>,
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
    let hello = {
        let mut session = session.lock().map_err(|_| ErrorKind::BrokenPipe)?;
        if !session.healthy() {
            return Err(ErrorKind::BrokenPipe.into());
        }
        session.hello().to_vec()
    };
    send(stream, &hello, false, stop)?;
    loop {
        let mut prefix = [0; 4];
        let mut deadline = None;
        read_exact(stream, &mut prefix, stop, &mut deadline)?;
        let tag = u32::from_le_bytes(prefix);
        let size = (tag & !BINARY) as usize;
        if tag & BINARY == 0 || !(5..=prebind::MAX_FRAME - 4).contains(&size) {
            return Err(invalid("invalid dev broker typed frame"));
        }
        let mut body = vec![0; size];
        read_exact(stream, &mut body, stop, &mut deadline)?;
        if body[0] > 1 {
            return Err(invalid("invalid dev broker request tag"));
        }
        let reply = {
            let mut session = session.lock().map_err(|_| ErrorKind::BrokenPipe)?;
            cancelled(stop, None)?;
            session.exchange(body)?
        };
        send(stream, &reply, true, stop)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn multi_lease_requires_support_in_a_detected_path_sdk() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let manifest = root.join("Cargo.toml");
        fs::write(&manifest, "")?;
        let sdk = root.join("prebind-lite");
        fs::create_dir(&sdk)?;
        let sdk_manifest = sdk.join("Cargo.toml");
        let mut project = install::Project::open(&manifest)?;
        let metadata = |dependencies| {
            Arc::new(prebind::json!({
                "packages": [{"manifest_path": manifest, "dependencies": dependencies}]
            }))
        };
        project.set_dev_metadata(metadata(prebind::json!([])));
        assert!(check_sdk(&project, 2).is_err());
        project.set_dev_metadata(metadata(prebind::json!([{"name": "prebind-lite"}])));
        assert!(check_sdk(&project, 2).is_err());
        project.set_dev_metadata(metadata(
            prebind::json!([{"name": "prebind-lite", "path": sdk}]),
        ));
        assert!(check_sdk(&project, 2).is_err());
        let base = "[package]\nname = 'prebind-lite'\n";
        for suffix in [
            "",
            "\n[package.metadata.prebind]\ndev-lease-limit = 1\n",
            "\n[package.metadata.prebind]\ndev-lease-limit = '8'\n",
        ] {
            fs::write(&sdk_manifest, format!("{base}{suffix}"))?;
            assert!(check_sdk(&project, 2)
                .unwrap_err()
                .to_string()
                .contains("dev-lease-limit of at least 2"));
        }
        fs::write(
            sdk_manifest,
            format!("{base}\n[package.metadata.prebind]\ndev-lease-limit = 8\n"),
        )?;
        check_sdk(&project, 2)?;
        check_sdk(&project, 8)?;
        assert!(check_sdk(&project, 9).is_err());
        Ok(())
    }
}
