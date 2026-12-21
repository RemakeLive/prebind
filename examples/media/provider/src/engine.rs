use std::env;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use link::{Bytes, Result};

const MAX_OUTPUT: usize = 512 * 1024;
const DEADLINE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(5);

pub(super) enum Format {
    Flac { rate: u32, channels: u8 },
    Png { width: u32, height: u32 },
    Matroska { width: u32, height: u32, fps: u32 },
}

impl Format {
    fn raw_video(command: &mut Command, width: u32, height: u32, fps: u32) {
        command
            .args(["-f", "rawvideo", "-pixel_format", "rgba", "-video_size"])
            .arg(format!("{width}x{height}"))
            .arg("-framerate")
            .arg(fps.to_string());
    }

    fn configure(&self, command: &mut Command) {
        command.args([
            "-nostdin",
            "-v",
            "error",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-protocol_whitelist",
            "pipe",
        ]);
        match *self {
            Self::Flac { rate, channels } => {
                command
                    .args(["-f", "s16le", "-ar"])
                    .arg(rate.to_string())
                    .arg("-ac")
                    .arg(channels.to_string());
            }
            Self::Png { width, height } => Self::raw_video(command, width, height, 1),
            Self::Matroska { width, height, fps } => Self::raw_video(command, width, height, fps),
        }
        let stream = if matches!(self, Self::Flac { .. }) {
            "0:a:0"
        } else {
            "0:v:0"
        };
        command.args([
            "-i",
            "pipe:0",
            "-map",
            stream,
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
        ]);
        match self {
            Self::Flac { .. } => command.args(["-c:a", "flac", "-f", "flac"]),
            Self::Png { .. } => command.args([
                "-frames:v",
                "1",
                "-c:v",
                "png",
                "-pix_fmt",
                "rgba",
                "-f",
                "image2pipe",
            ]),
            Self::Matroska { .. } => {
                command.args(["-c:v", "ffv1", "-pix_fmt", "bgra", "-f", "matroska"])
            }
        };
        command.args(["-threads", "1", "pipe:1"]);
    }

    pub(super) fn header(&self) -> &'static [u8] {
        match self {
            Self::Flac { .. } => b"fLaC",
            Self::Png { .. } => b"\x89PNG\r\n\x1a\n",
            Self::Matroska { .. } => b"\x1a\x45\xdf\xa3",
        }
    }
}

#[derive(Default)]
pub(super) struct Engine {
    pub(super) path: Option<PathBuf>,
    pub(super) pin: Option<String>,
}

impl Engine {
    pub(super) fn configured() -> Self {
        Self {
            path: env::var_os("LINK_MEDIA_FFMPEG").map(PathBuf::from),
            pin: env::var("LINK_MEDIA_FFMPEG_SHA256").ok(),
        }
    }

    pub(super) fn convert(&self, input: Bytes, format: Format) -> Result<Bytes> {
        let path = self.verify()?;
        let dir = tempfile::tempdir().map_err(|_| failed("create a private work directory"))?;
        let mut command = command(path, dir.path());
        format.configure(&mut command);
        let output = run(&mut command, input.0, DEADLINE)?;
        if !output.starts_with(format.header()) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unexpected Media output header",
            ));
        }
        Ok(output.into())
    }

    fn verify(&self) -> Result<&Path> {
        let Some((path, pin)) = self.path.as_deref().zip(self.pin.as_deref()) else {
            return Err(denied(
                "Media FFmpeg access denied; a path and SHA-256 pin are required",
            ));
        };
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
            || pin.len() != 64
            || !pin.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(denied(
                "Media requires an absolute FFmpeg executable and a SHA-256 pin",
            ));
        }
        #[cfg(windows)]
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        {
            return Err(denied("Media requires a Windows FFmpeg .exe"));
        }
        for (i, ancestor) in path.ancestors().enumerate() {
            let metadata = fs::symlink_metadata(ancestor)
                .map_err(|_| denied("Media FFmpeg executable or directory is unavailable"))?;
            let valid = if i == 0 {
                executable(&metadata)
            } else {
                metadata.is_dir()
            };
            if !valid || symlink_or_reparse(&metadata) {
                return Err(denied(
                    "Media FFmpeg path must be a regular executable without symlinks",
                ));
            }
        }
        let digest = link::digest(path)
            .map_err(|_| denied("could not verify the Media FFmpeg executable"))?;
        if !digest.eq_ignore_ascii_case(pin) {
            return Err(denied("Media FFmpeg executable pin mismatch"));
        }
        Ok(path)
    }
}

fn executable(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    metadata.is_file()
}

fn symlink_or_reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

pub(super) fn command(path: &Path, dir: &Path) -> Command {
    let mut command = Command::new(path);
    command.current_dir(dir).env_clear();
    #[cfg(windows)]
    if let Some(system_root) = env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }
    command
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

enum Event {
    Written(Result<()>),
    Read(Result<Vec<u8>>),
}

pub(super) fn run(command: &mut Command, input: Vec<u8>, timeout: Duration) -> Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut child = Running(
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| failed("start FFmpeg"))?,
    );
    let mut stdin = child.0.stdin.take().expect("piped FFmpeg stdin");
    let stdout = child.0.stdout.take().expect("piped FFmpeg stdout");
    let (send, events) = mpsc::sync_channel(2);
    let done = send.clone();
    thread::Builder::new()
        .name("link-media-input".into())
        .spawn(move || {
            let result = stdin
                .write_all(&input)
                .map_err(|_| failed("write FFmpeg input"));
            drop(stdin);
            let _ = done.send(Event::Written(result));
        })
        .map_err(|_| failed("start the FFmpeg input worker"))?;
    thread::Builder::new()
        .name("link-media-output".into())
        .spawn(move || {
            let mut output = Vec::new();
            let result = stdout
                .take(MAX_OUTPUT as u64 + 1)
                .read_to_end(&mut output)
                .map_err(|_| failed("read FFmpeg output"))
                .and_then(|size| {
                    if size > MAX_OUTPUT {
                        Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "Media output exceeds 512 KiB",
                        ))
                    } else {
                        Ok(output)
                    }
                });
            let _ = send.send(Event::Read(result));
        })
        .map_err(|_| failed("start the FFmpeg output worker"))?;

    let mut written = false;
    let mut output = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "Media FFmpeg deadline exceeded",
            ));
        }
        if let Some(status) = child.0.try_wait().map_err(|_| failed("wait for FFmpeg"))? {
            if !status.success() {
                return Err(failed("convert media with FFmpeg"));
            }
            if written {
                if let Some(output) = output.take() {
                    return Ok(output);
                }
            }
        }
        let wait = remaining.min(POLL);
        match events.recv_timeout(wait) {
            Ok(Event::Written(result)) => {
                result?;
                written = true;
            }
            Ok(Event::Read(result)) => output = Some(result?),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) if written && output.is_some() => {
                thread::sleep(wait)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(failed("complete FFmpeg I/O")),
        }
    }
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn failed(operation: &'static str) -> io::Error {
    io::Error::other(format!("Media could not {operation}"))
}
