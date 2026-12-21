use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::*;

const FIXTURE: &str = r#"
#![forbid(unsafe_code)]
use std::io::{self, Read, Write};
use std::time::Duration;
fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().unwrap();
    if mode == "-nostdin" {
        assert_eq!(args.collect::<Vec<_>>(), [
            "-v", "error", "-threads", "1", "-filter_threads", "1", "-protocol_whitelist", "pipe",
            "-f", "rawvideo", "-pixel_format", "rgba", "-video_size", "1x1", "-framerate", "1",
            "-i", "pipe:0", "-map", "0:v:0", "-map_metadata", "-1", "-map_chapters", "-1",
            "-frames:v", "1", "-c:v", "png", "-pix_fmt", "rgba", "-f", "image2pipe",
            "-threads", "1", "pipe:1"
        ]);
        assert!(std::fs::read_dir(".")?.next().is_none());
        #[cfg(not(windows))]
        assert!(std::env::vars_os().next().is_none());
        let mut body = Vec::new();
        io::stdin().read_to_end(&mut body)?;
        assert_eq!(body, [0; 4]);
        return io::stdout().write_all(b"unexpected header");
    }
    std::fs::write(args.next().unwrap(), std::process::id().to_string())?;
    let mut out = io::stdout().lock();
    match mode.to_str().unwrap() {
        "timeout" => out.write_all(b"fLaCpartial")?,
        "overflow" => out.write_all(&vec![0; 512 * 1024 + 1])?,
        "nonzero" => {
            io::stdin().read_to_end(&mut Vec::new())?;
            out.write_all(b"fLaCpartial")?;
            out.flush()?;
            return Err(io::Error::other("fixture refused conversion"));
        }
        _ => unreachable!(),
    }
    out.flush()?;
    std::thread::sleep(Duration::from_secs(30));
    Ok(())
}
"#;

fn fixture(dir: &Path) -> Result<std::path::PathBuf> {
    let source = dir.join("fixture.rs");
    let binary = dir.join(format!("fixture{}", env::consts::EXE_SUFFIX));
    fs::write(&source, FIXTURE)?;
    let result = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .arg(source)
        .arg("-o")
        .arg(&binary)
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(binary)
}

#[test]
fn default_and_incomplete_engine_configuration_are_denied() {
    for engine in [
        Engine::default(),
        Engine {
            path: Some("ffmpeg".into()),
            pin: None,
        },
        Engine {
            path: None,
            pin: Some("0".repeat(64)),
        },
    ] {
        let mut provider = Provider(engine);
        for error in [
            provider
                .media_pcm_to_flac(vec![0; 2].into(), 8_000, 1)
                .unwrap_err(),
            provider
                .media_rgba_to_png(vec![0; 4].into(), 1, 1)
                .unwrap_err(),
            provider
                .media_rgba_to_video(vec![0; 4].into(), 1, 1, 1)
                .unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        }
    }
}

#[test]
fn invalid_media_is_refused_before_engine_lookup() {
    let mut provider = Provider::default();
    for (size, rate, channels) in [
        (0, 8_000, 1),
        (1, 8_000, 1),
        (2, 7_999, 1),
        (2, 96_001, 1),
        (2, 8_000, 0),
        (6, 8_000, 3),
        (2, 8_000, 2),
        (MAX_INPUT + 2, 8_000, 1),
    ] {
        assert_eq!(
            provider
                .media_pcm_to_flac(vec![0; size].into(), rate, channels)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    for (size, width, height) in [
        (0, 1, 1),
        (3, 1, 1),
        (8, 1, 1),
        (4, 0, 1),
        (4, 513, 1),
        (4, u32::MAX, u32::MAX),
        (512 * 512 * 4, 512, 512),
    ] {
        assert_eq!(
            provider
                .media_rgba_to_png(vec![0; size].into(), width, height)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    for (size, width, height, fps) in [
        (0, 1, 1, 1),
        (5, 1, 1, 1),
        (4, 1, 0, 1),
        (4, 1, 513, 1),
        (4, 1, 1, 0),
        (4, 1, 1, 61),
        (121 * 4, 1, 1, 60),
        (MAX_INPUT + 4, 1, 1, 60),
    ] {
        assert_eq!(
            provider
                .media_rgba_to_video(vec![0; size].into(), width, height, fps)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
}

#[test]
fn wrong_pin_and_symlink_are_refused() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = fixture(&root)?;
    let pin = link::digest(&path)?;
    let mut provider = Provider(Engine {
        path: Some(path.clone()),
        pin: Some("0".repeat(64)),
    });
    assert!(provider
        .media_rgba_to_png(vec![0; 4].into(), 1, 1)
        .unwrap_err()
        .to_string()
        .contains("pin mismatch"));
    #[cfg(unix)]
    {
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&path, &alias)?;
        let mut provider = Provider(Engine {
            path: Some(alias),
            pin: Some(pin.clone()),
        });
        assert!(provider
            .media_rgba_to_png(vec![0; 4].into(), 1, 1)
            .unwrap_err()
            .to_string()
            .contains("without symlinks"));
    }
    let mut provider = Provider(Engine {
        path: Some(path.clone()),
        pin: Some(pin),
    });
    let error = provider
        .media_rgba_to_png(vec![0; 4].into(), 1, 1)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    assert!(error.to_string().contains("output header"));
    let mut binary = fs::OpenOptions::new().append(true).open(path)?;
    use std::io::Write as _;
    binary.write_all(b"changed after validation")?;
    drop(binary);
    assert!(provider
        .media_rgba_to_png(vec![0; 4].into(), 1, 1)
        .unwrap_err()
        .to_string()
        .contains("pin mismatch"));
    Ok(())
}

#[test]
fn subprocess_timeout_overflow_and_nonzero_exit_never_return_partial_output() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = fixture(&root)?;
    for (mode, expected, timeout) in [
        ("timeout", ErrorKind::TimedOut, Duration::from_secs(1)),
        ("overflow", ErrorKind::InvalidData, Duration::from_secs(3)),
        ("nonzero", ErrorKind::Other, Duration::from_secs(3)),
    ] {
        let pid = root.join(mode);
        let mut command = engine::command(&path, &root);
        command.arg(mode).arg(&pid);
        let error = engine::run(&mut command, vec![0; MAX_INPUT], timeout).unwrap_err();
        assert_eq!(error.kind(), expected, "{mode}: {error}");
        let pid = fs::read_to_string(pid)?.parse::<u32>().unwrap();
        #[cfg(target_os = "linux")]
        assert!(
            !Path::new("/proc").join(pid.to_string()).exists(),
            "{mode} child survived"
        );
        #[cfg(not(target_os = "linux"))]
        let _ = pid;
    }
    Ok(())
}

#[test]
#[ignore = "requires a local FFmpeg executable and independently verified SHA-256 pin"]
fn pinned_ffmpeg_round_trips_pcm_png_and_ffv1_including_alpha() -> Result<()> {
    let mut provider = Provider(Engine::configured());
    let engine = provider.0.path.clone().expect("set LINK_MEDIA_FFMPEG");
    let pin = provider
        .0
        .pin
        .clone()
        .expect("set LINK_MEDIA_FFMPEG_SHA256");
    let dir = tempfile::tempdir()?;
    let decode = |encoded: Bytes, input: &str, output: &[&str]| -> Result<Vec<u8>> {
        assert!(link::digest(&engine)?.eq_ignore_ascii_case(&pin));
        let mut command = engine::command(&engine, dir.path());
        command
            .args([
                "-nostdin",
                "-v",
                "error",
                "-threads",
                "1",
                "-filter_threads",
                "1",
                "-protocol_whitelist",
                "pipe",
                "-f",
                input,
                "-i",
                "pipe:0",
            ])
            .args(output)
            .args(["-threads", "1", "pipe:1"]);
        engine::run(&mut command, encoded.0, Duration::from_secs(3))
    };
    let pcm: Vec<_> = (-200i16..200)
        .flat_map(|sample| {
            [sample, sample * 163]
                .into_iter()
                .flat_map(i16::to_le_bytes)
        })
        .collect();
    let flac = provider.media_pcm_to_flac(pcm.clone().into(), 48_000, 2)?;
    assert!(flac.starts_with(b"fLaC"));
    assert_eq!(
        decode(flac, "flac", &["-f", "s16le", "-c:a", "pcm_s16le"])?,
        pcm
    );

    let rgba: Vec<u8> = (0..4u8 * 5 * 3)
        .flat_map(|i| [i.wrapping_mul(17), 255 - i, 142 ^ i, i.wrapping_mul(31)])
        .collect();
    let frame = &rgba[..4 * 5 * 4];
    let png = provider.media_rgba_to_png(frame.to_vec().into(), 4, 5)?;
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let rawvideo = ["-f", "rawvideo", "-pix_fmt", "rgba"];
    assert_eq!(decode(png, "image2pipe", &rawvideo)?, frame);

    let video = provider.media_rgba_to_video(rgba.clone().into(), 4, 5, 24)?;
    assert!(video.starts_with(b"\x1a\x45\xdf\xa3"));
    assert_eq!(decode(video, "matroska", &rawvideo)?, rgba);
    println!("Pinned FFmpeg FLAC, PNG and FFV1 round trips matched byte-for-byte");
    Ok(())
}
