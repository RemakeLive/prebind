use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use prebind::serde::de::IgnoredAny;
use prebind::{serde_json, Bytes, Contract, LinkType, Result, Runtime, RuntimeSnapshot};

/// Snapshot payloads and views must be strictly smaller than this size.
pub const MAX_STATE: usize = 256 * 1024;
const MAX_COMMAND: usize = 4096;

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub version: u32,
    pub data: Bytes,
}

#[prebind::library(name = "live", version = 1)]
pub trait Live {
    fn restore(&mut self, snapshot: Snapshot) -> Result<()>;
    fn snapshot(&mut self) -> Result<Snapshot>;
    fn command(&mut self, name: String) -> Result<()>;
    fn view(&mut self) -> Result<String>;
}

/// A cloneable state DTO with an independent snapshot schema version.
pub trait State: LinkType + Clone {
    const VERSION: u32;
}

/// A checked command handler. Use `#[hot]` to generate an adapter.
pub struct Hot<S>(fn(&mut S, String) -> Result<()>);

impl<S> Hot<S> {
    pub const fn new(handler: fn(&mut S, String) -> Result<()>) -> Self {
        Self(handler)
    }
}

/// A checked render handler. Use `#[view]` to generate an adapter.
pub struct View<S>(fn(&S) -> Result<String>);

impl<S> View<S> {
    pub const fn new(handler: fn(&S) -> Result<String>) -> Self {
        Self(handler)
    }
}

/// A stateful provider with transactional state updates. `Clone` must make
/// independent state and handlers must not mutate external or shared state.
pub struct Module<S> {
    state: S,
    command: Hot<S>,
    view: View<S>,
    migrate: Option<fn(Snapshot) -> Result<S>>,
}

impl<S: State> Module<S> {
    pub fn new(state: S, command: Hot<S>, view: View<S>) -> Result<Self> {
        let module = Self {
            state,
            command,
            view,
            migrate: None,
        };
        module.check_candidate(&module.state)?;
        Ok(module)
    }

    pub fn with_migration(mut self, migrate: fn(Snapshot) -> Result<S>) -> Self {
        self.migrate = Some(migrate);
        self
    }

    fn check_candidate(&self, candidate: &S) -> Result<()> {
        encode_snapshot(candidate)?;
        checked_view((self.view.0)(candidate)?)?;
        Ok(())
    }
}

impl<S: State> Live for Module<S> {
    fn restore(&mut self, snapshot: Snapshot) -> Result<()> {
        validate_snapshot(&snapshot)?;
        let candidate = match snapshot.version.cmp(&S::VERSION) {
            std::cmp::Ordering::Equal => serde_json::from_slice(&snapshot.data)?,
            std::cmp::Ordering::Less => self
                .migrate
                .ok_or_else(|| invalid("no migration for earlier state"))?(
                snapshot
            )?,
            std::cmp::Ordering::Greater => return Err(invalid("state downgrade is not supported")),
        };
        self.check_candidate(&candidate)?;
        self.state = candidate;
        Ok(())
    }

    fn snapshot(&mut self) -> Result<Snapshot> {
        encode_snapshot(&self.state)
    }

    fn command(&mut self, name: String) -> Result<()> {
        check_command(&name)?;
        let mut candidate = self.state.clone();
        (self.command.0)(&mut candidate, name)?;
        self.check_candidate(&candidate)?;
        self.state = candidate;
        Ok(())
    }

    fn view(&mut self) -> Result<String> {
        checked_view((self.view.0)(&self.state)?)
    }
}

struct StateBuffer(Vec<u8>);

impl Write for StateBuffer {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        if bytes.len() >= MAX_STATE - self.0.len() {
            return Err(invalid("snapshot size limit exceeded"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

fn encode_snapshot<S: State>(state: &S) -> Result<Snapshot> {
    if S::VERSION == 0 || !state.valid_wire_value() {
        return Err(invalid("invalid version or snapshot value"));
    }
    let mut buffer = StateBuffer(Vec::new());
    serde_json::to_writer(&mut buffer, state)?;
    Ok(Snapshot {
        version: S::VERSION,
        data: Bytes(buffer.0),
    })
}

fn validate_snapshot(snapshot: &Snapshot) -> Result<()> {
    if snapshot.version == 0 || snapshot.data.len() >= MAX_STATE {
        return Err(invalid("invalid snapshot version or size"));
    }
    serde_json::from_slice::<IgnoredAny>(&snapshot.data)?;
    Ok(())
}

fn checked_view(view: String) -> Result<String> {
    if view.len() >= MAX_STATE {
        return Err(invalid("view size limit exceeded"));
    }
    Ok(view)
}

fn check_command(command: &str) -> Result<()> {
    if command.is_empty() || command.len() > MAX_COMMAND {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "command must be 1–4096 bytes",
        ));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

#[derive(Clone)]
struct Artifact {
    path: PathBuf,
    pin: String,
}

impl Artifact {
    fn new(path: &Path, pin: &str) -> Result<Self> {
        Ok(Self {
            path: path.canonicalize()?,
            pin: pin.into(),
        })
    }

    fn open(&self, timeout: Duration) -> Result<LiveClient> {
        LiveClient::resolve(Runtime::spawn(&self.path, &self.pin, timeout)?)
    }
}

/// Own the active pinned provider, a confirmed snapshot, and its recovery pin.
pub struct LiveHost {
    active: Option<LiveClient>,
    artifact: Artifact,
    confirmed: Snapshot,
    timeout: Duration,
    generation: u64,
    observed: bool,
}

/// Inspection of the current provider without dispatching a command or exposing state.
pub struct ProviderObservation {
    pub contract: Contract,
    pub pid: Option<u32>,
    pub metrics: Option<RuntimeSnapshot>,
}

impl LiveHost {
    pub fn start(path: &Path, pin: &str, timeout: Duration) -> Result<Self> {
        let artifact = Artifact::new(path, pin)?;
        let mut active = artifact.open(timeout)?;
        checked_view(active.view()?)?;
        let confirmed = active.snapshot()?;
        validate_snapshot(&confirmed)?;
        Ok(Self {
            active: Some(active),
            artifact,
            confirmed,
            timeout,
            generation: 1,
            observed: false,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn confirmed(&self) -> &Snapshot {
        &self.confirmed
    }

    pub fn observe(&mut self) {
        self.observed = true;
        if let Some(active) = &mut self.active {
            active.runtime_mut().observe();
        }
    }

    pub fn observation(&mut self) -> ProviderObservation {
        if let Some(active) = &mut self.active {
            let runtime = active.runtime_mut();
            ProviderObservation {
                contract: runtime.contract().clone(),
                pid: runtime.provider_pid(),
                metrics: runtime.metrics(),
            }
        } else {
            ProviderObservation {
                contract: LiveClient::contract(),
                pid: None,
                metrics: None,
            }
        }
    }

    /// Record new state only once the provider has confirmed a valid snapshot.
    /// A command whose snapshot cannot be confirmed requires recovery.
    pub fn command(&mut self, name: String) -> Result<()> {
        check_command(&name)?;
        let active = self.active.as_mut().ok_or(ErrorKind::BrokenPipe)?;
        active.command(name)?;
        let result = active.snapshot().and_then(|snapshot| {
            validate_snapshot(&snapshot)?;
            if snapshot.version != self.confirmed.version {
                return Err(invalid("active provider changed its state version"));
            }
            Ok(snapshot)
        });
        match result {
            Ok(snapshot) => {
                self.confirmed = snapshot;
                Ok(())
            }
            Err(error) => {
                self.active = None;
                Err(error)
            }
        }
    }

    pub fn view(&mut self) -> Result<String> {
        checked_view(self.active.as_mut().ok_or(ErrorKind::BrokenPipe)?.view()?)
    }

    /// Replace only after the candidate accepts state and returns a valid view and snapshot.
    pub fn reload(&mut self, path: &Path, pin: &str) -> Result<()> {
        self.replace(Artifact::new(path, pin)?, false)
    }

    /// Relaunch the last confirmed artifact and restore its last confirmed state.
    pub fn recover(&mut self) -> Result<()> {
        self.replace(self.artifact.clone(), true)
    }

    fn replace(&mut self, artifact: Artifact, recovering: bool) -> Result<()> {
        let generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("generation exhausted"))?;
        let mut candidate = artifact.open(self.timeout)?;
        if self.observed {
            candidate.runtime_mut().observe();
        }
        let initial = candidate.snapshot()?;
        validate_snapshot(&initial)?;
        if initial.version < self.confirmed.version
            || (recovering && initial.version != self.confirmed.version)
        {
            return Err(invalid(
                "candidate state version cannot restore the confirmed version",
            ));
        }
        candidate.restore(self.confirmed.clone())?;
        checked_view(candidate.view()?)?;
        let confirmed = candidate.snapshot()?;
        validate_snapshot(&confirmed)?;
        if confirmed.version != initial.version {
            return Err(invalid("candidate version changed after restore"));
        }
        self.active = Some(candidate);
        self.artifact = artifact;
        self.confirmed = confirmed;
        self.generation = generation;
        Ok(())
    }
}
