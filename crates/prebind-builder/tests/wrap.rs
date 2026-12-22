#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use prebind_codegen::{Primitive, Shape};

const CLI: &str = env!("CARGO_BIN_EXE_prebind-builder");
const SOURCE: &str = r#"
#![allow(dead_code)]
pub mod detail;
mod private { pub fn not_public() {} }
pub use private::not_public as reexport;
#[cfg(any())] pub fn conditional(value: u64) -> u64 { value }
/// Available only with both positive features.
#[cfg(feature = "extra")]
#[cfg(feature = "with-mode")]
pub fn gated_plus_two(value: u64) -> u64 { value + 2 }
#[cfg(feature = "inactive")]
pub fn gated_disabled(value: u64) -> u64 { value }
#[cfg(feature = "extra")]
#[cfg(not(feature = "inactive"))]
pub fn gated_mixed(value: u64) -> u64 { value + 3 }
#[cfg(all(any(feature = "extra", feature = "inactive",), not(any(feature = "inactive")), feature = "with-mode",))]
pub fn gated_nested_enabled(value: u64) -> u64 { value + 4 }
#[cfg(any(all(feature = "extra", feature = "inactive"), not(any(feature = "extra", feature = "with-mode"))))]
pub fn gated_nested_disabled(value: u64) -> u64 { value }
#[cfg(any(feature = "extra", target_os = "linux"))]
pub fn gated_target(value: u64) -> u64 { value }
pub async fn async_function() -> u64 { 1 }
pub unsafe fn pointer(value: *const u8) -> *const u8 { value }
pub fn iteration() -> impl Iterator<Item = u32> { 0..3 }
pub fn echo<T>(value: T) -> T { value }
pub fn unbound<T>(value: T) -> T { value }
pub fn slice_len(bytes: &[u8]) -> u64 { bytes.len() as u64 }
pub fn bytes(values: Vec<u8>) -> Vec<u8> { values }
pub fn trim(text: &str) -> &str { text.trim() }
pub fn lookup(value: u64) -> Result<detail::Payload, detail::LookupError> {
    if value == 0 { return Err(detail::LookupError::Missing { id: value }); }
    Ok(detail::Payload { id: value, names: vec![Some("ok".into()), None] })
}
pub fn roundtrip(value: detail::Payload) -> detail::Payload { value }
/// Public DTO renamed from its declaration module.
pub use crate::detail::Payload as ImportedPayload;
/// Bytes retain the portable alias and use byte codecs.
pub type Blob = Vec<u8>;
pub type Blobs = Vec<Blob>;
pub type ErrorAlias = detail::LookupError;
/// Preserve operation documentation on a renamed DTO.
pub fn alias_roundtrip(value: ImportedPayload) -> Result<ImportedPayload, ErrorAlias> { Ok(value) }
pub fn alias_blob(bytes: Blob) -> Blob { bytes }
pub fn alias_blobs(values: Blobs) -> Blobs { values }
#[cfg(feature = "inactive")]
pub mod missing_mod;
#[cfg(feature = "inactive")]
pub struct FlaggedDto;
#[cfg(feature = "extra")]
pub struct FlaggedDto { pub value: u64 }
#[cfg(feature = "extra")]
pub fn flagged_value(input: FlaggedDto) -> u64 { input.value + 1 }
#[cfg(any(feature = "extra", target_os = "linux"))]
pub struct BadTargetDto { pub value: u64 }
pub fn marker() { std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/evaluated"), "no").unwrap(); }
"#;
const DETAIL: &str = r#"
pub struct Payload { pub id: u64, pub names: Vec<Option<String>> }
pub enum LookupError { Missing { id: u64 }, Bad(String) }
pub struct Counter { value: u64 }
impl Counter {
    #[cfg(feature = "inactive")]
    pub fn new(start: u64) -> Self { Self { value: start } }
    pub fn new(start: u64) -> Result<Self, LookupError> {
        if start == 0 { Err(LookupError::Bad("zero".into())) } else { Ok(Self { value: start }) }
    }
    pub fn increment(&mut self, by: u64) -> u64 { self.value += by; self.value }
    pub fn read(&self) -> u64 { self.value }
    #[cfg(all(feature = "extra", not(feature = "inactive")))]
    pub fn boosted(&self) -> u64 { self.value + 1 }
    #[cfg(all(feature = "extra", feature = "inactive"))]
    pub fn disabled_method(&self) -> u64 { self.value }
    #[cfg(any(feature = "extra", target_os = "linux"))]
    pub fn target_method(&self) -> u64 { self.value }
    fn hidden(&self) -> u64 { 0 }
}
#[cfg(feature = "extra")]
impl Counter {
    pub fn extra_impl(&self) -> u64 { self.value + 5 }
}
#[cfg(feature = "inactive")]
impl Counter {
    pub fn never(&self) -> u64 { 0 }
}
pub fn leaf(value: u64) -> u64 { value + 1 }
"#;

fn command(cmd: &mut Command) -> io::Result<Output> {
    cmd.env("CARGO_NET_OFFLINE", "true").output()
}

fn ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn cargo(path: &Path) -> Command {
    let mut cmd = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.current_dir(path);
    cmd
}

fn generate(path: &Path) -> io::Result<()> {
    ok(command(
        cargo(path).args(["generate-lockfile", "--offline"]),
    )?);
    Ok(())
}

fn build(path: &Path, target: &Path, name: &str) -> io::Result<PathBuf> {
    generate(path)?;
    ok(command(
        cargo(path)
            .env("CARGO_TARGET_DIR", target)
            .args(["build", "--locked", "--offline", "-j2"]),
    )?);
    Ok(target
        .join("debug")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
}

fn consumer(
    checkout: &Path,
    root: &Path,
    target: &Path,
    wrapper: &Path,
    exe: &Path,
    lite: bool,
    assertions: &str,
) -> io::Result<()> {
    fs::create_dir(root)?;
    fs::create_dir(root.join("src"))?;
    let sdk = if lite { "prebind-lite" } else { "prebind" };
    let package = if lite {
        "consumer-lite"
    } else {
        "consumer-standard"
    };
    fs::write(root.join("Cargo.toml"), format!("[package]\nname = {package:?}\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n[dependencies]\nprebind = {{ package = {sdk:?}, path = {:?} }}\n",
        checkout.join("crates").join(sdk).to_str().unwrap()))?;
    let generated = if lite { "client-lite.rs" } else { "client.rs" };
    fs::copy(wrapper.join(generated), root.join("src/client.rs"))?;
    fs::write(
        root.join("src/main.rs"),
        format!(
            "include!(\"client.rs\");\nfn main() -> std::io::Result<()> {{\n\
        let path = std::path::PathBuf::from(std::env::var_os(\"WRAPPED_EXE\").unwrap());\n\
        let pin = std::env::var(\"WRAPPED_PIN\").unwrap();\n\
        let runtime = prebind::Runtime::spawn(&path, &pin, std::time::Duration::from_secs(5))?;\n\
        let mut api = WrappedApiClient::resolve(runtime)?;\n{assertions}\nOk(())\n}}\n"
        ),
    )?;
    let bin = build(root, target, package)?;
    ok(command(
        Command::new(bin)
            .env("WRAPPED_EXE", exe)
            .env("WRAPPED_PIN", prebind::digest(exe)?),
    )?);
    Ok(())
}

fn packaged_micro_consumer(
    root: &Path,
    wrapper: &Path,
    provider: &Path,
    name: &str,
) -> io::Result<()> {
    let cli = |cwd: &Path| {
        let mut cli = Command::new(CLI);
        cli.current_dir(cwd)
            .env("PREBIND_CACHE_DIR", root.join("micro-cache"))
            .env("CARGO_TARGET_DIR", root.join("micro-target"));
        cli
    };
    ok(command(cli(root).args([
        "new",
        "microapp",
        "--profile",
        "micro",
        "--lean",
    ]))?);
    let app = root.join("microapp");
    let manifest = app.join("Cargo.toml");
    let initial = fs::read(&manifest)?;
    let pin = prebind::digest(provider)?;
    let wrong_pin = format!(
        "{}{}",
        if pin.starts_with('0') { '1' } else { '0' },
        &pin[1..]
    );
    let add = |pin: &str| {
        command(
            cli(&app)
                .args(["add", name, "--contract"])
                .arg(wrapper.join("contract.json"))
                .arg("--provider")
                .arg(provider)
                .args(["--sha256", pin]),
        )
    };
    let rejected = add(&wrong_pin)?;
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(!rejected.status.success());
    assert!(
        stderr.contains(&format!("configured pin mismatch for {name}")),
        "{stderr}"
    );
    assert_eq!(fs::read(&manifest)?, initial);
    ok(add(&pin)?);
    ok(command(cli(&app).arg("install"))?);
    assert!(ok(command(cli(&app).arg("check"))?).contains("installation=verified"));
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.prebind/modules.rs");

fn main() -> prebind::Result<()> {
    stream_source::with(|api| {
        let mut records = stream_source::RecordsStream::open(api)?;
        let exact: stream_source::Pair = records.next()?.unwrap();
        let text = "é".repeat(16378) + "x";
        assert_eq!(exact.first.text, text);
        assert_eq!(exact.second.text, text);
        assert_eq!(&exact.second.payload[..], &[255, 0]);
        assert_eq!(records.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
        let after = records.next()?.unwrap();
        assert_eq!((after.first.text.as_str(), after.second.text.as_str()), ("café 世界", "再見"));
        assert!(records.next()?.is_none());
        records.close()?;

        let pairs = api.callbacks_records_events(2, 0)?;
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].first.text, "café 世界");
        assert_eq!(pairs[1].second.text, "再見");
        assert_eq!(pairs[1].first.id, u64::MAX - 2);
        let blobs: Vec<prebind::Bytes> = api.callbacks_binary_events(2, 32768)?;
        assert_eq!(blobs.len(), 2);
        assert_eq!(&blobs[0][..], &[0, 255].repeat(16384));
        assert_eq!(&blobs[1][..], &[255, 0].repeat(16384));
        let mut phases = stream_source::PhasesStream::open(api)?;
        assert!(matches!(phases.next()?.unwrap(), stream_source::Phase::Idle));
        let working = phases.next()?.unwrap();
        assert!(matches!(working, stream_source::Phase::Working(7)));
        match phases.next()?.unwrap() {
            stream_source::Phase::Notice { text, payload, done } => {
                assert_eq!(text.len(), 65533);
                assert_eq!(&payload[..], &[0, 255]);
                assert!(done);
            }
            _ => panic!("expected Notice phase"),
        }
        assert_eq!(phases.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
        assert!(matches!(phases.next()?.unwrap(), stream_source::Phase::Working(9)));
        assert!(phases.next()?.is_none());
        phases.close()?;
        let notices = api.callbacks_phase_notices_events(2, 32765)?;
        assert_eq!(notices.len(), 2);
        match &notices[0] {
            stream_source::Phase::Notice { text, payload, done } => {
                assert_eq!(text.len(), 32765);
                assert_eq!(&payload[..], &[0, 255]);
                assert!(*done);
            }
            _ => panic!("expected Notice phase"),
        }
        assert_eq!(api.callbacks_phase_notices_events(2, 32766).unwrap_err().to_string(),
                   "event adapter exceeded 64 KiB of record data");
        let mut tuples = stream_source::TuplesStream::open(api)?;
        assert_eq!(tuples.next()?.unwrap(), (7, "café 世界".to_string()));
        assert_eq!(tuples.next()?.unwrap().1.len(), 65529);
        assert_eq!(tuples.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
        assert_eq!(tuples.next()?.unwrap(), (10, "ok".to_string()));
        tuples.close()?;
        let mut options = stream_source::OptionsStream::open(api)?;
        assert!(options.next()?.unwrap().value.is_none());
        assert!(matches!(options.next()?.unwrap().value, Some(stream_source::Phase::Working(3))));
        assert!(matches!(options.next()?.unwrap().value, Some(stream_source::Phase::Notice { text, .. }) if text.len() == 65529));
        assert_eq!(options.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
        options.close()?;
        let pairs = api.callbacks_tuple_events_events(2, 32764)?;
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[1].1.len(), 32764);
        let choices = api.callbacks_option_events_events(2, 32765)?;
        assert_eq!(choices.len(), 2);
        assert!(matches!(&choices[0].value, Some(stream_source::Phase::Notice { text, .. }) if text.len() == 32765));
        assert!(api.callbacks_option_events_events(1, 0)?[0].value.is_none());
        Ok(())
    })?;
    stream_source::reset()?;
    println!("relocated Micro Lean wrapper passed");
    Ok(())
}
"#,
    )?;
    let bundle = root.join("bundle");
    let report = ok(command(cli(&app).args(["package", "--out"]).arg(&bundle))?);
    let bundle_pin = report
        .lines()
        .find_map(|line| line.strip_prefix("index_sha256="))
        .expect("package index pin in stdout");
    let lock = fs::read_to_string(app.join("Cargo.lock"))?;
    let packages = lock
        .lines()
        .filter_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
        .collect::<Vec<_>>();
    assert!(packages.contains(&"prebind-lite") && packages.contains(&"hmac-sha256"));
    for package in packages {
        assert!(
            ![
                name,
                "stream-source",
                "stream-source-prebind",
                "prebind-builder",
                "prebind-codegen",
                "prebind-resources"
            ]
            .contains(&package)
                && !package.starts_with("serde")
                && !package.ends_with("-serde"),
            "unexpected Micro dependency: {package}",
        );
    }
    let relocated = root.join("relocated");
    fs::rename(bundle, &relocated)?;
    let aside = root.join("originals");
    fs::create_dir(&aside)?;
    for (original, name) in [
        (app.as_path(), "app"),
        (wrapper, "wrapper"),
        (provider, "provider"),
    ] {
        fs::rename(original, aside.join(name))?;
        assert!(!original.exists());
    }
    let isolated = root.join("isolated");
    fs::create_dir(&isolated)?;
    let fresh_cache = isolated.join("cache");
    let verify = command(
        cli(&isolated)
            .env("PREBIND_CACHE_DIR", &fresh_cache)
            .args(["package", "verify"])
            .arg(&relocated)
            .arg(bundle_pin),
    )?;
    assert!(ok(verify).contains("package=verified"));
    assert!(!fresh_cache.exists());
    let exe = relocated.join(format!("microapp{}", std::env::consts::EXE_SUFFIX));
    assert!(ok(Command::new(exe)
        .current_dir(isolated)
        .env("PREBIND_CACHE_DIR", fresh_cache)
        .output()?)
    .contains("relocated Micro Lean wrapper passed"));
    Ok(())
}

#[test]
fn explicit_tokio_async_adapters_work_with_both_pinned_clients() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("async-source");
    fs::create_dir_all(source.join("src"))?;
    let manifest = source.join("Cargo.toml");
    fs::write(&manifest, "[package]\nname = \"async-source\"\nversion = \"1.0.0\"\nedition = \"2021\"\n[workspace]\n")?;
    fs::write(
        source.join("src/lib.rs"),
        r#"
pub fn sync() -> u32 { 7 }
pub async fn add(left: u32, right: u32) -> u32 { std::future::ready(left + right).await }
pub async unsafe fn unsafe_async() -> u32 { 7 }
pub async fn opaque() -> impl Iterator<Item = u32> { 0..3 }
#[cfg(any())]
pub async fn conditional() -> u32 { 7 }
pub mod ops {
    pub enum Problem { Zero }
    pub async fn checked(value: u32) -> Result<u32, Problem> {
        if value == 0 { Err(Problem::Zero) } else { Ok(value + 1) }
    }
    pub async fn wait() -> u32 { std::future::pending::<u32>().await }
}
"#,
    )?;
    generate(&source)?;
    let wrap = |output: &Path, selections: &[&str]| {
        let mut cli = Command::new(CLI);
        cli.current_dir(&root)
            .arg("wrap")
            .arg(&manifest)
            .arg("--out")
            .arg(output);
        for function in selections {
            cli.args(["--async", function]);
        }
        command(&mut cli)
    };
    let default = root.join("default");
    ok(wrap(&default, &[])?);
    let plain: prebind::Value =
        prebind::serde_json::from_slice(&fs::read(default.join("contract.json"))?)?;
    let plain = plain["methods"].as_array().unwrap();
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0]["name"], "sync");
    assert!(!fs::read_to_string(default.join("Cargo.toml"))?.contains("prebind_wrap_tokio"));
    let bad = root.join("bad");
    for (names, reason) in [
        (&["add", "add"][..], "expected wrap"),
        (&[""], "expected wrap"),
        (&["missing"], "did not match"),
        (&["sync"], "expected an async free function"),
        (&["unsafe_async"], "unsafe"),
        (&["opaque"], "opaque"),
        (&["conditional"], "did not match"),
    ] {
        let result = wrap(&bad, names)?;
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && stderr.contains(reason),
            "{names:?}: {stderr}"
        );
        assert!(!bad.exists());
    }
    let long = "x".repeat(257);
    assert!(!wrap(&bad, &[&long])?.status.success());
    let excessive: Vec<_> = (0..65).map(|i| format!("f{i}")).collect();
    let excessive: Vec<_> = excessive.iter().map(String::as_str).collect();
    let rejected = wrap(&bad, &excessive)?;
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("expected wrap"));
    assert!(!bad.exists());
    let by_name = command(
        Command::new(CLI)
            .current_dir(&source)
            .args(["wrap", "async-source", "--async", "add", "--out"])
            .arg(&bad),
    )?;
    assert!(!by_name.status.success());
    assert!(!bad.exists());

    let wrapper = root.join("selected");
    ok(wrap(&wrapper, &["ops::wait", "add", "ops::checked"])?);
    let cargo = fs::read_to_string(wrapper.join("Cargo.toml"))?;
    assert!(cargo.contains(r#"prebind_wrap_tokio = { package = "tokio", version = "=1.54.2", default-features = false, features = ["rt", "time", "net"] }"#));
    assert!(fs::read_to_string(wrapper.join("Prebind.toml"))?
        .contains(r#"async = ["add", "ops::checked", "ops::wait"]"#));
    for client in ["client.rs", "client-lite.rs"] {
        assert!(!fs::read_to_string(wrapper.join(client))?.contains("tokio"));
    }
    let target = root.join("build");
    let provider = build(&wrapper, &target, "async-source-prebind")?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    for (name, lite) in [("standard", false), ("lite", true)] {
        consumer(
            checkout,
            &root.join(name),
            &target,
            &wrapper,
            &provider,
            lite,
            r#"
            assert_eq!(api.add(19, 23)?, 42);
            assert!(matches!(api.ops_checked(0)?, Err(Problem::Zero)));
            assert_eq!(api.ops_wait().unwrap_err().to_string(), "async adapter deadline exceeded");
            assert_eq!(api.ops_checked(41)?.unwrap(), 42);
            assert_eq!(api.sync()?, 7);
        "#,
        )?;
    }
    Ok(())
}

#[test]
fn selected_lazy_streams_and_callback_events_work_with_both_pinned_clients() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("stream-source");
    fs::create_dir_all(source.join("src"))?;
    let manifest = source.join("Cargo.toml");
    fs::write(&manifest, "[package]\nname = \"stream-source\"\nversion = \"1.0.0\"\nedition = \"2021\"\n[workspace]\n[features]\nselected = []\n")?;
    fs::write(
        source.join("src/lib.rs"),
        r#"
static PULLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static OPENS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn pulls() -> u32 { PULLS.load(std::sync::atomic::Ordering::Relaxed) }
pub fn opens() -> u32 { OPENS.load(std::sync::atomic::Ordering::Relaxed) }
pub fn sequence(start: u32) -> impl Iterator<Item = u32> {
    OPENS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    (start..start+3).inspect(|_| { PULLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed); })
}
pub fn unsigned() -> impl Iterator<Item = u64> { [u64::MAX, 0].into_iter() }
pub fn signed() -> impl Iterator<Item = i64> { [i64::MIN, -1].into_iter() }
pub fn flags() -> impl Iterator<Item = bool> { [true, false].into_iter() }
pub fn text() -> impl Iterator<Item = String> {
    (0..3).map(|index| match index {
        0 => "é".repeat(32768),
        1 => "é".repeat(32769),
        _ => "再見".into(),
    })
}
fn binary_data(bytes: u32, start: u8) -> Vec<u8> {
    (0..bytes).map(|i| if i % 2 == 0 { start } else { !start }).collect()
}
pub fn binary() -> impl Iterator<Item = Vec<u8>> {
    [65536, 65537, 0].into_iter().map(|bytes| binary_data(bytes, 0))
}
pub mod domain {
    pub mod report {
        #[doc = "Owned progress notice."]
        pub struct Notice {
            #[doc = "Unicode message."]
            pub text: String,
            #[doc = "Raw payload."]
            pub payload: Vec<u8>,
            #[doc = "Sequence identifier."]
            pub id: u64,
            #[doc = "Whether work is done."]
            pub done: bool,
        }
    }
    pub struct Pair {
        pub first: crate::domain::report::Notice,
        pub second: crate::domain::report::Notice,
    }
    pub enum Phase {
        Idle,
        Working(u32),
        Notice {
            text: String,
            payload: Vec<u8>,
            done: bool,
        },
    }
    pub struct Choice {
        pub value: Option<Phase>,
    }
}
pub fn phases() -> impl Iterator<Item = crate::domain::Phase> {
    [
        crate::domain::Phase::Idle,
        crate::domain::Phase::Working(7),
        crate::domain::Phase::Notice { text: notice_text(65533), payload: vec![0, 255], done: true },
        crate::domain::Phase::Notice { text: notice_text(65534), payload: vec![0, 255], done: false },
        crate::domain::Phase::Working(9),
    ].into_iter()
}
pub fn tuples() -> impl Iterator<Item = (u32, String)> {
    [
        (7, "café 世界".into()),
        (8, notice_text(65529)),
        (9, notice_text(65533)),
        (10, "ok".into()),
    ].into_iter()
}
pub fn options() -> impl Iterator<Item = crate::domain::Choice> {
    [
        crate::domain::Choice { value: None },
        crate::domain::Choice { value: Some(crate::domain::Phase::Working(3)) },
        crate::domain::Choice { value: Some(crate::domain::Phase::Notice { text: notice_text(65529), payload: vec![1], done: false }) },
        crate::domain::Choice { value: Some(crate::domain::Phase::Notice { text: notice_text(65534), payload: vec![1], done: false }) },
        crate::domain::Choice { value: Some(crate::domain::Phase::Idle) },
    ].into_iter()
}
fn notice_text(bytes: u32) -> String {
    let mut text = "é".repeat((bytes / 2) as usize);
    if bytes % 2 != 0 { text.push('x'); }
    text
}
fn pair(first: String, second: String, index: u64) -> crate::domain::Pair {
    crate::domain::Pair {
        first: crate::domain::report::Notice {
            text: first,
            payload: vec![0, 255],
            id: u64::MAX - 2 * index,
            done: false,
        },
        second: crate::domain::report::Notice {
            text: second,
            payload: vec![255, 0],
            id: u64::MAX - 2 * index - 1,
            done: true,
        },
    }
}
pub fn records() -> impl Iterator<Item = crate::domain::Pair> {
    (0..3).map(|index| match index {
        0 => pair(notice_text(32757), notice_text(32757), index),
        1 => pair(notice_text(32757), notice_text(32758), index),
        _ => pair("café 世界".into(), "再見".into(), index),
    })
}
pub mod callbacks {
    pub fn emit(count: u32, mut callback: impl FnMut(u32)) {
        for value in (0..count).rev() { callback(value); }
    }
    pub fn unsigned(mut callback: impl FnMut(u64)) { callback(u64::MAX); }
    pub fn signed(mut callback: impl FnMut(i16)) { callback(i16::MIN); callback(-1); }
    pub fn flags(mut callback: impl FnMut(bool)) { callback(false); callback(true); }
    pub fn text(count: u32, repeats: u32, mut callback: impl FnMut(String)) {
        for _ in 0..count { callback("é".repeat(repeats as usize)); }
    }
    pub fn binary(count: u32, bytes: u32, mut callback: impl FnMut(Vec<u8>)) {
        for index in 0..count {
            callback(super::binary_data(bytes, if index % 2 == 0 { 0 } else { 255 }));
        }
    }
    pub fn records(count: u32, bytes: u32, mut callback: impl FnMut(crate::domain::Pair)) {
        for index in 0..count {
            let (first, second) = if bytes == 0 { ("café 世界".into(), "再見".into()) }
            else { (super::notice_text(bytes), super::notice_text(bytes)) };
            callback(super::pair(first, second, u64::from(index)));
        }
    }
    pub fn phase_notices(count: u32, text_bytes: u32, mut callback: impl FnMut(crate::domain::Phase)) {
        for index in 0..count {
            callback(crate::domain::Phase::Notice {
                text: if text_bytes == 0 { "café 世界".into() } else { super::notice_text(text_bytes) },
                payload: vec![0, 255],
                done: index % 2 == 0,
            });
        }
    }
    pub fn tuple_events(count: u32, text_bytes: u32, mut callback: impl FnMut((u32, String))) {
        for index in 0..count {
            callback((index, if text_bytes == 0 { "café 世界".into() } else { super::notice_text(text_bytes) }));
        }
    }
    pub fn option_events(count: u32, text_bytes: u32, mut callback: impl FnMut(crate::domain::Choice)) {
        for _ in 0..count {
            callback(crate::domain::Choice {
                value: if text_bytes == 0 {
                    None
                } else {
                    Some(crate::domain::Phase::Notice {
                        text: super::notice_text(text_bytes),
                        payload: vec![1],
                        done: false,
                    })
                },
            });
        }
    }
}
pub fn borrowed(value: &str) -> impl Iterator<Item = u32> { 0..value.len() as u32 }
pub unsafe fn unsafe_stream() -> impl Iterator<Item = u32> { 0..3 }
pub fn generic<T>(_: T) -> impl Iterator<Item = u32> { 0..3 }
#[cfg(feature = "selected")]
pub fn conditional() -> impl Iterator<Item = u32> { 0..3 }
#[cfg(all(feature = "selected", not(any())))]
pub fn conditional_events(mut cb: impl FnMut(u32)) { cb(1); }
pub fn wrong_item() -> impl Iterator<Item = usize> { 0..3 }
pub fn borrowed_item() -> impl Iterator<Item = &'static str> { ["borrowed"].into_iter() }
pub fn borrowed_event(mut cb: impl FnMut(&str)) { cb("borrowed"); }
pub fn float_item() -> impl Iterator<Item = f64> { [0.0].into_iter() }
pub fn vec_event(mut cb: impl FnMut(Vec<u16>)) { cb(vec![1]); }
pub fn nested_vec() -> impl Iterator<Item = Vec<Vec<u8>>> { std::iter::empty() }
type Text = String;
pub fn aliased_item() -> impl Iterator<Item = Text> { ["aliased".into()].into_iter() }
pub fn nested(mut cb: impl FnMut((u32, f32))) { cb((1, 0.0)); }
pub fn pointer(cb: fn(u32)) { cb(1); }
pub fn wrong_result(mut cb: impl FnMut(u32)) -> u32 { cb(1); 0 }
pub mod shadow {
    pub trait Iterator { type Item; }
    use std::ops::Fn as FnMut;
    pub fn fake() -> impl Iterator<Item = u32> { struct X; impl Iterator for X { type Item = u32; } X }
    pub fn fake_callback(cb: impl FnMut(u32)) { cb(1); }
}
pub mod shadow_items {
    #[allow(non_camel_case_types)]
    type u64 = i16;
    type String = bool;
    pub fn scalar() -> impl Iterator<Item = u64> { [-1].into_iter() }
    pub fn text(mut cb: impl FnMut(String)) { cb(false); }
    pub fn unshadowed() -> impl Iterator<Item = u8> { [255].into_iter() }
    pub struct ShadowedRecord { pub text: String }
}
pub mod shadow_vec {
    type Vec<T> = Option<T>;
    pub fn binary() -> impl Iterator<Item = Vec<u8>> { [Some(1)].into_iter() }
    pub struct Packet { pub bytes: Vec<u8> }
    pub fn packet(_callback: impl FnMut(Packet)) {}
}
pub mod shadow_u8 {
    #[allow(non_camel_case_types)]
    type u8 = bool;
    pub fn binary(_callback: impl FnMut(Vec<u8>)) {}
    pub struct Packet { pub bytes: Vec<u8> }
    pub fn packet() -> impl Iterator<Item = Packet> { std::iter::empty() }
}
pub mod invalid_records {
    pub type Alias = crate::domain::report::Notice;
    pub use crate::domain::report::Notice as Reexport;
    pub struct PrivateField { text: String }
    pub struct Nested { pub value: Alias }
    pub struct NestedPrivate { pub value: PrivateField }
    pub struct NestedShadowed { pub value: crate::shadow_items::ShadowedRecord }
    pub struct NestedContainer { pub value: Option<Vec<u16>> }
    pub struct LevelFive { pub value: bool }
    pub struct LevelFour { pub value: LevelFive }
    pub struct LevelThree { pub value: LevelFour }
    pub struct LevelTwo { pub value: LevelThree }
    pub struct LevelOne { pub value: LevelTwo }
    pub struct Fifteen {
        pub a: bool, pub b: bool, pub c: bool, pub d: bool, pub e: bool,
        pub f: bool, pub g: bool, pub h: bool, pub i: bool, pub j: bool,
        pub k: bool, pub l: bool, pub m: bool, pub n: bool, pub o: bool,
    }
    pub struct Expanded { pub first: Fifteen, pub second: Fifteen, pub extra: bool }
    pub struct FloatField { pub value: f32 }
    pub struct AliasedField { pub value: super::Text }
    pub struct ListField { pub values: Vec<u32> }
    pub struct NestedBlob { pub values: Vec<Vec<u8>> }
    pub struct BorrowedField { pub text: &'static str }
    pub struct ReservedField { pub __wrap_value: bool }
    pub struct Wide {
        pub a: bool, pub b: bool, pub c: bool, pub d: bool, pub e: bool, pub f: bool,
        pub g: bool, pub h: bool, pub i: bool, pub j: bool, pub k: bool, pub l: bool,
        pub m: bool, pub n: bool, pub o: bool, pub p: bool, pub q: bool,
    }
    pub mod __wrap_nested { pub struct Record { pub value: bool } }
    pub enum Explicit { First = 1, Second }
    pub enum RecursiveEnum { Next(Box<RecursiveEnum>) }
    pub enum AliasVariant { Value(super::Text) }
    pub fn optional() -> impl Iterator<Item = Option<u32>> { [Some(1)].into_iter() }
    pub fn explicit_enum() -> impl Iterator<Item = Explicit> { std::iter::empty() }
    pub fn recursive_enum(_callback: impl FnMut(RecursiveEnum)) {}
    pub fn alias_variant(_callback: impl FnMut(AliasVariant)) {}
    pub fn alias() -> impl Iterator<Item = Alias> { std::iter::empty() }
    pub fn reexport() -> impl Iterator<Item = Reexport> { std::iter::empty() }
    pub fn private_field(_callback: impl FnMut(PrivateField)) {}
    pub fn nested() -> impl Iterator<Item = Nested> { std::iter::empty() }
    pub fn nested_private() -> impl Iterator<Item = NestedPrivate> { std::iter::empty() }
    pub fn nested_shadowed() -> impl Iterator<Item = NestedShadowed> { std::iter::empty() }
    pub fn nested_container(_callback: impl FnMut(NestedContainer)) {}
    pub fn deep() -> impl Iterator<Item = LevelOne> { std::iter::empty() }
    pub fn expanded(_callback: impl FnMut(Expanded)) {}
    pub fn float(_callback: impl FnMut(FloatField)) {}
    pub fn alias_field(_callback: impl FnMut(AliasedField)) {}
    pub fn list() -> impl Iterator<Item = ListField> { std::iter::empty() }
    pub fn nested_blob(_callback: impl FnMut(NestedBlob)) {}
    pub fn borrowed() -> impl Iterator<Item = BorrowedField> { std::iter::empty() }
    pub fn reserved(_callback: impl FnMut(ReservedField)) {}
    pub fn reserved_path(_callback: impl FnMut(crate::invalid_records::__wrap_nested::Record)) {}
    pub fn wide(_callback: impl FnMut(Wide)) {}
    pub fn shadowed() -> impl Iterator<Item = crate::shadow_items::ShadowedRecord> { std::iter::empty() }
    pub mod imports {
        use crate::domain::report::Notice;
        pub struct Imported { pub notice: Notice }
        pub fn imported() -> impl Iterator<Item = Notice> { std::iter::empty() }
        pub fn nested_imported(_callback: impl FnMut(Imported)) {}
    }
}
pub fn explicit() -> impl ::std::iter::Iterator<Item = u32> { 0..3 }
"#,
    )?;
    generate(&source)?;
    let wrap = |out: Option<&Path>, flags: &[&str]| {
        let mut cli = Command::new(CLI);
        cli.current_dir(&root).arg("wrap").arg(&manifest);
        if let Some(out) = out {
            cli.arg("--out").arg(out);
        }
        command(cli.args(flags))
    };
    let default = root.join("default");
    let plain_report = ok(wrap(Some(&default), &[])?);
    assert!(plain_report.contains("wrapped=stream-source"));
    assert!(!plain_report.contains("contract_name="));
    let contract = fs::read_to_string(default.join("contract.json"))?;
    assert_eq!(
        prebind_codegen::Artifact::parse(contract.as_bytes())?.name,
        "stream-source"
    );
    assert!(!fs::read_to_string(default.join("Prebind.toml"))?.contains("contract_name"));
    assert!(!contract.contains("sequence_open"));
    assert!(!contract.contains("callbacks_emit_events"));
    for flags in [
        &["--stream", "borrowed"][..],
        &["--stream", "unsafe_stream"],
        &["--stream", "generic"],
        &["--stream", "conditional", "--features", "selected"],
        &["--stream", "wrong_item"],
        &["--stream", "borrowed_item"],
        &["--stream", "float_item"],
        &["--stream", "aliased_item"],
        &["--stream", "shadow::fake"],
        &["--stream", "shadow_items::scalar"],
        &["--stream", "missing"],
        &["--events", "missing"],
        &["--events", "conditional_events", "--features", "selected"],
        &["--events", "nested"],
        &["--events", "borrowed_event"],
        &["--events", "vec_event"],
        &["--stream", "nested_vec"],
        &["--stream", "shadow_vec::binary"],
        &["--events", "shadow_vec::packet"],
        &["--events", "shadow_u8::binary"],
        &["--stream", "shadow_u8::packet"],
        &["--events", "pointer"],
        &["--events", "wrong_result"],
        &["--events", "shadow::fake_callback"],
        &["--events", "shadow_items::text"],
        &["--stream", "invalid_records::optional"],
        &["--stream", "invalid_records::explicit_enum"],
        &["--events", "invalid_records::recursive_enum"],
        &["--events", "invalid_records::alias_variant"],
        &["--stream", "invalid_records::alias"],
        &["--stream", "invalid_records::reexport"],
        &["--stream", "invalid_records::imports::imported"],
        &["--events", "invalid_records::private_field"],
        &["--stream", "invalid_records::nested"],
        &["--stream", "invalid_records::nested_private"],
        &["--stream", "invalid_records::nested_shadowed"],
        &["--events", "invalid_records::nested_container"],
        &["--stream", "invalid_records::deep"],
        &["--events", "invalid_records::expanded"],
        &["--events", "invalid_records::imports::nested_imported"],
        &["--stream", "invalid_records::shadowed"],
        &["--events", "invalid_records::float"],
        &["--events", "invalid_records::alias_field"],
        &["--stream", "invalid_records::list"],
        &["--events", "invalid_records::nested_blob"],
        &["--stream", "invalid_records::borrowed"],
        &["--events", "invalid_records::reserved"],
        &["--events", "invalid_records::reserved_path"],
        &["--events", "invalid_records::wide"],
        &["--stream", "sequence", "--events", "sequence"],
        &["--stream", "sequence", "--async", "sequence"],
        &["--stream", "sequence", "--stream", "sequence"],
        &["--events", "callbacks::emit", "--events", "callbacks::emit"],
        &["--contract-name"],
        &["--contract-name", "stream-source"],
        &["--contract-name", "StreamSource"],
        &["--contract-name", "self"],
        &[
            "--contract-name",
            "stream_source",
            "--contract-name",
            "other",
        ],
    ] {
        let out = root.join("invalid");
        let result = wrap(Some(&out), flags)?;
        assert!(!result.status.success(), "{flags:?}");
        assert!(!out.exists(), "{flags:?}");
        let expected = match flags.get(1).copied() {
            Some("conditional" | "conditional_events") => {
                Some("conditional declarations are not resolved")
            }
            Some("invalid_records::deep") => Some("adapter records exceed 4 record levels"),
            Some("invalid_records::expanded") => Some("adapter records exceed 32 expanded fields"),
            Some("invalid_records::nested_private") => Some("DTO field is private"),
            _ => None,
        };
        if let Some(expected) = expected {
            let stderr = String::from_utf8_lossy(&result.stderr);
            assert!(stderr.contains(expected), "{stderr}");
        }
    }
    for requested in ["regex", "stream-source"] {
        let out = root.join("nonlocal");
        let result = command(
            Command::new(CLI)
                .current_dir(&root)
                .args([
                    "wrap",
                    requested,
                    "--contract-name",
                    "stream_source",
                    "--out",
                ])
                .arg(&out),
        )?;
        assert!(!result.status.success() && result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr)
            .contains("--contract-name and adapters require an explicit local manifest"));
        assert!(!out.exists());
    }
    let result = command(Command::new(CLI).current_dir(&root).args([
        "wrap",
        "analyze",
        "regex",
        "--contract-name",
        "stream_source",
    ]))?;
    assert!(!result.status.success() && result.stdout.is_empty());
    let wrapper = root.join("stream-source-prebind");
    let report = ok(wrap(
        None,
        &[
            "--contract-name",
            "stream_source",
            "--stream",
            "sequence",
            "--events",
            "callbacks::emit",
            "--stream",
            "explicit",
            "--stream",
            "unsigned",
            "--stream",
            "signed",
            "--stream",
            "flags",
            "--stream",
            "text",
            "--stream",
            "shadow_items::unshadowed",
            "--events",
            "callbacks::unsigned",
            "--events",
            "callbacks::signed",
            "--events",
            "callbacks::flags",
            "--events",
            "callbacks::text",
            "--stream",
            "records",
            "--events",
            "callbacks::records",
            "--stream",
            "binary",
            "--events",
            "callbacks::binary",
            "--stream",
            "phases",
            "--events",
            "callbacks::phase_notices",
            "--stream",
            "tuples",
            "--stream",
            "options",
            "--events",
            "callbacks::tuple_events",
            "--events",
            "callbacks::option_events",
        ],
    )?);
    assert!(report.lines().any(|line| line == "wrapped=stream-source"));
    assert!(report
        .lines()
        .any(|line| line == "contract_name=stream_source"));
    let provenance = fs::read_to_string(wrapper.join("Prebind.toml"))?;
    let source_meta = provenance.parse::<toml_edit::DocumentMut>().unwrap();
    assert_eq!(
        source_meta["source"]["name"].as_str(),
        Some("stream-source")
    );
    assert_eq!(
        source_meta["source"]["contract_name"].as_str(),
        Some("stream_source")
    );
    assert_eq!(
        Path::new(source_meta["source"]["identity"].as_str().unwrap()),
        source
    );
    let cargo = fs::read_to_string(wrapper.join("Cargo.toml"))?
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
    assert_eq!(
        cargo["package"]["name"].as_str(),
        Some("stream-source-prebind")
    );
    let dependency = &cargo["dependencies"]["prebind_wrap_source"];
    assert_eq!(dependency["package"].as_str(), Some("stream-source"));
    assert_eq!(Path::new(dependency["path"].as_str().unwrap()), source);
    assert!(provenance.contains(r#"streams = ["binary", "explicit", "flags", "options", "phases", "records", "sequence", "shadow_items::unshadowed", "signed", "text", "tuples", "unsigned"]"#));
    assert!(provenance.contains(r#"events = ["callbacks::binary", "callbacks::emit", "callbacks::flags", "callbacks::option_events", "callbacks::phase_notices", "callbacks::records", "callbacks::signed", "callbacks::text", "callbacks::tuple_events", "callbacks::unsigned"]"#));
    let artifact = prebind_codegen::Artifact::parse(&fs::read(wrapper.join("contract.json"))?)?;
    assert_eq!(artifact.name, "stream_source");
    assert!(artifact
        .types
        .iter()
        .all(|def| def.id.starts_with("stream_source::")));
    let mut notices = artifact.types.iter().filter(|def| def.name == "Notice");
    let notice = notices.next().expect("shared Notice DTO");
    assert!(notices.next().is_none());
    assert_eq!(notice.docs, ["Owned progress notice."]);
    let prebind_codegen::DefinitionKind::Struct(fields) = &notice.kind else {
        panic!("expected Notice struct");
    };
    for (field, (name, doc, primitive)) in fields.iter().zip([
        ("text", "Unicode message.", Primitive::String),
        ("payload", "Raw payload.", Primitive::Bytes),
        ("id", "Sequence identifier.", Primitive::U64),
        ("done", "Whether work is done.", Primitive::Bool),
    ]) {
        assert_eq!(field.name, name);
        assert_eq!(field.docs, [doc]);
        assert_eq!(field.shape, Shape::Primitive(primitive));
    }
    assert_eq!(fields.len(), 4);
    let pair = artifact
        .types
        .iter()
        .find(|def| def.name == "Pair")
        .expect("Pair DTO");
    let prebind_codegen::DefinitionKind::Struct(fields) = &pair.kind else {
        panic!("expected Pair struct");
    };
    assert_eq!(fields.len(), 2);
    for (field, name) in fields.iter().zip(["first", "second"]) {
        assert_eq!(field.name, name);
        assert_eq!(field.shape, Shape::Ref(notice.id.clone()));
    }
    let phase = artifact
        .types
        .iter()
        .find(|def| def.name == "Phase")
        .expect("Phase enum DTO");
    let prebind_codegen::DefinitionKind::Enum(cases) = &phase.kind else {
        panic!("expected Phase enum");
    };
    assert_eq!(
        cases
            .iter()
            .map(|case| case.name.as_str())
            .collect::<Vec<_>>(),
        ["Idle", "Working", "Notice"]
    );
    assert_eq!(cases[0].payload, prebind_codegen::Payload::Unit);
    assert_eq!(
        cases[1].payload,
        prebind_codegen::Payload::Single(Shape::Primitive(Primitive::U32))
    );
    let prebind_codegen::Payload::Named(fields) = &cases[2].payload else {
        panic!("expected named Notice payload");
    };
    assert_eq!(
        fields
            .iter()
            .map(|field| (field.name.as_str(), field.shape.clone()))
            .collect::<Vec<_>>(),
        [
            ("text", Shape::Primitive(Primitive::String)),
            ("payload", Shape::Primitive(Primitive::Bytes)),
            ("done", Shape::Primitive(Primitive::Bool)),
        ]
    );
    for (method, shape) in [
        (
            "phases_next",
            Shape::Optional(Box::new(Shape::Ref(phase.id.clone()))),
        ),
        (
            "callbacks_phase_notices_events",
            Shape::List(Box::new(Shape::Ref(phase.id.clone()))),
        ),
        (
            "records_next",
            Shape::Optional(Box::new(Shape::Ref(pair.id.clone()))),
        ),
        (
            "callbacks_records_events",
            Shape::List(Box::new(Shape::Ref(pair.id.clone()))),
        ),
        (
            "binary_next",
            Shape::Optional(Box::new(Shape::Primitive(Primitive::Bytes))),
        ),
        (
            "callbacks_binary_events",
            Shape::List(Box::new(Shape::Primitive(Primitive::Bytes))),
        ),
    ] {
        assert_eq!(
            artifact
                .methods
                .iter()
                .find(|entry| entry.name == method)
                .unwrap()
                .output,
            shape
        );
    }
    let target = root.join("build");
    let provider = build(&wrapper, &target, "stream-source-prebind")?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    for (name, lite) in [("standard", false), ("lite", true)] {
        consumer(
            checkout,
            &root.join(name),
            &target,
            &wrapper,
            &provider,
            lite,
            r#"
            let id = api.sequence_open(42)?;
            assert_eq!(api.pulls()?, 0);
            assert_eq!(api.sequence_next(id.clone())?, Some(42));
            assert_eq!(api.pulls()?, 1);
            assert_eq!(api.sequence_next(id.clone())?, Some(43));
            assert_eq!(api.sequence_next(id.clone())?, Some(44));
            assert_eq!(api.sequence_next(id.clone())?, None);
            assert_eq!(api.sequence_next(id.clone())?, None);
            api.sequence_close(id.clone())?;
            let other = api.sequence_open(0)?;
            assert!(api.sequence_next(id).is_err());
            api.sequence_close(other)?;
            let open: Vec<_> = (0..32).map(|_| api.sequence_open(0)).collect::<std::io::Result<_>>()?;
            assert_eq!(api.opens()?, 34);
            assert!(api.sequence_open(0).is_err());
            assert_eq!(api.opens()?, 34);
            for id in open { api.sequence_close(id)?; }
            assert_eq!(api.callbacks_emit_events(3)?, [2, 1, 0]);
            assert!(api.callbacks_emit_events(0)?.is_empty());
            assert_eq!(api.callbacks_emit_events(1024)?.len(), 1024);
            assert_eq!(api.callbacks_emit_events(1025).unwrap_err().to_string(), "event adapter exceeded 1024 values");
            assert_eq!(api.callbacks_emit_events(1)?, [0]);
            let mut unsigned = UnsignedStream::open(&mut api)?;
            assert_eq!(unsigned.next()?, Some(u64::MAX));
            assert_eq!(unsigned.next()?, Some(0));
            unsigned.close()?;
            let mut signed = SignedStream::open(&mut api)?;
            assert_eq!(signed.next()?, Some(i64::MIN));
            assert_eq!(signed.next()?, Some(-1));
            signed.close()?;
            let mut flags = FlagsStream::open(&mut api)?;
            assert_eq!(flags.next()?, Some(true));
            assert_eq!(flags.next()?, Some(false));
            flags.close()?;
            let mut unshadowed = ShadowItemsUnshadowedStream::open(&mut api)?;
            assert_eq!(unshadowed.next()?, Some(u8::MAX));
            unshadowed.close()?;
            let mut text = TextStream::open(&mut api)?;
            assert_eq!(text.next()?, Some("é".repeat(32768)));
            assert_eq!(text.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
            assert_eq!(text.next()?.as_deref(), Some("再見"));
            assert_eq!(text.next()?, None);
            text.close()?;
            let expected = [0, 255].repeat(32768);
            let mut binary = BinaryStream::open(&mut api)?;
            let item: prebind::Bytes = binary.next()?.unwrap();
            assert_eq!(&item[..], &expected);
            assert_eq!(binary.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
            assert!(binary.next()?.unwrap().is_empty());
            assert!(binary.next()?.is_none());
            binary.close()?;
            let mut records = RecordsStream::open(&mut api)?;
            let exact: Pair = records.next()?.unwrap();
            let text = "é".repeat(16378) + "x";
            assert_eq!(exact.first.text, text);
            assert_eq!(exact.second.text, text);
            assert_eq!(&exact.first.payload[..], &[0, 255]);
            assert_eq!(&exact.second.payload[..], &[255, 0]);
            assert_eq!((exact.first.id, exact.first.done), (u64::MAX, false));
            assert_eq!((exact.second.id, exact.second.done), (u64::MAX - 1, true));
            assert_eq!(records.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
            let after = records.next()?.unwrap();
            assert_eq!((after.first.text.as_str(), after.first.id, after.first.done), ("café 世界", u64::MAX - 4, false));
            assert_eq!((after.second.text.as_str(), after.second.id, after.second.done), ("再見", u64::MAX - 5, true));
            assert!(records.next()?.is_none());
            records.close()?;
            let pairs: Vec<Pair> = api.callbacks_records_events(2, 0)?;
            assert_eq!(pairs.iter().flat_map(|item| [&item.first, &item.second])
                .map(|item| (item.text.as_str(), item.id, item.done)).collect::<Vec<_>>(),
                [("café 世界", u64::MAX, false), ("再見", u64::MAX - 1, true),
                 ("café 世界", u64::MAX - 2, false), ("再見", u64::MAX - 3, true)]);
            for pair in pairs {
                assert_eq!(&pair.first.payload[..], &[0, 255]);
                assert_eq!(&pair.second.payload[..], &[255, 0]);
            }
            let exact = api.callbacks_records_events(2, 16373)?;
            assert_eq!(exact.len(), 2);
            let text = "é".repeat(8186) + "x";
            assert!(exact.iter().all(|item| item.first.text == text && item.second.text == text));
            assert_eq!(api.callbacks_records_events(2, 16374).unwrap_err().to_string(),
                       "event adapter exceeded 64 KiB of record data");
            assert_eq!(api.callbacks_records_events(1, 0)?[0].second.text, "再見");
            let blobs: Vec<prebind::Bytes> = api.callbacks_binary_events(2, 32768)?;
            assert_eq!(blobs.len(), 2);
            assert_eq!(&blobs[0][..], &[0, 255].repeat(16384));
            assert_eq!(&blobs[1][..], &[255, 0].repeat(16384));
            assert_eq!(api.callbacks_binary_events(2, 32769).unwrap_err().to_string(),
                       "event adapter exceeded 64 KiB of binary data");
            assert_eq!(&api.callbacks_binary_events(1, 2)?[0][..], &[0, 255]);
            assert_eq!(api.callbacks_unsigned_events()?, [u64::MAX]);
            assert_eq!(api.callbacks_signed_events()?, [i16::MIN, -1]);
            assert_eq!(api.callbacks_flags_events()?, [false, true]);
            assert_eq!(api.callbacks_text_events(2, 16384)?, ["é".repeat(16384), "é".repeat(16384)]);
            assert_eq!(api.callbacks_text_events(3, 16384).unwrap_err().to_string(), "event adapter exceeded 64 KiB of text");
            assert_eq!(api.callbacks_text_events(1024, 0)?.len(), 1024);
            assert_eq!(api.callbacks_text_events(1025, 0).unwrap_err().to_string(), "event adapter exceeded 1024 values");
            assert_eq!(api.callbacks_text_events(1, 2)?, ["éé"]);
            let mut phases = PhasesStream::open(&mut api)?;
            let idle: Phase = phases.next()?.unwrap();
            assert!(matches!(idle, Phase::Idle));
            let working = phases.next()?.unwrap();
            assert!(matches!(working, Phase::Working(7)));
            let exact = phases.next()?.unwrap();
            match &exact {
                Phase::Notice { text, payload, done } => {
                    assert_eq!(text.len(), 65533);
                    assert_eq!(&payload[..], &[0, 255]);
                    assert!(*done);
                }
                _ => panic!("expected Notice phase"),
            }
            assert_eq!(phases.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
            let tail = phases.next()?.unwrap();
            assert!(matches!(tail, Phase::Working(9)));
            assert!(phases.next()?.is_none());
            phases.close()?;
            let notices: Vec<Phase> = api.callbacks_phase_notices_events(2, 32765)?;
            assert_eq!(notices.len(), 2);
            match &notices[0] {
                Phase::Notice { text, payload, done } => {
                    assert_eq!(text.len(), 32765);
                    assert_eq!(&payload[..], &[0, 255]);
                    assert!(*done);
                }
                _ => panic!("expected Notice phase"),
            }
            match &notices[1] {
                Phase::Notice { done, .. } => assert!(!*done),
                _ => panic!("expected Notice phase"),
            }
            assert_eq!(api.callbacks_phase_notices_events(2, 32766).unwrap_err().to_string(),
                       "event adapter exceeded 64 KiB of record data");
            let single = api.callbacks_phase_notices_events(1, 0)?;
            assert_eq!(single.len(), 1);
            match &single[0] {
                Phase::Notice { text, done, .. } => {
                    assert_eq!(text.as_str(), "café 世界");
                    assert!(*done);
                }
                _ => panic!("expected Notice phase"),
            }
            let mut tuples = TuplesStream::open(&mut api)?;
            let first = tuples.next()?.unwrap();
            assert_eq!(first, (7, "café 世界".to_string()));
            let large = tuples.next()?.unwrap();
            assert_eq!((large.0, large.1.len()), (8, 65529));
            assert_eq!(tuples.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
            assert_eq!(tuples.next()?.unwrap(), (10, "ok".to_string()));
            assert!(tuples.next()?.is_none());
            tuples.close()?;
            let mut options = OptionsStream::open(&mut api)?;
            assert!(options.next()?.unwrap().value.is_none());
            match options.next()?.unwrap().value {
                Some(Phase::Working(3)) => {}
                _ => panic!("expected Working phase"),
            }
            match options.next()?.unwrap().value {
                Some(Phase::Notice { text, payload, done }) => {
                    assert_eq!(text.len(), 65529);
                    assert_eq!(&payload[..], &[1]);
                    assert!(!done);
                }
                _ => panic!("expected Notice phase"),
            }
            assert_eq!(options.next().unwrap_err().to_string(), "stream item exceeded 64 KiB");
            match options.next()?.unwrap().value {
                Some(Phase::Idle) => {}
                _ => panic!("expected Idle phase"),
            }
            assert!(options.next()?.is_none());
            options.close()?;
            let pairs: Vec<(u32, String)> = api.callbacks_tuple_events_events(2, 32764)?;
            assert_eq!(pairs.len(), 2);
            assert_eq!(pairs[0].0, 0);
            assert_eq!(pairs[1].1.len(), 32764);
            assert_eq!(api.callbacks_tuple_events_events(2, 32765).unwrap_err().to_string(),
                       "event adapter exceeded 64 KiB of record data");
            assert_eq!(api.callbacks_tuple_events_events(1, 0)?[0], (0, "café 世界".to_string()));
            let choices: Vec<Choice> = api.callbacks_option_events_events(2, 32765)?;
            assert_eq!(choices.len(), 2);
            match &choices[0].value {
                Some(Phase::Notice { text, payload, done }) => {
                    assert_eq!(text.len(), 32765);
                    assert_eq!(&payload[..], &[1]);
                    assert!(!done);
                }
                _ => panic!("expected Notice phase"),
            }
            assert_eq!(api.callbacks_option_events_events(2, 32766).unwrap_err().to_string(),
                       "event adapter exceeded 64 KiB of record data");
            assert!(api.callbacks_option_events_events(1, 0)?[0].value.is_none());
            "#,
        )?;
    }
    packaged_micro_consumer(&root, &wrapper, &provider, &artifact.name)
}

#[test]
fn wrap_analyze_is_deterministic_and_bounds_rustdoc_input() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    fs::create_dir(root.join("src"))?;
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"doc-fixture\"\nversion = \"1.0.0\"\nedition = \"2021\"\n[workspace]\n",
    )?;
    fs::write(root.join("src/lib.rs"), "pub fn increment(n: u32) -> u32 { n + 1 }\npub fn only_source() -> u32 { 3 }\npub mod nested { pub struct Record; }")?;
    fs::write(
        root.join("build.rs"),
        "compile_error!(\"analysis must not compile\");",
    )?;
    generate(&root)?;
    let doc = root.join("rustdoc.json");
    let run = |args: &[&str]| {
        command(
            Command::new(CLI)
                .current_dir(&root)
                .args(["wrap", "analyze"])
                .arg(&manifest)
                .args(args),
        )
    };
    let fixture = prebind::json!({"format_version": 61, "root": 0, "crate_version": "1.0.0", "index": {
        "0": {"id": 0, "name": "doc_fixture", "crate_id": 0, "visibility": "public", "inner": {"module": {"is_crate": true, "is_stripped": false, "items": [1, 2, 3, 4, 7]}}},
        "1": {"id": 1, "name": "nested", "crate_id": 0, "visibility": "public", "inner": {"module": {"is_crate": false, "is_stripped": false, "items": [5, 6]}}},
        "2": {"id": 2, "name": "increment", "crate_id": 0, "visibility": "public", "inner": {"function": {"sig": {}, "generics": {}, "header": {}, "has_body": true}}},
        "3": {"id": 3, "name": "foreign", "crate_id": 1, "visibility": "public", "inner": {"function": {}}},
        "4": {"id": 4, "name": "only_doc", "crate_id": 0, "visibility": "public", "inner": {"function": {"sig": {}, "generics": {}, "header": {}, "has_body": true}}},
        "5": {"id": 5, "name": "Record", "crate_id": 0, "visibility": "public", "inner": {"struct": {"kind": "unit", "generics": {}, "impls": []}}},
        "6": {"id": 6, "name": "private", "crate_id": 0, "visibility": "crate", "inner": {"function": {}}},
        "7": {"id": 7, "name": null, "crate_id": 0, "visibility": "public", "inner": {"use": {"id": 999}}}
    }});
    let args = ["--rustdoc-json", "rustdoc.json"];
    fs::write(&doc, prebind::serde_json::to_vec(&fixture)?)?;
    let first = ok(run(&args)?);
    assert_eq!(first, ok(run(&args)?));
    let data: prebind::Value = prebind::serde_json::from_str(&first)?;
    assert_eq!(data["format"], 1);
    assert_eq!(data["package"], "doc-fixture");
    assert!(data.get("contract_name").is_none());
    assert_eq!(
        data["methods"],
        prebind::json!(["increment", "only_source"])
    );
    assert_eq!(data["resources"], prebind::json!([]));
    assert_eq!(data["types"], prebind::json!([]));
    assert!(data["items"].is_array());
    assert_eq!(
        data["rustdoc"]["wrapped_functions"],
        prebind::json!(["doc_fixture::increment"])
    );
    assert_eq!(
        data["rustdoc"]["not_in_rustdoc"],
        prebind::json!(["doc_fixture::only_source"])
    );
    assert_eq!(
        data["rustdoc"]["not_wrapped"],
        prebind::json!(["doc_fixture::only_doc"])
    );
    assert_eq!(data["rustdoc"]["items"].as_array().unwrap().len(), 5);
    let mut renamed: prebind::Value = prebind::serde_json::from_str(&ok(run(&[
        "--rustdoc-json",
        "rustdoc.json",
        "--contract-name",
        "api_fixture",
    ])?))?;
    assert_eq!(
        renamed.as_object_mut().unwrap().remove("contract_name"),
        Some(prebind::json!("api_fixture"))
    );
    assert_eq!(renamed, data);
    let no_docs: prebind::Value = prebind::serde_json::from_str(&ok(run(&[])?))?;
    assert!(no_docs["rustdoc"].is_null());
    assert!(!run(&["--out", "forbidden"])?.status.success());
    assert!(!root.join("forbidden").exists());
    assert!(!root.join("doc-fixture-prebind").exists());
    for (pointer, value) in [
        ("/root", prebind::json!(99)),
        ("/index/0/name", prebind::json!("wrong_root")),
        ("/index/1/inner/module/items", prebind::json!([0])),
        ("/index/1/inner/module/items", prebind::json!([99])),
        ("/index/1/visibility", prebind::json!("invented")),
        ("/index/2/inner", prebind::json!({"invented": {}})),
        ("/index/2/inner/function/sig", prebind::json!([])),
    ] {
        let mut bad = fixture.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        fs::write(&doc, prebind::serde_json::to_vec(&bad)?)?;
        let result = run(&args)?;
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{pointer}"
        );
    }
    let mut deep = fixture;
    deep["index"]["0"]["inner"]["module"]["items"] = prebind::json!([100]);
    for id in 100..134 {
        deep["index"][id.to_string()] = prebind::json!({"id": id, "name": "module", "crate_id": 0, "visibility": "public",
            "inner": {"module": {"is_crate": false, "is_stripped": false, "items": if id == 133 { Vec::new() } else { vec![id + 1] }}}});
    }
    fs::write(&doc, prebind::serde_json::to_vec(&deep)?)?;
    assert!(!run(&args)?.status.success());
    fs::write(
        &doc,
        br#"{"format_version":61,"root":0,"index":{"0":{},"0":{}}}"#,
    )?;
    assert!(!run(&args)?.status.success());
    fs::File::create(&doc)?.set_len(16 * 1024 * 1024 + 1)?;
    assert!(!run(&args)?.status.success());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&doc, root.join("link.json"))?;
        assert!(!run(&["--rustdoc-json", "link.json"])?.status.success());
    }
    Ok(())
}

#[test]
fn local_static_wrap_is_deterministic_and_runs_only_after_explicit_build() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let temp = temp.path().canonicalize()?;
    let source = temp.join("source");
    fs::create_dir(&source)?;
    fs::create_dir(source.join("src"))?;
    fs::write(source.join("Cargo.toml"), "[package]\nname = \"sample-source\"\nversion = \"0.2.0\"\nedition = \"2021\"\n[workspace]\n[features]\nextra = []\nwith-mode = []\ninactive = []\n")?;
    fs::write(source.join("src/lib.rs"), SOURCE)?;
    fs::write(source.join("src/detail.rs"), DETAIL)?;
    fs::write(
        source.join("build.rs"),
        "compile_error!(\"wrap must not compile or execute this build script\");",
    )?;
    generate(&source)?;
    let a = temp.join("first");
    let b = temp.join("second");
    let wrap = |output: &Path| {
        command(
            Command::new(CLI)
                .current_dir(&temp)
                .arg("wrap")
                .arg(source.join("Cargo.toml"))
                .args(["--features", "extra,with-mode"])
                .args(["--specialize", "echo=u64", "--out"])
                .arg(output),
        )
    };
    ok(wrap(&a)?);
    ok(wrap(&b)?);
    assert!(!source.join("evaluated").exists());
    for name in [
        "contract.json",
        "compatibility.json",
        "Cargo.toml",
        "Prebind.toml",
        "provider.rs",
        "client.rs",
        "client-lite.rs",
    ] {
        assert_eq!(fs::read(a.join(name))?, fs::read(b.join(name))?, "{name}");
    }
    let report = fs::read_to_string(a.join("compatibility.json"))?;
    for label in [
        "conditional",
        "async_function",
        "pointer",
        "iteration",
        "unbound",
        "only explicit public crate-local type renames",
        "Counter::increment",
    ] {
        assert!(report.contains(label), "{label}: {report}");
    }
    let contract = fs::read_to_string(a.join("contract.json"))?;
    assert!(contract.contains("Public DTO renamed"));
    assert!(contract.contains("Preserve operation documentation"));
    assert!(contract.contains("gated_plus_two"));
    assert!(contract.contains("gated_mixed"));
    assert!(contract.contains("gated_nested_enabled"));
    assert!(contract.contains("Available only with both positive features."));
    assert!(report.contains("required Cargo feature is disabled"));
    assert!(
        fs::read_to_string(a.join("Cargo.toml"))?.contains("features = [\"extra\", \"with-mode\"]")
    );
    for label in [
        "async_function",
        "iteration",
        "conditional",
        "unbound",
        "reexport",
        "evaluated",
        "gated_disabled",
        "gated_nested_disabled",
        "gated_target",
        "disabled_method",
        "target_method",
        "missing_mod",
        "BadTargetDto",
        "never",
    ] {
        assert!(!contract.contains(label), "{label}: {contract}");
    }
    let analyzed = ok(command(
        Command::new(CLI)
            .current_dir(&temp)
            .args(["wrap", "analyze"])
            .arg(source.join("Cargo.toml"))
            .args(["--features", "extra,with-mode", "--specialize", "echo=u64"]),
    )?);
    let analyzed: prebind::Value = prebind::serde_json::from_str(&analyzed)?;
    let contract: prebind::Value = prebind::serde_json::from_str(&contract)?;
    let methods: Vec<_> = contract["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|method| method["name"].clone())
        .collect();
    assert_eq!(analyzed["methods"], prebind::json!(methods));
    assert_eq!(analyzed["features"], prebind::json!(["extra", "with-mode"]));
    let items: prebind::Value = prebind::serde_json::from_str(&report)?;
    assert_eq!(analyzed["items"], items);
    let item = |name: &str| {
        items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["item"] == name)
            .unwrap()
    };
    assert_eq!(item("gated_nested_disabled")["classification"], "skipped");
    assert_eq!(item("gated_target")["classification"], "unsupported");
    assert_eq!(
        item("detail::Counter::boosted")["classification"],
        "wrapped"
    );
    assert_eq!(
        item("detail::Counter::disabled_method")["classification"],
        "skipped"
    );
    assert_eq!(
        item("detail::Counter::target_method")["classification"],
        "unsupported"
    );
    assert_eq!(item("missing_mod")["classification"], "skipped");
    assert_eq!(item("FlaggedDto")["classification"], "skipped");
    assert_eq!(item("flagged_value")["classification"], "wrapped");
    assert_eq!(item("BadTargetDto")["classification"], "unsupported");
    assert_eq!(
        item("detail::Counter::extra_impl")["classification"],
        "wrapped"
    );
    assert!(items
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["item"] == "detail::<impl>" && i["classification"] == "skipped"));
    assert_eq!(
        items
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["item"] == "detail::Counter::new" && i["classification"] == "skipped")
            .count(),
        1
    );
    let failure = wrap(&a)?;
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("PREBIND-E108"));
    assert!(a.join("Cargo.toml").is_file());
    for features in ["extra,extra", "extra,missing", "dep:extra", "extra,"] {
        let output = command(
            Command::new(CLI)
                .current_dir(&temp)
                .arg("wrap")
                .arg(source.join("Cargo.toml"))
                .args(["--features", features, "--out"])
                .arg(temp.join("bad")),
        )?;
        assert!(!output.status.success(), "{features}");
        assert!(!temp.join("bad").exists());
    }
    fs::write(source.join("src/lib.rs"), format!("{SOURCE}\npub type LoopA = LoopB;\npub type LoopB = LoopA;\npub fn cycle(a: LoopA) -> LoopA {{ a }}\npub use crate::detail::leaf as NotAType;\npub fn unresolved(a: NotAType) -> NotAType {{ a }}"))?;
    let malformed = temp.join("malformed");
    ok(wrap(&malformed)?);
    let report = fs::read_to_string(malformed.join("compatibility.json"))?;
    assert!(report.contains("recursive or deeply nested DTO"));
    assert!(report.contains("reexport target is not a supported public crate-local type"));
    let mut expansive = String::from("pub type Wide0 = Vec<u8>;\n");
    for i in 1..6 {
        let tuple = vec![format!("Wide{}", i - 1); 12].join(", ");
        expansive.push_str(&format!("pub type Wide{i} = ({tuple});\n"));
    }
    expansive.push_str("pub fn huge(a: Wide5) -> Wide5 { a }\n");
    fs::write(source.join("src/lib.rs"), format!("{SOURCE}\n{expansive}"))?;
    let wide = temp.join("expansive");
    let failure = wrap(&wide)?;
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("expansion budget"));
    assert!(!wide.exists());
    fs::write(source.join("src/lib.rs"), SOURCE)?;
    let name = temp.join("consumer-root");
    fs::create_dir(&name)?;
    fs::create_dir(name.join("src"))?;
    fs::write(name.join("src/lib.rs"), "")?;
    fs::write(name.join("Cargo.toml"), "[package]\nname = \"consumer-root\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n[dependencies]\nsource-alias = { package = \"sample-source\", path = \"../source\" }\n")?;
    generate(&name)?;
    let dep = temp.join("by-name");
    ok(command(
        Command::new(CLI)
            .current_dir(&name)
            .args(["wrap", "source-alias", "--specialize", "echo=u64", "--out"])
            .arg(&dep),
    )?);
    let by_name: prebind::Value =
        prebind::serde_json::from_slice(&fs::read(dep.join("contract.json"))?)?;
    let mut enabled = contract;
    enabled["methods"].as_array_mut().unwrap().retain(|method| {
        !matches!(
            method["name"].as_str(),
            Some(
                "gated_plus_two"
                    | "gated_mixed"
                    | "gated_nested_enabled"
                    | "detail_counter_boosted"
                    | "detail_counter_extra_impl"
                    | "flagged_value"
            )
        )
    });
    enabled["types"]
        .as_array_mut()
        .unwrap()
        .retain(|ty| ty["name"].as_str() != Some("FlaggedDto"));
    for resource in enabled["resources"].as_array_mut().unwrap() {
        resource["methods"]
            .as_array_mut()
            .unwrap()
            .retain(|method| !matches!(method["name"].as_str(), Some("boosted" | "extra_impl")));
    }
    assert_eq!(enabled, by_name);
    fs::write(source.join("build.rs"), "fn main() {}")?;
    let target = temp.join("build");
    let provider = build(&a, &target, "sample-source-prebind")?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    consumer(
        checkout,
        &temp.join("standard"),
        &target,
        &a,
        &provider,
        false,
        r#"
        assert_eq!(api.echo(41)?, 41);
        assert_eq!(api.detail_leaf(20)?, 21);
        assert_eq!(api.gated_plus_two(40)?, 42);
        assert_eq!(api.gated_mixed(39)?, 42);
        assert_eq!(api.gated_nested_enabled(38)?, 42);
        assert_eq!(api.trim_ref("  trimmed ")?, "trimmed");
        assert_eq!(api.slice_len_ref(&[1, 2, 3])?, 3);
        assert_eq!(api.bytes_ref(&[4, 5])?.as_ref(), &[4, 5]);
        match api.lookup(0)? { Err(LookupError::Missing { id: 0 }) => {}, _ => panic!("missing typed error") }
        let value = api.lookup(41)?.unwrap();
        assert_eq!(api.roundtrip(value.clone())?, value);
        assert_eq!(api.alias_roundtrip(value.clone())?.unwrap(), value);
        assert_eq!(api.alias_blob(prebind::Bytes(vec![1, 2]))?.as_ref(), &[1, 2]);
        let blobs = vec![prebind::Bytes(vec![1, 2]), prebind::Bytes(vec![3])];
        assert_eq!(api.alias_blobs(blobs.clone())?, blobs);
        assert!(matches!(CounterHandle::new(&mut api, 0)?, Err(LookupError::Bad(_))));
        let mut counter = CounterHandle::new(&mut api, 40)?.unwrap();
        assert_eq!(counter.increment(2)?, 42);
        assert_eq!(counter.read()?, 42);
        assert_eq!(counter.boosted()?, 43);
        assert_eq!(counter.extra_impl()?, 47);
        counter.close()?;
        assert_eq!(api.flagged_value(FlaggedDto { value: 41 })?, 42);
        let id = api.detail_counter_new(11)?.unwrap();
        api.detail_counter_close(id.clone())?;
        assert!(api.detail_counter_read(id).is_err());
    "#,
    )?;
    consumer(
        checkout,
        &temp.join("lite-aliases"),
        &target,
        &a,
        &provider,
        true,
        r#"
        assert_eq!(api.gated_mixed(39)?, 42);
        assert_eq!(api.gated_nested_enabled(38)?, 42);
        let value = api.lookup(41)?.unwrap();
        assert_eq!(api.alias_roundtrip(value.clone())?.unwrap(), value);
        assert_eq!(api.alias_blob(prebind::Bytes(vec![1, 2]))?.as_ref(), &[1, 2]);
        assert_eq!(api.alias_blobs(vec![prebind::Bytes(vec![3])])?[0].as_ref(), &[3]);
        "#,
    )?;
    assert!(!source.join("evaluated").exists());
    Ok(())
}

#[test]
fn reviewed_regex_builds_and_serves_a_generated_lite_client_offline() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let temp = temp.path().canonicalize()?;
    let out = temp.join("regex");
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    ok(command(
        Command::new(CLI)
            .current_dir(checkout)
            .args(["wrap", "regex", "--out"])
            .arg(&out),
    )?);
    let target = temp.join("build");
    let provider = build(&out, &target, "regex-prebind")?;
    ok(command(
        Command::new(CLI)
            .arg("test")
            .arg(out.join("contract.json"))
            .arg(&provider)
            .arg(prebind::digest(&provider)?),
    )?);
    let artifact = fs::read_to_string(out.join("contract.json"))?;
    assert!(!artifact.contains("find_iter"));
    assert!(fs::read_to_string(out.join("compatibility.json"))?.contains("find_iter"));
    let catalog = fs::read_to_string(out.join("Prebind.toml"))?;
    assert!(catalog.contains("1.12.3"));
    assert!(!catalog.contains("sha256"));
    consumer(
        checkout,
        &temp.join("lite"),
        &target,
        &out,
        &provider,
        true,
        r#"
        assert!(matches!(Regex::new(&mut api, "(".into())?, Err(RegexError::Syntax(_))));
        let mut regex = Regex::new(&mut api, "[a-z]+".into())?.unwrap();
        assert!(regex.is_match("42 hello".into())?);
        assert_eq!(regex.find("42 hello".into())?.as_deref(), Some("hello"));
        assert_eq!(regex.find("42".into())?, None);
        regex.close()?;
        let mut ids = Vec::new();
        for _ in 0..32 { ids.push(api.regex_new("abc".into())?.unwrap()); }
        assert!(api.regex_new("def".into()).is_err());
        let stale = ids.pop().unwrap();
        api.regex_close(stale.clone())?;
        let next = api.regex_new("def".into())?.unwrap();
        assert!(api.regex_is_match(stale, "abc".into()).is_err());
        assert!(api.regex_is_match(next.clone(), "def".into())?);
        api.regex_close(next)?;
        for id in ids { api.regex_close(id)?; }
    "#,
    )
}

#[test]
fn static_frontend_rejects_name_collisions_and_unsafe_module_paths() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let library = root.join("lib.rs");
    let analyze =
        || prebind_codegen::wrap_rust(&root, &library, "collision", "1.0.0", &Default::default());
    fs::write(
        &library,
        "pub fn inner_call() -> u64 { 1 } pub mod inner { pub fn call() -> u64 { 2 } }",
    )?;
    assert!(analyze().err().unwrap().to_string().contains("collision"));
    fs::write(
        &library,
        "#[path=\"../outside.rs\"] pub mod hidden;\npub fn stay() -> u64 { 1 }",
    )?;
    let wrapped = analyze()?;
    assert_eq!(wrapped.artifact.methods[0].name, "stay");
    assert!(wrapped
        .compatibility
        .iter()
        .any(|item| item.item == "hidden" && item.classification == "unsupported"));
    #[cfg(unix)]
    {
        fs::write(&library, "pub mod escaped;\npub fn stay() -> u64 { 1 }")?;
        std::os::unix::fs::symlink(&library, root.join("escaped.rs"))?;
        assert!(analyze().err().unwrap().to_string().contains("symlink"));
    }
    Ok(())
}
