#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_link-builder");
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
pub fn gated_mixed(value: u64) -> u64 { value }
#[cfg(all(feature = "extra", target_os = "linux"))]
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
pub fn marker() { std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/evaluated"), "no").unwrap(); }
"#;
const DETAIL: &str = r#"
pub struct Payload { pub id: u64, pub names: Vec<Option<String>> }
pub enum LookupError { Missing { id: u64 }, Bad(String) }
pub struct Counter { value: u64 }
impl Counter {
    pub fn new(start: u64) -> Result<Self, LookupError> {
        if start == 0 { Err(LookupError::Bad("zero".into())) } else { Ok(Self { value: start }) }
    }
    pub fn increment(&mut self, by: u64) -> u64 { self.value += by; self.value }
    pub fn read(&self) -> u64 { self.value }
    fn hidden(&self) -> u64 { 0 }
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
    let sdk = if lite { "link-lite" } else { "link" };
    let package = if lite {
        "consumer-lite"
    } else {
        "consumer-standard"
    };
    fs::write(root.join("Cargo.toml"), format!("[package]\nname = {package:?}\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n[dependencies]\nlink = {{ package = {sdk:?}, path = {:?} }}\n",
        checkout.join("crates").join(sdk).to_str().unwrap()))?;
    let generated = if lite { "client-lite.rs" } else { "client.rs" };
    fs::copy(wrapper.join(generated), root.join("src/client.rs"))?;
    fs::write(
        root.join("src/main.rs"),
        format!(
            "include!(\"client.rs\");\nfn main() -> std::io::Result<()> {{\n\
        let path = std::path::PathBuf::from(std::env::var_os(\"WRAPPED_EXE\").unwrap());\n\
        let pin = std::env::var(\"WRAPPED_PIN\").unwrap();\n\
        let runtime = link::Runtime::spawn(&path, &pin, std::time::Duration::from_secs(5))?;\n\
        let mut api = WrappedApiClient::resolve(runtime)?;\n{assertions}\nOk(())\n}}\n"
        ),
    )?;
    let bin = build(root, target, package)?;
    ok(command(
        Command::new(bin)
            .env("WRAPPED_EXE", exe)
            .env("WRAPPED_PIN", link::digest(exe)?),
    )?);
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
    let plain: link::Value =
        link::serde_json::from_slice(&fs::read(default.join("contract.json"))?)?;
    let plain = plain["methods"].as_array().unwrap();
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0]["name"], "sync");
    assert!(!fs::read_to_string(default.join("Cargo.toml"))?.contains("link_wrap_tokio"));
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
    assert!(cargo.contains(r#"link_wrap_tokio = { package = "tokio", version = "=1.54.2", default-features = false, features = ["rt", "time", "net"] }"#));
    assert!(fs::read_to_string(wrapper.join("Link.toml"))?
        .contains(r#"async = ["add", "ops::checked", "ops::wait"]"#));
    for client in ["client.rs", "client-lite.rs"] {
        assert!(!fs::read_to_string(wrapper.join(client))?.contains("tokio"));
    }
    let target = root.join("build");
    let provider = build(&wrapper, &target, "async-source-link")?;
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
        "Link.toml",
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
        "gated_mixed",
        "gated_target",
    ] {
        assert!(!contract.contains(label), "{label}: {contract}");
    }
    let failure = wrap(&a)?;
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("LINK-E108"));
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
    let enabled: link::Value = link::serde_json::from_slice(&fs::read(a.join("contract.json"))?)?;
    let by_name: link::Value = link::serde_json::from_slice(&fs::read(dep.join("contract.json"))?)?;
    let mut enabled = enabled;
    enabled["methods"]
        .as_array_mut()
        .unwrap()
        .retain(|method| method["name"] != "gated_plus_two");
    assert_eq!(enabled, by_name);
    fs::write(source.join("build.rs"), "fn main() {}")?;
    let target = temp.join("build");
    let provider = build(&a, &target, "sample-source-link")?;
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
        assert_eq!(api.trim_ref("  trimmed ")?, "trimmed");
        assert_eq!(api.slice_len_ref(&[1, 2, 3])?, 3);
        assert_eq!(api.bytes_ref(&[4, 5])?.as_ref(), &[4, 5]);
        match api.lookup(0)? { Err(LookupError::Missing { id: 0 }) => {}, _ => panic!("missing typed error") }
        let value = api.lookup(41)?.unwrap();
        assert_eq!(api.roundtrip(value.clone())?, value);
        assert_eq!(api.alias_roundtrip(value.clone())?.unwrap(), value);
        assert_eq!(api.alias_blob(link::Bytes(vec![1, 2]))?.as_ref(), &[1, 2]);
        let blobs = vec![link::Bytes(vec![1, 2]), link::Bytes(vec![3])];
        assert_eq!(api.alias_blobs(blobs.clone())?, blobs);
        assert!(matches!(CounterHandle::new(&mut api, 0)?, Err(LookupError::Bad(_))));
        let mut counter = CounterHandle::new(&mut api, 40)?.unwrap();
        assert_eq!(counter.increment(2)?, 42);
        assert_eq!(counter.read()?, 42);
        counter.close()?;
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
        let value = api.lookup(41)?.unwrap();
        assert_eq!(api.alias_roundtrip(value.clone())?.unwrap(), value);
        assert_eq!(api.alias_blob(link::Bytes(vec![1, 2]))?.as_ref(), &[1, 2]);
        assert_eq!(api.alias_blobs(vec![link::Bytes(vec![3])])?[0].as_ref(), &[3]);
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
    let provider = build(&out, &target, "regex-link")?;
    ok(command(
        Command::new(CLI)
            .arg("test")
            .arg(out.join("contract.json"))
            .arg(&provider)
            .arg(link::digest(&provider)?),
    )?);
    let artifact = fs::read_to_string(out.join("contract.json"))?;
    assert!(!artifact.contains("find_iter"));
    assert!(fs::read_to_string(out.join("compatibility.json"))?.contains("find_iter"));
    let catalog = fs::read_to_string(out.join("Link.toml"))?;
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
        || link_codegen::wrap_rust(&root, &library, "collision", "1.0.0", &Default::default());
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
