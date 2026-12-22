use std::collections::{BTreeMap, VecDeque};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::process::Child;
use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    mpsc, Arc, Condvar, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::transport::Packet;
use crate::{binary, invalid, process, BinaryTransport, Contract, LinkType, Result, Runtime};

use super::wire::{self, Agreement, Hello, Request, Response, MAX_PAYLOAD, MAX_WINDOW};

#[path = "pending.rs"]
mod pending;
pub use pending::Pending;
use pending::{Slot, Ticket};

const TICK: Duration = Duration::from_millis(5);

/// Explicit limits for a pool. The provider may advertise a smaller in-flight limit.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub processes: usize,
    pub queue: usize,
    pub inflight: usize,
    pub timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            processes: 1,
            queue: 16,
            inflight: 8,
            timeout: Duration::from_secs(5),
        }
    }
}

/// Interactive calls can pass queued normal parallel work, but not an exclusive call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    #[default]
    Normal,
    Interactive,
}

/// Deadline includes time spent in the client queue.
#[derive(Clone, Copy, Debug, Default)]
pub struct CallOptions {
    pub priority: Priority,
    pub timeout: Option<Duration>,
}

/// Cumulative pool counters, except for the current in-flight gauge.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub in_flight: usize,
    pub completed: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub queue_high_water: usize,
}

#[derive(Default)]
struct Counters {
    in_flight: AtomicUsize,
    completed: AtomicU64,
    failed: AtomicU64,
    cancelled: AtomicU64,
    bytes_sent: AtomicU64,
    bytes_received: AtomicU64,
    high_water: AtomicUsize,
}

/// Bounded multiplexed clients for explicitly pinned providers.
#[derive(Clone)]
pub struct Pool(Arc<Inner>);

struct Inner {
    children: Vec<Controller>,
    contract: Contract,
    parallel: Vec<bool>,
    timeout: Duration,
    next: AtomicUsize,
    counters: Arc<Counters>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        for child in &self.children {
            let mut queue = child.inbox.state.lock().expect("mux inbox lock");
            queue.closed = true;
            child.inbox.changed.notify_one();
        }
        for child in &mut self.children {
            if let Some(worker) = child.worker.take() {
                if worker.thread().id() != thread::current().id() {
                    let _ = worker.join();
                }
            }
        }
    }
}

struct Controller {
    inbox: Arc<Inbox>,
    worker: Option<thread::JoinHandle<()>>,
}

fn timeout(value: Duration) -> Result<Duration> {
    if value.is_zero() || value > Duration::from_secs(300) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "mux timeout must be in (0, 300s]",
        ));
    }
    Ok(value)
}

impl Pool {
    /// Launch and explicitly negotiate each selected child. Never falls back to standard IPC.
    pub fn spawn(path: &Path, pin: &str, config: Config) -> Result<Self> {
        timeout(config.timeout)?;
        if !(1..=8).contains(&config.processes)
            || !(1..=usize::from(MAX_WINDOW)).contains(&config.queue)
            || !(1..=usize::from(MAX_WINDOW)).contains(&config.inflight)
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "invalid mux process, queue or in-flight limit",
            ));
        }
        let mut negotiated = None;
        let mut inner = Inner {
            children: Vec::new(),
            contract: Contract {
                name: String::new(),
                version: 0,
                methods: vec![],
            },
            parallel: Vec::new(),
            timeout: config.timeout,
            next: AtomicUsize::new(0),
            counters: Arc::default(),
        };
        for _ in 0..config.processes {
            let inbox = Arc::new(Inbox {
                state: Mutex::default(),
                changed: Condvar::new(),
                capacity: config.queue,
            });
            let (pipes, hello, window, parallel) =
                Pipes::open(path, pin, config, inbox.clone(), inner.counters.clone())?;
            if let Some(first) = &negotiated {
                if first != &hello {
                    return Err(invalid("providers disagree on mux negotiation"));
                }
            } else {
                inner.contract = hello.contract.clone();
                inner.parallel = parallel;
                negotiated = Some(hello);
            }
            let limits = Limits {
                inflight: usize::from(window),
                workers: usize::from(negotiated.as_ref().expect("negotiated child").workers),
            };
            let own_inbox = inbox.clone();
            let counters = inner.counters.clone();
            let contract = inner.contract.clone();
            let worker = thread::Builder::new()
                .name("prebind-mux-schedule".into())
                .spawn(move || schedule(pipes, &own_inbox, &contract, &counters, limits))?;
            inner.children.push(Controller {
                inbox,
                worker: Some(worker),
            });
        }
        Ok(Self(Arc::new(inner)))
    }

    pub fn contract(&self) -> &Contract {
        &self.0.contract
    }

    /// Enqueue a call without waiting for pipe I/O or queue space. Arguments use
    /// the v2 wire tuple order (normalized argument names, not Rust declaration order).
    pub fn submit<R: LinkType>(
        &self,
        name: &str,
        args: impl Serialize,
        options: CallOptions,
    ) -> Result<Pending<R>> {
        let id = self
            .0
            .contract
            .methods
            .binary_search_by(|method| method.name.as_str().cmp(name))
            .map_err(|_| invalid(format!("unknown mux method: {name}")))?;
        let mut expected = R::schema();
        expected.normalize(0)?;
        if expected != self.0.contract.methods[id].output {
            return Err(invalid(
                "requested mux result type differs from the method schema",
            ));
        }
        let mut body = Vec::new();
        binary::encode_request_into(&mut body, id as u32, false, &args)?;
        Ok(Pending::new(self.enqueue(body, options)?))
    }

    /// Synchronous adapter for a generated standard client. Use several clients
    /// or `submit` for overlapping calls. Dynamic JSON calls are not supported.
    pub fn runtime(&self) -> Result<Runtime> {
        Ok(Runtime::from_mux(
            self.0.contract.clone(),
            Adapter(self.clone()),
        ))
    }

    pub fn stats(&self) -> Stats {
        let stats = &self.0.counters;
        Stats {
            in_flight: stats.in_flight.load(Ordering::Relaxed),
            completed: stats.completed.load(Ordering::Relaxed),
            failed: stats.failed.load(Ordering::Relaxed),
            cancelled: stats.cancelled.load(Ordering::Relaxed),
            bytes_sent: stats.bytes_sent.load(Ordering::Relaxed),
            bytes_received: stats.bytes_received.load(Ordering::Relaxed),
            queue_high_water: stats.high_water.load(Ordering::Relaxed),
        }
    }

    fn enqueue(&self, body: Vec<u8>, options: CallOptions) -> Result<Ticket> {
        let duration = timeout(options.timeout.unwrap_or(self.0.timeout))?;
        let deadline = Instant::now() + duration;
        let (method, batch) = wire::typed_request(&self.0.contract, &body)?;
        let parallel = self.0.parallel[method];
        let slot = Arc::new(Slot::default());
        let job = Job {
            body,
            method,
            batch,
            parallel,
            deadline,
            slot: slot.clone(),
        };
        let mut job = Some(job);
        let available = if parallel { self.0.children.len() } else { 1 };
        let start = if parallel {
            self.0.next.fetch_add(1, Ordering::Relaxed) % available
        } else {
            0
        };
        let mut open = false;
        for offset in 0..available {
            let inbox = &self.0.children[(start + offset) % available].inbox;
            let mut state = inbox.state.lock().expect("mux inbox lock");
            if state.closed || state.failure.is_some() {
                continue;
            }
            open = true;
            if state.queued.len() == inbox.capacity {
                continue;
            }
            let job = job.take().expect("unsent mux job");
            state.queued.push(job, options.priority);
            self.0
                .counters
                .high_water
                .fetch_max(state.queued.len(), Ordering::Relaxed);
            inbox.changed.notify_one();
            return Ok(Ticket::new(slot, inbox.clone(), self.0.counters.clone()));
        }
        if open {
            Err(io::Error::new(ErrorKind::WouldBlock, "mux queue is full"))
        } else {
            Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "mux provider lane is closed",
            ))
        }
    }
}

struct Adapter(Pool);

impl BinaryTransport for Adapter {
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        if request.len() > MAX_PAYLOAD {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "typed mux payload exceeds frame limit",
            ));
        }
        self.0
            .enqueue(request.to_vec(), CallOptions::default())?
            .wait()
    }
}

struct Job {
    body: Vec<u8>,
    method: usize,
    batch: Option<usize>,
    parallel: bool,
    deadline: Instant,
    slot: Arc<Slot>,
}

struct Flight {
    job: Job,
    cancel_sent: bool,
}

#[derive(Default)]
struct Queues {
    exclusive: VecDeque<Job>,
    interactive: VecDeque<Job>,
    normal: VecDeque<Job>,
}

impl Queues {
    fn len(&self) -> usize {
        self.exclusive.len() + self.interactive.len() + self.normal.len()
    }

    fn push(&mut self, job: Job, priority: Priority) {
        if !job.parallel {
            &mut self.exclusive
        } else if priority == Priority::Interactive {
            &mut self.interactive
        } else {
            &mut self.normal
        }
        .push_back(job);
    }

    fn pop(&mut self, state: &mut Scheduling, limits: Limits) -> Option<Job> {
        if state.active.len() >= limits.inflight {
            return None;
        }
        let exclusive = !state.exclusive && !self.exclusive.is_empty();
        let parallel = state.parallel < limits.workers
            && !(self.interactive.is_empty() && self.normal.is_empty());
        if exclusive && (!parallel || state.exclusive_next) {
            state.exclusive_next = false;
            return self.exclusive.pop_front();
        }
        if parallel {
            state.exclusive_next = true;
            if !self.interactive.is_empty()
                && (self.normal.is_empty() || state.interactive_streak < 3)
            {
                state.interactive_streak = state.interactive_streak.saturating_add(1);
                return self.interactive.pop_front();
            }
            state.interactive_streak = 0;
            return self.normal.pop_front();
        }
        None
    }

    fn sweep(&mut self, now: Instant) -> Vec<Job> {
        let mut expired = Vec::new();
        for queue in [&mut self.exclusive, &mut self.interactive, &mut self.normal] {
            for _ in 0..queue.len() {
                let job = queue.pop_front().expect("queued job");
                if job.slot.is_cancelled() || job.deadline <= now {
                    expired.push(job);
                } else {
                    queue.push_back(job);
                }
            }
        }
        expired
    }

    fn drain(self) -> impl Iterator<Item = Job> {
        self.exclusive
            .into_iter()
            .chain(self.interactive)
            .chain(self.normal)
    }

    fn deadline(&self) -> Option<Instant> {
        self.exclusive
            .iter()
            .chain(&self.interactive)
            .chain(&self.normal)
            .map(|job| job.deadline)
            .min()
    }
}

#[derive(Default)]
struct State {
    queued: Queues,
    replies: VecDeque<(Instant, Response)>,
    failure: Option<io::Error>,
    closed: bool,
}

struct Inbox {
    state: Mutex<State>,
    changed: Condvar,
    capacity: usize,
}

impl Inbox {
    fn fail(&self, failure: io::Error) {
        let mut state = self.state.lock().expect("mux inbox lock");
        if state.failure.is_none() {
            state.failure = Some(failure);
        }
        self.changed.notify_one();
    }
}

struct Pipes {
    child: Option<Child>,
    tx: Option<mpsc::SyncSender<Packet>>,
    io: Vec<thread::JoinHandle<()>>,
}

impl Drop for Pipes {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(child) = self.child.take() {
            process::reap(child, Duration::ZERO);
        }
        let end = Instant::now() + Duration::from_millis(50);
        while self.io.iter().any(|worker| !worker.is_finished()) && Instant::now() < end {
            thread::sleep(TICK);
        }
        for worker in self.io.drain(..) {
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

fn packet_len(packet: &Packet) -> u64 {
    let (Packet::Binary(bytes) | Packet::Json(bytes)) = packet;
    bytes.len() as u64 + 4
}

impl Pipes {
    fn open(
        path: &Path,
        pin: &str,
        config: Config,
        inbox: Arc<Inbox>,
        counters: Arc<Counters>,
    ) -> Result<(Self, Hello, u16, Vec<bool>)> {
        let mut child = process::spawn_pinned(path, pin, None)?;
        let mut input = child.stdin.take().expect("piped mux stdin");
        let mut output = child.stdout.take().expect("piped mux stdout");
        let (tx, writes) = mpsc::sync_channel(config.inflight * 2);
        let mut pipes = Self {
            child: Some(child),
            tx: Some(tx),
            io: Vec::new(),
        };
        let (handshake, steps) = mpsc::sync_channel::<Result<Packet>>(2);
        let errors = inbox.clone();
        let counts = counters.clone();
        pipes.io.push(
            thread::Builder::new()
                .name("prebind-mux-writer".into())
                .spawn(move || {
                    for packet in writes {
                        if let Err(error) = process::write(&mut input, &packet) {
                            errors.fail(error);
                            break;
                        }
                        counts
                            .bytes_sent
                            .fetch_add(packet_len(&packet), Ordering::Relaxed);
                    }
                })?,
        );
        pipes.io.push(
            thread::Builder::new()
                .name("prebind-mux-reader".into())
                .spawn(move || {
                    let mut read = || {
                        let packet = process::read(&mut output, Vec::new())?.ok_or_else(|| {
                            io::Error::new(ErrorKind::BrokenPipe, "mux provider closed stdout")
                        })?;
                        counters
                            .bytes_received
                            .fetch_add(packet_len(&packet), Ordering::Relaxed);
                        Ok(packet)
                    };
                    for _ in 0..2 {
                        let packet = read();
                        let failed = packet.is_err();
                        if handshake.send(packet).is_err() || failed {
                            return;
                        }
                    }
                    drop(handshake);
                    loop {
                        match read().and_then(wire::decode) {
                            Ok(reply) => {
                                let mut state = inbox.state.lock().expect("mux inbox lock");
                                if state.closed {
                                    return;
                                }
                                if state.replies.len() >= config.inflight {
                                    drop(state);
                                    inbox.fail(invalid("mux peer exceeded reply queue limit"));
                                    return;
                                }
                                state.replies.push_back((Instant::now(), reply));
                                inbox.changed.notify_one();
                            }
                            Err(error) => {
                                inbox.fail(error);
                                return;
                            }
                        }
                    }
                })?,
        );
        let receive = || {
            steps
                .recv_timeout(config.timeout)
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => {
                        io::Error::new(ErrorKind::TimedOut, "mux negotiation timed out")
                    }
                    mpsc::RecvTimeoutError::Disconnected => {
                        io::Error::new(ErrorKind::BrokenPipe, "mux negotiation closed")
                    }
                })?
        };
        let mut hello: Hello = receive()?
            .json()
            .map_err(|_| invalid("provider did not negotiate prebind.mux.v1"))?;
        let parallel = hello.validate()?;
        let window = hello.inflight.min(config.inflight as u16);
        pipes.send(wire::json(&Agreement::new(window))?)?;
        let agreement: Agreement = receive()?.json()?;
        agreement.validate(window)?;
        if agreement.inflight != window {
            return Err(invalid("mux provider changed the selected window"));
        }
        Ok((pipes, hello, window, parallel))
    }

    fn send(&self, packet: Packet) -> Result<()> {
        self.tx
            .as_ref()
            .expect("open mux writer")
            .try_send(packet)
            .map_err(|_| invalid("mux writer closed or exceeded its bounded queue"))
    }
}

#[derive(Clone, Copy)]
struct Limits {
    inflight: usize,
    workers: usize,
}

#[derive(Default)]
struct Scheduling {
    active: BTreeMap<u64, Flight>,
    exclusive: bool,
    parallel: usize,
    exclusive_next: bool,
    interactive_streak: usize,
    id: u64,
}

fn schedule(pipes: Pipes, inbox: &Inbox, contract: &Contract, stats: &Counters, limits: Limits) {
    let mut schedule = Scheduling {
        exclusive_next: true,
        ..Scheduling::default()
    };
    let result = run(&pipes, inbox, contract, stats, limits, &mut schedule);
    let reason = result
        .err()
        .unwrap_or_else(|| io::Error::new(ErrorKind::BrokenPipe, "mux pool stopped"));
    let jobs = {
        let mut state = inbox.state.lock().expect("mux inbox lock");
        state.closed = true;
        state.replies.clear();
        std::mem::take(&mut state.queued)
    };
    drop(pipes);
    stats
        .in_flight
        .fetch_sub(schedule.active.len(), Ordering::Relaxed);
    for job in jobs
        .drain()
        .chain(schedule.active.into_values().map(|flight| flight.job))
    {
        let error = io::Error::new(reason.kind(), reason.to_string());
        job.slot.finish(Err(error), &stats.failed);
    }
}

fn run(
    pipes: &Pipes,
    inbox: &Inbox,
    contract: &Contract,
    stats: &Counters,
    limits: Limits,
    schedule: &mut Scheduling,
) -> Result<()> {
    loop {
        let (replies, expired, io_failure) = {
            let mut state = inbox.state.lock().expect("mux inbox lock");
            if state.closed {
                return Ok(());
            }
            let expired = state.queued.sweep(Instant::now());
            (
                std::mem::take(&mut state.replies),
                expired,
                state.failure.take(),
            )
        };
        for job in expired {
            job.slot.finish(Err(deadline()), &stats.failed);
        }
        for (at, reply) in replies {
            handle(reply, at, schedule, contract, stats)?;
        }
        if let Some(error) = io_failure {
            return Err(error);
        }
        let now = Instant::now();
        for (&id, flight) in &mut schedule.active {
            if flight.job.deadline <= now {
                flight.job.slot.finish(Err(deadline()), &stats.failed);
                return Err(deadline());
            }
            if !flight.cancel_sent && flight.job.slot.is_cancelled() {
                pipes.send(wire::encode(&Request::Cancel { id })?)?;
                flight.cancel_sent = true;
            }
        }
        let job = {
            let mut state = inbox.state.lock().expect("mux inbox lock");
            let job = state.queued.pop(schedule, limits);
            if job.is_none() && !state.closed && state.failure.is_none() && state.replies.is_empty()
            {
                let next = state
                    .queued
                    .deadline()
                    .into_iter()
                    .chain(schedule.active.values().map(|flight| flight.job.deadline))
                    .min();
                if schedule
                    .active
                    .values()
                    .any(|flight| !flight.cancel_sent && flight.job.slot.is_cancelled())
                    || state
                        .queued
                        .exclusive
                        .iter()
                        .chain(&state.queued.interactive)
                        .chain(&state.queued.normal)
                        .any(|job| job.slot.is_cancelled())
                {
                    continue;
                }
                if let Some(next) = next {
                    drop(
                        inbox
                            .changed
                            .wait_timeout(state, next.saturating_duration_since(Instant::now()))
                            .expect("mux inbox lock"),
                    );
                } else {
                    drop(inbox.changed.wait(state).expect("mux inbox lock"));
                }
            }
            job
        };
        if let Some(mut job) = job {
            if job.slot.is_cancelled() {
                continue;
            }
            if job.deadline <= Instant::now() {
                job.slot.finish(Err(deadline()), &stats.failed);
                continue;
            }
            let Some(next) = schedule.id.checked_add(1) else {
                job.slot
                    .finish(Err(invalid("mux request IDs exhausted")), &stats.failed);
                return Err(invalid("mux request IDs exhausted"));
            };
            schedule.id = next;
            let id = schedule.id;
            let body = std::mem::take(&mut job.body).into();
            if job.parallel {
                schedule.parallel += 1;
            } else {
                schedule.exclusive = true;
            }
            schedule.active.insert(
                id,
                Flight {
                    job,
                    cancel_sent: false,
                },
            );
            stats.in_flight.fetch_add(1, Ordering::Relaxed);
            pipes.send(wire::encode(&Request::Call { id, body })?)?;
        }
    }
}

fn deadline() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "mux call deadline exceeded")
}

fn handle(
    reply: Response,
    at: Instant,
    schedule: &mut Scheduling,
    contract: &Contract,
    stats: &Counters,
) -> Result<()> {
    let id = match &reply {
        Response::Reply { id, .. } | Response::Cancelled { id } | Response::Fault { id } => *id,
    };
    let flight = schedule
        .active
        .get(&id)
        .ok_or_else(|| invalid("unexpected or duplicate mux reply ID"))?;
    if at > flight.job.deadline {
        flight.job.slot.finish(Err(deadline()), &stats.failed);
        return Err(deadline());
    }
    let (body, count) = match reply {
        Response::Reply { body, .. } => {
            if body.len() > MAX_PAYLOAD {
                return Err(invalid("mux reply payload exceeds negotiated limit"));
            }
            let count = binary::validate_response(
                &contract.methods[flight.job.method],
                &body,
                flight.job.batch,
            )?;
            let metric = if count.is_ok() {
                &stats.completed
            } else {
                &stats.failed
            };
            (Ok(body.0), metric)
        }
        Response::Cancelled { .. } if flight.cancel_sent => (
            Err(io::Error::new(
                ErrorKind::Interrupted,
                "mux call was cancelled",
            )),
            &stats.failed,
        ),
        Response::Cancelled { .. } => {
            return Err(invalid("unsolicited mux cancellation acknowledgement"))
        }
        Response::Fault { .. } => {
            return Err(invalid("mux provider could not dispatch the typed request"))
        }
    };
    let flight = schedule.active.remove(&id).expect("matched mux reply");
    if flight.job.parallel {
        schedule.parallel -= 1;
    } else {
        schedule.exclusive = false;
    }
    stats.in_flight.fetch_sub(1, Ordering::Relaxed);
    flight.job.slot.finish(body, count);
    Ok(())
}
