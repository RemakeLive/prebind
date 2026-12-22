use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

use prebind::Result;

use crate::pipeline::input;

const FILE_LIMIT: u64 = 64 * 1024;
const AUDIO_LIMIT: u64 = 96 * 1024;

pub struct Files {
    root: PathBuf,
    #[cfg(target_os = "linux")]
    dir: File,
    pub names: Vec<String>,
}

impl Files {
    pub fn open(path: &Path) -> Result<Self> {
        let root = std::env::current_dir()?.join(path);
        for parent in root.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            let info = fs::symlink_metadata(parent)?;
            if !info.is_dir() || prebind_like(&info) {
                return Err(input("expected a directory without symlinks"));
            }
        }
        let root = root.canonicalize()?;
        #[cfg(target_os = "linux")]
        let dir = File::open(&root)?;
        let mut names = Vec::new();
        for (i, item) in fs::read_dir(&root)?.enumerate() {
            if i >= 256 {
                return Err(input("file root exceeds 256 directory entries"));
            }
            let item = item?;
            let info = fs::symlink_metadata(item.path())?;
            if !info.is_file() || prebind_like(&info) || info.len() > FILE_LIMIT {
                continue;
            }
            if let Some(name) = item.file_name().to_str().filter(|name| {
                !name.starts_with('.')
                    && name.len() <= 128
                    && !name.chars().any(char::is_control)
                    && !name.contains(['\\', '/', ':'])
            }) {
                if kind(name).is_some() {
                    names.push(name.into());
                }
            }
        }
        names.sort();
        names.truncate(64);
        Ok(Self {
            root,
            #[cfg(target_os = "linux")]
            dir,
            names,
        })
    }

    pub fn preview(&self, index: usize) -> Result<FilePreview> {
        let name = self
            .names
            .get(index)
            .ok_or_else(|| input("unknown file selection"))?;
        let path = self.root.join(name);
        let metadata = fs::symlink_metadata(&path)?;
        if prebind_like(&metadata) || !metadata.is_file() || metadata.len() > FILE_LIMIT {
            return Err(input("preview requires a bounded regular file"));
        }
        #[cfg(target_os = "linux")]
        let file = {
            use rustix::fs::{openat, Mode, OFlags};
            File::from(openat(
                &self.dir,
                name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                Mode::empty(),
            )?)
        };
        #[cfg(not(target_os = "linux"))]
        let file = File::open(&path)?;
        let bytes = read(file, FILE_LIMIT)?;
        match kind(name) {
            Some("png")
                if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")
                    && bytes.get(16..24).is_some_and(|dims| {
                        dims.as_chunks::<4>()
                            .0
                            .iter()
                            .all(|word| (1..=1024).contains(&u32::from_be_bytes(*word)))
                    }) =>
            {
                Ok(FilePreview::Png(
                    base64_simd::STANDARD.encode_to_string(&bytes),
                ))
            }
            Some("text") => {
                let text = String::from_utf8(bytes).map_err(|_| input("preview is not UTF-8"))?;
                if text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
                {
                    return Err(input("preview contains binary content"));
                }
                Ok(FilePreview::Text(text.chars().take(12000).collect()))
            }
            _ => Err(input("preview is not a bounded PNG or UTF-8 text")),
        }
    }
}

pub enum FilePreview {
    Text(String),
    Png(String),
}

fn kind(name: &str) -> Option<&'static str> {
    match Path::new(name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => Some("png"),
        "txt" | "md" | "json" | "toml" | "csv" | "log" => Some("text"),
        _ => None,
    }
}

fn prebind_like(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    info.file_type().is_symlink()
}

fn read(file: File, cap: u64) -> Result<Vec<u8>> {
    let info = file.metadata()?;
    if !info.is_file() || info.len() > cap {
        return Err(input("expected a bounded regular file"));
    }
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(input("file exceeded byte limit"));
    }
    Ok(bytes)
}

pub struct Audio {
    pub label: &'static str,
    pub data: String,
    pub channels: u16,
    pub rate: u32,
    pub ms: u64,
}

impl Audio {
    pub fn open(path: Option<&Path>) -> Result<Self> {
        let bytes = if let Some(path) = path {
            let info = fs::symlink_metadata(path)?;
            if prebind_like(&info) || !info.is_file() {
                return Err(input("expected a regular WAV file"));
            }
            read(File::open(path)?, AUDIO_LIMIT)?
        } else {
            tone()
        };
        let (channels, rate, samples) = wav(&bytes)?;
        Ok(Self {
            label: if path.is_some() {
                "Authorized WAV file"
            } else {
                "Studio tone · 440 Hz"
            },
            data: base64_simd::STANDARD.encode_to_string(&bytes),
            channels,
            rate,
            ms: samples as u64 * 1000 / u64::from(rate),
        })
    }
}

fn wav(bytes: &[u8]) -> Result<(u16, u32, usize)> {
    let bad = || input("expected bounded PCM 16-bit WAV (mono/stereo)");
    let word = |offset| {
        bytes
            .get(offset..offset + 2)
            .and_then(|x| x.try_into().ok())
            .map(u16::from_le_bytes)
            .ok_or_else(bad)
    };
    let long = |offset| {
        bytes
            .get(offset..offset + 4)
            .and_then(|x| x.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or_else(bad)
    };
    if bytes.get(..4) != Some(b"RIFF")
        || bytes.get(8..12) != Some(b"WAVE")
        || long(4)? as usize != bytes.len() - 8
    {
        return Err(bad());
    }
    let mut position = 12;
    let (mut format, mut size) = (None, None);
    for _ in 0..32 {
        if position == bytes.len() {
            let (channels, rate) = format.ok_or_else(bad)?;
            let size: usize = size.ok_or_else(bad)?;
            let frame = usize::from(channels) * 2;
            if size == 0 || !size.is_multiple_of(frame) {
                return Err(bad());
            }
            return Ok((channels, rate, size / frame));
        }
        let len = long(position + 4)? as usize;
        let start = position + 8;
        let next = start
            .checked_add(len)
            .and_then(|end| end.checked_add(len % 2))
            .filter(|&end| end <= bytes.len())
            .ok_or_else(bad)?;
        match bytes.get(position..position + 4) {
            Some(b"fmt ") if len >= 16 && format.is_none() => {
                let channels = word(start + 2)?;
                let rate = long(start + 4)?;
                if word(start)? != 1
                    || !matches!(channels, 1 | 2)
                    || !(8000..=48000).contains(&rate)
                    || word(start + 14)? != 16
                    || word(start + 12)? != channels * 2
                    || long(start + 8)? != rate * u32::from(channels) * 2
                {
                    return Err(bad());
                }
                format = Some((channels, rate));
            }
            Some(b"data") if size.is_none() => size = Some(len),
            Some(b"fmt " | b"data") => return Err(bad()),
            _ => {}
        }
        position = next;
    }
    Err(bad())
}

fn tone() -> Vec<u8> {
    const RATE: u32 = 16000;
    const SAMPLES: u32 = 5600;
    let mut bytes = Vec::new();
    bytes.extend(b"RIFF");
    bytes.extend((36 + SAMPLES * 2).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend([1, 0, 1, 0]);
    bytes.extend(RATE.to_le_bytes());
    bytes.extend((RATE * 2).to_le_bytes());
    bytes.extend([2, 0, 16, 0]);
    bytes.extend(b"data");
    bytes.extend((SAMPLES * 2).to_le_bytes());
    for index in 0..SAMPLES {
        let angle = index as f32 * 440.0 * std::f32::consts::TAU / RATE as f32;
        let envelope = index.min(SAMPLES - index).min(320) as f32 / 320.0;
        bytes.extend(((angle.sin() * envelope * 6000.0) as i16).to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_tone_and_refuses_truncated_or_non_pcm_wav() {
        let mut bytes = tone();
        assert_eq!(wav(&bytes).unwrap(), (1, 16000, 5600));
        assert!(wav(&bytes[..bytes.len() - 1]).is_err());
        bytes[20] = 3;
        assert!(wav(&bytes).is_err());
    }

    #[test]
    fn lists_regular_children_and_rejects_replaced_symlink() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(root.join("note.txt"), "plain <text>")?;
        fs::write(root.join(".hidden.txt"), "excluded")?;
        fs::write(root.join("page.html"), "<iframe>")?;
        let files = Files::open(&root)?;
        assert_eq!(files.names, ["note.txt"]);
        assert!(matches!(files.preview(0)?, FilePreview::Text(text) if text == "plain <text>"));
        assert!(files.preview(1).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(root.join("note.txt"))?;
            std::os::unix::fs::symlink(root.join(".hidden.txt"), root.join("note.txt"))?;
            assert!(files.preview(0).is_err());
        }
        Ok(())
    }
}
