#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use prebind::{codec::Wire, Runtime};

struct Fixture(PathBuf);

impl Fixture {
    fn copy(mode: &str) -> io::Result<Self> {
        let original = Path::new(env!("CARGO_BIN_EXE_lite-fixture"));
        let dir = original
            .parent()
            .unwrap()
            .join(format!("lite-fixtures-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{mode}{}", std::env::consts::EXE_SUFFIX));
        fs::copy(original, &path)?;
        Ok(Self(path))
    }

    fn open(&self, timeout: Duration) -> io::Result<Runtime> {
        Runtime::spawn(&self.0, &prebind::digest(&self.0)?, timeout)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_dir(self.0.parent().unwrap());
    }
}

#[test]
fn invalid_wire_replies_poison_the_connection() -> io::Result<()> {
    for mode in [
        "wrong-size",
        "wrong-tag",
        "wrong-type",
        "trailing",
        "wrong-frame",
        "invalid-error",
        "wrong-batch",
    ] {
        let fixture = Fixture::copy(mode)?;
        let mut api = fixture.open(Duration::from_secs(4))?;
        let error = api
            .invoke(
                0,
                false,
                |w| ().encode(w),
                |r| {
                    if mode == "wrong-batch" {
                        r.batch::<u8>(2).map(|_| 0)
                    } else {
                        u8::decode(r)
                    }
                },
            )
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{mode}: {error}");
        let error = api
            .invoke(0, false, |w| ().encode(w), u8::decode)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::BrokenPipe, "{mode}: {error}");
    }
    Ok(())
}

#[test]
fn escaped_hello_matches_generated_schema_and_resolves_the_method() -> io::Result<()> {
    let fixture = Fixture::copy("escaped-hello")?;
    let mut client = fixture.open(Duration::from_secs(4))?;
    let required = include_str!("fixtures/hello.json");
    let contract = required
        .strip_prefix(r#"{"kind":"hello","protocol":2,"contract":"#)
        .and_then(|body| body.trim_end().strip_suffix('}'))
        .expect("contract embedded in fixture");
    let [id] = client.bind(contract, ["echo"])?;
    assert_eq!(client.invoke(id, false, |w| ().encode(w), u8::decode)?, 1);
    Ok(())
}

#[test]
fn pin_hello_deadlines_and_call_errors() -> io::Result<()> {
    let fixture = Fixture::copy("slow-hello")?;
    let timeout = Duration::from_millis(700);
    assert!(
        matches!(Runtime::spawn(&fixture.0, &"0".repeat(64), timeout), Err(e) if e.kind() == ErrorKind::PermissionDenied)
    );
    assert!(matches!(fixture.open(timeout), Err(e) if e.kind() == ErrorKind::TimedOut));
    assert!(Fixture::copy("duplicate-hello")?.open(timeout).is_err());
    let fixture = Fixture::copy("blocked-write")?;
    let mut api = fixture.open(timeout)?;
    let large = vec![0; 256 * 1024];
    let err = api
        .invoke(0, false, |w| w.bytes(&large), u8::decode)
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);

    let fixture = Fixture::copy("call-error")?;
    let mut api = fixture.open(Duration::from_secs(4))?;
    assert_eq!(
        api.invoke(0, false, |w| ().encode(w), u8::decode)
            .unwrap_err()
            .to_string(),
        "retry"
    );
    assert_eq!(api.invoke(0, false, |w| 1u8.encode(w), u8::decode)?, 1);
    Ok(())
}
