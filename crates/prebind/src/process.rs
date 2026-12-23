use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use crate::{digest, invalid, Result};

pub(crate) use crate::frame_limit::MAX_BODY;
const BINARY: u32 = 1 << 31;

pub(crate) enum Packet {
    Json(Vec<u8>),
    Binary(Vec<u8>),
}

pub(crate) fn read(reader: &mut impl Read, mut body: Vec<u8>) -> Result<Option<Packet>> {
    let mut prefix = [0_u8; 4];
    match reader.read_exact(&mut prefix[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    reader.read_exact(&mut prefix[1..])?;
    let tag = u32::from_le_bytes(prefix);
    let size = (tag & !BINARY) as usize;
    if size == 0 || size > MAX_BODY {
        return Err(invalid("invalid frame length"));
    }
    if size > body.capacity() {
        let target = size.max(body.capacity().saturating_mul(2)).min(MAX_BODY);
        body.reserve_exact(target - body.len());
    }
    body.resize(size, 0);
    reader.read_exact(&mut body)?;
    Ok(Some(if tag & BINARY == 0 {
        Packet::Json(body)
    } else {
        Packet::Binary(body)
    }))
}

pub(crate) fn write(writer: &mut impl Write, packet: &Packet) -> Result<()> {
    let (body, binary) = match packet {
        Packet::Json(body) => (body, false),
        Packet::Binary(body) => (body, true),
    };
    write_frame(writer, binary, body)
}

pub(crate) fn write_frame(writer: &mut impl Write, binary: bool, body: &[u8]) -> Result<()> {
    if body.is_empty() || body.len() > MAX_BODY {
        return Err(invalid("invalid frame length"));
    }
    let flag = if binary { BINARY } else { 0 };
    writer.write_all(&((body.len() as u32) | flag).to_le_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

pub(crate) fn verified_path(path: &Path, pin: &str) -> Result<PathBuf> {
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected a SHA-256 hex pin",
        ));
    }
    let path = path.canonicalize()?;
    if !fs::metadata(&path)?.is_file() || !digest(&path)?.eq_ignore_ascii_case(pin) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "executable pin mismatch or non-file",
        ));
    }
    Ok(path)
}

/// Builds the spawn command for one verified provider with selected variable
/// names removed from the child's inherited environment. Only removal is
/// applied here; no variable is added, cleared or mutated anywhere.
pub(crate) fn spawn_command_excluding_env(path: &Path, excluded: &[&str]) -> Command {
    let mut command = Command::new(path);
    for name in excluded {
        command.env_remove(name);
    }
    command
}

pub(crate) fn spawn_pinned(path: &Path, pin: &str, address_space: Option<u64>) -> Result<Child> {
    let path = verified_path(path, pin)?;
    let mut command = match address_space {
        None => spawn_command_excluding_env(&path, &[]),
        Some(0) => return Err(ErrorKind::InvalidInput.into()),
        #[cfg(target_os = "linux")]
        Some(u64::MAX) => {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "address-space limit must be finite",
            ));
        }
        #[cfg(target_os = "linux")]
        Some(bytes) => {
            let mut command = Command::new("/usr/bin/prlimit");
            command
                .arg(format!("--as={bytes}:{bytes}"))
                .arg("--")
                .arg(&path);
            command
        }
        #[cfg(not(target_os = "linux"))]
        Some(_) => return Err(ErrorKind::Unsupported.into()),
    };
    spawn_piped(&mut command)
}

pub(crate) fn spawn_piped(command: &mut Command) -> Result<Child> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()
}

pub(crate) fn check_timeout(timeout: Duration) -> Result<()> {
    if timeout.is_zero() || Instant::now().checked_add(timeout).is_none() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "invalid timeout"));
    }
    Ok(())
}

pub(crate) fn reap(mut child: Child, grace: Duration) {
    let end = Instant::now() + grace;
    while Instant::now() < end {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) struct Remote<M: Meter> {
    pub(crate) child: Option<Child>,
    requests: Option<SyncSender<Exchange<M>>>,
    replies: Receiver<Result<(Packet, Vec<u8>)>>,
    timeout: Duration,
}

type Exchange<M> = (Packet, Vec<u8>, Option<M>);

pub(crate) trait Meter: Clone + Send + 'static {
    fn bytes(&self, send: bool, count: usize);
}

impl Meter for () {
    fn bytes(&self, _: bool, _: usize) {}
}

struct Metered<'a, T, M>(&'a mut T, &'a M);

impl<T: Read, M: Meter> Read for Metered<'_, T, M> {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let n = self.0.read(buffer)?;
        self.1.bytes(false, n);
        Ok(n)
    }
}

impl<T: Write, M: Meter> Write for Metered<'_, T, M> {
    fn write(&mut self, buffer: &[u8]) -> Result<usize> {
        let n = self.0.write(buffer)?;
        self.1.bytes(true, n);
        Ok(n)
    }

    fn flush(&mut self) -> Result<()> {
        self.0.flush()
    }
}

impl<M: Meter> Remote<M> {
    pub(crate) fn spawn(
        path: &Path,
        pin: &str,
        timeout: Duration,
        address_space: Option<u64>,
    ) -> Result<Self> {
        check_timeout(timeout)?;
        Self::from_child(spawn_pinned(path, pin, address_space)?, timeout)
    }

    pub(crate) fn from_child(mut child: Child, timeout: Duration) -> Result<Self> {
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        Self::from_io(output, input, Some(child), timeout)
    }

    pub(crate) fn from_io(
        mut output: impl Read + Send + 'static,
        mut input: impl Write + Send + 'static,
        mut child: Option<Child>,
        timeout: Duration,
    ) -> Result<Self> {
        let (request_tx, request_rx) = mpsc::sync_channel::<Exchange<M>>(1);
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("prebind-io".into())
            .spawn(move || {
                let read_reply = |reader: &mut _, buffer| {
                    read(reader, buffer)?.ok_or_else(|| {
                        io::Error::new(ErrorKind::UnexpectedEof, "provider closed stdout")
                    })
                };
                let mut reply =
                    read_reply(&mut output, Vec::new()).map(|hello| (hello, Vec::new()));
                loop {
                    let failed = reply.is_err();
                    if reply_tx.send(reply).is_err() || failed {
                        break;
                    }
                    let Ok((frame, buffer, metrics)) = request_rx.recv() else {
                        break;
                    };
                    let result = if let Some(metrics) = &metrics {
                        write(&mut Metered(&mut input, metrics), &frame).and_then(|()| {
                            read(&mut Metered(&mut output, metrics), buffer)?.ok_or_else(|| {
                                io::Error::new(ErrorKind::UnexpectedEof, "provider closed stdout")
                            })
                        })
                    } else {
                        write(&mut input, &frame).and_then(|()| read_reply(&mut output, buffer))
                    };
                    reply = result.map(|reply| {
                        let (Packet::Json(used) | Packet::Binary(used)) = frame;
                        (reply, used)
                    });
                }
            });
        if let Err(e) = worker {
            if let Some(child) = child.take() {
                reap(child, Duration::ZERO);
            }
            return Err(e);
        }
        Ok(Self {
            child,
            requests: Some(request_tx),
            replies: reply_rx,
            timeout,
        })
    }

    fn next(&self) -> Result<(Packet, Vec<u8>)> {
        self.replies
            .recv_timeout(self.timeout)
            .map_err(|e| match e {
                RecvTimeoutError::Timeout => {
                    io::Error::new(ErrorKind::TimedOut, "provider deadline exceeded")
                }
                RecvTimeoutError::Disconnected => {
                    io::Error::new(ErrorKind::BrokenPipe, "provider transport closed")
                }
            })?
    }

    pub(crate) fn receive(&self) -> Result<Packet> {
        self.next().map(|(packet, _)| packet)
    }

    pub(crate) fn exchange_reusing(
        &self,
        frame: Packet,
        reply: Vec<u8>,
        metrics: Option<&M>,
    ) -> Result<(Packet, Vec<u8>)> {
        self.requests
            .as_ref()
            .ok_or(ErrorKind::BrokenPipe)?
            .try_send((frame, reply, metrics.cloned()))
            .map_err(|_| ErrorKind::BrokenPipe)?;
        self.next()
    }

    pub(crate) fn stop(&mut self, graceful: bool) {
        drop(self.requests.take());
        let Some(child) = self.child.take() else {
            return;
        };
        let grace = if graceful {
            self.timeout.min(Duration::from_millis(100))
        } else {
            Duration::ZERO
        };
        reap(child, grace);
    }
}

impl<M: Meter> Drop for Remote<M> {
    fn drop(&mut self) {
        self.stop(true);
    }
}

#[cfg(test)]
mod metrics_tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Counts(Arc<Mutex<(usize, usize)>>);

    impl Meter for Counts {
        fn bytes(&self, send: bool, count: usize) {
            let mut totals = self.0.lock().unwrap();
            if send {
                totals.0 += count;
            } else {
                totals.1 += count;
            }
        }
    }

    #[test]
    fn pipe_meter_counts_prefixes_and_partial_reads() {
        let metrics = Counts::default();
        let mut sent = Vec::new();
        write_frame(&mut Metered(&mut sent, &metrics), true, b"abc").unwrap();
        assert_eq!(*metrics.0.lock().unwrap(), (7, 0));
        let mut partial = Cursor::new(&sent[..6]);
        assert!(read(&mut Metered(&mut partial, &metrics), Vec::new()).is_err());
        assert_eq!(*metrics.0.lock().unwrap(), (7, 6));
    }

    #[test]
    fn spawn_command_excluding_env_removes_only_listed_names() {
        // Three roles in one probe: the innermost run asserts the exclusion,
        // the middle run applies the helper to spawn it, and the outer run
        // injects the variables into the middle child purely through child
        // command configuration — the ambient environment is never mutated.
        if std::env::var_os("PREBIND_PROBE_INNER").is_some() {
            assert!(
                std::env::var_os("PREBIND_TEST_EXCLUDED").is_none(),
                "excluded variable survived the spawn"
            );
            assert_eq!(
                std::env::var("PREBIND_TEST_KEPT").as_deref(),
                Ok("kept"),
                "unrelated variable must survive the spawn"
            );
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let probe = "spawn_command_excluding_env_removes_only_listed_names";
        if std::env::var_os("PREBIND_PROBE_MIDDLE").is_some() {
            let mut command = spawn_command_excluding_env(&exe, &["PREBIND_TEST_EXCLUDED"]);
            let status = command
                .env("PREBIND_PROBE_INNER", "1")
                .args([probe, "--test-threads=1"])
                .status()
                .unwrap();
            assert!(status.success(), "inner probe failed: {status}");
            return;
        }
        let status = Command::new(&exe)
            .env("PREBIND_PROBE_MIDDLE", "1")
            .env("PREBIND_TEST_EXCLUDED", "secret")
            .env("PREBIND_TEST_KEPT", "kept")
            .args([probe, "--test-threads=1"])
            .env_remove("PREBIND_PROBE_INNER")
            .status()
            .unwrap();
        assert!(status.success(), "middle probe failed: {status}");
    }
}
