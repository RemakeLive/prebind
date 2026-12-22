use std::fs;
use std::io::{self, ErrorKind};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use prebind::{json, Runtime};
use win_custody::{
    current_user_sid_string, Process, ProcessAccess, SecurityDescriptor, WaitOutcome,
};

const TIMEOUT: Duration = Duration::from_secs(3);
const FIXTURE_PATH: &str = "PREBIND_ISOLATION_WINDOWS_TEST_PROVIDER";
const INHERITED: &str = "PREBIND_ISOLATION_TEST_INHERITED";
const REFUSE: &str = "PREBIND_ISOLATION_WINDOWS_TEST_REFUSE";

#[test]
fn windows_app_container_and_job_confine_pinned_provider() -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let user = current_user_sid_string()?;
    SecurityDescriptor::from_sddl(&format!("D:P(A;OICI;GA;;;SY)(A;OICI;GA;;;{user})"))?
        .apply_to_tree(fixture.path(), true)?;
    let marker = fixture.path().join("host-marker");
    fs::write(&marker, b"host only")?;
    let staging = fixture.path().join("staging");
    fs::create_dir(&staging)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let address = listener.local_addr()?;
    let hello = json!({
        "kind": "hello",
        "protocol": prebind::PROTOCOL_VERSION,
        "contract": {
            "name": "isolation",
            "version": 1,
            "methods": [
                {"name": "hang", "params": [], "output": {"kind": "u32"}},
                {"name": "probe", "params": [], "output": {"kind": "u32"}}
            ]
        }
    })
    .to_string();
    let source = fixture.path().join("provider.rs");
    let executable = fixture.path().join("provider.exe");
    fs::write(
        &source,
        format!(
            r##"
#![forbid(unsafe_code)]
use std::io::{{self, Read, Write}};
use std::net::TcpStream;
use std::process::{{Command, Stdio}};
use std::time::Duration;

fn frame(out: &mut impl Write, data: &[u8]) -> io::Result<()> {{
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    out.flush()
}}

fn main() -> io::Result<()> {{
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--fixture-subprocess") {{
        return Ok(());
    }}
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    frame(&mut output, {hello:?}.as_bytes())?;
    loop {{
        let mut prefix = [0; 4];
        match input.read_exact(&mut prefix) {{
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            other => other?,
        }}
        let prefix = u32::from_le_bytes(prefix);
        let len = (prefix & 0x7fffffff) as usize;
        assert!((1..=1024).contains(&len));
        let mut body = vec![0; len];
        input.read_exact(&mut body)?;
        if prefix >> 31 == 1 || String::from_utf8_lossy(&body).contains("hang") {{
            output.write_all(&64u32.to_le_bytes())?;
            output.write_all(b"partial")?;
            output.flush()?;
            std::thread::sleep(Duration::from_secs(30));
            return Ok(());
        }}
        let env = std::env::var_os({INHERITED:?}).is_some();
        let file = std::fs::read({marker:?}).is_ok();
        let tcp = TcpStream::connect_timeout(&"{address}".parse().unwrap(), Duration::from_millis(300)).is_ok();
        let child = Command::new(std::env::current_exe()?)
            .arg("--fixture-subprocess")
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .status().is_ok();
        let value = u32::from(env) | (u32::from(file) << 1) | (u32::from(tcp) << 2) | (u32::from(child) << 3);
        frame(&mut output, format!(r#"{{{{"kind":"ok","value":{{value}}}}}}"#).as_bytes())?;
    }}
}}
"##,
            marker = marker.to_str().expect("fixture path is UTF-8")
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
    for refuse in [false, true] {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--exact", "windows::isolated_fixture", "--nocapture"])
            .env(FIXTURE_PATH, &executable)
            .env(INHERITED, "present")
            .env_remove(REFUSE)
            .env("LOCALAPPDATA", &staging);
        if refuse {
            command.env(REFUSE, "1").env("LOCALAPPDATA", "relative");
        }
        let result = command.output()?;
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{stdout}\n{stderr}");
        let marker = if refuse {
            "Windows isolation refused without fallback"
        } else {
            "Windows isolation IPC passed"
        };
        assert!(
            stdout.lines().any(|line| line == marker),
            "{stdout}\n{stderr}"
        );
        assert!(fs::read_dir(&staging)?.next().is_none());
    }
    Ok(())
}

#[test]
fn isolated_fixture() -> io::Result<()> {
    let Some(executable) = std::env::var_os(FIXTURE_PATH).map(PathBuf::from) else {
        return Ok(());
    };
    let pin = prebind::digest(&executable)?;
    let mut control = Runtime::spawn(&executable, &pin, TIMEOUT)?;
    assert_eq!(control.call("probe", json!({}))?, 15);
    drop(control);
    match Runtime::spawn_isolated(&executable, &"0".repeat(64), TIMEOUT) {
        Err(error) => assert_eq!(error.kind(), ErrorKind::PermissionDenied),
        Ok(_) => panic!("isolated launch accepted the wrong pin"),
    }
    if std::env::var_os(REFUSE).is_some() {
        match Runtime::spawn_isolated(&executable, &pin, TIMEOUT) {
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::NotFound);
                assert!(error.to_string().contains("LocalAppData"));
            }
            Ok(_) => panic!("isolated launch fell back to ordinary spawning"),
        }
        println!("Windows isolation refused without fallback");
        return Ok(());
    }
    let staging = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("fixture stage directory"));
    for binary in [false, true] {
        let mut isolated = Runtime::spawn_isolated(&executable, &pin, TIMEOUT)?;
        let pid = isolated.provider_pid().expect("live isolated PID");
        let process = Process::open(pid, ProcessAccess::QueryLimitedAndSynchronize)?;
        assert!(process.is_app_container()?);
        assert_eq!(isolated.call("probe", json!({}))?, 0);
        assert_eq!(isolated.provider_pid(), Some(pid));
        assert_eq!(fs::read_dir(&staging)?.count(), 1);

        let error = if binary {
            isolated.call_typed::<u32>(0, ()).unwrap_err()
        } else {
            isolated.call("hang", json!({})).unwrap_err()
        };
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert_eq!(process.wait(Some(Duration::ZERO))?, WaitOutcome::Signaled);
        assert!(isolated.provider_pid().is_none());
        assert!(fs::read_dir(&staging)?.next().is_none());
        assert_eq!(
            isolated.call("probe", json!({})).unwrap_err().kind(),
            ErrorKind::BrokenPipe
        );
    }

    let mut isolated = Runtime::spawn_isolated(&executable, &pin, TIMEOUT)?;
    let pid = isolated.provider_pid().expect("live isolated PID");
    let process = Process::open(pid, ProcessAccess::Synchronize)?;
    drop(isolated);
    assert_eq!(process.wait(Some(Duration::ZERO))?, WaitOutcome::Signaled);
    assert!(fs::read_dir(&staging)?.next().is_none());
    println!("Windows isolation IPC passed");
    Ok(())
}
