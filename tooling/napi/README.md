# Bun / Node-API baseline

This baseline is outside the Rust workspace and has an independent Cargo lock.
It is not a dependency of the Rust client or WebView example. From the repository
root, build and test it on Linux:

```sh
bun tooling/napi/build.ts
bun test ./tooling/napi/index.test.ts
```

The addon is built under `target/napi/` and copied to `tooling/napi/dist/`.
Build for the architecture and libc of the runtime loading it. On musl, use
a dynamic musl toolchain and `RUSTFLAGS="-C target-feature=-crt-static"`.

The JavaScript API uses UTF-8 paths and synchronous positional `Buffer` reads.
It rejects shared backing memory before borrowing the bytes. See the
[comparison results](../../results/README.md) for the design and measurements.
