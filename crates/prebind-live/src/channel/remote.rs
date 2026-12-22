use std::future::Future;
use std::io::{self, ErrorKind};
use std::marker::PhantomData;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use futures::channel::{mpsc, oneshot};
use futures::{Stream, StreamExt};
use prebind::{Bytes, LinkType, Result, Runtime};

use super::{capacity, decode, encode, invalid, request, schema, ChannelClient, Frame, StreamId};
use crate::Worker;

const POLL_MS: u16 = 25;
const WORK_QUEUE: usize = 4;

/// Asynchronously reads items from one dedicated pinned provider process.
/// Poll items to drive event delivery; controls use the same worker between polls.
pub struct RemoteStream<T, E, C> {
    worker: Option<Arc<Worker<RemoteClient>>>,
    cancelled: Arc<AtomicBool>,
    pending: Option<oneshot::Receiver<Result<Frame>>>,
    events: Option<EventSender<E>>,
    types: PhantomData<fn(C) -> T>,
}

impl<T, E, C> Unpin for RemoteStream<T, E, C> {}

impl<T, E, C> RemoteStream<T, E, C>
where
    T: LinkType,
    E: LinkType,
    C: LinkType,
{
    /// Verify the child and negotiate the exact inner stream schema before opening.
    pub async fn connect<Q: LinkType>(
        path: PathBuf,
        pin: String,
        timeout: Duration,
        service: (&str, u32),
        value: Q,
        queue_capacity: u16,
    ) -> Result<Self> {
        capacity(queue_capacity)?;
        let expected = schema::<Q, T, E, C>(service.0, service.1)?;
        let envelope = request(&expected, &value)?;
        let worker = Worker::start_async(WORK_QUEUE, move || {
            let mut client = ChannelClient::resolve(Runtime::spawn(&path, &pin, timeout)?)?;
            if client.schema()? != expected {
                return Err(invalid("stream schema mismatch"));
            }
            let id = client.open(envelope, queue_capacity)?;
            Ok(RemoteClient {
                client,
                id: Some(id),
            })
        })
        .await?;
        Ok(Self {
            worker: Some(Arc::new(worker)),
            cancelled: Arc::new(AtomicBool::new(false)),
            pending: None,
            events: None,
            types: PhantomData,
        })
    }

    /// Get a control handle that does not keep the stream or child alive.
    pub fn controls(&self) -> Controls<C> {
        Controls {
            worker: self.worker.as_ref().map_or_else(Weak::new, Arc::downgrade),
            cancelled: self.cancelled.clone(),
            kind: PhantomData,
        }
    }

    /// Subscribe to typed events. Only one live subscription is supported.
    /// Overflow yields the queued events, one `WouldBlock` error, and EOF.
    pub fn subscribe(&mut self, event_capacity: u16) -> Result<EventSubscription<E>> {
        let capacity = capacity(event_capacity)?;
        if self.worker.is_none() {
            return Err(ErrorKind::BrokenPipe.into());
        }
        if self
            .events
            .as_ref()
            .is_some_and(|events| !events.sender.is_closed())
        {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "stream already has an event subscriber",
            ));
        }
        let (sender, receiver) = mpsc::channel(capacity - 1);
        let overflow = Arc::new(AtomicBool::new(false));
        self.events = Some(EventSender {
            sender,
            overflow: overflow.clone(),
        });
        Ok(EventSubscription { receiver, overflow })
    }

    fn finish(&mut self) {
        self.pending.take();
        self.worker.take();
        self.events.take();
    }

    fn event(&mut self, value: E) {
        let Some(events) = self.events.as_mut() else {
            return;
        };
        if let Err(error) = events.sender.try_send(value) {
            if error.is_full() {
                events.overflow.store(true, Ordering::Release);
            }
            self.events.take();
        }
    }
}

impl<T: LinkType, E: LinkType, C: LinkType> Stream for RemoteStream<T, E, C> {
    type Item = Result<T>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        for _ in 0..8 {
            if this.cancelled.load(Ordering::Acquire) {
                this.finish();
                return Poll::Ready(None);
            }
            let Some(worker) = &this.worker else {
                return Poll::Ready(None);
            };
            if this.pending.is_none() {
                match worker.enqueue(RemoteClient::poll) {
                    Ok(receiver) => this.pending = Some(receiver),
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {
                        return Poll::Ready(Some(Err(err)))
                    }
                    Err(err) => {
                        this.finish();
                        return Poll::Ready(Some(Err(err)));
                    }
                }
            }
            let frame = match Pin::new(this.pending.as_mut().expect("submitted poll")).poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(frame)) => frame,
                Poll::Ready(Err(_)) => Err(ErrorKind::BrokenPipe.into()),
            };
            this.pending.take();
            if this.cancelled.load(Ordering::Acquire) {
                this.finish();
                return Poll::Ready(None);
            }
            match frame {
                Ok(Frame::Pending) => {}
                Ok(Frame::Event(bytes)) => match decode(&bytes) {
                    Ok(event) => this.event(event),
                    Err(err) => {
                        this.finish();
                        return Poll::Ready(Some(Err(err)));
                    }
                },
                Ok(Frame::Item(bytes)) => {
                    let item = decode(&bytes);
                    if item.is_err() {
                        this.finish();
                    }
                    return Poll::Ready(Some(item));
                }
                Ok(Frame::Done) => {
                    this.finish();
                    return Poll::Ready(None);
                }
                Ok(Frame::Failed(message)) => {
                    this.finish();
                    return Poll::Ready(Some(Err(io::Error::other(message))));
                }
                Err(err) => {
                    this.finish();
                    return Poll::Ready(Some(Err(err)));
                }
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

struct RemoteClient {
    client: ChannelClient,
    id: Option<StreamId>,
}

impl RemoteClient {
    fn id(&self) -> Result<StreamId> {
        self.id.clone().ok_or_else(|| ErrorKind::BrokenPipe.into())
    }

    fn poll(&mut self) -> Result<Frame> {
        if self.id.is_none() {
            return Ok(Frame::Done);
        }
        let frame = self.client.poll(self.id()?, POLL_MS)?;
        if matches!(frame, Frame::Done | Frame::Failed(_)) {
            self.id.take();
        }
        Ok(frame)
    }
}

impl Drop for RemoteClient {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let _ = self.client.cancel(id);
        }
    }
}

/// Send typed controls or asynchronously acknowledge a cooperative cancellation.
pub struct Controls<C> {
    worker: Weak<Worker<RemoteClient>>,
    cancelled: Arc<AtomicBool>,
    kind: PhantomData<fn(C)>,
}

impl<C: LinkType> Controls<C> {
    /// Return false if the remote control queue is currently full.
    pub async fn send(&self, value: C) -> Result<bool> {
        let encoded: Bytes = encode(&value)?;
        let pending = self
            .worker
            .upgrade()
            .ok_or(ErrorKind::BrokenPipe)?
            .enqueue(move |remote| remote.client.send(remote.id()?, encoded))?;
        pending.await.map_err(|_| ErrorKind::BrokenPipe)?
    }

    /// When acknowledged, the ID is closed. The cooperative job may still be unwinding.
    pub async fn cancel(&self) -> Result<()> {
        let cancelled = self.cancelled.clone();
        let pending = self
            .worker
            .upgrade()
            .ok_or(ErrorKind::BrokenPipe)?
            .enqueue(move |remote| {
                remote.client.cancel(remote.id()?)?;
                remote.id.take();
                cancelled.store(true, Ordering::Release);
                Ok(())
            })?;
        pending.await.map_err(|_| ErrorKind::BrokenPipe)?
    }
}

struct EventSender<E> {
    sender: mpsc::Sender<E>,
    overflow: Arc<AtomicBool>,
}

pub struct EventSubscription<E> {
    receiver: mpsc::Receiver<E>,
    overflow: Arc<AtomicBool>,
}

impl<E> Stream for EventSubscription<E> {
    type Item = Result<E>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match Pin::new(&mut this.receiver).poll_next(cx) {
            Poll::Ready(Some(event)) => Poll::Ready(Some(Ok(event))),
            Poll::Ready(None) if this.overflow.swap(false, Ordering::AcqRel) => {
                Poll::Ready(Some(Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "event subscription overflow",
                ))))
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<E> EventSubscription<E> {
    /// Await one callback at a time without running user code on the worker.
    pub async fn callback<F, Fut>(mut self, mut callback: F) -> Result<()>
    where
        F: FnMut(E) -> Fut,
        Fut: Future<Output = ()>,
    {
        while let Some(event) = self.next().await {
            callback(event?).await;
        }
        Ok(())
    }
}
