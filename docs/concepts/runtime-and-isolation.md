# Supervised process sessions and method metrics

## Watcher-owned dev sessions

For trusted local Lite and Micro apps, repeat `cargo prebind dev --persist NAME`
to keep up to eight installed provider processes across successful debug
rebuilds on Linux and Windows. Use an installed canonical name or alias;
two names resolving to the same provider are rejected. The watcher verifies
the installation on every candidate and gives each launched app one new
private local lease per selected provider over stdin. Each lease accepts
only the app's process ID and token. Multiple leases require a local Prebind
Lite SDK whose `Cargo.toml` advertises a sufficient integer `dev-lease-limit`
in `[package.metadata.prebind]`. If the SDK or capability cannot be identified,
select one provider or update the SDK. There is no public listener, registry,
or separate service.

Generated `with` uses the broker for each selected provider; each lease has
one active connection. `reset` closes that cached connection, not the
watcher's provider or any other lease. Explicit `connect` always starts a
fresh pinned provider, and unrelated providers continue using direct stdio.
`--once`, release watching, and Standard projects do not support `--persist`.
Normal runs and packages do not use leases.

A failed edit leaves the old app and leases running. A verified generation or
pin change replaces the whole selected set before launching the new app. If
a provider dies, its calls fail without replay; a later successful rebuild
replaces the unhealthy provider without restarting healthy peers. The watcher
revokes all old leases on app exit or replacement and reaps all providers
when the watch ends.

Provider state can outlive an app, but client memory and handles do not
migrate. Close resources explicitly and do not assume a handle survives a
generation change. This is a development convenience, not a sandbox or
isolation from code you run locally.

## Standard supervisor

Use `prebind::Supervisor` with the standard pinned process runtime when the
application should recover **between** calls after a provider exits:

```rust,no_run
use prebind::{Contract, RestartPolicy, Supervisor};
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

With `with`, a failure during a call is returned as-is. The closure and its
requests are never replayed, and an ordinary application error does not
restart a live child. A new successful handshake advances the generation. Session handles,
method IDs from a previous binding, and provider state should not be reused
across generations. Explicitly decide how to rebuild lost state; a call that
lost its connection may already have committed its side effects. The
supervisor does not sandbox the provider, discover alternate pins, or
provide exactly-once execution.

## Linux address-space limit

Use `Supervisor::spawn_limited(exe, pin, required, timeout, policy, bytes)`
to set both the soft and hard virtual address-space limits on a pinned
provider. The same limit applies to every replacement, including an
automatic retry. Prebind checks the executable pin first and invokes the
trusted util-linux `/usr/bin/prlimit` by absolute path on Linux. If the
tool is missing or cannot apply the limit, startup fails rather than
launching without the limit. Non-Linux platforms do not support this
option. Zero and the unlimited sentinel are not valid limits.

The limit constrains virtual address space, not resident memory (RSS).
Even a provider with a small RSS may need substantial address space for
its libraries, thread stacks, or mappings; too low a limit can prevent
startup. This is not a sandbox and does not change what the executable
is otherwise permitted to do.

## Linux process isolation

For a Standard runtime, opt in with
`Runtime::spawn_isolated(exe, pin, timeout)`. Prebind checks the executable pin
and starts the provider through the trusted `/usr/bin/bwrap`. The provider
still uses the ordinary framed stdin/stdout protocol and call deadlines.
The sandbox requires Linux namespace support and permission to create the
namespaces. If Bubblewrap is missing, setup fails, or the provider cannot
start inside it, the call fails without falling back to direct execution.

The provider starts in a private `/tmp` with an empty environment, a
minimal `/dev`, and no access to the host network, including host loopback.
It can read `/usr`, the system library directories that exist (`/lib` and
`/lib64`), and its pinned executable mounted at `/provider`. It does not
see the host's `/home`, `/etc`, `/proc`, or temporary files. This does not
support desktop providers or programs that need host services or libraries
outside the mounted paths. It does not impose resource quotas or replace
trust in the host kernel, Bubblewrap, or system files. As with a normal
pin, keep the executable in a trusted location between verification and
launch.

## Windows process isolation

`Runtime::spawn_isolated(exe, pin, timeout)` also works with the Standard
SDK's opt-in `windows-isolation` feature on Windows 10 / Server 2016 or
newer. Prebind verifies the pin, stages only the executable in a private
directory under the caller's trusted `LOCALAPPDATA`, checks the copied bytes,
and grants a new AppContainer read and execute access to those staged paths
only. The original executable, its directory, and other host paths do not
receive access grants. Use a standalone `.exe` with no adjacent DLLs or
resources.

The process starts with an empty environment, private stdin/stdout, no
inherited stderr, and no AppContainer network or device capabilities. A
kill-on-close job permits one process and caps its committed memory at
512 MiB. Dropping the runtime or closing its transport on a handshake or
call failure terminates the job. The stage and owned profile are cleaned
up after the process exits. Setup or launch errors never fall back to
direct execution.

This is a standard AppContainer, not a Less Privileged AppContainer:
Windows resources already accessible to all application packages can
remain visible. Do not configure loopback exemptions or rely on it for
desktop providers or host integrations. This is not a separate user
account or a substitute for trusting Windows and the host configuration.
Without the opt-in feature on Windows, and on targets other than Windows
and Linux, the call returns `Unsupported`.

## Caller-driven probes and retry

If the provider advertises a reviewed `ping` method with no arguments and a
unit result, call it on your own timer or when a request needs a liveness
check:

```rust
fn probe_on_tick(supervisor: &mut prebind::Supervisor) -> std::io::Result<()> {
    supervisor.heartbeat("ping")
}
```

Unlike `health()`, `heartbeat` checks whether the child can answer a request,
subject to the normal call deadline. It never starts a child, retries, or
schedules a probe on its own. The signature does not guarantee that a
method is safe to call; only probe a method you explicitly trust.

For a stateless, repeatable operation, opt into `with_idempotent_retry`:

```rust
fn fetch_status(supervisor: &mut prebind::Supervisor) -> std::io::Result<prebind::Value> {
    supervisor.with_idempotent_retry(|runtime, _generation| {
        runtime.call("status", prebind::json!({}))
    })
}
```

This assumes `status` is a reviewed read-only call. If the closure returns
a connection error and the child is no longer running, the supervisor can
restart it and invoke the closure once more, subject to its normal restart
budget. If the pin check or breaker blocks recovery, there is no second
invocation. Do not reuse handles or method IDs from a previous session, or
perform side effects outside the operation. A lost reply does not prove
that the provider never executed the first call.

## Metrics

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

Call `metrics.trace_calls(Some(1_000))` to keep timings for calls that take
at least one millisecond, or use `Some(0)` for every call. Tracing is off by
default. The buffer keeps the newest 32 matches, including successes and
failures. `metrics.drain_traces()` removes and returns those records in
completion order, oldest first. Changing the threshold or disabling
tracing with `trace_calls(None)` clears the buffer. Records contain only
the method name, elapsed microseconds, and outcome.

Use `metrics.otlp_json()` for an OTLP/HTTP JSON metrics request body.
Serialize it and send it with `Content-Type: application/json` to your own
collector's `/v1/metrics` endpoint. Prebind does not send it, schedule exports,
or configure the collector. The payload contains cumulative per-method
duration histograms and failure counts. Counters reset when you enable
observation on a new runtime session, not when you export or drain traces.
