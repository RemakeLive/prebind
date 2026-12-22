//! Run from the checkout root after preparing the bindings and two pinned providers.
#![forbid(unsafe_code)]
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

fn timed(cmd: &mut Command) -> (u128, String, String) {
    let start = Instant::now();
    let out = cmd.output().expect("start command");
    let ns = start.elapsed().as_nanos();
    let log = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{cmd:?}: {log}");
    (ns, String::from_utf8(out.stdout).unwrap(), log)
}

fn main() {
    let root = std::env::current_dir().unwrap();
    let out = root.join(std::env::args().nth(1).expect("new results directory"));
    fs::create_dir(&out).unwrap();
    let scratch = root.join(format!("target/studio-capture-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let source = Path::new("examples/studio");
    fs::create_dir(scratch.join("src")).unwrap();
    fs::copy(source.join("Cargo.lock"), scratch.join("Cargo.lock")).unwrap();
    let manifest = fs::read_to_string(source.join("Cargo.toml")).unwrap();
    fs::write(
        scratch.join("Cargo.toml"),
        manifest.replace("../recipes/", "../../examples/recipes/"),
    )
    .unwrap();
    for file in ["backend", "fixture", "pipeline", "view"] {
        let name = format!("src/{file}.rs");
        let text = fs::read_to_string(source.join(&name)).unwrap();
        fs::write(
            scratch.join(name),
            text.replace(
                "include_bytes!(\"../../",
                "include_bytes!(\"../../../examples/",
            )
            .replace("include_str!(\"../../", "include_str!(\"../../../examples/"),
        )
        .unwrap();
    }
    let original = fs::read_to_string(source.join("src/main.rs")).unwrap();
    let edited = original.replace("println!(\"{USAGE}\")", "println!(\"Studio: {USAGE}\")");
    assert_ne!(edited, original);
    let mut csv = String::from("pair,mode,metric,index,ns\n");
    let mut report = None;
    for pair in 1..=3 {
        let mut modes = ["process", "direct"];
        if pair == 2 {
            modes.reverse();
        }
        for mode in modes {
            let dir = scratch.join(format!("{mode}-{pair}"));
            let mut build = Command::new("cargo");
            build
                .current_dir(&scratch)
                .env("CARGO_TARGET_DIR", &dir)
                .env("RUSTC_WRAPPER", "")
                .env("RUSTC_WORKSPACE_WRAPPER", "")
                .args(["build", "--locked", "--offline", "-j2"]);
            if mode == "direct" {
                build.args(["--features", "direct"]);
            }
            let exe = dir
                .join("debug")
                .join(format!("prebind-studio{}", std::env::consts::EXE_SUFFIX));
            fs::write(scratch.join("src/main.rs"), &original).unwrap();
            for condition in ["cold", "warm", "edit"] {
                if condition == "edit" {
                    fs::write(scratch.join("src/main.rs"), &edited).unwrap();
                }
                let (ns, _, log) = timed(&mut build);
                let crates: Vec<_> = log
                    .lines()
                    .filter_map(|line| line.trim().strip_prefix("Compiling "))
                    .map(|line| line.split_whitespace().next().unwrap())
                    .collect();
                if condition == "cold" {
                    for engine in [
                        "prebind-resources-provider",
                        "prebind-codegen",
                        "rusqlite",
                        "image",
                        "ureq",
                        "zlib-rs",
                    ] {
                        assert_eq!(crates.contains(&engine), mode == "direct", "{engine}");
                    }
                } else if condition == "warm" {
                    assert!(crates.is_empty());
                } else {
                    assert_eq!(crates, ["prebind-studio"]);
                }
                fs::write(
                    out.join(format!("{pair}-{mode}-{condition}.txt")),
                    crates.join("\n") + "\n",
                )
                .unwrap();
                csv.push_str(&format!("{pair},{mode},{condition},0,{ns}\n"));
                let (elapsed, text, _) = timed(Command::new(&exe).arg("--smoke"));
                assert_eq!(report.get_or_insert_with(|| text.clone()), &text);
                csv.push_str(&format!("{pair},{mode},{condition}_smoke,0,{elapsed}\n"));
                if condition == "edit" {
                    let (elapsed, text, _) = timed(Command::new(&exe).arg("--help"));
                    assert!(text.starts_with("Studio: usage:"));
                    csv.push_str(&format!("{pair},{mode},edit_help,0,{elapsed}\n"));
                }
            }
            let (_, rows, _) = timed(Command::new(&exe).arg("--timing"));
            assert_eq!(rows.lines().count(), 102);
            for row in rows.lines() {
                csv.push_str(&format!("{pair},{mode},{row}\n"));
            }
            fs::write(out.join("samples.csv"), &csv).unwrap();
            eprintln!(
                "pair={pair} mode={mode} bytes={}",
                fs::metadata(&exe).unwrap().len()
            );
        }
    }
    fs::write(out.join("smoke.json"), report.unwrap()).unwrap();
}
