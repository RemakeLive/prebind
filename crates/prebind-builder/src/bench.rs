//! Local Rust benchmarks. No provider is discovered or authorized by this driver.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use prebind::serde_json::{self, json, Value};

use crate::{build, invalid};

const HELP: &str = "bench compile [default|lean|mold|lld|kache|sccache|cranelift|micro] | startup MATH_EXE PIN | runtime|memory|transport MATH_EXE PIN [--micro] | image|pipeline WORKBENCH_EXE PIN | studio | reload V1 PIN V2 PIN | bulk IDENTITY_EXE PIN [--shared] | compare BEFORE.json AFTER.json MAX_PERCENT | gate COMPILE.json RUNTIME.json";

pub fn handles(args: &[OsString]) -> bool {
    matches!(
        args.first().and_then(|s| s.to_str()),
        Some(
            "compile"
                | "startup"
                | "gate"
                | "bulk"
                | "runtime"
                | "memory"
                | "transport"
                | "pipeline"
                | "image"
                | "studio"
                | "reload"
                | "compare"
                | "--help"
        )
    )
}

#[derive(Default)]
struct Samples(BTreeMap<String, Vec<u64>>);

impl Samples {
    fn add(&mut self, key: &str, value: u64) {
        self.0.entry(key.into()).or_default().push(value);
    }
    fn elapsed(&mut self, key: &str, start: Instant) {
        self.add(key, start.elapsed().as_nanos() as u64);
    }
    fn report(self, suite: &str, profile: &str) -> Value {
        let mut metrics = BTreeMap::new();
        for (key, values) in self.0 {
            let mut sorted = values.clone();
            sorted.sort_unstable();
            let at = |p: usize| sorted[(sorted.len() * p).div_ceil(100) - 1];
            metrics.insert(key, json!({"p50":at(50),"p95":at(95),"samples":values}));
        }
        json!({"format":1,"target":prebind::distribution::TARGET,"suite":suite,"profile":profile,"metrics":metrics})
    }
}

fn checked(cmd: &mut Command) -> io::Result<String> {
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| invalid("non-UTF8 benchmark output"))
}

fn cargo(target: &Path, manifest: &str, release: bool) -> Command {
    let mut cmd = build::tool("cargo", "CARGO");
    cmd.current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["build", "--locked", "--offline", "-j2", "--manifest-path"])
        .arg(Path::new("../..").join(manifest))
        .env("CARGO_TARGET_DIR", target)
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS");
    if release {
        cmd.arg("--release");
    }
    cmd
}

fn configure(cmd: &mut Command, profile: &str) -> io::Result<()> {
    match profile {
        "default" => (),
        "lean" => {
            cmd.env("CARGO_PROFILE_DEV_DEBUG", "0");
        }
        "mold" | "lld" if cfg!(target_os = "linux") => {
            cmd.env("RUSTFLAGS", format!("-C link-arg=-fuse-ld={profile}"));
        }
        "kache" | "sccache" => {
            cmd.env("RUSTC_WRAPPER", profile);
        }
        "cranelift" => {
            cmd.env("RUSTFLAGS", "-Zcodegen-backend=cranelift");
        }
        _ => return Err(invalid(HELP)),
    }
    Ok(())
}

fn exe(dir: &Path, name: &str) -> std::path::PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn startup(samples: &mut Samples, args: &[OsString]) -> io::Result<()> {
    let root = build::workspace()?;
    let artifact = prebind_codegen::export(
        &fs::read_to_string(root.join("examples/portable/src/math.rs"))?,
        "Math",
        "1.0.0",
    )?;
    let temp = tempfile::tempdir_in(build::ensure_tree(&root, &["target"])?)?;
    let source = temp.path().join("math.rs");
    fs::write(&source, artifact.generate_lite()?)?;
    let header = "path_ns,digest_probe_ns,verified_spawn_hello_ns,bind_ns,first_call_ns";
    for mode in ["lite", "micro", "fast-pin"] {
        let target = temp.path().join(mode);
        let mut cmd = cargo(&target, "tooling/bench/client-lite/Cargo.toml", true);
        cmd.env("PREBIND_MATH_RS", &source)
            .args(["--example", "startup"]);
        if mode != "lite" {
            cmd.args(["--no-default-features", "--features", mode]);
        }
        checked(&mut cmd)?;
        let binary = exe(&target.join("release/examples"), "startup");
        let output = checked(Command::new(binary).args(args))?;
        let mut lines = output.lines();
        if lines.next() != Some(header) || lines.clone().count() != 21 {
            return Err(invalid("incomplete startup capture"));
        }
        for line in lines {
            let values = line
                .split(',')
                .map(str::parse::<u64>)
                .collect::<Result<Vec<_>, _>>()
                .map_err(io::Error::other)?;
            if values.len() != 5 {
                return Err(invalid("invalid startup capture"));
            }
            for (key, ns) in header.split(',').zip(values) {
                samples.add(&format!("{mode}.{key}"), ns);
            }
        }
    }
    Ok(())
}

fn clients(samples: &mut Samples, args: &[OsString], profile: &str) -> io::Result<()> {
    let root = build::workspace()?;
    let artifact = prebind_codegen::export(
        &fs::read_to_string(root.join("examples/portable/src/math.rs"))?,
        "Math",
        "1.0.0",
    )?;
    let compile = args.is_empty();
    let temp = tempfile::Builder::new()
        .prefix("prebind-profile-")
        .tempdir_in(build::ensure_tree(&root, &["target"])?)?;
    for pair in 0..3 {
        for candidate in [pair != 1, pair == 1] {
            let micro = profile == "micro" && candidate;
            let lite = profile == "micro" || candidate;
            let mode = if micro {
                "micro"
            } else if lite {
                "lite"
            } else {
                "standard"
            };
            let suffix = if lite { "-lite" } else { "" };
            let target = if compile {
                temp.path().join(format!("{pair}-{mode}"))
            } else {
                temp.path().join(mode)
            };
            let source = temp.path().join(format!("{mode}.rs"));
            let bindings = if lite {
                artifact.generate_lite()?
            } else {
                artifact.generate()?
            };
            let mut cmd = cargo(
                &target,
                &format!("tooling/bench/client{suffix}/Cargo.toml"),
                !compile,
            );
            cmd.env("PREBIND_MATH_RS", &source);
            if micro {
                cmd.args(["--no-default-features", "--features", "micro"]);
            }
            if profile != "micro" {
                configure(&mut cmd, profile)?;
            }
            let bin = exe(
                &target.join(if compile { "debug" } else { "release" }),
                &format!("prebind-client-profile{suffix}"),
            );
            if compile || pair == 0 {
                fs::write(&source, &bindings)?;
                let start = Instant::now();
                let output = cmd.output()?;
                let log = String::from_utf8_lossy(&output.stderr);
                if !output.status.success() {
                    return Err(io::Error::other(log.into_owned()));
                }
                if compile {
                    samples.elapsed(&format!("{mode}.fresh_ns"), start);
                    let packages: Vec<_> = log
                        .lines()
                        .filter_map(|s| s.trim().strip_prefix("Compiling "))
                        .filter_map(|s| s.split_whitespace().next())
                        .collect();
                    if micro
                        && (packages.len() != 4
                            || ![
                                "hmac-sha256",
                                "stats_alloc",
                                "prebind-lite",
                                "prebind-client-profile-lite",
                            ]
                            .iter()
                            .all(|p| packages.contains(p)))
                    {
                        return Err(invalid("Micro graph must contain only the client, allocator probe, SDK and SHA-256 library"));
                    }
                    if packages.is_empty()
                        || (lite
                            && packages.iter().any(|s| {
                                matches!(
                                    *s,
                                    "syn"
                                        | "quote"
                                        | "proc-macro2"
                                        | "prebind-macros"
                                        | "serde_derive"
                                        | "prebind-codegen"
                                        | "prebind"
                                )
                            }))
                    {
                        return Err(invalid(
                            "missing compiler evidence or unexpected Lite dependency",
                        ));
                    }
                    samples.add(&format!("{mode}.compiled"), packages.len() as u64);
                    samples.add(&format!("{mode}.binary_bytes"), fs::metadata(&bin)?.len());
                    let start = Instant::now();
                    checked(&mut cmd)?;
                    samples.elapsed(&format!("{mode}.warm_ns"), start);
                    fs::write(&source, format!("{bindings}\npub const EDIT: u32 = 1;\n"))?;
                    let start = Instant::now();
                    let edit = cmd.output()?;
                    if !edit.status.success()
                        || !String::from_utf8_lossy(&edit.stderr)
                            .contains("Compiling prebind-client-profile")
                    {
                        return Err(invalid("edit did not recompile the consumer"));
                    }
                    samples.elapsed(&format!("{mode}.edit_ns"), start);
                    continue;
                }
            }
            let rows = checked(Command::new(bin).args(args))?;
            if !(1809..=1810).contains(&rows.lines().count()) {
                return Err(invalid("incomplete Math client capture"));
            }
            for line in rows.lines().skip(1) {
                let parts: Vec<_> = line.split(',').collect();
                let [case, ns, a, r, b] = parts.as_slice() else {
                    return Err(invalid("invalid profile row"));
                };
                if *case == "client_peak_bytes" {
                    samples.add(
                        &format!("{mode}.client_peak_bytes"),
                        b.parse().map_err(|_| invalid("invalid RSS"))?,
                    );
                    continue;
                }
                for (unit, raw) in [
                    ("ns", ns),
                    ("allocs", a),
                    ("reallocs", r),
                    ("requested_bytes", b),
                ] {
                    if !raw.is_empty() {
                        samples.add(
                            &format!("{mode}.{case}.{unit}"),
                            raw.parse().map_err(|_| invalid("invalid counter"))?,
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

fn studio(samples: &mut Samples, args: &[OsString]) -> io::Result<()> {
    let root = build::workspace()?;
    let composed = !args.is_empty();
    let recipe = if composed {
        "recipes/workbench.toml"
    } else {
        "recipes/studio.toml"
    };
    let bindings = prebind_codegen::recipe(&fs::read_to_string(root.join(recipe))?)?
        .artifact
        .generate()?;
    let temp = tempfile::tempdir_in(build::ensure_tree(&root, &["target"])?)?;
    let source = temp.path().join("studio.rs");
    fs::write(&source, bindings)?;
    for mode in ["process", "direct"] {
        let target = temp.path().join(mode);
        let mut cmd = cargo(&target, "examples/studio/Cargo.toml", true);
        cmd.env("PREBIND_STUDIO_BINDINGS", &source);
        if composed {
            cmd.args(["--features", "composed"]);
        }
        if mode == "direct" {
            cmd.args(["--features", "direct"]);
        }
        checked(&mut cmd)?;
    }
    let mut expected = None;
    for pair in 0..3 {
        for direct in [pair == 1, pair != 1] {
            let mode = if direct { "direct" } else { "process" };
            let target = temp.path().join(mode);
            let bin = exe(&target.join("release"), "prebind-studio");
            let command = || {
                let mut cmd = Command::new(&bin);
                if composed {
                    cmd.env("PREBIND_STUDIO_PROVIDER", &args[0])
                        .env("PREBIND_STUDIO_PIN", &args[1])
                        .env_remove("PREBIND_CATALOG_PIN")
                        .env_remove("PREBIND_CATALOG_PROVIDER");
                }
                cmd
            };
            let start = Instant::now();
            let report = checked(command().arg("--smoke"))?;
            samples.elapsed(&format!("{mode}.smoke_ns"), start);
            if expected.get_or_insert_with(|| report.clone()) != &report {
                return Err(invalid("Studio smoke mismatch"));
            }
            let rows = checked(command().arg("--timing"))?;
            if rows.lines().count() != 102 {
                return Err(invalid("incomplete preview capture"));
            }
            for line in rows.lines() {
                let fields: Vec<_> = line.split(',').collect();
                let [case, _, ns] = fields.as_slice() else {
                    return Err(invalid("invalid Studio timing"));
                };
                samples.add(
                    &format!("{mode}.{case}_ns"),
                    ns.parse().map_err(|_| invalid("invalid time"))?,
                );
            }
        }
    }
    Ok(())
}

fn image(samples: &mut Samples, args: &[OsString]) -> io::Result<()> {
    let root = build::workspace()?;
    let target = tempfile::tempdir_in(build::ensure_tree(&root, &["target"])?)?;
    let recipe =
        prebind_codegen::recipe(&fs::read_to_string(root.join("recipes/workbench.toml"))?)?;
    let bindings = target.path().join("workbench.rs");
    fs::write(&bindings, recipe.artifact.generate_lite()?)?;
    checked(
        cargo(target.path(), "tooling/bench/client-lite/Cargo.toml", true)
            .args(["--example", "image"])
            .env("PREBIND_WORKBENCH_RS", bindings),
    )?;
    let bin = exe(&target.path().join("release/examples"), "image");
    for run in 0..3 {
        let rows = checked(Command::new(&bin).args(args).arg(run.to_string()))?;
        if rows.lines().count() != 200 {
            return Err(invalid("incomplete image pairs"));
        }
        for row in rows.lines() {
            let (key, ns) = row
                .split_once(',')
                .ok_or_else(|| invalid("bad image row"))?;
            samples.add(key, ns.parse().map_err(|_| invalid("invalid time"))?);
        }
    }
    Ok(())
}

fn reload(samples: &mut Samples, args: &[OsString]) -> io::Result<()> {
    let mut modules = prebind_live::modules::Modules::new(());
    let pin = |i: usize| args[i].to_str().ok_or_else(|| invalid("non-UTF8 pin"));
    modules.start(
        "counter",
        Path::new(&args[0]),
        pin(1)?,
        Duration::from_secs(5),
    )?;
    modules.command("counter", "increment".into())?;
    for i in 0..21 {
        let start = Instant::now();
        modules.reload("counter", Path::new(&args[2]), pin(3)?)?;
        if modules.view("counter")? != "v2 counter: 1" {
            return Err(invalid("snapshot mismatch"));
        }
        samples.elapsed(
            if i == 0 {
                "migration_ns"
            } else {
                "replacement_ns"
            },
            start,
        );
    }
    Ok(())
}

fn bulk(samples: &mut Samples, args: &[OsString]) -> io::Result<()> {
    use prebind_live::bulk::{Policy, Session};
    let pin = args[1].to_str().ok_or_else(|| invalid(HELP))?;
    let shared = match args.get(2) {
        None => false,
        Some(flag) if flag == "--shared" => true,
        _ => return Err(invalid(HELP)),
    };
    for pair in 0..3 {
        for use_shared in [pair == 1, pair != 1] {
            if use_shared && !shared {
                continue;
            }
            let (mode, policy) = if use_shared {
                ("shared", Policy::Shared)
            } else {
                ("portable", Policy::Portable)
            };
            let mut session =
                Session::spawn(Path::new(&args[0]), pin, Duration::from_secs(10), policy)?;
            let mut out = Vec::new();
            for size in [64, 65536, 524288, 524289, 1048576, 8388608] {
                let mut input: Vec<_> = (0..size).map(|i| i as u8).collect();
                let name = format!("{mode}.{size}.ns");
                for iteration in 0..12 {
                    input[0] = iteration;
                    let start = Instant::now();
                    session.transfer(&input, &mut out)?;
                    let elapsed = start.elapsed().as_nanos() as u64;
                    if out != input {
                        return Err(invalid("bulk identity mismatch"));
                    }
                    if iteration >= 2 {
                        samples.add(&name, elapsed);
                    }
                }
            }
        }
    }
    Ok(())
}

fn read_report(path: &OsString) -> io::Result<Value> {
    Ok(serde_json::from_slice(&crate::cache::read_bounded(
        Path::new(path),
        16 * 1024 * 1024,
    )?)?)
}

fn samples(report: &Value, name: &str, count: usize) -> io::Result<Vec<u64>> {
    let metric = &report["metrics"][name];
    let mut values: Vec<u64> = serde_json::from_value(metric["samples"].clone())
        .map_err(|_| invalid(format!("invalid samples for {name}")))?;
    values.sort_unstable();
    if values.len() != count
        || metric["p50"] != values[(count - 1) / 2]
        || metric["p95"] != values[(count * 95).div_ceil(100) - 1]
    {
        return Err(invalid(format!("inconsistent benchmark evidence: {name}")));
    }
    Ok(values)
}

fn gate(build: &Value, runtime: &Value) -> io::Result<()> {
    let micro = build["profile"] == "micro";
    let (build_profile, run_profile, modes) = if micro {
        ("micro", "release-micro", [("micro", 4), ("lite", 18)])
    } else {
        ("default", "release", [("lite", 18), ("standard", 31)])
    };
    for (report, suite, profile) in [
        (build, "compile", build_profile),
        (runtime, "runtime", run_profile),
    ] {
        if report["format"] != 1
            || report["suite"] != suite
            || report["profile"] != profile
            || report["target"] != prebind::distribution::TARGET
        {
            return Err(invalid(format!(
                "expected native {suite} {profile} capture"
            )));
        }
    }
    for (mode, max_crates) in modes {
        if samples(build, &format!("{mode}.compiled"), 3)?
            .iter()
            .any(|&v| v == 0 || v > max_crates)
        {
            return Err(invalid(format!(
                "{mode}: review dependency graph; budget {max_crates}"
            )));
        }
        for key in ["fresh_ns", "warm_ns", "edit_ns", "binary_bytes"] {
            if samples(build, &format!("{mode}.{key}"), 3)?[0] == 0 {
                return Err(invalid(format!("empty build measurement: {mode}.{key}")));
            }
        }
        for (case, budget) in [
            ("noop", 0),
            ("scalar", 0),
            ("into64k", 0),
            ("text64k", 2),
            ("batch16", 2),
            ("batch256", 2),
        ] {
            let name = format!("{mode}.{case}");
            if samples(runtime, &format!("{name}.ns"), 903)?[0] == 0
                || samples(runtime, &format!("{name}.allocs"), 903)?[902] > budget
                || samples(runtime, &format!("{name}.reallocs"), 903)?[902] != 0
            {
                return Err(invalid(format!(
                    "invalid timing or allocator regression: {name}"
                )));
            }
        }
    }
    // Compare within this runner, never against a different machine's clock.
    let [(candidate, _), (control, _)] = modes;
    if samples(build, &format!("{candidate}.fresh_ns"), 3)?[1]
        >= samples(build, &format!("{control}.fresh_ns"), 3)?[1]
    {
        return Err(invalid(format!(
            "{candidate} no longer builds faster than {control} on this runner"
        )));
    }
    Ok(())
}

fn compare(args: &[OsString]) -> io::Result<()> {
    let old = read_report(&args[0])?;
    let new = read_report(&args[1])?;
    let tolerance: u32 = args[2]
        .to_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid(HELP))?;
    if old["format"] != 1
        || new["format"] != 1
        || ["suite", "target", "profile"]
            .iter()
            .any(|k| !old[*k].is_string() || old[*k] != new[*k])
    {
        return Err(invalid("incompatible benchmark reports"));
    }
    let metrics = old["metrics"]
        .as_object()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| invalid("no metrics"))?;
    let mut failed = false;
    for (name, baseline) in metrics {
        for percentile in ["p50", "p95"] {
            let before = baseline[percentile]
                .as_u64()
                .ok_or_else(|| invalid("bad baseline"))?;
            let after = new["metrics"][name][percentile]
                .as_u64()
                .ok_or_else(|| invalid("missing result"))?;
            if u128::from(after) * 100 > u128::from(before) * (100 + u128::from(tolerance)) {
                eprintln!("{name} {percentile}: {before} -> {after}");
                failed = true;
            }
        }
    }
    if failed {
        Err(invalid("regression budget exceeded"))
    } else {
        Ok(())
    }
}

pub fn run(args: &[OsString]) -> io::Result<()> {
    let suite = args[0].to_str().ok_or_else(|| invalid(HELP))?;
    let args = &args[1..];
    let mut samples = Samples::default();
    let mut profile = "release";
    match (suite, args.len()) {
        ("--help", 0) => {
            println!("{HELP}");
            return Ok(());
        }
        ("compile", 0 | 1) => {
            profile = args
                .first()
                .map_or(Some("default"), |s| s.to_str())
                .ok_or_else(|| invalid(HELP))?;
            clients(&mut samples, &[], profile)?;
        }
        ("runtime" | "memory" | "transport", 2 | 3) => {
            let config = match args.get(2) {
                Some(flag) if flag == "--micro" => {
                    profile = "release-micro";
                    "micro"
                }
                None => "default",
                _ => return Err(invalid(HELP)),
            };
            clients(&mut samples, &args[..2], config)?;
            samples.0.retain(|key, _| match suite {
                "memory" => !key.ends_with(".ns"),
                "transport" => {
                    key.ends_with(".ns") && !key.contains(".open.") && !key.contains(".first.")
                }
                _ => true,
            });
        }
        ("startup", 2) => startup(&mut samples, args)?,
        ("studio", 0) | ("pipeline", 2) => studio(&mut samples, args)?,
        ("image", 2) => image(&mut samples, args)?,
        ("bulk", 2 | 3) => {
            profile = if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            };
            bulk(&mut samples, args)?;
        }
        ("reload", 4) => {
            profile = "local";
            reload(&mut samples, args)?;
        }
        ("compare", 3) => return compare(args),
        ("gate", 2) => return gate(&read_report(&args[0])?, &read_report(&args[1])?),
        _ => return Err(invalid(HELP)),
    }
    println!("{}", samples.report(suite, profile));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_and_regression_boundary() -> io::Result<()> {
        let mut values = Samples::default();
        for i in (1..=20).rev() {
            values.add("call", i);
        }
        let mut report = values.report("test", "test");
        assert_eq!(report["metrics"]["call"]["p50"], 10);
        assert_eq!(report["metrics"]["call"]["p95"], 19);
        let temp = tempfile::tempdir()?;
        let old = temp.path().join("old");
        let new = temp.path().join("new");
        let args = [
            old.clone().into_os_string(),
            new.clone().into_os_string(),
            "10".into(),
        ];
        fs::write(&old, report.to_string())?;
        report["metrics"]["call"]["p50"] = json!(11);
        fs::write(&new, report.to_string())?;
        compare(&args)?;
        report["metrics"]["call"]["p50"] = json!(12);
        fs::write(&new, report.to_string())?;
        assert!(compare(&args).is_err());
        report["metrics"] = json!({});
        fs::write(&new, report.to_string())?;
        assert!(compare(&args).is_err());
        Ok(())
    }
}
