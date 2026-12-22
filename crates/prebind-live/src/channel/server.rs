use std::collections::{BTreeMap, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind};
use std::marker::PhantomData;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use prebind::{Bytes, LinkType, Result};

use super::{
    capacity, decode, encode, invalid, schema, unpack, Channel, Frame, StreamId, MAX_POLL_MS,
    MAX_STREAMS,
};

type Job<Q, T, E, C> = dyn Fn(Q, &mut Producer<T, E, C>) -> Result<()> + Send + Sync;

/// A single application stream schema and up to eight cooperative producers.
pub struct ChannelServer<Q, T, E, C> {
    descriptor: Bytes,
    session: u64,
    generation: u64,
    active: BTreeMap<u64, Running>,
    job: Arc<Job<Q, T, E, C>>,
}

impl<Q, T, E, C> ChannelServer<Q, T, E, C>
where
    Q: LinkType + Send + 'static,
    T: LinkType + 'static,
    E: LinkType + 'static,
    C: LinkType + 'static,
{
    pub fn new(
        name: &str,
        version: u32,
        job: impl Fn(Q, &mut Producer<T, E, C>) -> Result<()> + Send + Sync + 'static,
    ) -> Result<Self> {
        Ok(Self {
            descriptor: schema::<Q, T, E, C>(name, version)?,
            session: RandomState::new()
                .hash_one((std::process::id(), std::time::SystemTime::now())),
            generation: 0,
            active: BTreeMap::new(),
            job: Arc::new(job),
        })
    }

    fn find(&self, id: &StreamId) -> Result<&Running> {
        if id.session == self.session {
            if let Some(running) = self.active.get(&id.generation) {
                if !running.mailbox.cancelled() {
                    return Ok(running);
                }
            }
        }
        Err(io::Error::new(
            ErrorKind::NotFound,
            "stale, foreign, or closed stream ID",
        ))
    }

    fn reap(&mut self) {
        for (_, running) in self.active.extract_if(.., |_, running| {
            running.mailbox.cancelled() && running.thread.is_finished()
        }) {
            running.join();
        }
    }
}

impl<Q, T, E, C> Channel for ChannelServer<Q, T, E, C>
where
    Q: LinkType + Send + 'static,
    T: LinkType + 'static,
    E: LinkType + 'static,
    C: LinkType + 'static,
{
    fn schema(&mut self) -> Result<Bytes> {
        Ok(self.descriptor.clone())
    }

    fn open(&mut self, request: Bytes, requested_capacity: u16) -> Result<StreamId> {
        let capacity = capacity(requested_capacity)?;
        let request = unpack(&self.descriptor, request)?;
        self.reap();
        if self.active.len() >= MAX_STREAMS {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "channel stream limit reached",
            ));
        }
        let generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("stream generations exhausted"))?;
        let mailbox = Arc::new(Mailbox {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            capacity,
        });
        let worker = mailbox.clone();
        let job = self.job.clone();
        let thread = thread::Builder::new()
            .name("prebind-channel".into())
            .spawn(move || {
                let completion = Completion(&worker);
                let mut producer = Producer {
                    mailbox: worker.clone(),
                    types: PhantomData,
                };
                let terminal = match job(request, &mut producer) {
                    Ok(()) => Frame::Done,
                    Err(err) => {
                        let mut text = err.to_string();
                        if text.len() > 4096 {
                            text.truncate(text.floor_char_boundary(4096));
                        }
                        Frame::Failed(text)
                    }
                };
                completion.0.complete(terminal);
            })?;
        self.generation = generation;
        self.active.insert(generation, Running { mailbox, thread });
        Ok(StreamId {
            session: self.session,
            generation,
        })
    }

    fn poll(&mut self, id: StreamId, wait_ms: u16) -> Result<Frame> {
        if wait_ms > MAX_POLL_MS {
            return Err(invalid("stream polling is limited to 100 ms"));
        }
        let running = self.find(&id)?;
        let mailbox = &running.mailbox;
        let state = mailbox.state.lock().expect("channel mailbox");
        let mut state = mailbox
            .changed
            .wait_timeout_while(state, Duration::from_millis(wait_ms.into()), |state| {
                state.output.is_empty() && state.terminal.is_none()
            })
            .expect("channel mailbox")
            .0;
        if let Some(frame) = state.output.pop_front() {
            mailbox.changed.notify_all();
            return Ok(frame);
        }
        let Some(terminal) = state.terminal.take() else {
            return Ok(Frame::Pending);
        };
        drop(state);
        if let Some(running) = self.active.remove(&id.generation) {
            running.join();
        }
        Ok(terminal)
    }

    fn send(&mut self, id: StreamId, event: Bytes) -> Result<bool> {
        let mailbox = &self.find(&id)?.mailbox;
        decode::<C>(&event)?;
        let mut state = mailbox.state.lock().expect("channel mailbox");
        if state.terminal.is_some() {
            return Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "stream producer already finished",
            ));
        }
        if state.controls.len() == mailbox.capacity {
            return Ok(false);
        }
        state.controls.push_back(event);
        mailbox.changed.notify_all();
        Ok(true)
    }

    fn cancel(&mut self, id: StreamId) -> Result<()> {
        self.find(&id)?.mailbox.cancel();
        Ok(())
    }
}

impl<Q, T, E, C> Drop for ChannelServer<Q, T, E, C> {
    fn drop(&mut self) {
        for running in self.active.values() {
            running.mailbox.cancel();
        }
        for (_, running) in std::mem::take(&mut self.active) {
            running.join();
        }
    }
}

struct Running {
    mailbox: Arc<Mailbox>,
    thread: JoinHandle<()>,
}

impl Running {
    fn join(self) {
        let _ = self.thread.join();
    }
}

struct Mailbox {
    state: Mutex<State>,
    changed: Condvar,
    capacity: usize,
}

#[derive(Default)]
struct State {
    controls: VecDeque<Bytes>,
    output: VecDeque<Frame>,
    terminal: Option<Frame>,
    cancelled: bool,
}

impl Mailbox {
    fn cancelled(&self) -> bool {
        self.state.lock().expect("channel mailbox").cancelled
    }

    fn cancel(&self) {
        let mut state = self.state.lock().expect("channel mailbox");
        state.cancelled = true;
        state.output.clear();
        state.controls.clear();
        self.changed.notify_all();
    }

    fn complete(&self, terminal: Frame) {
        let mut state = self.state.lock().expect("channel mailbox");
        if !state.cancelled && state.terminal.is_none() {
            state.terminal = Some(terminal);
            state.controls.clear();
            self.changed.notify_all();
        }
    }

    fn emit(&self, frame: Frame) -> Result<()> {
        let state = self.state.lock().expect("channel mailbox");
        let mut state = self
            .changed
            .wait_while(state, |state| {
                !state.cancelled && state.output.len() == self.capacity
            })
            .expect("channel mailbox");
        if state.cancelled {
            return Err(cancelled());
        }
        state.output.push_back(frame);
        self.changed.notify_all();
        Ok(())
    }
}

struct Completion<'a>(&'a Mailbox);

impl Drop for Completion<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0
                .complete(Frame::Failed("stream producer panicked".into()));
        }
    }
}

fn cancelled() -> io::Error {
    io::Error::new(ErrorKind::Interrupted, "stream cancelled")
}

/// Cooperative cancellation token that can also interrupt a timed wait.
#[derive(Clone)]
pub struct Cancellation(Arc<Mailbox>);

impl Cancellation {
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled()
    }

    /// Return true if cancellation was observed before the wait ended.
    pub fn wait(&self, timeout: Duration) -> bool {
        let state = self.0.state.lock().expect("channel mailbox");
        self.0
            .changed
            .wait_timeout_while(state, timeout, |state| !state.cancelled)
            .expect("channel mailbox")
            .0
            .cancelled
    }
}

/// Sends backpressured items/events and receives checked controls on the provider.
pub struct Producer<T, E, C> {
    mailbox: Arc<Mailbox>,
    types: PhantomData<fn(T, E) -> C>,
}

impl<T: LinkType, E: LinkType, C: LinkType> Producer<T, E, C> {
    pub fn cancellation(&self) -> Cancellation {
        Cancellation(self.mailbox.clone())
    }

    pub fn item(&mut self, item: T) -> Result<()> {
        self.mailbox.emit(Frame::Item(encode(&item)?))
    }

    pub fn event(&mut self, event: E) -> Result<()> {
        self.mailbox.emit(Frame::Event(encode(&event)?))
    }

    pub fn recv_control(&mut self, timeout: Duration) -> Result<Option<C>> {
        let state = self.mailbox.state.lock().expect("channel mailbox");
        let mut state = self
            .mailbox
            .changed
            .wait_timeout_while(state, timeout, |state| {
                state.controls.is_empty() && !state.cancelled
            })
            .expect("channel mailbox")
            .0;
        if state.cancelled {
            return Err(cancelled());
        }
        let event = state.controls.pop_front();
        drop(state);
        event.as_ref().map(decode).transpose()
    }
}
