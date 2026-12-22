use prebind_codegen::{compatibility::check, diff, export, Artifact};

const SOURCE: &str = r#"
    #[prebind::library(name = "ticker", version = 1)]
    pub trait Ticker {
        fn read(&mut self, key: String) -> prebind::Result<u64>;
    }
"#;

fn contract(source: &str, version: &str) -> Artifact {
    export(source, "Ticker", version).unwrap()
}

#[test]
fn release_policy_checks_identity_precedence_and_both_version_layers() {
    let old = contract(SOURCE, "1.2.3");
    let addition = SOURCE.replace(
        "    }",
        "        fn reset(&mut self) -> prebind::Result<()>;\n    }",
    );
    for (source, version, expected) in [
        (SOURCE.to_owned(), "1.2.3+other", true),
        (
            SOURCE.replace("fn read", "/// updated\n fn read"),
            "1.2.4",
            true,
        ),
        (addition.clone(), "1.2.3+other", false),
        (addition.clone(), "1.2.4-rc.1", false),
        (addition.clone(), "1.3.0-rc.1", true),
        (addition.clone(), "2.0.0", true),
        (SOURCE.replace("u64", "u32"), "2.0.0", false),
        (
            SOURCE
                .replace("version = 1", "version = 2")
                .replace("u64", "u32"),
            "1.3.0",
            false,
        ),
        (
            SOURCE
                .replace("version = 1", "version = 2")
                .replace("u64", "u32"),
            "2.0.0",
            true,
        ),
        (
            SOURCE
                .replace("\"ticker\"", "\"renamed\"")
                .replace("version = 1", "version = 2"),
            "2.0.0",
            false,
        ),
        (SOURCE.to_owned(), "1.2.3-rc.9", false),
    ] {
        assert_eq!(
            check(&old, &contract(&source, version)).is_ok(),
            expected,
            "{version}: {source}"
        );
    }
    let stable = contract(&addition, "1.3.0");
    let rc = contract(&addition, "1.3.0-rc.9");
    assert!(check(&rc, &stable).is_ok());
    assert!(check(&rc, &contract(&addition, "1.3.0-rc.10")).is_ok());
    assert!(check(&rc, &contract(&addition, "1.3.0-rc.2")).is_err());
    let mut renamed_api = old.clone();
    renamed_api.api = "NewTicker".into();
    renamed_api.version = 2;
    renamed_api.package_version = "2.0.0".into();
    assert!(check(&old, &renamed_api).is_err());
}

#[test]
fn deprecation_preserves_wire_and_old_artifact_bytes_with_explicit_replacement() {
    let old = contract(SOURCE, "1.0.0");
    assert!(!prebind::serde_json::to_string(&old)
        .unwrap()
        .contains("deprecated"));
    let deprecated = SOURCE.replace(
        "fn read",
        "#[deprecated(note = \"Use read_v2 instead\")] fn read",
    );
    let patch = contract(&deprecated, "1.0.1");
    assert_eq!(old.contract().unwrap(), patch.contract().unwrap());
    assert!(check(&old, &patch).is_err());
    let replacement = deprecated.replace(
        "    }",
        "        fn read_v2(&mut self, key: String) -> prebind::Result<u64>;\n    }",
    );
    let release = contract(&replacement, "1.1.0");
    assert!(check(&old, &release).is_ok());
    assert!(diff(&old, &release).unwrap().iter().any(|change| change
        .description
        .contains("method deprecated: read: Use read_v2")));
    for generated in [
        release.generate().unwrap(),
        release.generate_lite().unwrap(),
    ] {
        assert!(generated.contains("#[deprecated(note = \"Use read_v2 instead\")]"));
        assert!(generated.contains("fn read_v2"));
    }
    let retitled = contract(&replacement.replace("instead", "for new callers"), "1.1.1");
    assert!(check(&release, &retitled).is_ok());
    for note in ["", "line\\nbreak", "  ", &"x".repeat(513)] {
        let source = deprecated.replace("Use read_v2 instead", note);
        assert!(export(&source, "Ticker", "1.0.0").is_err());
    }
    let mut malformed = old;
    malformed.methods[0].deprecated = Some("".into());
    assert!(malformed.contract().is_err());
}
