# Persistent resource provider

Build the provider from the repo root. Pass the `artifact=` path and
`sha256=` pin from this trusted local build to the standalone demo:

```sh
cargo prebind-build --manifest-path examples/resources/provider/Cargo.toml
cargo run --manifest-path examples/resources/app/Cargo.toml --locked -j2 -- PATH PIN
cargo test --manifest-path examples/resources/provider/Cargo.toml --locked -j2
```

The app depends only on `prebind-resources` and its lightweight Prebind SDK
dependencies. The separately built process owns SQLite, regex, PNG, WAV,
and HTTP engines. `prebind_resources::connect(path, pin)` negotiates the
`resources` v1 contract. Use `Database::open`, `Regex::compile`,
`Image::load`, or `Audio::load` with a mutable client:

```rust,no_run
# fn example(path: &std::path::Path, pin: &str) -> std::io::Result<()> {
use prebind_resources::{connect, Database};

let mut client = connect(path, pin)?;
let mut db = Database::open(&mut client, ":memory:".into())?;
db.execute("CREATE TABLE items (name TEXT)".into(), vec![])?;
db.execute("INSERT INTO items VALUES (?1)".into(), vec!["demo".into()])?;
let rows = db.query("SELECT name FROM items".into(), vec![], 16)?;
assert_eq!(rows[0].values[0].as_deref(), Some("demo"));
db.close()?;
# Ok(())
# }
```

Handles borrow the client and close on drop (best effort), or explicitly
with `close()`. To keep several resources live on one connection, use the
generated `ResourcesClient` methods and close the raw IDs explicitly.
IDs are scoped to their provider pool and generation. Closing, reusing a slot,
or restarting the provider invalidates old IDs. They are not credentials.
All remaining resources are released when the child exits.

| Resource | Limits |
|---|---|
| Pools | Up to 32 live resources and a 32 MiB accounted retention budget **per kind**. Image and audio charges are decoded byte sizes; SQLite and regex use fixed per-object charges, not an OS memory limit. |
| SQLite | Literal local path or `:memory:`. Single statement with bound text parameters; 64 KiB SQL, 128 params, 64 columns, up to 1,024 returned rows and 512 KiB accounted result size. Query accepts read-only statements. Cells are UTF-8 text, numbers converted to text, or null. BLOBs are rejected. |
| Regex | 4 KiB pattern, 256 KiB text, bounded compilation and DFA cache. |
| PNG | 512 KiB encoded input/output, 1,024 pixels per axis, up to 262,144 pixels total; decoded as RGBA. Blur sigma is finite and between 0 and 8. The demo uses [`sample.png`](../../examples/resources/fixtures/sample.png). |
| WAV | 512 KiB encoded input; mono 16-bit PCM, 8–96 kHz, up to 131,072 samples. Gain is finite and between 0 and 8; samples saturate. |
| HTTP | Explicit HTTP(S) GET URL up to 4 KiB, 2 s connect and 4 s request timeouts, 512 KiB body cap. No redirects or environment proxy. Tests use only an ephemeral loopback listener. |

This is a trusted-local app interface, **not a sandbox**. The child runs with
the caller’s OS and network permissions. Do not accept arbitrary paths, SQL,
or URLs from untrusted callers. Holding a valid pin identifies an artifact;
it does not authorize arbitrary engine inputs or establish trust on its own.
