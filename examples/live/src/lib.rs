#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use prebind_live::channel::{ChannelServer, Producer, RemoteStream};

pub const COUNTER: (&str, u32) = ("counter-stream", 1);

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
    Controlled,
    Eager,
    Inspect,
    Fail,
}

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Next,
    Step(u64),
    Pause,
    Resume,
    Status,
    Finish,
}

#[prebind::data]
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Ready(u32),
    Status { count: u64, paused: bool },
    Stats { attempted: u64, cancelled: u64 },
}

pub type CounterStream = RemoteStream<u64, Event, Control>;
pub type CounterServer = ChannelServer<Run, u64, Event, Control>;

#[prebind::library(name = "ledger", version = 1)]
pub trait Ledger {
    fn deposit(&mut self, amount: u64) -> prebind::Result<u64>;
    fn balance(&mut self) -> prebind::Result<u64>;
}

pub fn counter_server() -> prebind::Result<CounterServer> {
    let attempted = AtomicU64::new(0);
    let cancelled = AtomicU64::new(0);
    ChannelServer::new(COUNTER.0, COUNTER.1, move |run, out| {
        let token = out.cancellation();
        let result = match run {
            Run::Controlled => controlled(out),
            Run::Eager => (0..8192).try_for_each(|number| {
                attempted.fetch_add(1, Ordering::Relaxed);
                out.item(number)
            }),
            Run::Inspect => out.event(Event::Stats {
                attempted: attempted.load(Ordering::Relaxed),
                cancelled: cancelled.load(Ordering::Relaxed),
            }),
            Run::Fail => Err(io::Error::other("counter fixture failed")),
        };
        if token.is_cancelled() {
            cancelled.fetch_add(1, Ordering::Relaxed);
        }
        result
    })
}

fn controlled(out: &mut Producer<u64, Event, Control>) -> prebind::Result<()> {
    let mut count = 0_u64;
    let mut step = 1;
    let mut paused = false;
    out.event(Event::Ready(std::process::id()))?;
    loop {
        match out.recv_control(Duration::from_secs(1))? {
            Some(Control::Next) if !paused => {
                count = count
                    .checked_add(step)
                    .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "counter overflow"))?;
                out.item(count)?;
            }
            Some(Control::Step(next)) => step = next,
            Some(Control::Pause) => paused = true,
            Some(Control::Resume) => paused = false,
            Some(Control::Status) => out.event(Event::Status { count, paused })?,
            Some(Control::Finish) => return Ok(()),
            _ => {}
        }
    }
}
