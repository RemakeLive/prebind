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
    if mode == "-q" {
        assert_eq!(args.collect::<Vec<_>>(), [
            "fdsrc", "fd=0", "!", "rawaudioparse", "format=pcm", "pcm-format=s16le",
            "sample-rate=48000", "num-channels=2", "!", "flacenc", "!", "fdsink", "fd=1"
        ]);
        assert!(std::fs::read_dir(".")?.next().is_none());
        let work = std::env::current_dir()?.canonicalize()?;
        assert_eq!(std::env::var_os("GST_REGISTRY_1_0").unwrap(), work.join("registry.bin"));
        assert_eq!(std::env::var_os("GST_REGISTRY_FORK").unwrap(), "no");
        assert!(std::env::var_os("GST_PLUGIN_PATH_1_0").unwrap().is_empty());
        assert_eq!(std::env::var_os("XDG_DATA_HOME").unwrap(), work.as_os_str());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(".")?.permissions().mode() & 0o077, 0);
            assert_eq!(std::env::vars_os().count(), 4);
        }
        let mut body = Vec::new();
        io::stdin().read_to_end(&mut body)?;
        if body == [1; 4] {
            io::stdout().write_all(b"fLaCpartial")?;
            io::stdout().flush()?;
            return Err(io::Error::other("fixture refused conversion"));
        }
        assert_eq!(body, [0; 4]);
        return io::stdout().write_all(b"unexpected header");
    }
    if mode == "canny-v1" {
        assert_eq!(args.collect::<Vec<_>>(), ["2", "1", "20", "100"]);
        assert!(std::fs::read_dir(".")?.next().is_none());
        #[cfg(not(windows))]
        assert!(std::env::vars_os().next().is_none());
        let mut body = Vec::new();
        io::stdin().read_to_end(&mut body)?;
        assert_eq!(body.len(), 8);
        assert_eq!(&body[1..], &[0; 7]);
        return io::stdout().write_all(match body[0] {
            0 => b"LCV1\0\xff",
            1 => b"BAD1\0\xff",
            2 => b"LCV1\0",
            3 => b"LCV1\0\x80",
            4 => b"LCV1\0\xff\0",
            _ => unreachable!(),
        });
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
fn opencv_validates_requests_before_accessing_the_helper() {
    let mut provider = Provider::default();
    for (len, width, height, low, high) in [
        (0, 1, 1, 0, 255),
        (3, 1, 1, 0, 255),
        (5, 1, 1, 0, 255),
        (4, 0, 1, 0, 255),
        (4, 1, 257, 0, 255),
        (4, u32::MAX, u32::MAX, 0, 255),
        (4, 1, 1, 30, 30),
        (4, 1, 1, 30, 20),
    ] {
        assert_eq!(
            provider
                .media_opencv_canny(vec![0; len].into(), width, height, low, high)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    let error = provider
        .media_opencv_canny(vec![0; 256 * 256 * 4].into(), 256, 256, 0, 255)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("OpenCV access denied"));
}

#[test]
fn opencv_requires_the_pinned_helper_and_rejects_invalid_masks() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = fixture(&root)?;
    let call = |provider: &mut Provider, marker: u8| {
        provider.media_opencv_canny(vec![marker, 0, 0, 0, 0, 0, 0, 0].into(), 2, 1, 20, 100)
    };
    let mut provider = Provider {
        opencv: Engine {
            path: Some(path.clone()),
            pin: Some("0".repeat(64)),
        },
        ..Default::default()
    };
    let error = call(&mut provider, 0).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("OpenCV executable pin mismatch"));
    provider.opencv.pin = Some(prebind::digest(&path)?);
    assert_eq!(&call(&mut provider, 0)?[..], &[0, 255]);
    for bad in [1, 2, 3, 4] {
        let error = call(&mut provider, bad).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(error.to_string().contains(if bad == 1 {
            "output header"
        } else {
            "edge mask"
        }));
    }
    #[cfg(unix)]
    {
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&path, &alias)?;
        provider.opencv.path = Some(alias);
        assert!(call(&mut provider, 0)
            .unwrap_err()
            .to_string()
            .contains("without symlinks"));
        provider.opencv.path = Some(path.clone());
    }
    use std::io::Write as _;
    fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(b"changed since last call")?;
    assert!(call(&mut provider, 0)
        .unwrap_err()
        .to_string()
        .contains("OpenCV executable pin mismatch"));
    Ok(())
}

#[test]
#[ignore = "requires a local OpenCV helper and independently verified SHA-256 pin"]
fn pinned_opencv_returns_exact_canny_edges_and_ignores_alpha() -> Result<()> {
    const WIDTH: usize = 16;
    const HEIGHT: usize = 10;
    let mut provider = Provider {
        opencv: Engine::configured(Tool::OpenCv),
        ..Default::default()
    };
    let call = |provider: &mut Provider, frame: Vec<u8>| {
        provider.media_opencv_canny(frame.into(), WIDTH as u32, HEIGHT as u32, 20, 100)
    };
    let flat = [128, 128, 128, 17].repeat(WIDTH * HEIGHT);
    assert_eq!(&call(&mut provider, flat)?[..], &[0; WIDTH * HEIGHT]);
    let frame = |varied_alpha| {
        (0..WIDTH * HEIGHT)
            .flat_map(|index| {
                let gray = if index % WIDTH < WIDTH / 2 { 0 } else { 255 };
                let alpha = if varied_alpha {
                    (index as u8).wrapping_mul(173)
                } else {
                    255
                };
                [gray, gray, gray, alpha]
            })
            .collect()
    };
    let mut row = [0; WIDTH];
    row[WIDTH / 2 - 1] = 255;
    let expected = row.repeat(HEIGHT);
    assert_eq!(&call(&mut provider, frame(false))?[..], &expected);
    assert_eq!(&call(&mut provider, frame(true))?[..], &expected);
    println!("Pinned OpenCV Canny matched the flat and vertical edge masks, regardless of alpha");
    Ok(())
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
        let mut provider = Provider {
            gstreamer: Engine {
                path: engine.path.clone(),
                pin: engine.pin.clone(),
            },
            ffmpeg: engine,
            ..Default::default()
        };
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
            provider
                .media_gst_pcm_to_flac(vec![0; 2].into(), 8_000, 1)
                .unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        }
    }
}

fn red_pdf() -> Vec<u8> {
    use std::fmt::Write as _;
    let paint = "1 0 0 rg\n0 0 72 72 re f\n";
    let content = format!("<< /Length {} >>\nstream\n{paint}endstream", paint.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] /Resources << >> /Contents 4 0 R >>",
        content.as_str(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.into_iter().enumerate() {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", index + 1).unwrap();
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    pdf.into_bytes()
}

#[test]
fn pdfium_denies_by_default_and_validates_bounds_before_loading() {
    let mut provider = Provider::default();
    let bytes = red_pdf();
    let mut oversized = bytes.clone();
    oversized.resize(MAX_INPUT + 1, b' ');
    for bad in [
        Vec::new(),
        b"junk %PDF-1.4".to_vec(),
        b"%PDF".to_vec(),
        oversized,
    ] {
        assert_eq!(
            provider
                .media_pdf_page_count(bad.into())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    for (page, width, height) in [
        (0, 0, 1),
        (0, 1, 0),
        (0, 257, 1),
        (0, 1, u32::MAX),
        (1024, 1, 1),
    ] {
        assert_eq!(
            provider
                .media_pdf_render_rgba(bytes.clone().into(), page, width, height)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    assert!(matches!(provider.pdfium, pdf::Session::Pending(_)));
    assert!(provider
        .media_pdf_page_count(bytes.clone().into())
        .unwrap_err()
        .to_string()
        .contains("PDFium access denied"));
    assert!(matches!(
        provider.pdfium,
        pdf::Session::Failed(ErrorKind::PermissionDenied)
    ));
    let mut provider = Provider::default();
    assert!(provider
        .media_pdf_render_rgba(bytes.into(), 0, 256, 256)
        .unwrap_err()
        .to_string()
        .contains("PDFium access denied"));
}

#[test]
fn pdfium_refuses_unpinned_and_nonregular_libraries_without_loading() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("synthetic.dll");
    fs::write(&path, b"not a native library")?;
    let pin = prebind::digest(&path)?;
    let bytes = red_pdf();
    for (location, pin, expected) in [
        (Some(path.clone()), None, "access denied"),
        (None, Some(pin.clone()), "access denied"),
        (Some(path.clone()), Some("short".into()), "valid SHA-256"),
        (Some(path.clone()), Some("0".repeat(64)), "pin mismatch"),
        (
            Some("synthetic.dll".into()),
            Some(pin.clone()),
            "absolute local regular library",
        ),
        (
            Some(root.join("missing.dll")),
            Some(pin.clone()),
            "absolute local regular library",
        ),
        (
            Some(root.clone()),
            Some(pin.clone()),
            "absolute local regular library",
        ),
    ] {
        let mut provider = Provider {
            pdfium: pdf::Session::Pending(pdf::Config {
                path: location,
                pin,
            }),
            ..Default::default()
        };
        let error = provider
            .media_pdf_page_count(bytes.clone().into())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(
            provider
                .media_pdf_page_count(bytes.clone().into())
                .unwrap_err()
                .to_string(),
            "Media PDFium session is unavailable"
        );
        assert!(provider
            .media_pcm_to_flac(vec![0; 2].into(), 8000, 1)
            .unwrap_err()
            .to_string()
            .contains("FFmpeg access denied"));
        assert!(provider
            .media_gst_pcm_to_flac(vec![0; 2].into(), 8000, 1)
            .unwrap_err()
            .to_string()
            .contains("GStreamer access denied"));
    }
    #[cfg(unix)]
    {
        let alias = root.join("alias.dll");
        std::os::unix::fs::symlink(&path, &alias)?;
        let ancestor = root.join("linked");
        std::os::unix::fs::symlink(&root, &ancestor)?;
        for location in [alias, ancestor.join("synthetic.dll")] {
            let mut provider = Provider {
                pdfium: pdf::Session::Pending(pdf::Config {
                    path: Some(location),
                    pin: Some(pin.clone()),
                }),
                ..Default::default()
            };
            assert!(provider
                .media_pdf_page_count(bytes.clone().into())
                .unwrap_err()
                .to_string()
                .contains("without symlinks"));
        }
    }
    #[cfg(windows)]
    for location in [
        root.join("synthetic.exe"),
        root.join("synthetic.dll:other.dll"),
        r"\\localhost\share\pdfium.dll".into(),
    ] {
        let mut provider = Provider {
            pdfium: pdf::Session::Pending(pdf::Config {
                path: Some(location),
                pin: Some(pin.clone()),
            }),
            ..Default::default()
        };
        assert!(provider
            .media_pdf_page_count(bytes.clone().into())
            .unwrap_err()
            .to_string()
            .contains("absolute local regular library"));
    }
    Ok(())
}

#[test]
#[ignore = "requires a local PDFium library and independently verified SHA-256 pin"]
fn pinned_pdfium_renders_red_page_and_recovers_after_document_errors() -> Result<()> {
    let mut provider = Provider {
        pdfium: pdf::Session::configured(),
        ..Default::default()
    };
    let bytes = red_pdf();
    assert_eq!(provider.media_pdf_page_count(bytes.clone().into())?, 1);
    assert_eq!(
        provider
            .media_pdf_render_rgba(bytes.clone().into(), 1, 37, 19)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    let broken = b"%PDF-1.4\nnot a PDF\n%%EOF";
    assert_eq!(
        provider
            .media_pdf_page_count(broken.to_vec().into())
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    let rgba = provider.media_pdf_render_rgba(bytes.into(), 0, 37, 19)?;
    assert_eq!(rgba.len(), 37 * 19 * 4);
    let center = (9 * 37 + 18) * 4;
    assert_eq!(&rgba[center..center + 4], &[255, 0, 0, 255]);
    Ok(())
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
        for error in [
            provider
                .media_pcm_to_flac(vec![0; size].into(), rate, channels)
                .unwrap_err(),
            provider
                .media_gst_pcm_to_flac(vec![0; size].into(), rate, channels)
                .unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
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
    let pin = prebind::digest(&path)?;
    let mut provider = Provider {
        ffmpeg: Engine {
            path: Some(path.clone()),
            pin: Some("0".repeat(64)),
        },
        ..Default::default()
    };
    assert!(provider
        .media_rgba_to_png(vec![0; 4].into(), 1, 1)
        .unwrap_err()
        .to_string()
        .contains("pin mismatch"));
    #[cfg(unix)]
    {
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&path, &alias)?;
        let mut provider = Provider {
            ffmpeg: Engine {
                path: Some(alias),
                pin: Some(pin.clone()),
            },
            ..Default::default()
        };
        assert!(provider
            .media_rgba_to_png(vec![0; 4].into(), 1, 1)
            .unwrap_err()
            .to_string()
            .contains("without symlinks"));
    }
    let mut provider = Provider {
        ffmpeg: Engine {
            path: Some(path.clone()),
            pin: Some(pin),
        },
        ..Default::default()
    };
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
fn gstreamer_checks_its_own_pin_and_requires_a_successful_flac_output() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = fixture(&root)?;
    let pin = prebind::digest(&path)?;
    let mut provider = Provider {
        ffmpeg: Engine {
            path: Some(path.clone()),
            pin: Some(pin.clone()),
        },
        ..Default::default()
    };
    let convert = |provider: &mut Provider, byte| {
        provider.media_gst_pcm_to_flac(vec![byte; 4].into(), 48_000, 2)
    };
    assert!(convert(&mut provider, 0)
        .unwrap_err()
        .to_string()
        .contains("GStreamer access denied"));
    provider.gstreamer = Engine {
        path: Some(path.clone()),
        pin: Some("0".repeat(64)),
    };
    assert!(convert(&mut provider, 0)
        .unwrap_err()
        .to_string()
        .contains("GStreamer executable pin mismatch"));
    provider.gstreamer.pin = Some(pin);
    #[cfg(unix)]
    {
        let alias = root.join("engine-alias");
        std::os::unix::fs::symlink(&path, &alias)?;
        provider.gstreamer.path = Some(alias);
        assert!(convert(&mut provider, 0)
            .unwrap_err()
            .to_string()
            .contains("without symlinks"));
        provider.gstreamer.path = Some(path.clone());
    }
    let invalid = convert(&mut provider, 0).unwrap_err();
    assert_eq!(invalid.kind(), ErrorKind::InvalidData);
    assert!(invalid.to_string().contains("output header"));
    let partial = convert(&mut provider, 1).unwrap_err();
    assert_eq!(partial.kind(), ErrorKind::Other);
    assert!(partial
        .to_string()
        .contains("convert media with the encoder"));
    use std::io::Write as _;
    fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(b"changed")?;
    assert!(convert(&mut provider, 0)
        .unwrap_err()
        .to_string()
        .contains("GStreamer executable pin mismatch"));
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

fn decode(engine: &Engine, encoded: Bytes, input: &str, output: &[&str]) -> Result<Vec<u8>> {
    let path = engine.verify(Tool::Ffmpeg)?;
    let dir = tempfile::tempdir()?;
    let mut command = engine::command(path, dir.path());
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
}

#[test]
#[ignore = "requires a local FFmpeg executable and independently verified SHA-256 pin"]
fn pinned_ffmpeg_round_trips_pcm_png_and_ffv1_including_alpha() -> Result<()> {
    let mut provider = Provider {
        ffmpeg: Engine::configured(Tool::Ffmpeg),
        ..Default::default()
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
        decode(
            &provider.ffmpeg,
            flac,
            "flac",
            &["-f", "s16le", "-c:a", "pcm_s16le"]
        )?,
        pcm
    );

    let rgba: Vec<u8> = (0..4u8 * 5 * 3)
        .flat_map(|i| [i.wrapping_mul(17), 255 - i, 142 ^ i, i.wrapping_mul(31)])
        .collect();
    let frame = &rgba[..4 * 5 * 4];
    let png = provider.media_rgba_to_png(frame.to_vec().into(), 4, 5)?;
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let rawvideo = ["-f", "rawvideo", "-pix_fmt", "rgba"];
    assert_eq!(
        decode(&provider.ffmpeg, png, "image2pipe", &rawvideo)?,
        frame
    );

    let video = provider.media_rgba_to_video(rgba.clone().into(), 4, 5, 24)?;
    assert!(video.starts_with(b"\x1a\x45\xdf\xa3"));
    assert_eq!(
        decode(&provider.ffmpeg, video, "matroska", &rawvideo)?,
        rgba
    );
    println!("Pinned FFmpeg FLAC, PNG and FFV1 round trips matched byte-for-byte");
    Ok(())
}

#[test]
#[ignore = "requires independently pinned local GStreamer and FFmpeg executables"]
fn pinned_gstreamer_round_trips_mono_and_stereo_pcm() -> Result<()> {
    let mut provider = Provider {
        gstreamer: Engine::configured(Tool::GStreamer),
        ..Default::default()
    };
    let decoder = Engine::configured(Tool::Ffmpeg);
    for (rate, channels) in [(8_000, 1), (96_000, 2)] {
        let pcm: Vec<_> = (-3072i16..3072)
            .flat_map(|sample| [sample.wrapping_mul(157), sample.wrapping_mul(-511)])
            .take(3072 * usize::from(channels))
            .flat_map(i16::to_le_bytes)
            .collect();
        let flac = provider.media_gst_pcm_to_flac(pcm.clone().into(), rate, channels)?;
        assert!(flac.starts_with(b"fLaC"));
        assert_eq!(flac[4] & 0x7f, 0);
        let streaminfo = u64::from_be_bytes(flac[18..26].try_into().unwrap());
        assert_eq!(streaminfo >> 44, u64::from(rate));
        assert_eq!(((streaminfo >> 41) & 7) + 1, u64::from(channels));
        assert_eq!(((streaminfo >> 36) & 31) + 1, 16);
        assert_eq!(
            decode(
                &decoder,
                flac,
                "flac",
                &["-f", "s16le", "-c:a", "pcm_s16le"]
            )?,
            pcm
        );
    }
    println!("Pinned GStreamer mono and stereo FLAC round trips matched byte-for-byte");
    Ok(())
}
