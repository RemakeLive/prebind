#![forbid(unsafe_code)]

mod common;

use common::consumer_target;
use std::fs;
use std::io;
use std::process::Command;

#[test]
fn prepared_services_aliases_run_from_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("services-client");
    let watched = root.join("watched");
    fs::create_dir(&watched)?;
    let command = |args: &[&str], configured: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        command
            .current_dir(if args.first() == Some(&"new") {
                &root
            } else {
                &app
            })
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", consumer_target())
            .env_remove("PREBIND_SERVICES_AUDIO_PLAYBACK")
            .env_remove("PREBIND_SERVICES_AUDIO_CAPTURE")
            .args(args);
        for key in std::env::vars_os().map(|(key, _)| key) {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("PREBIND_SERVICES_WATCH_")
            {
                command.env_remove(key);
            }
        }
        if configured {
            command.env("PREBIND_SERVICES_WATCH_FIXTURE", &watched);
        }
        command
    };
    let cli = |args: &[&str], configured: bool| {
        let output = command(args, configured).output()?;
        assert!(
            output.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok::<_, io::Error>(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    cli(&["new", "services-client", "--profile", "micro"], false)?;
    for alias in ["photo", "localnet", "sqlx", "zipfile", "audio", "notify"] {
        let prepare = cli(&["prepare", alias], false)?;
        assert!(prepare.contains("provider=services"));
        assert_eq!(prepare.contains("provider_sha256="), alias == "photo");
    }
    cli(
        &[
            "add", "photo", "localnet", "sqlx", "zipfile", "audio", "notify", "services",
        ],
        false,
    )?;
    let info = cli(&["info", "photo"], false)?;
    assert!(info.contains("package_version=1.3.0"));
    assert!(info.contains("method=photo_thumbnail"));
    assert!(info.contains("method=photo_png_rgba"));
    assert!(!info.contains("method=http_local_echo"));
    let info = cli(&["info", "audio"], false)?;
    assert!(info.contains("method=audio_peak"));
    assert!(info.contains("method=audio_play_wav"));
    assert!(info.contains("method=audio_capture_wav"));
    cli(&["install"], false)?;
    for method in [
        "notify.notify_open",
        "notify.notify_poll",
        "notify.notify_close",
    ] {
        let result = command(&["pipeline", "check", method], false).output()?;
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{method}: {error}"
        );
        assert!(
            error.contains("pipeline does not support resource methods"),
            "{method}: {error}"
        );
    }
    fs::write(
        app.join("src/sample.png"),
        include_bytes!("../../../examples/resources/fixtures/sample.png"),
    )?;
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    if let Some(root) = std::env::var_os("PREBIND_SERVICES_WATCH_FIXTURE") {
        let root = std::path::PathBuf::from(root);
        notify::with(|api| {
            let mut watch = notify::DirectoryWatch::open(api, "fixture".into())?;
            assert!(watch.poll()?.is_none());
            std::fs::write(root.join("micro-event"), b"synthetic")?;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if watch.poll()?.is_some_and(|event| event.kind == "create" && event.name == "micro-event") {
                    break;
                }
                assert!(std::time::Instant::now() < end, "Micro watch missed the new file");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            watch.close()
        })?;
        println!("prepared Micro DirectoryWatch passed");
        return Ok(());
    }
    let photo = include_bytes!("sample.png");
    photo::with(|api| {
        let thumbnail = api.photo_thumbnail_ref(photo, 2, 2)?;
        assert!(thumbnail.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(api.photo_thumbnail_ref(photo, 257, 2).is_err());
        let pixel = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0dIDAT\x78\x9c\x63\x60\x64\x62\x4e\x01\x00\x00\x79\x00\x6b\x1e\x6d\x9b\x27\x00\x00\x00\x00IEND\xae\x42\x60\x82";
        assert_eq!(&api.photo_png_rgba_ref(pixel)?[..], &[1, 2, 3, 100]);
        assert!(api.photo_png_rgba_ref(&pixel[..pixel.len() - 12]).is_err());
        assert!(api.photo_png_rgba_ref(b"not a PNG").is_err());
        assert_eq!(localnet::with(|_| Ok(())).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        Ok(())
    })?;
    let echoed = localnet::with(|api| api.http_local_echo_ref(b"micro"))?;
    assert_eq!(&echoed[..], b"micro");
    assert_eq!(sqlx::with(|api| api.sqlx_group_totals(vec![-1, 4, 4]))?, 7);
    let archive = zipfile::with(|api| api.zip_pack_ref("one.txt", b"bounded"))?;
    assert_eq!(&zipfile::with(|api| api.zip_read_ref(&archive, "one.txt"))?[..], b"bounded");
    audio::with(|api| {
        assert!(api.audio_peak_ref(b"not WAV").is_err());
        assert!(api.audio_play_wav_ref(b"not WAV").unwrap_err().to_string().contains("Services audio playback denied by policy"));
        assert!(api.audio_capture_wav(1).unwrap_err().to_string().contains("Services audio capture denied by policy"));
        Ok(())
    })?;
    assert!(notify::with(|api| api.notify_roundtrip_ref(b"watched"))?);
    notify::with(|api| {
        let denied = notify::DirectoryWatch::open(api, "fixture".into()).err().expect("unconfigured alias");
        assert!(denied.to_string().contains("denied by policy"));
        Ok(())
    })?;
    println!("prepared Micro Services passed");
    Ok(())
}
"#,
    )?;
    assert!(cli(&["run"], false)?.contains("prepared Micro Services passed"));
    assert!(cli(&["run"], true)?.contains("prepared Micro DirectoryWatch passed"));
    assert!(cli(&["check"], false)?.contains("installation=verified"));
    let lock = fs::read_to_string(app.join("Cargo.lock"))?;
    assert!(!lock.lines().any(|line| matches!(
        line,
        "name = \"cpal\"" | "name = \"alsa\"" | "name = \"alsa-sys\"" | "name = \"rodio\""
    )));
    Ok(())
}
