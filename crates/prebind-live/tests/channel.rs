#![forbid(unsafe_code)]

use std::io::ErrorKind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use prebind_live::channel::{request, Channel, ChannelServer, Producer, MAX_STREAMS};

#[test]
fn cancellation_counts_workers_until_the_cooperative_job_exits() -> prebind::Result<()> {
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let gate = release.clone();
    let (started, ready) = mpsc::channel();
    let completed = Arc::new(AtomicUsize::new(0));
    let count = completed.clone();
    let mut server = ChannelServer::new(
        "test",
        1,
        move |block, producer: &mut Producer<(), (), ()>| {
            if block {
                let token = producer.cancellation();
                started.send(()).unwrap();
                assert!(token.wait(Duration::from_secs(5)));
                let waiting = gate.0.lock().unwrap();
                let _ = gate
                    .1
                    .wait_timeout_while(waiting, Duration::from_secs(5), |open| !*open)
                    .unwrap();
                count.fetch_add(1, Ordering::Release);
            }
            Ok(())
        },
    )?;
    let schema = server.schema()?;
    for _ in 0..MAX_STREAMS {
        let id = server.open(request(&schema, &true)?, 1)?;
        ready
            .recv_timeout(Duration::from_secs(5))
            .expect("producer started");
        server.cancel(id)?;
    }
    let rejected = server.open(request(&schema, &false)?, 1);
    *release.0.lock().unwrap() = true;
    release.1.notify_all();
    assert!(matches!(rejected, Err(err) if err.kind() == ErrorKind::WouldBlock));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match server.open(request(&schema, &false)?, 1) {
            Ok(id) => {
                server.cancel(id)?;
                break;
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(err) => return Err(err),
        }
    }
    drop(server);
    assert_eq!(completed.load(Ordering::Acquire), MAX_STREAMS);
    Ok(())
}

#[test]
fn server_drop_wakes_joined_emitters_without_draining_queue() -> prebind::Result<()> {
    let (ready, started) = mpsc::channel();
    let (finish, stopped) = mpsc::channel();
    let mut server = ChannelServer::new(
        "test",
        1,
        move |(), producer: &mut Producer<u64, (), ()>| {
            producer.item(1)?;
            ready.send(()).unwrap();
            let result = producer.item(2);
            finish.send(result.as_ref().unwrap_err().kind()).unwrap();
            result
        },
    )?;
    let schema = server.schema()?;
    server.open(request(&schema, &())?, 1)?;
    started
        .recv_timeout(Duration::from_secs(5))
        .expect("producer filled queue");
    drop(server);
    assert_eq!(stopped.try_recv(), Ok(ErrorKind::Interrupted));
    Ok(())
}
