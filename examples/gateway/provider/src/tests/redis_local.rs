use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Read as _};
use std::net::TcpListener;
use std::path::{Component, Path};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use prebind::distribution::{hash, valid_pin};
use prebind::json;

use super::{policy, Adapter, Gateway};
use crate::policy::symlink;

const STARTUP_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct VerifiedServer<'a>(&'a Path);

fn verified_server<'a>(
    path: Option<&'a Path>,
    pin: Option<&str>,
) -> io::Result<VerifiedServer<'a>> {
    let (Some(path), Some(pin)) = (path, pin) else {
        return Err(denied(
            "set PREBIND_TEST_REDIS_SERVER and PREBIND_TEST_REDIS_SERVER_SHA256",
        ));
    };
    if !valid_pin(pin) {
        return Err(denied("invalid Redis fixture SHA-256 pin"));
    }
    let invalid_path =
        || denied("Redis fixture requires an absolute local regular executable without symlinks");
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid_path());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            || path.components().any(|part| match part {
                Component::Prefix(prefix) => {
                    !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                }
                Component::Normal(name) => name.to_string_lossy().contains(':'),
                _ => false,
            })
        {
            return Err(invalid_path());
        }
    }
    for (index, parent) in path.ancestors().enumerate() {
        let metadata = fs::symlink_metadata(parent).map_err(|_| invalid_path())?;
        let regular = if index == 0 {
            metadata.is_file()
        } else {
            metadata.is_dir()
        };
        if !regular || symlink(&metadata) {
            return Err(invalid_path());
        }
    }
    let digest =
        prebind::digest(path).map_err(|_| denied("could not verify Redis fixture executable"))?;
    if !digest.eq_ignore_ascii_case(pin) {
        return Err(denied("Redis fixture executable pin mismatch"));
    }
    Ok(VerifiedServer(path))
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

struct Server(Child);

impl Server {
    fn start(executable: VerifiedServer<'_>, work: &Path) -> io::Result<(Self, u16)> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let mut command = Command::new(executable.0);
        command
            .current_dir(work)
            .env_clear()
            .args(["--bind", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .args([
                "--protected-mode",
                "yes",
                "--daemonize",
                "no",
                "--save",
                "",
                "--appendonly",
                "no",
                "--loglevel",
                "notice",
                "--logfile",
                "",
                "--databases",
                "1",
                "--maxmemory",
                "32mb",
                "--maxmemory-policy",
                "noeviction",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        if let Some(root) = env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        drop(listener);
        let mut server = Self(command.spawn()?);
        let stdout = server.0.stdout.take().expect("piped Redis stdout");
        let pid = server.0.id();
        let (ready, signal) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("redis-test-stdout".into())
            .spawn(move || drain_stdout(stdout, pid, ready))?;
        match signal.recv_timeout(STARTUP_LIMIT) {
            Ok(()) => server.ensure_running()?,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other(
                    "Redis fixture exited without a readiness line",
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "Redis fixture startup timed out",
                ));
            }
        }
        Ok((server, port))
    }

    fn ensure_running(&mut self) -> io::Result<()> {
        if let Some(status) = self.0.try_wait()? {
            return Err(io::Error::other(format!("Redis fixture exited: {status}")));
        }
        Ok(())
    }

    fn call<T>(&mut self, call: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        self.ensure_running()?;
        call()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ready_line(line: &str, prefix: &str) -> bool {
    line.strip_prefix(prefix)
        .and_then(|line| line.split_once(" * "))
        .is_some_and(|(_, message)| {
            matches!(
                message,
                "Ready to accept connections" | "Ready to accept connections tcp"
            )
        })
}

fn drain_stdout(stdout: ChildStdout, pid: u32, ready: mpsc::SyncSender<()>) {
    let prefix = format!("{pid}:M ");
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut at_start = true;
    loop {
        line.clear();
        match (&mut reader).take(1024).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let complete = line.ends_with(b"\n");
        if at_start
            && complete
            && std::str::from_utf8(&line)
                .is_ok_and(|line| ready_line(line.trim_end_matches(['\r', '\n']), &prefix))
        {
            let _ = ready.try_send(());
            let _ = io::copy(&mut reader, &mut io::sink());
            return;
        }
        at_start = complete;
    }
}

#[test]
fn redis_fixture_rejects_unpinned_paths_before_spawn() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let program = root.join("synthetic.exe");
    let bytes = b"synthetic file, not an executable";
    fs::write(&program, bytes)?;
    let digest = hash(bytes);
    let wrong = "0".repeat(64);
    for (path, pin) in [
        (None, Some(digest.as_str())),
        (Some(program.as_path()), None),
        (Some(program.as_path()), Some("invalid")),
        (Some(program.as_path()), Some(wrong.as_str())),
        (Some(Path::new("relative.exe")), Some(digest.as_str())),
        (Some(root.as_path()), Some(digest.as_str())),
    ] {
        assert_eq!(
            verified_server(path, pin).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
    }
    assert_eq!(verified_server(Some(&program), Some(&digest))?.0, program);
    #[cfg(unix)]
    {
        let alias = root.join("alias.exe");
        std::os::unix::fs::symlink(&program, &alias)?;
        assert!(verified_server(Some(&alias), Some(&digest)).is_err());
        let alias = root.join("aliased-dir");
        std::os::unix::fs::symlink(&root, &alias)?;
        assert!(verified_server(Some(&alias.join("synthetic.exe")), Some(&digest)).is_err());
    }
    Ok(())
}

#[test]
fn redis_fixture_requires_an_exact_child_readiness_line() {
    let prefix = "42:M ";
    assert!(ready_line(
        "42:M 20 Oct 2026 12:34:56.789 * Ready to accept connections",
        prefix
    ));
    assert!(ready_line(
        "42:M 20 Oct 2026 12:34:56.789 * Ready to accept connections tcp",
        prefix
    ));
    assert!(!ready_line(
        "43:M 20 Oct 2026 12:34:56.789 * Ready to accept connections tcp",
        prefix
    ));
    assert!(!ready_line(
        "42:M 20 Oct 2026 12:34:56.789 # Not Ready to accept connections",
        prefix
    ));
    assert!(!ready_line(
        "42:M 20 Oct 2026 12:34:56.789 * Ready to accept connections unix",
        prefix
    ));
}

#[test]
#[ignore = "requires independently pinned local redis-server"]
fn pinned_local_redis_cache_and_events() -> io::Result<()> {
    let path = env::var_os("PREBIND_TEST_REDIS_SERVER");
    let pin = env::var("PREBIND_TEST_REDIS_SERVER_SHA256").ok();
    let executable = verified_server(path.as_deref().map(Path::new), pin.as_deref())?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let work = builder
        .prefix("prebind-redis-")
        .tempdir_in(env::temp_dir().canonicalize()?)?;
    let tag = hash(work.path().as_os_str().as_encoded_bytes());
    let (mut server, port) = Server::start(executable, work.path())?;
    let address = format!("127.0.0.1:{port}");
    let mut api = Adapter::new(policy(json!({
        "redis":{"data":{"address":address,"prefix":format!("cache_{}", &tag[..20]),"max_ttl_seconds":30}},
        "redis_channels":{"events":{"address":address,"channel":format!("events_{}", &tag[..20]),"publish":true,"subscribe":true}}
    })))?;
    let value = "café\0\r\n".as_bytes();
    let get = |api: &mut Adapter, key: &str| api.redis_get("data".into(), key.into());
    let put = |api: &mut Adapter, key: &str, value: &[u8], ttl| {
        api.redis_put_if_absent("data".into(), key.into(), value.to_vec().into(), ttl)
    };
    assert!(server.call(|| get(&mut api, "item"))?.is_none());
    assert!(server.call(|| put(&mut api, "item", value, 30))?);
    assert!(!server.call(|| put(&mut api, "item", b"different", 30))?);
    assert_eq!(&server.call(|| get(&mut api, "item"))?.unwrap()[..], value);
    assert!(server.call(|| put(&mut api, "expiring", value, 1))?);
    let expires = Instant::now() + Duration::from_secs(4);
    while server.call(|| get(&mut api, "expiring"))?.is_some() {
        assert!(Instant::now() < expires, "Redis test key did not expire");
        thread::sleep(Duration::from_millis(50));
    }
    let first = server.call(|| api.redis_subscribe("events".into()))?;
    let second = server.call(|| api.redis_subscribe("events".into()))?;
    assert_eq!(
        server.call(|| api.redis_publish("events".into(), value.to_vec().into()))?,
        2
    );
    for id in [first, second] {
        assert_eq!(&server.call(|| api.redis_receive(id))?[..], value);
        server.call(|| api.redis_unsubscribe(id))?;
    }
    Ok(())
}
