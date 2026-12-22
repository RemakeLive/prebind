#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::io::{self, ErrorKind};
    use std::net::TcpListener;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use prebind::{json, Runtime};

    const TIMEOUT: Duration = Duration::from_secs(5);
    const FIXTURE_PATH: &str = "PREBIND_ISOLATION_TEST_PROVIDER";
    const INHERITED: &str = "PREBIND_ISOLATION_TEST_INHERITED";

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> io::Result<Self> {
            let epoch = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos();
            let path =
                Path::new("/tmp").join(format!("prebind-isolation-{}-{epoch}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pinned_provider_has_ipc_but_no_host_environment_file_or_loopback() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let file = fixture.0.join("host-marker");
        fs::write(&file, b"host only")?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let address = listener.local_addr()?;
        let hello = json!({
            "kind": "hello",
            "protocol": prebind::PROTOCOL_VERSION,
            "contract": {
                "name": "isolation",
                "version": 1,
                "methods": [{"name": "probe", "params": [], "output": {"kind": "u32"}}]
            }
        })
        .to_string();
        let source = fixture.0.join("provider.rs");
        let executable = fixture.0.join("provider");
        fs::write(
            &source,
            format!(
                r##"
#![forbid(unsafe_code)]
use std::io::{{self, Read, Write}};
use std::net::TcpStream;
use std::time::Duration;

fn write(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {{
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)?;
    out.flush()
}}

fn main() -> io::Result<()> {{
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    write(&mut output, {hello:?}.as_bytes())?;
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let len = u32::from_le_bytes(prefix) as usize;
    assert!((1..=1024).contains(&len));
    input.read_exact(&mut vec![0; len])?;
    let env = std::env::var_os({INHERITED:?}).is_some();
    let file = std::fs::read({file:?}).is_ok();
    let host = TcpStream::connect_timeout(&"{address}".parse().unwrap(), Duration::from_millis(300)).is_ok();
    let value = u32::from(env) | (u32::from(file) << 1) | (u32::from(host) << 2);
    write(&mut output, format!(r#"{{{{"kind":"ok","value":{{value}}}}}}"#).as_bytes())
}}
"##,
                file = file.to_str().expect("fixture path is UTF-8")
            ),
        )?;
        let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let output = Command::new(compiler)
            .arg("--edition=2021")
            .arg(&source)
            .arg("-o")
            .arg(&executable)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result = Command::new(std::env::current_exe()?)
            .args(["--exact", "linux::isolated_fixture", "--nocapture"])
            .env(FIXTURE_PATH, executable)
            .env(INHERITED, "present")
            .output()?;
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{stdout}\n{stderr}");
        if stdout.lines().any(|line| line == "isolation IPC passed") {
            println!("Linux isolation IPC passed; inherited variable, host file and host TCP loopback were inaccessible");
        } else {
            assert!(
                stdout.contains("isolated launch refused"),
                "{stdout}\n{stderr}"
            );
            let missing = !Path::new("/usr/bin/bwrap").exists()
                && stdout.contains("could not start /usr/bin/bwrap");
            let denied = stderr.lines().any(|line| {
                line.starts_with("bwrap:")
                    && [
                        "Operation not permitted",
                        "Permission denied",
                        "No permissions to create",
                        "No space left on device",
                        "user namespaces are not enabled",
                    ]
                    .iter()
                    .any(|message| line.contains(message))
            });
            assert!(
                missing || denied,
                "unexpected isolation failure:\n{stdout}\n{stderr}"
            );
            eprintln!("Linux isolation unavailable; verified refusal instead:\n{stdout}\n{stderr}");
        }
        Ok(())
    }

    #[test]
    fn isolated_fixture() -> io::Result<()> {
        let Some(executable) = std::env::var_os(FIXTURE_PATH) else {
            return Ok(());
        };
        let executable = PathBuf::from(executable);
        let pin = prebind::digest(&executable)?;
        match Runtime::spawn_isolated(&executable, &"0".repeat(64), TIMEOUT) {
            Err(error) => assert_eq!(error.kind(), ErrorKind::PermissionDenied),
            Ok(_) => panic!("isolated launch accepted the wrong pin"),
        }
        let mut control = Runtime::spawn(&executable, &pin, TIMEOUT)?;
        assert_eq!(control.call("probe", json!({}))?, 7);
        match Runtime::spawn_isolated(&executable, &pin, TIMEOUT) {
            Ok(mut isolated) => {
                assert_eq!(isolated.contract().name, "isolation");
                assert_eq!(isolated.call("probe", json!({}))?, 0);
                println!("isolation IPC passed");
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::UnexpectedEof) =>
            {
                println!("isolated launch refused: {error}");
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

#[cfg(all(windows, feature = "windows-isolation"))]
#[path = "isolation/windows.rs"]
mod windows;

#[cfg(not(any(target_os = "linux", all(windows, feature = "windows-isolation"))))]
#[test]
fn spawn_isolated_is_unsupported_without_platform_support() {
    match prebind::Runtime::spawn_isolated(
        std::path::Path::new("unused"),
        "",
        std::time::Duration::from_secs(1),
    ) {
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::Unsupported),
        Ok(_) => panic!("isolation must not fall back to ordinary spawning"),
    }
}
