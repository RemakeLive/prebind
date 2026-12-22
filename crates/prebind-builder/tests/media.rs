#![forbid(unsafe_code)]

mod common;

use common::consumer_target;
use std::fs;
use std::io;
use std::process::Command;

#[test]
fn prepared_media_requires_explicit_engine_authorization_in_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("media-client");
    let cli = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_prebind-builder"))
            .current_dir(if args[0] == "new" { &root } else { &app })
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", consumer_target())
            .env_remove("PREBIND_MEDIA_FFMPEG")
            .env_remove("PREBIND_MEDIA_FFMPEG_SHA256")
            .env_remove("PREBIND_MEDIA_GST_LAUNCH")
            .env_remove("PREBIND_MEDIA_GST_LAUNCH_SHA256")
            .env_remove("PREBIND_MEDIA_PDFIUM")
            .env_remove("PREBIND_MEDIA_PDFIUM_SHA256")
            .env_remove("PREBIND_MEDIA_OPENCV")
            .env_remove("PREBIND_MEDIA_OPENCV_SHA256")
            .args(args)
            .output()?;
        assert!(
            result.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok::<_, io::Error>(String::from_utf8(result.stdout).unwrap())
    };
    cli(&["new", "media-client", "--profile", "micro"])?;
    assert!(cli(&["prepare", "media"])?.contains("provider=media"));
    cli(&["add", "media"])?;
    cli(&["install"])?;
    assert!(cli(&["check"])?.contains("installation=verified"));
    let info = cli(&["info", "media"])?;
    assert!(info.contains("package_version=1.3.0"));
    assert!(info.contains("method=media_gst_pcm_to_flac"));
    assert!(info.contains("method=media_pdf_page_count"));
    assert!(info.contains("method=media_pdf_render_rgba"));
    assert!(info.contains("method=media_opencv_canny"));
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    media::with(|api| {
        for error in [
            api.media_pcm_to_flac(vec![0; 2].into(), 8000, 1).unwrap_err(),
            api.media_rgba_to_png(vec![0, 64, 255, 17].into(), 1, 1).unwrap_err(),
            api.media_rgba_to_video(vec![0, 64, 255, 17].into(), 1, 1, 24).unwrap_err(),
        ] {
            assert!(error.to_string().contains("Media FFmpeg access denied"));
        }
        let gst = api.media_gst_pcm_to_flac(vec![0; 2].into(), 8000, 1).unwrap_err();
        assert!(gst.to_string().contains("Media GStreamer access denied"));
        let malformed = api.media_gst_pcm_to_flac(vec![0; 2].into(), 8000, 2).unwrap_err();
        assert!(malformed.to_string().contains("expected bounded, aligned s16le PCM"));
        let pdf = b"%PDF-1.4\n";
        assert!(api.media_pdf_page_count_ref(b"not PDF").unwrap_err().to_string().contains("Media requires a PDF"));
        assert!(api.media_pdf_page_count_ref(pdf).unwrap_err().to_string().contains("Media PDFium access denied"));
        assert!(api.media_opencv_canny_ref(&[0; 4], 1, 1, 90, 20).unwrap_err().to_string().contains("ordered Canny thresholds"));
        assert!(api.media_opencv_canny_ref(&[0; 4], 1, 1, 20, 100).unwrap_err().to_string().contains("Media OpenCV access denied"));
        println!("Media Micro default deny passed");
        Ok(())
    })?;
    let pdf = b"%PDF-1.4\n";
    let mut api = media::connect()?;
    assert!(api.media_pdf_render_rgba_ref(pdf, 0, 0, 1).unwrap_err().to_string().contains("render dimensions"));
    assert!(api.media_pdf_render_rgba_ref(pdf, 0, 1, 1).unwrap_err().to_string().contains("Media PDFium access denied"));
    Ok(())
}
"#,
    )?;
    assert!(cli(&["run"])?.contains("Media Micro default deny passed"));
    let lock = fs::read_to_string(app.join("Cargo.lock"))?;
    assert!(!lock.contains("name = \"pdfium-render\""));
    assert!(!lock.contains("name = \"opencv\""));
    Ok(())
}
