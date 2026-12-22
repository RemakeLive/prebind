# Releasing a Prebind contract

A portable artifact has three independent version fields: the artifact format,
the IPC protocol, and the library’s wire major (`#[prebind::library(version = 1)]`).
Its SemVer package version tracks releases of the API. A package release does
not change what an existing client asks the provider to negotiate.

```sh
cargo prebind export interface.rs MyApi 1.2.0 > current.json
cargo prebind diff previous.json current.json
cargo prebind compat previous.json current.json
cargo prebind explain PREBIND-E110
```

`diff` describes differences and exits nonzero for a breaking change, even
when that change is correctly versioned. `compat` validates both artifacts
and answers whether their declared versions permit the release:

| Change | Required version |
| --- | --- |
| Documentation or existing deprecation-note wording | No API change; a patch release is sufficient |
| Added methods or named types, or new deprecation warnings | Increase the package minor or major |
| Removed method/type, changed signature, field or variant shape, or removed resource lifecycle operation | Increase both the package major and the wire major |
| Changed service or generated trait name | New identity, not a compatible release |

Neither package precedence nor the wire major may go backward. SemVer
prerelease identifiers compare by precedence (`rc.10` is newer than `rc.2`);
build metadata does not affect it. Changes between prereleases on the same
major/minor still need a new minor for additions or a major and wire major for
breaks. The check does not certify an implementation’s semantics or authorize
its executable. An installed pinned update is stricter: it will not adopt any
breaking release, even a correctly versioned one.

## Deprecate before removing

Give callers a concrete replacement in a literal, single-line note of at
most 512 UTF-8 bytes. The old method remains callable and negotiated. Publish
the replacement explicitly; a note never creates an alias or forwards calls.

```rust
#[prebind::exports(name = "labels", version = 1, api = Labels)]
pub mod labels {
    #[prebind::export]
    pub fn label(run: u64) -> String { format!("run-{run}") }

    #[prebind::export]
    #[deprecated(note = "Use label instead")]
    pub fn old_label(run: u64) -> String { label(run) }
}
```

The same attribute works on library trait methods. Standard and Lite clients
preserve the warning on generated methods and helpers. Prefer leaving the old
name in a minor release before removing it in a breaking release. Clients
that compile with `-D warnings` may need to migrate sooner.

## Refresh a checkout-prepared provider

For example, WebView 1.1 adds `poll_action` while retaining wire major 1:

```sh
cargo prebind prepare webview --refresh
cargo prebind update webview
cargo prebind update webview --apply
cargo prebind check
```

Refresh rebuilds the allowlisted provider offline, checks the new contract
against the previous cached contract, checks the pinned executable, and
replaces only that host’s checkout-prepared mapping in `Prebind.toml`. It does
not replace GitHub release mappings or arbitrary pins, change `Cargo.toml`,
or install anything. The exact historical WebView 1.0 declarations are
recognized for migration from before the checkout marker existed. Like all
of `Prebind.toml`, that marker is trusted project metadata, not attestation.
Preview and apply still require cache verification. Use a separate provider
identity/deployment decision for breaking releases.

Historic tests keep hand-written protocol 2 hello and call bytes independent
from the SDK encoders. They test an old client against a newer provider,
subset negotiation in the other direction, and fail-closed binding when a
required method is missing. See [contracts](../concepts/providers-and-contracts.md) for wire shapes
and [distribution](../guides/distribution.md) for pins and project metadata.
