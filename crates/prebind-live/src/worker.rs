use std::collections::VecDeque;
use std::io::{self, ErrorKind, Result};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::thread;

use futures::channel::{mpsc as output, oneshot};
use futures::future::{poll_fn, select, Either};
use futures::task::AtomicWaker;
use futures::{SinkExt, Stream, StreamExt};

const MAX_QUEUE: usize = 1024;

/// Typed notifications emitted by a worker. Subscription overflow is reported separately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Completed,
    Failed {
        kind: ErrorKind,
        message: String,
    },
    Reloaded {
        generation: u64,
        version: u32,
        recovered: bool,
    },
}

/// Own a generated client on a dedicated thread without requiring `C: Send`.
pub struct Worker<C> {
    jobs: Option<SyncSender<Job<C>>>,
    shared: Arc<Shared>,
}

type Job<C> = Box<dyn FnOnce(&mut C, &Shared) + Send>;

#[derive(Default)]
struct Shared {
    stopped: AtomicBool,
    stop_waker: AtomicWaker,
    subscribers: Mutex<Vec<Weak<Subscriber>>>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn notify(&self, event: Event) {
        let subscribers = self.subscribers.lock().expect("subscriber list").clone();
        for subscriber in subscribers.into_iter().filter_map(|weak| weak.upgrade()) {
            subscriber.push(event.clone());
        }
    }

    fn report<T>(&self, result: &Result<T>) {
        self.notify(match result {
            Ok(_) => Event::Completed,
            Err(e) => Event::Failed {
                kind: e.kind(),
                message: e.to_string(),
            },
        });
    }

    fn close_events(&self) {
        self.stopped.store(true, Ordering::Release);
        let subscribers = std::mem::take(&mut *self.subscribers.lock().expect("subscriber list"));
        for subscriber in subscribers.into_iter().filter_map(|weak| weak.upgrade()) {
            subscriber.queue.lock().expect("event queue").closed = true;
            subscriber.waker.wake();
        }
    }

    async fn shutdown(&self) {
        poll_fn(|cx| {
            self.stop_waker.register(cx.waker());
            if self.stopped() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

impl<C: 'static> Worker<C> {
    /// Start the owner and wait for initialization. Later calls never block the executor.
    pub fn start(
        capacity: usize,
        open: impl FnOnce() -> Result<C> + Send + 'static,
    ) -> Result<Self> {
        let (ready, initialized) = mpsc::sync_channel(1);
        let worker = Self::spawn(capacity, open, move |result| ready.send(result).is_ok())?;
        initialized.recv().map_err(|_| ErrorKind::BrokenPipe)??;
        Ok(worker)
    }

    pub(crate) async fn start_async(
        capacity: usize,
        open: impl FnOnce() -> Result<C> + Send + 'static,
    ) -> Result<Self> {
        let (ready, initialized) = oneshot::channel();
        let worker = Self::spawn(capacity, open, move |result| ready.send(result).is_ok())?;
        initialized.await.map_err(|_| ErrorKind::BrokenPipe)??;
        Ok(worker)
    }

    fn spawn(
        capacity: usize,
        open: impl FnOnce() -> Result<C> + Send + 'static,
        ready: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<Self> {
        check_capacity(capacity)?;
        let (jobs, queue) = mpsc::sync_channel::<Job<C>>(capacity);
        let shared = Arc::new(Shared::default());
        let owner = shared.clone();
        thread::Builder::new()
            .name("prebind-live".into())
            .spawn(move || {
                let _close = CloseEvents(&owner);
                match open() {
                    Ok(mut client) => {
                        if ready(Ok(())) {
                            while let Ok(job) = queue.recv() {
                                if owner.stopped() {
                                    break;
                                }
                                job(&mut client, &owner);
                            }
                        }
                    }
                    Err(error) => {
                        ready(Err(error));
                    }
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            shared,
        })
    }

    fn submit(&self, job: Job<C>) -> Result<()> {
        self.jobs
            .as_ref()
            .ok_or(ErrorKind::BrokenPipe)?
            .try_send(job)
            .map_err(|err| match err {
                TrySendError::Full(_) => {
                    io::Error::new(ErrorKind::WouldBlock, "worker queue is full")
                }
                TrySendError::Disconnected(_) => ErrorKind::BrokenPipe.into(),
            })
    }

    /// Submit when first polled. Dropping the future skips work still pending.
    /// An already started operation is not rolled back.
    pub async fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut C) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call_with_events(move |client, _| f(client)).await
    }

    async fn call_with_events<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut C, &Shared) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.enqueue_with_events(f)?
            .await
            .map_err(|_| ErrorKind::BrokenPipe)?
    }

    pub(crate) fn enqueue<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut C) -> Result<T> + Send + 'static,
    ) -> Result<oneshot::Receiver<Result<T>>> {
        self.enqueue_with_events(move |client, _| f(client))
    }

    fn enqueue_with_events<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut C, &Shared) -> Result<T> + Send + 'static,
    ) -> Result<oneshot::Receiver<Result<T>>> {
        let (reply, result) = oneshot::channel();
        self.submit(Box::new(move |client, shared| {
            if !reply.is_canceled() {
                let result = f(client, shared);
                shared.report(&result);
                let _ = reply.send(result);
            }
        }))?;
        Ok(result)
    }

    /// Queue one producer on the owner. Backpressure can stall that worker,
    /// not the executor. Dropping the stream stops it at the next `emit`.
    pub fn stream<T: Send + 'static, P>(
        &self,
        capacity: usize,
        produce: P,
    ) -> Result<impl Stream<Item = Result<T>> + use<T, P, C>>
    where
        P: FnOnce(&mut C, &mut dyn FnMut(T) -> Result<()>) -> Result<()> + Send + 'static,
    {
        check_capacity(capacity)?;
        // futures mpsc supplies one reserved slot per sender in addition to its buffer.
        let (mut sender, receiver) = output::channel(capacity - 1);
        self.submit(Box::new(move |client, shared| {
            if sender.is_closed() {
                return;
            }
            let result = produce(client, &mut |value| {
                send_item(&mut sender, shared, Ok(value))
            });
            shared.report(&result);
            if let Err(error) = result {
                let _ = send_item(&mut sender, shared, Err(error));
            }
        }))?;
        Ok(receiver)
    }

    /// Read completion and reload events in order. If this subscription falls
    /// behind, its buffered events are followed by one `WouldBlock` error and EOF.
    pub fn subscribe(&self, capacity: usize) -> Result<Subscription> {
        check_capacity(capacity)?;
        let mut list = self.shared.subscribers.lock().expect("subscriber list");
        if self.shared.stopped() {
            return Err(ErrorKind::BrokenPipe.into());
        }
        let subscriber = Arc::new(Subscriber {
            capacity,
            queue: Mutex::new(EventQueue::default()),
            waker: AtomicWaker::new(),
        });
        if list.len() == MAX_QUEUE {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "worker subscriber limit",
            ));
        }
        list.push(Arc::downgrade(&subscriber));
        Ok(Subscription {
            subscriber,
            owner: Arc::downgrade(&self.shared),
        })
    }
}

impl Worker<crate::LiveHost> {
    pub async fn reload(&self, path: std::path::PathBuf, pin: String) -> Result<()> {
        self.call_with_events(move |host, events| {
            host.reload(&path, &pin)?;
            events.notify(Event::Reloaded {
                generation: host.generation(),
                version: host.confirmed().version,
                recovered: false,
            });
            Ok(())
        })
        .await
    }

    pub async fn recover(&self) -> Result<()> {
        self.call_with_events(|host, events| {
            host.recover()?;
            events.notify(Event::Reloaded {
                generation: host.generation(),
                version: host.confirmed().version,
                recovered: true,
            });
            Ok(())
        })
        .await
    }
}

impl<C> Drop for Worker<C> {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        self.shared.stop_waker.wake();
        drop(self.jobs.take());
    }
}

struct CloseEvents<'a>(&'a Shared);

impl Drop for CloseEvents<'_> {
    fn drop(&mut self) {
        self.0.close_events();
    }
}

fn send_item<T>(
    sender: &mut output::Sender<Result<T>>,
    shared: &Shared,
    value: Result<T>,
) -> Result<()> {
    futures::executor::block_on(async {
        match select(Box::pin(shared.shutdown()), Box::pin(sender.feed(value))).await {
            Either::Left(_) => Err(ErrorKind::BrokenPipe.into()),
            Either::Right((result, _)) => result.map_err(|_| ErrorKind::BrokenPipe.into()),
        }
    })
}

fn check_capacity(capacity: usize) -> Result<()> {
    if !(1..=MAX_QUEUE).contains(&capacity) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "capacity must be between 1 and 1024",
        ));
    }
    Ok(())
}

#[derive(Default)]
struct EventQueue {
    events: VecDeque<Event>,
    closed: bool,
    overflow: bool,
}

struct Subscriber {
    capacity: usize,
    queue: Mutex<EventQueue>,
    waker: AtomicWaker,
}

impl Subscriber {
    fn push(&self, event: Event) {
        let mut queue = self.queue.lock().expect("event queue");
        if queue.closed {
            return;
        }
        if queue.events.len() == self.capacity {
            queue.closed = true;
            queue.overflow = true;
        } else {
            queue.events.push_back(event);
        }
        drop(queue);
        self.waker.wake();
    }
}

/// A bounded worker notification stream. Dropping it unregisters the consumer.
pub struct Subscription {
    subscriber: Arc<Subscriber>,
    owner: Weak<Shared>,
}

impl Subscription {
    /// Invoke a consumer on the polling task, never under the worker's locks.
    pub async fn callback(mut self, mut consume: impl FnMut(Event)) -> Result<()> {
        while let Some(event) = self.next().await {
            consume(event?);
        }
        Ok(())
    }
}

impl Stream for Subscription {
    type Item = Result<Event>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.subscriber.waker.register(cx.waker());
        let mut queue = self.subscriber.queue.lock().expect("event queue");
        if let Some(event) = queue.events.pop_front() {
            Poll::Ready(Some(Ok(event)))
        } else if std::mem::take(&mut queue.overflow) {
            Poll::Ready(Some(Err(io::Error::new(
                ErrorKind::WouldBlock,
                "worker event backlog overflowed",
            ))))
        } else if queue.closed {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            owner
                .subscribers
                .lock()
                .expect("subscriber list")
                .retain(|weak| weak.as_ptr() != Arc::as_ptr(&self.subscriber));
        }
    }
}
