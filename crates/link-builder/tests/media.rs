#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::process::Command;

#[test]
fn prepared_media_requires_explicit_engine_authorization_in_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("client");
    let cli = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_link-builder"))
            .current_dir(if args[0] == "new" { &root } else { &app })
            .env("CARGO_NET_OFFLINE", "true")
            .env("LINK_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", root.join("target"))
            .env_remove("LINK_MEDIA_FFMPEG")
            .env_remove("LINK_MEDIA_FFMPEG_SHA256")
            .env_remove("LINK_MEDIA_GST_LAUNCH")
            .env_remove("LINK_MEDIA_GST_LAUNCH_SHA256")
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
    cli(&["new", "client", "--profile", "micro"])?;
    assert!(cli(&["prepare", "media"])?.contains("provider=media"));
    cli(&["add", "media"])?;
    cli(&["install"])?;
    assert!(cli(&["check"])?.contains("installation=verified"));
    let info = cli(&["info", "media"])?;
    assert!(info.contains("package_version=1.1.0"));
    assert!(info.contains("method=media_gst_pcm_to_flac"));
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.link/modules.rs");
fn main() -> link::Result<()> {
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
        println!("Media Micro default deny passed");
        Ok(())
    })
}
"#,
    )?;
    assert!(cli(&["run"])?.contains("Media Micro default deny passed"));
    Ok(())
}
