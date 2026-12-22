# Multiplexed Rust IPC

Multiplexing is separate from standard and Lite process IPC. Enable the
non-default `mux` feature in both the provider and the client:

```toml
[dependencies]
prebind = { path = "path/to/prebind/crates/prebind", features = ["mux"] }
```

Both ends also opt in at runtime: `prebind::mux::serve` and `prebind::mux::Pool::spawn`.
Passing a standard provider to `Pool` fails negotiation; the pool never falls back.
Standard clients and providers still use the original protocol 2 hello.

## Serve

Mark only independent, stateless exported functions as parallel:

```rust
#[prebind::exports(name = "math", version = 1, api = Math)]
pub mod math {
    #[prebind::export(concurrency = "parallel")]
    pub fn add(a: u64, b: u64) -> u64 {
        a.wrapping_add(b)
    }
}

fn main() -> prebind::Result<()> {
    prebind::mux::serve(
        || math::MathService(math::MathProvider),
        prebind::mux::ServeOptions {
            parallel: math::PREBIND_PARALLEL_METHODS,
            workers: 2,
            inflight: 16,
        },
    )
}
```

The generated allowlist is not used unless you pass it. The default permits
no parallel methods. The portable artifact records each explicit parallel
method; its absence means exclusive. Removing a parallel guarantee is a
breaking portable change. Resource constructors, operations and close
methods cannot be parallel in portable artifacts. A handwritten service
can supply an explicit allowlist, and must not include stateful operations.

The server owns one exclusive instance and one independent instance per
parallel worker. The author must ensure independent instances do not share
hidden mutable state or stateful handles through globals, files, or other
external resources. `prebind::mux::cancelled()` observes cancellation only on
the dispatch thread and only for the current call. In long jobs, check it
at appropriate interruption points. For example, returning
`std::io::ErrorKind::Interrupted` stops the rest of a typed batch.

## Call

```rust
use prebind::mux::{CallOptions, Config, Pool, Priority};

fn add_pair(provider: &std::path::Path, pin: &str) -> prebind::Result<(u64, u64)> {
    let pool = Pool::spawn(provider, pin, Config::default())?;
    let a = pool.submit::<u64>("add", (1u64, 2u64), CallOptions::default())?;
    let b = pool.submit::<u64>("add", (3u64, 4u64), CallOptions {
        priority: Priority::Interactive,
        ..CallOptions::default()
    })?;
    Ok((a.wait()?, b.wait()?))
}
```

`Pending<R>` can be awaited without an SDK executor dependency. For `submit`,
pass `()` for no arguments, or a tuple of arguments ordered alphabetically by
wire parameter name; the requested result type must match the method schema.
Alternatively, resolve a generated standard client with
`MathClient::resolve(pool.runtime()?)?` for declaration-order typed calls,
batch helpers and resource wrappers. A generated client still waits
synchronously; use separate clients or `submit` to overlap requests.

## Ordering, limits and failure

- Choose 1–8 processes and per-process queue and in-flight limits of
  1–64 each. The negotiated window may be smaller than requested. `submit`
  returns `WouldBlock` rather than waiting for queue space.
- Exclusive calls always use the primary process and run in FIFO order.
  Parallel work can run at the same time on independent instances, may
  complete out of order, and can use any configured child. On a child
  with both parallel queues nonempty, at most three interactive jobs pass
  normal work before a normal job is scheduled. This is not preemption.
- `cancel` and dropping a `Pending` stop waiting and request cooperative
  cancellation. Neither rolls back effects. Dispatched jobs keep their
  bounded slot until a reply or the deadline. A queued deadline fails
  locally; a deadline on a dispatched job closes and reaps that child and
  fails its outstanding calls. No jobs are retried, and dead children are
  not restarted automatically. Ordinary provider call errors are nonfatal.
- Negotiation uses bounded JSON messages identifying `prebind.mux.v1` and
  protocol 2. Calls and replies use MessagePack envelopes with 64-bit IDs
  around the existing typed v2 bodies. The envelope reserves 64 bytes of
  the existing 1 MiB frame. Unknown reply IDs or invalid frames close the
  offending child. Dynamic JSON calls are not supported through a pool.
- `stats()` reports the in-flight count, completed, failed and cancelled
  calls, framed bytes in both directions (including negotiation), and the
  highest queue size observed on any child.

Processes run with the caller's permissions. A SHA-256 pin verifies the
explicit executable, not its provenance or behavior. Use trusted builds in
immutable locations. Pool teardown reaps direct child processes; it is not
a process-tree sandbox or rollback mechanism.
