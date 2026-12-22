use std::env;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use prebind::{Bytes, Result};

const MAX_OUTPUT: usize = 512 * 1024;
const DEADLINE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Copy)]
pub(super) enum Tool {
    Ffmpeg,
    GStreamer,
    OpenCv,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "FFmpeg",
            Self::GStreamer => "GStreamer",
            Self::OpenCv => "OpenCV",
        }
    }
}

pub(super) enum Format {
    Flac {
        rate: u32,
        channels: u8,
    },
    GstFlac {
        rate: u32,
        channels: u8,
    },
    Png {
        width: u32,
        height: u32,
    },
    Matroska {
        width: u32,
        height: u32,
        fps: u32,
    },
    Canny {
        width: u32,
        height: u32,
        low: u8,
        high: u8,
    },
}

impl Format {
    fn tool(&self) -> Tool {
        match self {
            Self::GstFlac { .. } => Tool::GStreamer,
            Self::Canny { .. } => Tool::OpenCv,
            _ => Tool::Ffmpeg,
        }
    }

    fn raw_video(command: &mut Command, width: u32, height: u32, fps: u32) {
        command
            .args(["-f", "rawvideo", "-pixel_format", "rgba", "-video_size"])
            .arg(format!("{width}x{height}"))
            .arg("-framerate")
            .arg(fps.to_string());
    }

    fn configure(&self, command: &mut Command, work: &Path) {
        if let Self::Canny {
            width,
            height,
            low,
            high,
        } = *self
        {
            command.arg("canny-v1").args([
                width.to_string(),
                height.to_string(),
                low.to_string(),
                high.to_string(),
            ]);
            return;
        }
        if let Self::GstFlac { rate, channels } = *self {
            command
                .env("GST_REGISTRY_1_0", work.join("registry.bin"))
                .env("GST_REGISTRY_FORK", "no")
                .env("GST_PLUGIN_PATH_1_0", "")
                .env("XDG_DATA_HOME", work)
                .args([
                    "-q",
                    "fdsrc",
                    "fd=0",
                    "!",
                    "rawaudioparse",
                    "format=pcm",
                    "pcm-format=s16le",
                ])
                .arg(format!("sample-rate={rate}"))
                .arg(format!("num-channels={channels}"))
                .args(["!", "flacenc", "!", "fdsink", "fd=1"]);
            return;
        }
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
            Self::GstFlac { .. } | Self::Canny { .. } => unreachable!(),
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
            Self::GstFlac { .. } | Self::Canny { .. } => unreachable!(),
        };
        command.args(["-threads", "1", "pipe:1"]);
    }

    pub(super) fn header(&self) -> &'static [u8] {
        match self {
            Self::Flac { .. } | Self::GstFlac { .. } => b"fLaC",
            Self::Png { .. } => b"\x89PNG\r\n\x1a\n",
            Self::Matroska { .. } => b"\x1a\x45\xdf\xa3",
            Self::Canny { .. } => b"LCV1",
        }
    }
}

#[derive(Default)]
pub(super) struct Engine {
    pub(super) path: Option<PathBuf>,
    pub(super) pin: Option<String>,
}

impl Engine {
    pub(super) fn configured(tool: Tool) -> Self {
        let (path, pin) = match tool {
            Tool::Ffmpeg => ("PREBIND_MEDIA_FFMPEG", "PREBIND_MEDIA_FFMPEG_SHA256"),
            Tool::GStreamer => ("PREBIND_MEDIA_GST_LAUNCH", "PREBIND_MEDIA_GST_LAUNCH_SHA256"),
            Tool::OpenCv => ("PREBIND_MEDIA_OPENCV", "PREBIND_MEDIA_OPENCV_SHA256"),
        };
        Self {
            path: env::var_os(path).map(PathBuf::from),
            pin: env::var(pin).ok(),
        }
    }

    pub(super) fn convert(&self, input: Bytes, format: Format) -> Result<Bytes> {
        let path = self.verify(format.tool())?;
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder
            .prefix("prebind-media-")
            .tempdir()
            .map_err(|_| failed("create a private work directory"))?;
        let work = dir
            .path()
            .canonicalize()
            .map_err(|_| failed("locate the private work directory"))?;
        let mut command = command(path, &work);
        format.configure(&mut command, &work);
        let mut output = run(&mut command, input.0, DEADLINE)?;
        if !output.starts_with(format.header()) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unexpected Media output header",
            ));
        }
        if let Format::Canny { width, height, .. } = format {
            let header = format.header().len();
            let mask = &output[header..];
            if mask.len() != (width * height) as usize
                || !mask.iter().all(|&pixel| matches!(pixel, 0 | 255))
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "invalid Media OpenCV edge mask",
                ));
            }
            output.drain(..header);
        }
        Ok(output.into())
    }

    pub(super) fn verify(&self, tool: Tool) -> Result<&Path> {
        let name = tool.name();
        let Some((path, pin)) = self.path.as_deref().zip(self.pin.as_deref()) else {
            return Err(denied(format!(
                "Media {name} access denied; a path and SHA-256 pin are required",
            )));
        };
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
            || pin.len() != 64
            || !pin.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(denied(format!(
                "Media requires an absolute {name} executable and a SHA-256 pin",
            )));
        }
        #[cfg(windows)]
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        {
            return Err(denied(format!("Media requires a Windows {name} .exe")));
        }
        #[cfg(windows)]
        if matches!(tool, Tool::OpenCv)
            && path.components().any(|part| match part {
                Component::Prefix(prefix) => !matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ),
                Component::Normal(name) => name.to_string_lossy().contains(':'),
                _ => false,
            })
        {
            return Err(denied(format!(
                "Media requires a local Windows {name} .exe"
            )));
        }
        for (i, ancestor) in path.ancestors().enumerate() {
            let metadata = fs::symlink_metadata(ancestor).map_err(|_| {
                denied(format!(
                    "Media {name} executable or directory is unavailable"
                ))
            })?;
            let valid = if i == 0 {
                executable(&metadata)
            } else {
                metadata.is_dir()
            };
            if !valid || symlink_or_reparse(&metadata) {
                return Err(denied(format!(
                    "Media {name} path must be a regular executable without symlinks",
                )));
            }
        }
        let digest = prebind::digest(path)
            .map_err(|_| denied(format!("could not verify the Media {name} executable")))?;
        if !digest.eq_ignore_ascii_case(pin) {
            return Err(denied(format!("Media {name} executable pin mismatch")));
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

pub(super) fn symlink_or_reparse(metadata: &Metadata) -> bool {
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
            .map_err(|_| failed("start the encoder"))?,
    );
    let mut stdin = child.0.stdin.take().expect("piped encoder stdin");
    let stdout = child.0.stdout.take().expect("piped encoder stdout");
    let (send, events) = mpsc::sync_channel(2);
    let done = send.clone();
    thread::Builder::new()
        .name("prebind-media-input".into())
        .spawn(move || {
            let result = stdin
                .write_all(&input)
                .map_err(|_| failed("write encoder input"));
            drop(stdin);
            let _ = done.send(Event::Written(result));
        })
        .map_err(|_| failed("start the encoder input worker"))?;
    thread::Builder::new()
        .name("prebind-media-output".into())
        .spawn(move || {
            let mut output = Vec::new();
            let result = stdout
                .take(MAX_OUTPUT as u64 + 1)
                .read_to_end(&mut output)
                .map_err(|_| failed("read encoder output"))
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
        .map_err(|_| failed("start the encoder output worker"))?;

    let mut written = false;
    let mut output = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "Media encoder deadline exceeded",
            ));
        }
        if let Some(status) = child
            .0
            .try_wait()
            .map_err(|_| failed("wait for the encoder"))?
        {
            if !status.success() {
                return Err(failed("convert media with the encoder"));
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
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(failed("complete encoder I/O"))
            }
        }
    }
}

fn denied(message: String) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn failed(operation: &'static str) -> io::Error {
    io::Error::other(format!("Media could not {operation}"))
}
