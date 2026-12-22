#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use futures::{executor::block_on, StreamExt};
use prebind_live::channel::{
    request, schema, ChannelClient, Frame, RemoteStream, StreamId, MAX_PAYLOAD, MAX_STREAMS,
};
use prebind_live_example::{Control, CounterStream, Event, Run, COUNTER};

const TIMEOUT: Duration = Duration::from_secs(5);

fn executable() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_live-stream"))
}

fn raw() -> prebind::Result<ChannelClient> {
    let path = executable();
    ChannelClient::resolve(prebind::Runtime::spawn(
        path,
        &prebind::digest(path)?,
        TIMEOUT,
    )?)
}

async fn remote(run: Run, capacity: u16) -> prebind::Result<CounterStream> {
    let path = executable();
    CounterStream::connect(
        path.into(),
        prebind::digest(path)?,
        TIMEOUT,
        COUNTER,
        run,
        capacity,
    )
    .await
}

fn encode<T: prebind::LinkType>(value: &T) -> prebind::Result<prebind::Bytes> {
    prebind::binary::encode_value(value, MAX_PAYLOAD).map(prebind::Bytes)
}

fn open(client: &mut ChannelClient, run: Run, capacity: u16) -> prebind::Result<StreamId> {
    let descriptor = client.schema()?;
    client.open(request(&descriptor, &run)?, capacity)
}

fn frame(client: &mut ChannelClient, id: &StreamId) -> prebind::Result<Frame> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let frame = client.poll(id.clone(), 25)?;
        if frame != Frame::Pending {
            return Ok(frame);
        }
        assert!(Instant::now() < deadline, "timed out waiting for frame");
    }
}

fn stats(client: &mut ChannelClient) -> prebind::Result<(u64, u64)> {
    let id = open(client, Run::Inspect, 1)?;
    let Frame::Event(event) = frame(client, &id)? else {
        return Err(io::Error::other("missing stats event"));
    };
    let Event::Stats {
        attempted,
        cancelled,
    } = prebind::binary::decode_value(event.as_ref(), MAX_PAYLOAD)?
    else {
        return Err(io::Error::other("unexpected event"));
    };
    assert_eq!(frame(client, &id)?, Frame::Done);
    Ok((attempted, cancelled))
}

#[test]
fn ipc_items_are_incremental_and_controls_run_while_next_is_pending() -> prebind::Result<()> {
    block_on(async {
        let mut stream = remote(Run::Controlled, 16).await?;
        let controls = stream.controls();
        let events = stream.subscribe(4)?;
        let recorded = RefCell::new(Vec::new());
        let receive = async {
            let mut next = stream.next();
            assert!(futures::poll!(&mut next).is_pending());
            assert!(controls.send(Control::Next).await?);
            assert_eq!(next.await.transpose()?, Some(1));
            assert!(controls.send(Control::Pause).await?);
            assert!(controls.send(Control::Next).await?);
            assert!(controls.send(Control::Status).await?);
            assert!(controls.send(Control::Step(9)).await?);
            assert!(controls.send(Control::Resume).await?);
            assert!(controls.send(Control::Next).await?);
            assert_eq!(stream.next().await.transpose()?, Some(10));
            assert!(controls.send(Control::Finish).await?);
            assert!(stream.next().await.is_none());
            Ok::<_, io::Error>(())
        };
        futures::try_join!(
            receive,
            events.callback(|event| {
                recorded.borrow_mut().push(event);
                futures::future::ready(())
            })
        )?;
        assert!(matches!(
            recorded.into_inner().as_slice(),
            [
                Event::Ready(_),
                Event::Status {
                    count: 1,
                    paused: true
                }
            ]
        ));
        Ok(())
    })
}

#[test]
fn ipc_backpressure_stalls_producer_and_cancel_wakes_it_for_reuse() -> prebind::Result<()> {
    let mut client = raw()?;
    let eager = open(&mut client, Run::Eager, 1)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (attempted, cancelled) = stats(&mut client)?;
        assert!(attempted <= 2 && cancelled == 0);
        if attempted == 2 {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stats(&mut client)?, (2, 0));
    assert_eq!(frame(&mut client, &eager)?, Frame::Item(encode(&0_u64)?));
    client.cancel(eager.clone())?;
    assert!(client.poll(eager.clone(), 0).is_err());
    assert!(client.send(eager.clone(), encode(&Control::Next)?).is_err());
    assert!(client.cancel(eager).is_err());
    let deadline = Instant::now() + TIMEOUT;
    while stats(&mut client)?.1 == 0 {
        assert!(
            Instant::now() < deadline,
            "blocked emitter did not see cancellation"
        );
        thread::sleep(Duration::from_millis(5));
    }

    let waiting = open(&mut client, Run::Controlled, 1)?;
    assert!(matches!(frame(&mut client, &waiting)?, Frame::Event(_)));
    assert_eq!(client.poll(waiting.clone(), 10)?, Frame::Pending);
    client.cancel(waiting)?;
    let deadline = Instant::now() + TIMEOUT;
    while stats(&mut client)?.1 < 2 {
        assert!(
            Instant::now() < deadline,
            "waiting control loop did not see cancellation"
        );
        thread::sleep(Duration::from_millis(5));
    }

    let failed = open(&mut client, Run::Fail, 1)?;
    assert_eq!(
        frame(&mut client, &failed)?,
        Frame::Failed("counter fixture failed".into())
    );
    assert_eq!(stats(&mut client)?.1, 2);
    Ok(())
}

#[test]
fn raw_rejects_invalid_envelopes_controls_limits_and_foreign_ids() -> prebind::Result<()> {
    let mut client = raw()?;
    let descriptor = client.schema()?;
    let wrong = schema::<Run, u32, Event, Control>(COUNTER.0, COUNTER.1)?;
    let valid = request(&descriptor, &Run::Eager)?;
    let oversized_body = request(&descriptor, &Run::Eager)?;
    let mut oversized = oversized_body.0;
    oversized.resize(2 + descriptor.0.len() + MAX_PAYLOAD + 1, 0);
    let mut trailing = valid.0.clone();
    trailing.push(0);
    for envelope in [
        request(&wrong, &Run::Eager)?,
        request(&descriptor, &77_u32)?,
        trailing.into(),
        oversized.into(),
        vec![0xff, 0xff, 1].into(),
    ] {
        assert!(client.open(envelope, 1).is_err());
    }
    assert!(client.open(valid, 17).is_err());
    assert_eq!(stats(&mut client)?, (0, 0));

    let mut other = raw()?;
    let foreign = open(&mut other, Run::Controlled, 1)?;
    assert!(client.poll(foreign.clone(), 0).is_err());
    other.cancel(foreign)?;
    let active = (0..MAX_STREAMS)
        .map(|_| open(&mut client, Run::Eager, 1))
        .collect::<prebind::Result<Vec<_>>>()?;
    assert!(open(&mut client, Run::Controlled, 1).is_err());
    let id = active[0].clone();
    assert!(client.poll(id.clone(), 101).is_err());
    assert!(client.send(id.clone(), encode(&true)?).is_err());
    assert!(client
        .send(id.clone(), vec![0; MAX_PAYLOAD + 1].into())
        .is_err());
    assert!(client.send(id.clone(), encode(&Control::Status)?)?);
    assert!(!client.send(id, encode(&Control::Next)?)?);
    for id in active {
        client.cancel(id)?;
    }
    Ok(())
}

#[test]
fn async_schema_and_event_limits_fail_closed_and_drop_closes_child() -> prebind::Result<()> {
    block_on(async {
        let path = executable();
        let mismatch = RemoteStream::<u32, Event, Control>::connect(
            path.into(),
            prebind::digest(path)?,
            TIMEOUT,
            COUNTER,
            Run::Controlled,
            4,
        )
        .await;
        assert!(matches!(mismatch, Err(err) if err.to_string().contains("schema mismatch")));

        let mut stream = remote(Run::Controlled, 4).await?;
        let controls = stream.controls();
        let mut events = stream.subscribe(1)?;
        assert!(stream.subscribe(1).is_err());
        assert!(controls.send(Control::Status).await?);
        assert!(controls.send(Control::Next).await?);
        assert_eq!(stream.next().await.transpose()?, Some(1));
        #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
        let Some(Event::Ready(pid)) = events.next().await.transpose()?
        else {
            return Err(io::Error::other("missing ready event"));
        };
        assert!(
            matches!(events.next().await, Some(Err(err)) if err.kind() == ErrorKind::WouldBlock)
        );
        assert!(events.next().await.is_none());
        drop(stream);
        assert!(
            matches!(controls.send(Control::Next).await, Err(err) if err.kind() == ErrorKind::BrokenPipe)
        );
        #[cfg(target_os = "linux")]
        {
            let proc = format!("/proc/{pid}");
            let deadline = Instant::now() + TIMEOUT;
            while Path::new(&proc).exists() {
                assert!(
                    Instant::now() < deadline,
                    "dropped stream did not reap child"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }

        let mut stream = remote(Run::Eager, 1).await?;
        stream.controls().cancel().await?;
        assert!(stream.next().await.is_none());
        Ok(())
    })
}
