#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::time::Duration;

use futures::StreamExt;
use prebind_live::channel::ChannelService;
use prebind_live_example::{counter_server, Control, CounterStream, Run, COUNTER};

fn main() -> prebind::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => prebind::serve(ChannelService(counter_server()?)),
        [path, pin] => futures::executor::block_on(demo(
            path.into(),
            pin.to_str().ok_or(ErrorKind::InvalidInput)?.into(),
        )),
        _ => Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: live-stream [EXE PIN]",
        )),
    }
}

async fn demo(path: std::path::PathBuf, pin: String) -> prebind::Result<()> {
    let mut stream = CounterStream::connect(
        path,
        pin,
        Duration::from_secs(5),
        COUNTER,
        Run::Controlled,
        4,
    )
    .await?;
    let controls = stream.controls();
    let events = stream.subscribe(4)?;
    let receive = async {
        assert!(controls.send(Control::Next).await?);
        assert_eq!(stream.next().await.transpose()?, Some(1));
        assert!(controls.send(Control::Step(4)).await?);
        assert!(controls.send(Control::Next).await?);
        assert_eq!(stream.next().await.transpose()?, Some(5));
        assert!(controls.send(Control::Status).await?);
        assert!(controls.send(Control::Finish).await?);
        assert!(stream.next().await.transpose()?.is_none());
        Ok::<_, io::Error>(())
    };
    futures::try_join!(
        receive,
        events.callback(|event| async move { println!("event: {event:?}") })
    )?;
    println!("counter streamed 1, then 5 after an asynchronous control");
    Ok(())
}
