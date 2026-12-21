use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BEFORE: &str = include_str!("../src/prepare_webview_v1.rs");
const AFTER: &str = include_str!("../../link-webview/src/desktop.rs");

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn failure(output: Output, code: &str, message: &str) {
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(code) && stderr.contains(message),
        "{stderr}"
    );
}

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_link-builder"));
    command
        .current_dir(root)
        .env("CARGO_NET_OFFLINE", "true")
        .env("LINK_CACHE_DIR", root.join("cache"));
    command
}

#[test]
fn compat_reports_specific_release_errors_and_refuses_external_refresh() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let write = |file: &str, source, version| -> io::Result<()> {
        fs::write(
            root.join(file),
            link::serde_json::to_vec(&link_codegen::export(source, "Desktop", version)?)?,
        )
    };
    write("before.json", BEFORE, "1.0.0")?;
    write("after.json", AFTER, "1.0.1")?;
    failure(
        cli(&root)
            .args(["compat", "before.json", "after.json"])
            .output()?,
        "LINK-E110",
        "requires a minor",
    );
    assert!(success(cli(&root).args(["explain", "LINK-E110"]).output()?)
        .contains("both package and wire"));
    write("after.json", AFTER, "1.1.0")?;
    assert!(success(
        cli(&root)
            .args(["compat", "before.json", "after.json"])
            .output()?
    )
    .contains("method added: poll_action"));
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'example'\nversion = '0.1.0'\n[workspace]\n",
    )?;
    let catalog = format!(
        "[providers.webview.targets.{}]\n\
        contract_sha256 = '{}'\nprovider_sha256 = '{}'\nrepo = 'outside/release'\ntag = 'v1'\n\
        contract_asset = 'webview.json'\nprovider_asset = 'webview'\n",
        link::distribution::TARGET,
        "a".repeat(64),
        "b".repeat(64)
    );
    fs::write(root.join("Link.toml"), &catalog)?;
    failure(
        cli(&root)
            .args(["prepare", "webview", "--refresh"])
            .output()?,
        "LINK-E106",
        "external release mapping",
    );
    assert_eq!(fs::read_to_string(root.join("Link.toml"))?, catalog);
    Ok(())
}

#[test]
#[ignore = "requires an explicitly pinned previous WebView provider without poll_action"]
fn explicit_webview_refresh_preserves_installed_pins_until_update_apply() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let provider =
        PathBuf::from(std::env::var_os("LINK_TEST_WEBVIEW_V1").expect("reviewed fixture path"));
    let pin = std::env::var("LINK_TEST_WEBVIEW_V1_PIN").expect("authorized fixture pin");
    success(cli(&root).args(["new", "app"]).output()?);
    let app = root.join("app");
    let contract =
        link::serde_json::to_vec_pretty(&link_codegen::export(BEFORE, "Desktop", "1.0.0")?)?;
    fs::write(app.join("before.json"), &contract)?;
    let key = success(
        cli(&app)
            .args(["cache", "put", "before.json"])
            .arg(&provider)
            .arg(&pin)
            .output()?,
    );
    let digest = key
        .lines()
        .find_map(|line| line.strip_prefix("contract_sha256="))
        .unwrap();
    let other = format!(
        "\n[providers.other.targets.keep]\ncontract_sha256 = '{}'\nprovider_sha256 = '{}'\n",
        "a".repeat(64),
        "b".repeat(64)
    );
    let catalog = format!("[providers.webview.targets.{}]\ncontract_sha256 = '{digest}'\nprovider_sha256 = '{pin}'\n{other}", link::distribution::TARGET);
    fs::write(app.join("Link.toml"), catalog)?;
    success(cli(&app).args(["add", "webview"]).output()?);
    success(cli(&app).arg("install").output()?);
    let manifest = fs::read(app.join("Cargo.toml"))?;
    let locked = fs::read(app.join(".link/link.lock"))?;
    failure(
        cli(&app).args(["prepare", "webview"]).output()?,
        "LINK-E106",
        "--refresh",
    );
    assert!(success(
        cli(&app)
            .args(["prepare", "webview", "--refresh"])
            .output()?
    )
    .contains("manifest unchanged"));
    assert!(fs::read_to_string(app.join("Link.toml"))?.contains(other.trim()));
    assert!(success(cli(&app).args(["update", "webview"]).output()?).contains("1.0.0 -> 1.1.0"));
    assert_eq!(fs::read(app.join("Cargo.toml"))?, manifest);
    assert_eq!(fs::read(app.join(".link/link.lock"))?, locked);
    success(cli(&app).args(["update", "webview", "--apply"]).output()?);
    assert_ne!(fs::read(app.join("Cargo.toml"))?, manifest);
    assert_ne!(fs::read(app.join(".link/link.lock"))?, locked);
    let current = link::distribution::Lock::read(&app, link::distribution::TARGET)?;
    let bindings = link::distribution::asset(&app, &current.bindings().join("webview.rs"))?;
    assert!(fs::read_to_string(bindings)?.contains("poll_action"));
    success(cli(&app).arg("check").output()?);
    Ok(())
}
