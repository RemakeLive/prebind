# Bounded bulk transfers

`prebind_live::bulk` runs a byte-buffer transform in one explicitly pinned
provider. It uses the ordinary `bulk` v1 Prebind library over protocol 2, not
multiplexing, and never sends local file paths. Build a fixture offline:

```sh
CARGO_NET_OFFLINE=true cargo prebind build --manifest-path examples/live/Cargo.toml --bin live-bulk
# Or use --bin live-bulk-gzip for the portable gzip transform.
```

Pass the displayed `artifact` and its independently trusted `sha256` to
`Session::spawn`:

```rust
use std::{path::Path, time::Duration};
use prebind_live::bulk::{Buffer, Policy, Session};

fn transfer(provider: &Path, pin: &str, input: &Path) -> prebind::Result<()> {
    let input = Buffer::from_file(input)?;
    let mut session = Session::spawn(provider, pin, Duration::from_secs(10), Policy::Portable)?;
    let mut output = Vec::new();
    session.transfer(input.as_ref(), &mut output)?;
    Buffer::from_bytes(&output)?.save(Path::new("new-output.bin"))
}
```

`Buffer::save` creates a new file and never overwrites an existing path.
Reusing the session and output vector amortizes frame and output allocations.
Small inline calls borrow input; medium inline calls reuse output storage.
The engine declares the largest input it can accept inline (up to 512 KiB),
and inline output is capped at 768 KiB. Other portable calls use exact
64 KiB chunks except for the final remainder. `Session::begin` exposes
manual upload/download and explicit `cancel` when the caller needs control
between chunks.

The provider allows one active handle, at most 32 MiB of input and
32 MiB of output, plus bounded per-call buffers. It checks every ID, phase,
length and offset. IDs include an independent session nonce; a restarted
provider cannot reuse old handles. Dropping a transfer attempts cancellation;
unacknowledged cleanup closes the session. `transfer` replaces the output
only after success. A transport deadline applies to each IPC call, not the
whole transfer. Cancellation releases a lease; it does not preempt a running
transform, undo engine effects or retry a request.

To serve your own transform, implement `Engine::transform(&mut self, &[u8],
&mut Output)` and call `bulk::serve(engine, Policy::Portable)`. `Output`
implements `Write` and rejects writes beyond the limit. An engine remains
responsible for its own working memory and side effects.

## Linux shared input

Use `Policy::Shared` on the client **and** opt in when constructing the
provider. The Linux identity fixture accepts both explicit policies; gzip
accepts portable only. Shared sessions send each input as a sealed memfd,
including empty and small values. The receiver derives its parent PID from
the OS, opens only that parent's numeric descriptor through `/proc`, and
checks regular file type, all four required seals, exact length and SHA-256
before transforming. The sender keeps the descriptor open through the
acknowledgement. Output still uses typed chunks. The provider reads the input
into memory; this is neither zero-copy nor a file-serving interface.

Linux requires memfd seals and permission to open the direct parent's
descriptors via `/proc`. An unavailable capability or a permission error
does not fall back to portable upload. Select `Policy::Portable` yourself
when needed. Windows uses portable chunks: the available `windows-sys`
mapping and handle APIs are raw FFI, and a read-only mapping alone cannot
prove that the backing data has no writable aliases. The SDK does not offer
shared memory on Windows or use unsafe code for this transfer.

## Local control

Run `cargo run --release --locked --offline -j2 -p prebind-builder -- bench bulk EXE PIN --shared`
against the identity provider on Linux. Omit `--shared` for portable only.
The [Linux sample](../../results/optimization/bulk.json) used release binaries
on x86_64 GNU, three pairs of sessions alternating the first policy, two
warmups and ten timed round trips per size per session. The input changes
on each iteration; byte equality is checked outside the timed section.
At 1 MiB the portable / sealed medians were 3.01 / 4.57 ms, and at 8 MiB
21.53 / 30.54 ms. The sealed input did not win at any measured size,
so automatic selection stays portable. Input and output both count towards
latency. Identity fixture SHA-256 (not authorization):
`865569feaf4766fc86827d6f5e69d805226c8806bdb807696f4878a6110583d7`.
