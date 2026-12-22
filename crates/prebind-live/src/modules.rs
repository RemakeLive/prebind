//! Reload independent pinned modules without replacing application-owned resources.

use std::collections::{btree_map::Entry, BTreeMap};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::{channel::mpsc, Stream};
use prebind::Result;

use crate::{LiveHost, ProviderObservation, Snapshot};

pub const MAX_MODULES: usize = 32;
const MAX_SUBSCRIBERS: usize = 32;
const MAX_BACKLOG: usize = 128;

/// Identifies one module activation, including replacements of the same artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub instance: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Command,
    Reload,
    Recover,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub name: String,
    pub session: Session,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    Started {
        version: u32,
    },
    CommandConfirmed,
    Replaced {
        version: u32,
        recovered: bool,
    },
    Failed {
        operation: Operation,
        kind: ErrorKind,
        message: String,
    },
}

/// Own independent `LiveHost`s, retaining `R` until this manager is dropped.
pub struct Modules<R> {
    slots: BTreeMap<String, Slot>,
    resources: R,
    subscribers: Vec<Sender>,
}

struct Slot {
    host: LiveHost,
    instance: u64,
}

impl Slot {
    fn session(&self) -> Session {
        Session {
            instance: self.instance,
            generation: self.host.generation(),
        }
    }
}

impl<R> Modules<R> {
    pub fn new(resources: R) -> Self {
        Self {
            slots: BTreeMap::new(),
            resources,
            subscribers: Vec::new(),
        }
    }

    pub fn resources(&self) -> &R {
        &self.resources
    }

    pub fn resources_mut(&mut self) -> &mut R {
        &mut self.resources
    }

    /// Start one explicitly pinned module without replacing any existing entry.
    pub fn start(&mut self, name: &str, path: &Path, pin: &str, timeout: Duration) -> Result<()> {
        check_name(name)?;
        if self.slots.len() >= MAX_MODULES {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "module limit reached",
            ));
        }
        let Entry::Vacant(entry) = self.slots.entry(name.into()) else {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "module already active",
            ));
        };
        let host = LiveHost::start(path, pin, timeout)?;
        let kind = EventKind::Started {
            version: host.confirmed().version,
        };
        let slot = entry.insert(Slot {
            host,
            instance: RandomState::new().hash_one((std::process::id(), name)),
        });
        let session = slot.session();
        self.publish(Event {
            name: name.into(),
            session,
            kind,
        });
        Ok(())
    }

    pub fn session(&self, name: &str) -> Result<Session> {
        Ok(self.slots.get(name).ok_or_else(unknown)?.session())
    }

    pub fn generation(&self, name: &str) -> Result<u64> {
        Ok(self.session(name)?.generation)
    }

    pub fn snapshot(&self, name: &str) -> Result<&Snapshot> {
        Ok(self.slots.get(name).ok_or_else(unknown)?.host.confirmed())
    }

    pub fn view(&mut self, name: &str) -> Result<String> {
        self.slots.get_mut(name).ok_or_else(unknown)?.host.view()
    }

    pub fn observe(&mut self, name: &str) -> Result<()> {
        self.slots.get_mut(name).ok_or_else(unknown)?.host.observe();
        Ok(())
    }

    pub fn observation(&mut self, name: &str) -> Result<ProviderObservation> {
        Ok(self
            .slots
            .get_mut(name)
            .ok_or_else(unknown)?
            .host
            .observation())
    }

    pub fn command(&mut self, name: &str, command: String) -> Result<()> {
        self.apply(name, Operation::Command, |host| host.command(command))
    }

    pub fn reload(&mut self, name: &str, path: &Path, pin: &str) -> Result<()> {
        self.apply(name, Operation::Reload, |host| host.reload(path, pin))
    }

    pub fn recover(&mut self, name: &str) -> Result<()> {
        self.apply(name, Operation::Recover, LiveHost::recover)
    }

    fn apply(
        &mut self,
        name: &str,
        operation: Operation,
        action: impl FnOnce(&mut LiveHost) -> Result<()>,
    ) -> Result<()> {
        let slot = self.slots.get_mut(name).ok_or_else(unknown)?;
        let result = action(&mut slot.host);
        let session = slot.session();
        let kind = match (&result, operation) {
            (Err(err), _) => {
                let mut message = err.to_string();
                message.truncate(message.floor_char_boundary(4096));
                EventKind::Failed {
                    operation,
                    kind: err.kind(),
                    message,
                }
            }
            (Ok(()), Operation::Command) => EventKind::CommandConfirmed,
            (Ok(()), _) => EventKind::Replaced {
                version: slot.host.confirmed().version,
                recovered: operation == Operation::Recover,
            },
        };
        self.publish(Event {
            name: name.into(),
            session,
            kind,
        });
        result
    }

    /// Listen across replacements. Overflow terminates only that subscription.
    pub fn subscribe(&mut self, backlog: usize) -> Result<Subscription> {
        if !(1..=MAX_BACKLOG).contains(&backlog) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "module event backlog must be 1–128",
            ));
        }
        self.subscribers.retain(|entry| !entry.queue.is_closed());
        if self.subscribers.len() == MAX_SUBSCRIBERS {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "module subscriber limit reached",
            ));
        }
        let (queue, receiver) = mpsc::channel(backlog - 1);
        let overflow = Arc::new(AtomicBool::new(false));
        self.subscribers.push(Sender {
            queue,
            overflow: overflow.clone(),
        });
        Ok(Subscription { receiver, overflow })
    }

    fn publish(&mut self, event: Event) {
        self.subscribers
            .retain_mut(|entry| match entry.queue.try_send(event.clone()) {
                Ok(()) => true,
                Err(err) => {
                    entry.overflow.store(err.is_full(), Ordering::Release);
                    false
                }
            });
    }
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name.bytes().enumerate().all(|(i, byte)| {
            byte.is_ascii_lowercase()
                || byte == b'_'
                || (i > 0 && (byte == b'-' || byte.is_ascii_digit()))
        })
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid module name",
        ));
    }
    Ok(())
}

fn unknown() -> io::Error {
    io::Error::new(ErrorKind::NotFound, "unknown module")
}

struct Sender {
    queue: mpsc::Sender<Event>,
    overflow: Arc<AtomicBool>,
}

pub struct Subscription {
    receiver: mpsc::Receiver<Event>,
    overflow: Arc<AtomicBool>,
}

impl Stream for Subscription {
    type Item = Result<Event>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match Pin::new(&mut this.receiver).poll_next(cx) {
            Poll::Ready(Some(event)) => Poll::Ready(Some(Ok(event))),
            Poll::Ready(None) if this.overflow.swap(false, Ordering::AcqRel) => {
                Poll::Ready(Some(Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "module event backlog overflowed",
                ))))
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}
