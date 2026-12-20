# Trust and containment

An application operator authorizes each artifact separately. Obtain pins
from a trusted local build or independently authenticated release information.
The same untrusted channel supplying a binary and its hash proves nothing.
Review dependencies and build scripts separately. A compromised host,
mutable dependency search path or compromised build input is out of scope.

| Boundary | Enforced in Link | Evidence | Inherited / not provided |
|---|---|---|---|
| Direct | Generated Rust signatures; no ABI conversion | Direct conformance and catalog tests | Rust type checking; no isolation, deadlines or wire checks |
| Installed client | Exact target, schema and generation; pinned executable at launch | Offline installation, failed update and tampering tests | Trusted project tree and Cargo build inputs. No signing service, download or automatic trust |
| Process | Versioned bounded frames, request validation, per-exchange timeout, close on malformed replies | Bad pins, invalid data, oversized requests, blocked writers, wrong replies and recovery tests | OS separates address spaces. Child inherits OS permissions; no filesystem/network sandbox or descendant cleanup |
| Native | Explicit unsafe opt-in, checked digest, caller buffers, bounded lengths | Pinned probe, short output, rejected pin and unwind tests | ABI, loader and all library code trusted. No protection from aborts, hangs, pointer misuse or malicious initialization |
| Wasm probe | Pinned bytes, empty linker, no imports, per-call fuel, memory limits | Wrong pin, oversized artifact, traps and failed growth | Relies on Wasmtime; no compiler RSS limit or guaranteed wall-time deadline |
| Resources | Session and generation checks, caps on stored objects and return sizes | Stale ID, image limits, SQLite, WAV and loopback tests | Handles are not credentials. No global CPU/RSS limit; callers must authorize URLs, SQL and files |
| Live | Candidate validation before swap, confirmed in-memory snapshots, bounded queues | Rejected migration, crash recovery and cancellation tests | No durable state or rollback of effects outside cloned state |

The 1 MiB frame cap is not a cap on all memory allocated by provider code,
deserializers or collections. A worker serializes its calls; dropping a future
cannot undo an operation already executing. A dropped runtime closes the pipe
and may kill its direct child. A provider crash does not prove that previously
issued commands were not applied. Never blindly retry a mutating operation.

The installer checks managed paths and pins; it cannot make arbitrary user
directories immutable between verification and OS loading. Keep provenance,
authorization and containment separate. Use the [native](native.md),
[resource](resources.md), [live](live.md) and [distribution](distribution.md)
guides for the specific assumptions and limits.
