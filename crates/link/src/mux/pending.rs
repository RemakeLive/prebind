use std::future::Future;
use std::io::{self, ErrorKind};
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Condvar, Mutex,
};
use std::task::{Context, Poll, Waker};

use crate::{binary, LinkType, Result};

use super::{Counters, Inbox};

/// A single enqueued call. Dropping this handle requests cooperative cancellation.
#[must_use = "dropping a pending call requests cancellation"]
pub struct Pending<R> {
    ticket: Ticket,
    decoded: PhantomData<fn() -> R>,
}

impl<R: LinkType> Pending<R> {
    pub(super) fn new(ticket: Ticket) -> Self {
        Self {
            ticket,
            decoded: PhantomData,
        }
    }

    /// Block the calling thread until this request completes.
    pub fn wait(self) -> Result<R> {
        decode(self.ticket.wait()?)
    }

    /// Stop waiting and ask the provider to cancel this call. Returns false
    /// if it already completed. Effects that have already happened are not undone.
    pub fn cancel(&self) -> bool {
        self.ticket.cancel()
    }
}

impl<R: LinkType> Future for Pending<R> {
    type Output = Result<R>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        self.ticket
            .poll(context)
            .map(|result| result.and_then(decode))
    }
}

fn decode<R: LinkType>(reply: Vec<u8>) -> Result<R> {
    match reply.as_slice() {
        [0, body @ ..] => binary::decode(body),
        [1, message @ ..] => Err(io::Error::other(
            String::from_utf8_lossy(message).into_owned(),
        )),
        _ => Err(crate::invalid("invalid mux reply tag")),
    }
}

pub(super) struct Ticket {
    slot: Arc<Slot>,
    inbox: Arc<Inbox>,
    stats: Arc<Counters>,
}

impl Ticket {
    pub(super) fn new(slot: Arc<Slot>, inbox: Arc<Inbox>, stats: Arc<Counters>) -> Self {
        Self { slot, inbox, stats }
    }

    pub(super) fn wait(&self) -> Result<Vec<u8>> {
        let mut state = self.slot.state.lock().expect("mux pending lock");
        while !state.done {
            state = self.slot.ready.wait(state).expect("mux pending lock");
        }
        state.result.take().unwrap_or_else(consumed)
    }

    fn cancel(&self) -> bool {
        let cancelled = self.slot.deliver(
            Err(io::Error::new(
                ErrorKind::Interrupted,
                "mux call was cancelled",
            )),
            true,
            &self.stats.cancelled,
        );
        if cancelled {
            let _state = self.inbox.state.lock().expect("mux inbox lock");
            self.inbox.changed.notify_one();
        }
        cancelled
    }

    fn poll(&self, context: &mut Context<'_>) -> Poll<Result<Vec<u8>>> {
        let mut state = self.slot.state.lock().expect("mux pending lock");
        if state.done {
            Poll::Ready(state.result.take().unwrap_or_else(consumed))
        } else {
            if state
                .waker
                .as_ref()
                .is_none_or(|waker| !waker.will_wake(context.waker()))
            {
                state.waker = Some(context.waker().clone());
            }
            Poll::Pending
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn consumed() -> Result<Vec<u8>> {
    Err(io::Error::other("mux result already consumed"))
}

#[derive(Default)]
pub(super) struct Slot {
    state: Mutex<State>,
    ready: Condvar,
}

#[derive(Default)]
struct State {
    done: bool,
    cancelled: bool,
    result: Option<Result<Vec<u8>>>,
    waker: Option<Waker>,
}

impl Slot {
    pub(super) fn is_cancelled(&self) -> bool {
        self.state.lock().expect("mux pending lock").cancelled
    }

    pub(super) fn finish(&self, result: Result<Vec<u8>>, metric: &AtomicU64) {
        self.deliver(result, false, metric);
    }

    fn deliver(&self, result: Result<Vec<u8>>, cancelled: bool, metric: &AtomicU64) -> bool {
        let waker = {
            let mut state = self.state.lock().expect("mux pending lock");
            if state.done {
                return false;
            }
            state.done = true;
            state.cancelled = cancelled;
            state.result = Some(result);
            metric.fetch_add(1, Ordering::Relaxed);
            self.ready.notify_all();
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    }
}
