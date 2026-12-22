#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use futures::executor::block_on;
use futures::StreamExt;
use prebind_live::{Event, LiveClient, LiveHost, Worker};

const WAIT: Duration = Duration::from_secs(5);

fn artifact(name: &str) -> io::Result<(PathBuf, String)> {
    let path = PathBuf::from(match name {
        "first" => env!("CARGO_BIN_EXE_live-v1"),
        "second" => env!("CARGO_BIN_EXE_live-v2"),
        "crash" => env!("CARGO_BIN_EXE_live-fixture"),
        _ => unreachable!(),
    });
    let pin = prebind::digest(&path)?;
    Ok((path, pin))
}

#[test]
fn pinned_reload_migrates_and_reroutes_without_accepting_bad_or_older_artifacts() -> io::Result<()>
{
    let (first, first_pin) = artifact("first")?;
    let (second, second_pin) = artifact("second")?;
    let mut host = LiveHost::start(&first, &first_pin, WAIT)?;
    host.command("label ".into())?;
    host.command("increment".into())?;
    let confirmed = host.confirmed().clone();
    assert!(host
        .reload(&second, &second_pin)
        .unwrap_err()
        .to_string()
        .contains("non-empty label"));
    assert_eq!(host.confirmed(), &confirmed);
    assert_eq!(host.view()?, "v1 : 1");
    assert_eq!(host.generation(), 1);
    host.command("label restored".into())?;
    let wrong = if second_pin.starts_with('0') {
        "1"
    } else {
        "0"
    };
    assert_eq!(
        host.reload(&second, &format!("{wrong}{}", &second_pin[1..]))
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(host.view()?, "v1 restored: 1");
    host.reload(&second, &second_pin)?;
    assert_eq!(host.generation(), 2);
    assert_eq!(host.confirmed().version, 2);
    assert_eq!(host.view()?, "v2 restored: 1");
    assert!(host.reload(&first, &first_pin).is_err());
    host.command("increment".into())?;
    assert_eq!(host.view()?, "v2 restored: 3");
    Ok(())
}

#[test]
fn recovery_replays_only_confirmed_state_and_emits_a_typed_event() -> io::Result<()> {
    let (path, pin) = artifact("crash")?;
    let worker = Worker::start(4, move || LiveHost::start(&path, &pin, WAIT))?;
    let mut events = worker.subscribe(8)?;
    block_on(async {
        worker.call(|host| host.command("increment".into())).await?;
        assert_eq!(events.next().await.unwrap()?, Event::Completed);
        assert!(worker
            .call(|host| host.command("failure".into()))
            .await
            .is_err());
        assert!(matches!(
            events.next().await.unwrap()?,
            Event::Failed { .. }
        ));
        assert!(worker
            .call(|host| host.command("crash".into()))
            .await
            .is_err());
        assert!(matches!(
            events.next().await.unwrap()?,
            Event::Failed { .. }
        ));
        worker.recover().await?;
        assert_eq!(
            events.next().await.unwrap()?,
            Event::Reloaded {
                generation: 2,
                version: 1,
                recovered: true
            }
        );
        assert_eq!(worker.call(LiveHost::view).await?, "1");
        worker.call(|host| host.command("increment".into())).await?;
        assert_eq!(worker.call(LiveHost::view).await?, "2");
        Ok(())
    })
}

#[test]
fn streams_incremental_generated_calls_and_emits_reload_events() -> io::Result<()> {
    let (path, pin) = artifact("first")?;
    let mut stream_proof = Vec::new();
    let client_worker = Worker::start(2, {
        let (path, pin) = (path.clone(), pin.clone());
        move || LiveClient::resolve(prebind::Runtime::spawn(Path::new(&path), &pin, WAIT)?)
    })?;
    let (ack, released) = mpsc::sync_channel(1);
    let mut stream = client_worker.stream(1, move |client, emit| {
        client.command("increment".into())?;
        emit(client.view()?)?;
        released.recv_timeout(WAIT).map_err(io::Error::other)?;
        client.command("increment".into())?;
        emit(client.view()?)
    })?;
    block_on(async {
        stream_proof.push(stream.next().await.unwrap()?);
        ack.send(()).unwrap();
        stream_proof.push(stream.next().await.unwrap()?);
        assert!(stream.next().await.is_none());
        Ok::<_, io::Error>(())
    })?;
    assert_eq!(stream_proof, ["v1 counter: 1", "v1 counter: 2"]);

    let worker = Worker::start(2, move || LiveHost::start(&path, &pin, WAIT))?;
    let mut events = worker.subscribe(2)?;
    let (path, pin) = artifact("second")?;
    block_on(async {
        worker.reload(path, pin).await?;
        assert_eq!(
            events.next().await.unwrap()?,
            Event::Reloaded {
                generation: 2,
                version: 2,
                recovered: false
            }
        );
        Ok(())
    })
}
