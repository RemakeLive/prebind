# Trust and containment

An application operator authorizes each artifact separately. Obtain pins
from a trusted local build or independently authenticated release information.
The same untrusted channel supplying a binary and its hash proves nothing.
Review dependencies and build scripts separately. A compromised host,
mutable dependency search path or compromised build input is out of scope.

| Boundary | Enforced in Prebind | Evidence | Inherited / not provided |
|---|---|---|---|
| Direct | Generated Rust signatures; no ABI conversion | Direct conformance and catalog tests | Rust type checking; no isolation, deadlines or wire checks |
| Installed client | Exact target, schema and generation; pinned executable at launch | Offline installation, failed update and tampering tests | Trusted project tree and Cargo build inputs. Fetch is a separate explicit action requiring hashes and release attestations; never downloads automatically |
| Process | Versioned bounded frames, request validation, per-exchange timeout, close on malformed replies | Bad pins, invalid data, oversized requests, blocked writers, wrong replies and recovery tests | OS separates address spaces. Child inherits OS permissions; no filesystem/network sandbox or descendant cleanup |
| Native | Explicit unsafe opt-in, checked digest, caller buffers, bounded lengths | Pinned probe, short output, rejected pin and unwind tests | ABI, loader and all library code trusted. No protection from aborts, hangs, pointer misuse or malicious initialization |
| Wasm probe | Pinned bytes, empty linker, no imports, per-call fuel, memory limits | Wrong pin, oversized artifact, traps and failed growth | Relies on Wasmtime; no compiler RSS limit or guaranteed wall-time deadline |
| Resources | Session and generation checks, caps on stored objects and return sizes | Stale ID, image limits, SQLite, WAV and loopback tests | Handles are not credentials. No global CPU/RSS limit; callers must authorize URLs, SQL and files |
| Live | Candidate validation before swap, confirmed in-memory snapshots, bounded queues | Rejected migration, crash recovery and cancellation tests | No durable state or rollback of effects outside cloned state |
| [Multiplexed process](../concepts/mux.md) | Explicit capability/contract negotiation, bounded queues and workers, exclusive lane, deadlines, cooperative cancellation | Pinned out-of-order calls, FIFO, backpressure, malformed frames and reaping | Only explicitly marked methods use independent parallel workers. Cancel does not preempt, undo effects or clean up descendants |
| [Bulk](../guides/bulk.md) | Bound per-session handles and transfer lengths; validate exact offsets; Linux sharing uses a sealed direct-parent memfd with exact size and digest | Real typed chunking, resource cancellation, stale IDs and seal/digest checks | Portable by default; shared input requires opt-in at both ends and trusted local peers. No shared path or Windows shared mode |
| [Rust wrap](../guides/wrap.md) | Bounded static source parsing of locked local packages; no build or execution during analysis | Unsupported declarations, deterministic output and deliberately failing build-script fixture | Generated provider builds run normal Cargo code; review the source, adapter and resolved dependency graph before building |
| [Packages](../guides/packaging.md) | Native immutable staging destination, independently pinned index, exact tree, hashes, runtime generation and import inventory | Relocation, tampering, unexpected files and no development fallback | System libraries are not bundled, inspections do not prove provenance, opaque provider dependencies may be absent from the SBOM |
| [Runtime observation](../../examples/studio/README.md) | Opt-in per-session counters, byte counts and rolling latency; OS data reported only where available | Framed traffic, partial I/O and Studio native IPC checks | Local process metadata only. No metrics export, external analytics, hard global resource limits or substitute for audit logs |

The 1 MiB frame cap is not a cap on all memory allocated by provider code,
deserializers or collections. A worker serializes its calls; dropping a future
cannot undo an operation already executing. A dropped runtime closes the pipe
and may kill its direct child. A provider crash does not prove that previously
issued commands were not applied. Never blindly retry a mutating operation.

The installer checks managed paths and pins; it cannot make arbitrary user
directories immutable between verification and OS loading. Keep provenance,
authorization and containment separate. Use the [native](../guides/native-libraries.md),
[resource](../concepts/resources.md), [live](../concepts/modules-and-live-dev.md) and [distribution](../guides/distribution.md)
guides for the specific assumptions and limits.
