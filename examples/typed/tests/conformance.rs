#![forbid(unsafe_code)]

use std::cell::Cell;
use std::io::ErrorKind;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use link::{digest, json, BinaryDispatcher, BinaryTransport, Bytes, Registry, Runtime, Service};
use link_typed_example::{
    check_probe, Example, Identity, Info, Nested, Probe, ProbeClient, ProbeService, Sample,
    SampleClient, SampleDirect, SampleService, State,
};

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
        let records = api
            .mixed_many(vec![
                (
                    Nested {
                        records: vec![Info {
                            name: "first".into(),
                            active: true,
                        }],
                        a_state: Some(State::Online),
                    },
                    51,
                ),
                (
                    Nested {
                        records: vec![],
                        a_state: None,
                    },
                    52,
                ),
            ])
            .unwrap();
        assert_eq!(records[0].a_state, Some(State::Online));
        assert_eq!(records[0].records[0].name, "first");
        assert_eq!(records[0].records[1].name, "51");
        assert_eq!(records[1].a_state, None);
        assert_eq!(records[1].records[0].name, "52");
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
        let mut api = SampleClient::resolve(rt).unwrap();
        assert_eq!(api.title("ordered ID".into()).unwrap(), "ORDERED ID");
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
fn dynamic_bytes_reject_noncanonical_args_and_close_on_malformed_reply() {
    fixture("bad-bytes", |path, pin| {
        let mut runtime = Runtime::spawn(path, pin, TIMEOUT).unwrap();
        for value in [
            json!([0, 255]),
            json!("AP8"),
            json!("AP9="),
            json!("AP8=\n"),
        ] {
            let error = runtime.call("echo", json!({"value":value})).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
        let valid = json!({"value":"AP8="});
        assert_eq!(
            runtime.call("echo", valid.clone()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            runtime.call("echo", valid).unwrap_err().kind(),
            ErrorKind::BrokenPipe
        );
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
fn real_probe_round_trips_raw_bytes_and_batches_then_recovers_from_call_errors() {
    let provider = Path::new(env!("CARGO_BIN_EXE_link-probe"));
    let mut api = ProbeClient::resolve(
        Runtime::spawn(provider, &digest(provider).unwrap(), TIMEOUT).unwrap(),
    )
    .unwrap();
    check_probe(&mut api).unwrap();
    assert_eq!(
        api.runtime_mut()
            .call("echo", json!({"bytes":"AP8="}))
            .unwrap(),
        json!("AP8=")
    );
    assert_eq!(api.increment(1).unwrap(), 2);
}

#[test]
fn local_probe_uses_the_same_generated_client_contract() {
    check_probe(&mut ProbeClient::resolve(Runtime::local(ProbeService(Identity))).unwrap())
        .unwrap();
}

struct Counter(Rc<Cell<usize>>);

impl Probe for Counter {
    fn noop(&mut self) -> link::Result<()> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }

    fn increment(&mut self, n: u64) -> link::Result<u64> {
        let value = Identity.increment(n)?;
        self.noop()?;
        Ok(value)
    }

    fn echo(&mut self, bytes: Bytes) -> link::Result<Bytes> {
        self.noop()?;
        Ok(bytes)
    }
}

#[test]
fn rejects_malformed_binary_requests_before_any_side_effects() {
    let calls = Rc::new(Cell::new(0));
    let mut dispatcher = BinaryDispatcher::new(ProbeService(Counter(calls.clone()))).unwrap();
    let invalid = [
        vec![0, 99, 0, 0, 0, 0xc0],                          // nonexistent method
        vec![0, 2, 0, 0, 0, 0xc0, 0xc0],                     // trailing bytes
        vec![0, 0, 0, 0, 0, 0x91, 0x91, 0],                  // integer array is not Bytes
        vec![0, 0, 0, 0, 0, 0x91, 0xc6, 255, 255, 255, 255], // fake bin32 length
        vec![1, 2, 0, 0, 0, 0xdd, 255, 255, 255, 255],       // fake array32 length
        vec![1, 1, 0, 0, 0, 0x92, 0x91, 7, 0x91, 0xff],      // malformed second item
        vec![2, 2, 0, 0, 0, 0xc0],                           // unsupported request mode
        vec![0; link::MAX_FRAME],
    ];
    for packet in invalid {
        assert!(
            dispatcher.dispatch(&packet).is_err(),
            "{:?}",
            &packet[..packet.len().min(16)]
        );
        assert_eq!(calls.get(), 0);
    }
    assert_eq!(
        dispatcher.dispatch(&[0, 2, 0, 0, 0, 0xc0]).unwrap(),
        [0, 0xc0]
    );
    assert_eq!(calls.get(), 1);
}

struct Loopback {
    dispatcher: BinaryDispatcher<ProbeService<Counter>>,
    exchanges: Rc<Cell<usize>>,
}

impl BinaryTransport for Loopback {
    fn exchange(&mut self, request: &[u8]) -> link::Result<Vec<u8>> {
        self.exchanges.set(self.exchanges.get() + 1);
        self.dispatcher.dispatch(request)
    }
}

#[test]
fn custom_transport_uses_one_exchange_and_batch_errors_do_not_roll_back_or_poison() {
    let calls = Rc::new(Cell::new(0));
    let exchanges = Rc::new(Cell::new(0));
    let dispatcher = BinaryDispatcher::new(ProbeService(Counter(calls.clone()))).unwrap();
    let runtime = Runtime::from_transport(
        dispatcher.contract().clone(),
        Loopback {
            dispatcher,
            exchanges: exchanges.clone(),
        },
    )
    .unwrap();
    let mut api = ProbeClient::resolve(runtime).unwrap();
    assert!(api.increment_many(vec![(1,), (u64::MAX,), (2,)]).is_err());
    assert_eq!(calls.get(), 1);
    assert_eq!(exchanges.get(), 1);
    assert!(api.noop_many(vec![(); link::MAX_BATCH + 1]).is_err());
    assert_eq!(
        api.runtime_mut()
            .call("noop", json!({}))
            .unwrap_err()
            .kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(exchanges.get(), 1);
    assert_eq!(api.increment(2).unwrap(), 3);
    assert_eq!(calls.get(), 2);
    assert_eq!(exchanges.get(), 2);
}

struct FakeReply(Vec<u8>);

impl BinaryTransport for FakeReply {
    fn exchange(&mut self, _: &[u8]) -> link::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
}

#[test]
fn malformed_binary_replies_poison_custom_transports() {
    for reply in [
        vec![0, 0, 0], // valid result plus trailing data
        vec![0, 0xa0], // wrong type, empty string
        vec![0, 0x90], // wrong batch count
        vec![1, 0xff], // invalid UTF-8 error
        vec![0, 0xdd, 255, 255, 255, 255],
        vec![2, 0],
    ] {
        let runtime = Runtime::from_transport(ProbeClient::contract(), FakeReply(reply)).unwrap();
        let mut api = ProbeClient::resolve(runtime).unwrap();
        assert_eq!(
            api.increment_many(vec![(1,)]).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(api.increment(1).unwrap_err().kind(), ErrorKind::BrokenPipe);
    }
}

#[test]
fn generated_bindings_fall_back_to_json_for_custom_local_services() {
    struct OlderService;
    impl Service for OlderService {
        fn contract(&self) -> link::Contract {
            ProbeClient::contract()
        }
        fn dispatch(&mut self, name: &str, args: link::Value) -> link::Result<link::Value> {
            ProbeService(Identity).dispatch(name, args)
        }
    }
    let mut api = ProbeClient::resolve(Runtime::local(OlderService)).unwrap();
    assert_eq!(api.increment_many(vec![(2,), (5,)]).unwrap(), [3, 6]);
    assert_eq!(api.echo(Bytes(vec![0, 255])).unwrap(), Bytes(vec![0, 255]));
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
    fn float(&mut self, n: f64) -> link::Result<f64> {
        Ok(n)
    }
    fn float_many(&mut self) -> link::Result<u64> {
        Ok(12)
    }
}

struct Echo;

impl Shadow for Echo {
    fn dto(&mut self, value: T) -> link::Result<T> {
        Ok(value)
    }
}

#[test]
fn generated_direct_calls_move_owned_values_and_return_native_results() {
    let mut direct = ShadowDirect(Echo);
    assert_eq!(direct.dto(T { n: 7 }).unwrap().n, 7);
    assert!(direct.float(f64::NAN).unwrap().is_nan());
    assert_eq!(direct.float_many().unwrap(), 12);
    assert_eq!(direct.dto_many(vec![(T { n: 8 },)]).unwrap()[0].n, 8);
    let error = SampleDirect(Example).double(u64::MAX).unwrap_err();
    assert_eq!(error.to_string(), "overflow");
}

#[test]
fn nonfinite_binary_args_are_rejected_before_transport() {
    let mut api = ShadowClient::resolve(
        Runtime::from_transport(ShadowClient::contract(), FakeReply(vec![0, 12])).unwrap(),
    )
    .unwrap();
    assert_eq!(
        api.float(f64::NAN).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(api.float_many().unwrap(), 12);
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
