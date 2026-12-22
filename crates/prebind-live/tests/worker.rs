#![forbid(unsafe_code)]

use std::cell::Cell;
use std::io::{self, ErrorKind};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use futures::executor::block_on;
use futures::{poll, StreamExt};
use prebind_live::{Event, Worker};

const WAIT: Duration = Duration::from_secs(3);

#[test]
fn owns_non_send_client_and_calls_back_on_the_consumer() -> io::Result<()> {
    let worker = Worker::start(2, || Ok(Rc::new(Cell::new(0))))?;
    let events = worker.subscribe(2)?;
    block_on(worker.call(|count| {
        count.set(19);
        Ok(())
    }))?;
    assert_eq!(block_on(worker.call(|count| Ok(count.get())))?, 19);
    drop(worker);
    let mut received = Vec::new();
    block_on(events.callback(|event| received.push(event)))?;
    assert_eq!(received, [Event::Completed, Event::Completed]);
    Ok(())
}

#[test]
fn cancels_pending_jobs_and_reports_a_full_work_queue() -> io::Result<()> {
    let worker = Worker::start(1, || Ok(0))?;
    let (started, running) = mpsc::sync_channel(1);
    let (release, blocked) = mpsc::sync_channel(1);
    block_on(async {
        let mut active = Box::pin(worker.call(move |counter| {
            started.send(()).unwrap();
            blocked.recv_timeout(WAIT).unwrap();
            *counter += 1;
            Ok(())
        }));
        assert!(poll!(&mut active).is_pending());
        running.recv_timeout(WAIT).unwrap();
        let mut pending = Box::pin(worker.call(|counter| {
            *counter += 100;
            Ok(())
        }));
        assert!(poll!(&mut pending).is_pending());
        assert_eq!(
            worker.call(|_| Ok(())).await.unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        drop(pending);
        release.send(()).unwrap();
        active.await
    })?;
    let total = (0..100)
        .find_map(|_| {
            let result = block_on(worker.call(|counter| Ok(*counter)));
            if matches!(&result, Err(e) if e.kind() == ErrorKind::WouldBlock) {
                std::thread::sleep(Duration::from_millis(1));
                None
            } else {
                Some(result)
            }
        })
        .expect("canceled pending slot drained")?;
    assert_eq!(total, 1);
    Ok(())
}

#[test]
fn a_slow_subscriber_gets_an_explicit_overflow_then_eof() -> io::Result<()> {
    let worker = Worker::start(2, || Ok(()))?;
    let mut slow = worker.subscribe(1)?;
    drop(worker.subscribe(1)?);
    let mut fast = worker.subscribe(4)?;
    block_on(async {
        worker.call(|_| Ok(())).await?;
        let failure = worker
            .call(|_| Err::<(), _>(ErrorKind::InvalidInput.into()))
            .await;
        assert_eq!(failure.unwrap_err().kind(), ErrorKind::InvalidInput);
        assert_eq!(slow.next().await.unwrap()?, Event::Completed);
        assert_eq!(
            slow.next().await.unwrap().unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert!(slow.next().await.is_none());
        assert_eq!(fast.next().await.unwrap()?, Event::Completed);
        assert!(matches!(
            fast.next().await.unwrap()?,
            Event::Failed {
                kind: ErrorKind::InvalidInput,
                ..
            }
        ));
        Ok(())
    })
}

struct OnDrop(mpsc::SyncSender<()>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

#[test]
fn owner_shutdown_unblocks_a_backpressured_stream() -> io::Result<()> {
    let (dropped, closed) = mpsc::sync_channel(1);
    let worker = Worker::start(1, || Ok(OnDrop(dropped)))?;
    let (started, filling) = mpsc::sync_channel(1);
    let mut stream = worker.stream(1, move |_, emit| {
        emit(1)?;
        started.send(()).unwrap();
        emit(2)?;
        emit(3)
    })?;
    filling.recv_timeout(WAIT).unwrap();
    drop(worker);
    closed.recv_timeout(WAIT).unwrap();
    assert_eq!(block_on(stream.next()).unwrap()?, 1);
    assert!(block_on(stream.next()).is_none());
    Ok(())
}

#[test]
fn dropping_a_stream_releases_the_owner_for_queued_calls() -> io::Result<()> {
    let worker = Worker::start(1, || Ok(()))?;
    let (started, filling) = mpsc::sync_channel(1);
    let stream = worker.stream(1, move |_, emit| {
        emit(1)?;
        started.send(()).unwrap();
        for n in 2..10_000 {
            emit(n)?;
        }
        panic!("the producer should observe a disconnected receiver");
    })?;
    filling.recv_timeout(WAIT).unwrap();
    drop(stream);
    assert_eq!(block_on(worker.call(|_| Ok(42)))?, 42);
    Ok(())
}
