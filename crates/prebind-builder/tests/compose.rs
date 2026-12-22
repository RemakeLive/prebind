#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::process::Command;

#[test]
fn compose_groups_publish_valid_named_bindings_or_nothing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let spec = root.join("groups.toml");
    let out = root.join("composed");
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_prebind-builder"))
            .args(["compose", "groups.toml", "--out", "composed"])
            .current_dir(&root)
            .output()
    };
    for invalid in [
        "format=1\n[groups.\"../escape\"]\nadapters=[\"json@1\"]",
        "format=1\n[groups.media]\nadapters=[\"png@1\",\"png@1\"]",
        "format=1\n[groups.ok]\nadapters=[\"json@1\"]\n[groups.invalid]\nadapters=[\"image-pipeline@1\"]",
        "format=1\n[groups.x]\nadapters=[\"json@1\"]\n[groups.x]\nadapters=[\"sqlite@1\"]",
    ] {
        fs::write(&spec, invalid)?;
        assert!(!run()?.status.success(), "{invalid}");
        assert!(!out.exists());
    }
    fs::write(&spec, "format=1\n[groups.media]\nadapters=[\"png@1\",\"compression@1\",\"image-pipeline@1\"]\n[groups.storage]\nadapters=[\"sqlite@1\",\"json@1\"]\n[groups.codec]\nadapters=[\"compression@1\"]\n[groups.pixels]\nadapters=[\"png@1\"]")?;
    let output = run()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for group in ["media", "storage"] {
        let dir = out.join(group);
        let artifact = prebind_codegen::Artifact::parse(&fs::read(dir.join("contract.json"))?)?;
        assert_eq!(artifact.name, group);
        assert_eq!(artifact.api, "Studio");
        assert!(artifact
            .resources
            .iter()
            .all(|res| res.id.starts_with(&format!("{group}::"))));
        assert_eq!(
            artifact.generate()?,
            fs::read_to_string(dir.join("client.rs"))?
        );
        assert_eq!(
            artifact.generate_lite()?,
            fs::read_to_string(dir.join("client-lite.rs"))?
        );
        assert!(dir.join("src/main.rs").is_file());
        assert!(!dir.join("Cargo.lock").exists());
    }
    let codec = fs::read_to_string(out.join("codec/Cargo.toml"))?;
    assert!(codec.contains("prebind-common"));
    assert!(!codec.contains("prebind-resources"));
    let pixels = fs::read_to_string(out.join("pixels/Cargo.toml"))?;
    assert!(!pixels.contains("prebind-common"));
    assert!(pixels.contains("prebind-resources-provider"));
    assert!(!run()?.status.success());
    Ok(())
}
