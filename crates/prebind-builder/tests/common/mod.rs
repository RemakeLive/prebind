#![forbid(unsafe_code)]

use std::path::PathBuf;

/// Consumer builds in integration tests share one target directory so their
/// dependency graphs (the SDK crates and their small third-party trees) compile
/// once per job instead of once per test. Tests that assert on target directory
/// contents or depend on cold-build behaviour keep their own directories.
pub(crate) fn consumer_target() -> PathBuf {
    match std::env::var_os("PREBIND_TEST_TARGET") {
        Some(set) => set.into(),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("test-consumers"),
    }
}
