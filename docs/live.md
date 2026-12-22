# Async clients and live Rust providers

For independent named modules, retained application-owned resources, and the
Rust-only watcher, see [modular reload](modules.md).

`prebind-live` works with the existing generated clients. `Worker::start` creates
and owns the client on a dedicated thread; the client need not implement `Send`.
The initialization call itself is synchronous.

```rust,ignore
let worker = prebind_live::Worker::start(16, move || {
    LiveClient::resolve(prebind::Runtime::spawn(&path, &pin, timeout)?)
})?;
worker.call(|client| client.command("increment".into())).await?;
let mut views = worker.stream(4, |client, emit| {
    for _ in 0..3 {
        client.command("increment".into())?;
        emit(client.view()?)?;
    }
    Ok(())
})?;
while let Some(view) = views.next().await {
    println!("{}", view?);
}
```

`call` queues work on first poll; a dropped future skips work that has not
started, but cannot undo an operation already running. `stream` queues a
producer immediately and delivers items as the producer emits them. A full
stream pauses the owner thread (and its queued work), not the executor.
Consume or drop it before awaiting another call to the same worker. Producers
must return promptly when `emit` reports an error. Dropping the worker wakes
blocked producers, discards pending work, and lets any in-flight call finish.
There is no general mechanism for interrupting arbitrary user closures.

Queue, stream, and subscription capacities are 1–1,024. A full work queue
returns `WouldBlock`. `subscribe(capacity)` receives `Event::Completed`,
`Event::Failed`, and `Event::Reloaded` when using `Worker<LiveHost>::reload`
or `recover`. An overflowing subscriber receives its buffered events,
`WouldBlock`, then EOF. Use the subscription as a stream or use
`subscription.callback(|event| ...)` on the consuming task.

## Stateful Rust logic

`#[prebind_live::state(version = 1)]` declares a Prebind DTO with a positive state
version; derive `Clone` for independent state. `#[prebind_live::hot]` on a
function such as `apply(&mut State, String) -> prebind::Result<()>` generates
`apply_hot()`. `#[prebind_live::view]` on `render(&State) -> prebind::Result<String>`
generates `render_view()`. Register with
`Module::new(state, apply_hot(), render_view())?`, optionally add
`.with_migration(migrate)`, and `prebind::serve(LiveService(module))`.

Commands are 1–4,096 bytes; JSON state snapshots and rendered views are each
strictly smaller than 256 KiB. Commands and restores commit only after the
candidate state is serializable and renders successfully. Handlers are for state
updates, not external effects: cloning cannot roll back files, network calls,
or mutations of shared state. Migrations run only for earlier versions.

`LiveHost::start(path, pin, timeout)` validates an explicitly pinned provider.
`reload(path, pin)` starts a candidate and restores the last confirmed state,
then validates its view and snapshot before replacing the old provider.
Failure leaves the old provider and generation alone. `recover()` relaunches
the last confirmed artifact and restores its last confirmed snapshot. A
successful replacement increments `generation()`. Snapshots are kept only in
host memory. This is not a sandbox: all providers run with the caller's rights.

## Run the examples

From the repository root, build the two providers independently and use each
command's `artifact=` and `sha256=` fields:

```sh
cargo prebind-build --manifest-path examples/live/Cargo.toml --bin live-v1
cargo prebind-build --manifest-path examples/live/Cargo.toml --bin live-v2
cargo run --locked -j2 -p prebind-live-example --bin live-host -- PATH1 PIN1 PATH2 PIN2
bun tooling/live.ts
```

The migration demo checks rollback on bad pins and rejected migrations, then
keeps the counter and label while switching its increment from one to two.
The Bun watcher keeps one `live-host` running and watches the local
`examples/live/src/bin/live-v1.rs` file. It sends successful builder artifacts
and their pins to that host over private JSON lines. Failed builds or restores
leave the current provider active. Only the fixed local source is rebuilt;
stdin accepts `increment`, `label TEXT`, `view`, `recover`, and `quit`, not
paths to binaries. EOF, Ctrl-C, or SIGTERM closes the host's stdin and lets it
shut down; an in-progress build is allowed to finish. The live watcher is
independent of the WebView development tooling.
