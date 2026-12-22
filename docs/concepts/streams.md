# Typed IPC streams

`prebind_live::channel` adds pull-based streaming to Prebind protocol 2 without
changing framing or existing services. A trusted pinned process exposes a
`ChannelService(ChannelServer::new(name, major, handler)?)`. Each handler
gets its own worker thread and a typed `Producer<Item, Event, Control>`.
The caller gets a `RemoteStream<Item, Event, Control>` implementing
`futures::Stream<Item = prebind::Result<Item>>`, plus a separate control handle.

## Run the counter example

From the repository root:

```sh
cargo prebind build --manifest-path examples/live/Cargo.toml --bin live-stream
cargo run --locked --offline -j2 -p prebind-live-example --bin live-stream -- EXE PIN
```

Substitute the reviewed `artifact=` path for `EXE` and its independently
authorized `sha256=` for `PIN`. The demo receives `1`, changes the step
over IPC, then receives `5` and exits. The same binary with no arguments is
the stdio provider.

```rust
use futures::StreamExt;
use prebind_live_example::{Control, CounterStream, Run, COUNTER};

let mut stream = CounterStream::connect(path, pin, timeout, COUNTER, Run::Controlled, 4).await?;
let controls = stream.controls();
let events = stream.subscribe(4)?;
let items = async {
    assert!(controls.send(Control::Next).await?);
    assert_eq!(stream.next().await.transpose()?, Some(1));
    controls.cancel().await?;
    assert!(stream.next().await.is_none()); // Close the local event subscription.
    Ok::<_, std::io::Error>(())
};
futures::try_join!(items, events.callback(|event| async move { println!("{event:?}") }))?;
```

Applications define their own owned `LinkType` request, item, event and
control types and pick a stream service name and major. Before starting a
job, both ends require the same normalized structural schema for all four
roles, plus the stream schema codec version. A raw client must include
the descriptor in `open`; reading `schema` alone does not authorize an
incompatible request. Inner values are bounded, exact MessagePack. There
are no Rust type names or function pointers on the wire.

## Backpressure, cancellation, and limits

- Each `RemoteStream` owns one child and a worker. An idle remote poll
  waits up to 25 ms; the protocol allows at most 100 ms per poll. Controls
  queue between polls. This is not unsolicited push or wire multiplexing;
  do not batch channel calls. Opening and calls run off the async executor.
- Each provider accepts at most eight streams, each with 1–16 queued output
  items/events and a separate 1–16 controls. Payloads are at most 64 KiB
  each and descriptors at most 8 KiB. The producer blocks on a full
  output queue; controls report `Ok(false)` when their remote queue is full.
  A saturated client worker reports `WouldBlock` without sending the call.
- Polling `next()` drives event delivery. A subscriber can consume its
  bounded queue directly or register an async callback. If it falls behind,
  the subscriber receives its buffered events, one `WouldBlock` error,
  then EOF; the item stream is unaffected. Drive events and items
  concurrently if callbacks must run before the next item.
- `cancel().await` acknowledges invalidation of the stream ID and wakes
  blocked producers. It does not acknowledge that arbitrary provider code
  has finished, or undo any work. The provider retains a cancelled job in
  its slot budget until it exits, and shutdown joins cooperative workers.
  Handlers should check `Producer::cancellation()` in long-running loops.
  Dropping the consumer schedules a best-effort cancel on the owner thread
  and drops the child; control handles do not keep it alive.

Providers run with normal OS permissions. The queue budgets do not limit
memory allocated by handlers and this is not a sandbox or preemption API.
