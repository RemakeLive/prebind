#![forbid(unsafe_code)]

use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use link::{digest, json, Registry, Runtime};
use link_typed_example::{Example, Sample, SampleClient, SampleService};

fn fixture(mode: &str, run: impl FnOnce(&Path, &str)) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join(format!("{mode}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_typed-fixture"), &path).unwrap();
    run(&path, &digest(&path).unwrap());
}

const TIMEOUT: Duration = Duration::from_secs(3);

#[test]
fn registry_resolves_exact_typed_and_dynamic_entries_without_replacement() {
    let path = Path::new(env!("CARGO_BIN_EXE_typed-provider"));
    let pin = digest(path).unwrap();
    let mut registry = Registry::default();
    registry.register("sample", 1, path, &pin).unwrap();
    fixture("wrong-name", |other, other_pin| {
        assert_eq!(
            registry
                .register("sample", 1, other, other_pin)
                .unwrap_err()
                .kind(),
            ErrorKind::AlreadyExists
        );
    });
    for (name, version) in [("other", 1), ("sample", 2)] {
        assert!(
            matches!(registry.dynamic(name, version, TIMEOUT), Err(e) if e.kind() == ErrorKind::NotFound)
        );
    }
    let mut typed = registry.resolve::<SampleClient>(TIMEOUT).unwrap();
    assert_eq!(typed.double(21).unwrap(), 42);
    let mut runtime = registry.dynamic("sample", 1, TIMEOUT).unwrap();
    assert_eq!(
        runtime.call("title", json!({"text":"rust"})).unwrap(),
        json!("RUST")
    );
}

#[test]
fn registry_checks_the_launched_identity_and_required_signatures() {
    for mode in ["wrong-name", "wrong-major", "signature"] {
        fixture(mode, |path, pin| {
            let mut registry = Registry::default();
            registry.register("sample", 1, path, pin).unwrap();
            if mode == "signature" {
                assert!(registry.dynamic("sample", 1, TIMEOUT).is_ok());
            } else {
                assert!(
                    matches!(registry.dynamic("sample", 1, TIMEOUT), Err(e) if e.kind() == ErrorKind::InvalidData)
                );
            }
            assert!(
                matches!(registry.resolve::<SampleClient>(TIMEOUT), Err(e) if e.kind() == ErrorKind::InvalidData)
            );
        });
    }
}

#[test]
fn registry_registration_does_not_launch_and_pin_is_verified_at_use() {
    fixture("pin", |path, pin| {
        let mut registry = Registry::default();
        let marker = path.with_extension("launched");
        let replacement = if pin.starts_with('0') { "1" } else { "0" };
        let wrong_pin = format!("{replacement}{}", &pin[1..]);
        for (name, version, pin) in [("", 1, pin), ("sample", 0, pin), ("sample", 1, "bad")] {
            assert_eq!(
                registry
                    .register(name, version, path, pin)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );
        }
        registry.register("sample", 1, path, &wrong_pin).unwrap();
        assert!(!marker.exists());
        assert!(
            matches!(registry.dynamic("sample", 1, TIMEOUT), Err(e) if e.kind() == ErrorKind::PermissionDenied)
        );
        assert!(!marker.exists());
        registry.register("sample", 2, path, pin).unwrap();
        assert!(!marker.exists());
    });
}

#[test]
fn typed_and_structural_dynamic_calls_work_directly_and_over_stdio() {
    assert_eq!(Example.double(21).unwrap(), 42);
    let provider = Path::new(env!("CARGO_BIN_EXE_typed-provider"));
    let remote = Runtime::spawn(provider, &digest(provider).unwrap(), TIMEOUT).unwrap();
    for runtime in [Runtime::local(SampleService(Example)), remote] {
        let mut api = SampleClient::resolve(runtime).unwrap();
        assert_eq!(api.info().unwrap().name, "example");
        assert_eq!(api.title("Straße".into()).unwrap(), "STRASSE");
        assert!(api.double(u64::MAX).is_err());
        for invalid in [
            json!({}),
            json!({"n":2,"extra":0}),
            json!({"n":-1}),
            json!({"n": "2"}),
        ] {
            assert_eq!(
                api.runtime_mut()
                    .call("double", invalid)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );
        }
        assert_eq!(
            api.runtime_mut()
                .call("statuses", json!({"groups":{"region":["Online",null]}}))
                .unwrap(),
            json!(null)
        );
        assert!(api
            .runtime_mut()
            .call("statuses", json!({"groups":{"region":["other"]}}))
            .is_err());
        assert_eq!(api.double(21).unwrap(), 42);
    }
}

#[test]
fn wrong_pin_prevents_launch() {
    fixture("pin", |path, pin| {
        let replacement = if pin.starts_with('0') { "1" } else { "0" };
        let pin = format!("{replacement}{}", &pin[1..]);
        assert!(
            matches!(Runtime::spawn(path, &pin, TIMEOUT), Err(e) if e.kind() == ErrorKind::PermissionDenied)
        );
        assert!(!path.with_extension("launched").exists());
    });
}

#[test]
fn negotiation_requires_identity_and_signatures_but_accepts_extra_methods() {
    for mode in ["wrong-name", "wrong-major", "missing", "signature"] {
        fixture(mode, |path, pin| {
            let rt = Runtime::spawn(path, pin, TIMEOUT).unwrap();
            assert!(
                matches!(SampleClient::resolve(rt), Err(e) if e.kind() == ErrorKind::InvalidData),
                "{mode}"
            );
        });
    }
    fixture("extra", |path, pin| {
        let rt = Runtime::spawn(path, pin, TIMEOUT).unwrap();
        assert!(rt
            .contract()
            .methods
            .iter()
            .any(|method| method.name == "extra"));
        assert!(SampleClient::resolve(rt).is_ok());
    });
}

#[test]
fn rejects_bad_hello_frames_and_wrong_version() {
    for mode in [
        "oversize",
        "truncated",
        "duplicate",
        "wire-version",
        "envelope-extra",
    ] {
        fixture(mode, |path, pin| {
            assert!(
                matches!(
                    Runtime::spawn(path, pin, TIMEOUT),
                    Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof)
                ),
                "{mode}"
            );
        });
    }
}

#[test]
fn wrong_remote_return_type_closes_the_transport() {
    fixture("bad-result", |path, pin| {
        let rt = Runtime::spawn(path, pin, TIMEOUT).unwrap();
        let mut api = SampleClient::resolve(rt).unwrap();
        assert_eq!(api.double(2).unwrap_err().kind(), ErrorKind::InvalidData);
        assert_eq!(api.double(2).unwrap_err().kind(), ErrorKind::BrokenPipe);
    });
}

#[test]
fn deadlines_cover_handshake_reply_and_blocked_pipe_write() {
    let timeout = Duration::from_millis(700);
    fixture("slow-hello", |path, pin| {
        assert!(
            matches!(Runtime::spawn(path, pin, timeout), Err(e) if e.kind() == ErrorKind::TimedOut)
        );
    });
    for mode in ["slow-call", "blocked-write"] {
        fixture(mode, |path, pin| {
            let rt = Runtime::spawn(path, pin, timeout).unwrap();
            let mut api = SampleClient::resolve(rt).unwrap();
            assert_eq!(
                api.title("x".repeat(256 * 1024)).unwrap_err().kind(),
                ErrorKind::TimedOut,
                "{mode}"
            );
            assert_eq!(
                api.title("further call".into()).unwrap_err().kind(),
                ErrorKind::BrokenPipe
            );
        });
    }
}

#[test]
fn oversized_request_does_not_poison_transport() {
    let provider = Path::new(env!("CARGO_BIN_EXE_typed-provider"));
    let rt = Runtime::spawn(provider, &digest(provider).unwrap(), TIMEOUT).unwrap();
    let mut api = SampleClient::resolve(rt).unwrap();
    assert_eq!(
        api.title("x".repeat(link::MAX_FRAME)).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(api.double(1).unwrap(), 2);
}

#[test]
fn invalid_numbers_cannot_silently_turn_into_null() {
    assert!(link::to_wire(vec![Some(f64::NAN)]).is_err());
    assert!(link::to_wire(Some(None::<u32>)).is_err());
    assert_eq!(link::to_wire(vec![Some(1.25f32)]).unwrap(), json!([1.25]));
}

#[link::data]
struct Node {
    children: Vec<Node>,
}

#[link::data]
struct SelfNode {
    children: Vec<Self>,
}

#[link::data]
pub struct T {
    n: u64,
}

#[link::library(name = "schema-test", version = 1)]
pub trait Shadow {
    fn dto(&mut self, value: T) -> link::Result<T>;
}

struct Echo;

impl Shadow for Echo {
    fn dto(&mut self, value: T) -> link::Result<T> {
        Ok(value)
    }
}

#[test]
fn recursive_and_ambiguous_schemas_are_rejected_and_do_not_poison_the_thread() {
    use link::{LinkType, Type};

    for schema in [
        Node::schema(),
        SelfNode::schema(),
        <Option<()>>::schema(),
        <Option<Option<u32>>>::schema(),
        Type::Invalid,
    ] {
        let mut contract = SampleClient::contract();
        contract.methods[0].output = schema;
        assert_eq!(
            contract.normalize().unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
    SampleClient::contract().normalize().unwrap();
    let mut api = ShadowClient::resolve(Runtime::local(ShadowService(Echo))).unwrap();
    assert_eq!(api.dto(T { n: 4 }).unwrap().n, 4);
}
