# Supervised process sessions and method metrics

Use `link::Supervisor` with the standard pinned process runtime when the
application should recover **between** calls after a provider exits:

```rust,no_run
use link::{Contract, RestartPolicy, Supervisor};
use std::{io, path::Path, time::Duration};

fn connect(exe: &Path, pin: &str, required: Contract) -> io::Result<Supervisor> {
    Supervisor::spawn(exe, pin, required, Duration::from_secs(5), RestartPolicy {
        max_restarts: 2,
        cooldown: Duration::from_secs(30),
    })
}
```

`with` supplies `&mut Runtime` and its session generation. If the child
is no longer available, `with` can try starting it once before invoking
the closure. Each attempt rechecks the original executable pin and
required contract; failed and successful attempts both count toward the
automatic budget. When it is exhausted, an unavailable session returns
`WouldBlock` until the cooldown measured from the last attempt has elapsed.
Set `max_restarts` to zero for explicit recovery only. `health()` only
checks whether the current child is alive. `restart()` explicitly bypasses
the breaker, replaces the child, and resets the budget on success.

A failure during a call is returned as-is. The closure and its requests are
never replayed, and an ordinary application error does not restart a live
child. A new successful handshake advances the generation. Session handles,
method IDs from a previous binding, and provider state should not be reused
across generations. Explicitly decide how to rebuild lost state; a call that
lost its connection may already have committed its side effects. The
supervisor does not sandbox the provider, discover alternate pins, or
provide exactly-once execution.

Call `runtime.observe()` to opt into metrics. Keep the returned handle to
read `snapshot()` for aggregate counts and framed IPC bytes, `methods()`
for per-method snapshots, or `to_json()` for both. Each dispatched request
counts once, including a typed batch. The per-method snapshots include
completed, failed, in-flight, total and maximum elapsed microseconds, and
noncumulative latency buckets with inclusive upper bounds of 10, 100,
1,000, 10,000, 100,000, and 1,000,000 microseconds plus an overflow bucket.
Unknown methods and rejected arguments are not dispatched and do not
appear. Metrics contain no argument or return values. A metrics handle
belongs to its runtime; call `observe()` again to observe a new supervised
session.
