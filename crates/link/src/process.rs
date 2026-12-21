use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::{invalid, Result};

/// Maximum frame size including the four-byte length prefix.
pub const MAX_FRAME: usize = 1024 * 1024;
pub(crate) const MAX_BODY: usize = MAX_FRAME - 4;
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

/// Digest a file for explicit pinning; computing this does not establish trust.
pub fn digest(path: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn spawn_pinned(path: &Path, pin: &str) -> Result<Child> {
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
    Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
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

pub(crate) struct Remote {
    child: Option<Child>,
    requests: Option<SyncSender<(Packet, Vec<u8>)>>,
    replies: Receiver<Result<(Packet, Vec<u8>)>>,
    timeout: Duration,
}

impl Remote {
    pub(crate) fn spawn(path: &Path, pin: &str, timeout: Duration) -> Result<Self> {
        if timeout.is_zero() || Instant::now().checked_add(timeout).is_none() {
            return Err(io::Error::new(ErrorKind::InvalidInput, "invalid timeout"));
        }
        let mut child = spawn_pinned(path, pin)?;
        let mut input = child.stdin.take().expect("piped stdin");
        let mut output = child.stdout.take().expect("piped stdout");
        let (request_tx, request_rx) = mpsc::sync_channel::<(Packet, Vec<u8>)>(1);
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("link-io".into())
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
                    let Ok((frame, buffer)) = request_rx.recv() else {
                        break;
                    };
                    reply = write(&mut input, &frame).and_then(|()| {
                        let (Packet::Json(used) | Packet::Binary(used)) = frame;
                        read_reply(&mut output, buffer).map(|reply| (reply, used))
                    });
                }
            });
        if let Err(e) = worker {
            reap(child, Duration::ZERO);
            return Err(e);
        }
        Ok(Self {
            child: Some(child),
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
    ) -> Result<(Packet, Vec<u8>)> {
        self.requests
            .as_ref()
            .ok_or(ErrorKind::BrokenPipe)?
            .try_send((frame, reply))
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

impl Drop for Remote {
    fn drop(&mut self) {
        self.stop(true);
    }
}
