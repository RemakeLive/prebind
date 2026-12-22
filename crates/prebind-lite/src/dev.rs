//! Host-side access to a pinned development module watcher over private stdio.

use std::io::{self, ErrorKind};
use std::path::{Component, Path};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

#[allow(
    dead_code,
    reason = "shared with the watcher, which uses the opposite codec direction"
)]
#[path = "../../prebind/src/dev_frame.rs"]
mod frame;

/// Text rendered by a module at the specified activation generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// Activation generation to use when issuing a command.
    pub generation: u64,
    /// The module's rendered text.
    pub text: String,
}

/// Owns a development watcher for trusted local Rust sources.
///
/// Calls are synchronous and never retried. Dropping the session closes stdin
/// and leaves a background waiter to reap the watcher after cleanup.
pub struct Modules {
    requests: Option<SyncSender<Vec<u8>>>,
    replies: Option<Receiver<io::Result<frame::Reply>>>,
    exit: Receiver<io::Result<ExitStatus>>,
    timeout: Duration,
}

impl Modules {
    /// Verify the CLI's independent SHA-256 pin, then start watching `spec`
    /// relative to `root`. Startup does not wait for the first module build.
    /// The deadline applies to each exchange and to explicit shutdown.
    pub fn start(
        cli: &Path,
        pin: &str,
        root: &Path,
        spec: &Path,
        persistent: bool,
        timeout: Duration,
    ) -> io::Result<Self> {
        crate::process::check_timeout(timeout)?;
        if spec.as_os_str().is_empty()
            || !spec
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "expected a relative module spec",
            ));
        }
        let cli = crate::process::verified_path(cli, pin)?;
        let root = root.canonicalize()?;
        let mut command = Command::new(cli);
        command
            .current_dir(root)
            .args(["dev", "modules"])
            .arg(spec)
            .arg("--stdio");
        if persistent {
            command.arg("--persistent");
        }
        let (requests, outgoing) = mpsc::sync_channel::<Vec<u8>>(1);
        let (incoming, replies) = mpsc::sync_channel(1);
        let (start_input, input) = mpsc::sync_channel::<ChildStdin>(1);
        let (start_output, output) = mpsc::sync_channel::<ChildStdout>(1);
        let (started, child) = mpsc::sync_channel::<Child>(1);
        let (stopped, exit) = mpsc::sync_channel(1);
        let failures = incoming.clone();
        thread::Builder::new()
            .name("prebind-dev-modules-write".into())
            .spawn(move || {
                if let Ok(mut input) = input.recv() {
                    for request in outgoing {
                        if let Err(error) = frame::write(&mut input, &request) {
                            drop(input);
                            let _ = failures.send(Err(error));
                            break;
                        }
                    }
                }
            })?;
        thread::Builder::new()
            .name("prebind-dev-modules-read".into())
            .spawn(move || {
                if let Ok(mut output) = output.recv() {
                    loop {
                        let reply = frame::read(&mut output).and_then(|body| {
                            frame::Reply::decode(&body.ok_or(ErrorKind::UnexpectedEof)?)
                        });
                        let failed = reply.is_err();
                        if incoming.send(reply).is_err() || failed {
                            break;
                        }
                    }
                }
            })?;
        thread::Builder::new()
            .name("prebind-dev-modules-wait".into())
            .spawn(move || {
                if let Ok(mut child) = child.recv() {
                    let _ = stopped.send(child.wait());
                }
            })?;
        let mut child = crate::process::spawn_piped(&mut command)?;
        let input = child.stdin.take().expect("piped watcher stdin");
        let output = child.stdout.take().expect("piped watcher stdout");
        started.send(child).expect("watcher wait thread");
        start_input.send(input).expect("watcher write thread");
        start_output.send(output).expect("watcher read thread");
        Ok(Self {
            requests: Some(requests),
            replies: Some(replies),
            exit,
            timeout,
        })
    }

    /// Read the active module's view, or return `WouldBlock` before activation.
    /// A name not declared in the spec returns `NotFound`; an invalid name
    /// (including one longer than 64 bytes) returns `InvalidInput`.
    pub fn view(&mut self, name: &str) -> io::Result<View> {
        self.exchange(frame::Request::encode(name, 0, None)?, 0)
    }

    /// Apply one command and return the rendered view. A stale or zero
    /// generation returns `InvalidInput` without applying the command.
    /// Unknown or inactive modules return `NotFound` or `WouldBlock`, respectively.
    pub fn command(&mut self, name: &str, generation: u64, text: &str) -> io::Result<View> {
        self.exchange(
            frame::Request::encode(name, generation, Some(text))?,
            generation,
        )
    }

    /// Close stdin and wait for the watcher to clean up and exit. On timeout
    /// the session stays closed and the background waiter continues reaping it.
    pub fn shutdown(mut self) -> io::Result<()> {
        self.close();
        let status = self.exit.recv_timeout(self.timeout).map_err(wait_error)??;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("module watcher exited unsuccessfully"))
        }
    }

    fn close(&mut self) {
        drop(self.requests.take());
        drop(self.replies.take());
    }

    fn exchange(&mut self, request: Vec<u8>, generation: u64) -> io::Result<View> {
        let reply = (|| {
            self.requests
                .as_ref()
                .ok_or(ErrorKind::BrokenPipe)?
                .try_send(request)
                .map_err(|_| ErrorKind::BrokenPipe)?;
            self.replies
                .as_ref()
                .ok_or(ErrorKind::BrokenPipe)?
                .recv_timeout(self.timeout)
                .map_err(wait_error)?
        })();
        let reply = match reply {
            Ok(reply)
                if reply.status == frame::Status::Ok
                    && generation != 0
                    && reply.generation != generation =>
            {
                self.close();
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "unexpected module reply generation",
                ));
            }
            Ok(reply) => reply,
            Err(error) => {
                self.close();
                return Err(error);
            }
        };
        match reply.status {
            frame::Status::Ok => Ok(View {
                generation: reply.generation,
                text: reply.text,
            }),
            frame::Status::Inactive => Err(io::Error::new(
                ErrorKind::WouldBlock,
                "module is not active",
            )),
            frame::Status::Stale => Err(io::Error::new(
                ErrorKind::InvalidInput,
                "stale module generation",
            )),
            frame::Status::Error => Err(io::Error::other("module operation failed")),
            frame::Status::Unknown => Err(io::Error::new(ErrorKind::NotFound, "unknown module")),
        }
    }
}

fn wait_error(error: RecvTimeoutError) -> io::Error {
    match error {
        RecvTimeoutError::Timeout => ErrorKind::TimedOut.into(),
        RecvTimeoutError::Disconnected => ErrorKind::BrokenPipe.into(),
    }
}
