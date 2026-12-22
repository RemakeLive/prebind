#![forbid(unsafe_code)]

use std::cell::Cell;
use std::io::ErrorKind;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use prebind::{digest, json, BinaryDispatcher, BinaryTransport, Bytes, Registry, Runtime, Service};
use prebind_typed_example::{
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
        api.title("x".repeat(prebind::MAX_FRAME))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(api.double(1).unwrap(), 2);
}

#[test]
fn real_probe_round_trips_raw_bytes_and_batches_then_recovers_from_call_errors() {
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-probe"));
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
fn borrowed_ipc_calls_reuse_output_across_typed_batches_and_json() -> prebind::Result<()> {
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-probe"));
    let mut api = ProbeClient::resolve(Runtime::spawn(provider, &digest(provider)?, TIMEOUT)?)?;
    let bytes = (0..(512 * 1024)).map(|n| n as u8).collect::<Vec<_>>();
    let mut output = Bytes::default();
    api.echo_into(&bytes, &mut output)?;
    let ptr = output.as_ptr();
    assert_eq!(output.as_ref(), bytes);
    assert_eq!(api.echo_ref(&[255, 0])?.as_ref(), &[255, 0]);
    assert_eq!(
        api.echo_many(vec![(Bytes::default(),), (vec![0, 255].into(),)])?[1].as_ref(),
        &[0, 255]
    );
    assert_eq!(
        api.runtime_mut().call("echo", json!({"bytes":"AP8="}))?,
        json!("AP8=")
    );
    assert!(api.increment_many(vec![(1,), (u64::MAX,), (2,)]).is_err());
    assert!(api
        .echo_into(&vec![0; prebind::MAX_FRAME], &mut output)
        .is_err());
    assert_eq!(output.as_ref(), bytes);
    for bytes in [&b""[..], &[0, 255][..], &bytes[..]] {
        api.echo_into(bytes, &mut output)?;
        assert_eq!(output.as_ref(), bytes);
        assert_eq!(output.as_ptr(), ptr);
    }
    let provider = Path::new(env!("CARGO_BIN_EXE_typed-provider"));
    let mut sample = SampleClient::resolve(Runtime::spawn(provider, &digest(provider)?, TIMEOUT)?)?;
    assert_eq!(sample.title_ref("Straße")?, "STRASSE");
    let mut title = String::with_capacity(32);
    let ptr = title.as_ptr();
    sample.title_into("Zoë", &mut title)?;
    assert_eq!(title, "ZOË");
    assert_eq!(title.as_ptr(), ptr);
    Ok(())
}

#[test]
fn invalid_into_replies_leave_the_destination_unchanged_and_poison_the_transport() {
    fixture("trailing-title", |path, pin| {
        let mut api = SampleClient::resolve(Runtime::spawn(path, pin, TIMEOUT).unwrap()).unwrap();
        let mut title = String::from("preserve");
        assert_eq!(
            api.title_into("test", &mut title).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(title, "preserve");
        assert_eq!(
            api.title_ref("after").unwrap_err().kind(),
            ErrorKind::BrokenPipe
        );
    });
    for (reply, error) in [
        (vec![0, 0xc4, 1, 23, 0], ErrorKind::InvalidData),
        (vec![0, 0xa0], ErrorKind::InvalidData),
        (b"\x01call error".to_vec(), ErrorKind::Other),
    ] {
        let mut api = ProbeClient::resolve(
            Runtime::from_transport(ProbeClient::contract(), FakeReply(reply)).unwrap(),
        )
        .unwrap();
        let mut bytes = Bytes(vec![1, 255]);
        assert_eq!(
            api.echo_into(&[1, 2], &mut bytes).unwrap_err().kind(),
            error
        );
        assert_eq!(bytes.as_ref(), &[1, 255]);
        let after = if error == ErrorKind::Other {
            ErrorKind::Other
        } else {
            ErrorKind::BrokenPipe
        };
        assert_eq!(api.echo_ref(&[]).unwrap_err().kind(), after);
    }
}

#[test]
fn local_probe_uses_the_same_generated_client_contract() {
    check_probe(&mut ProbeClient::resolve(Runtime::local(ProbeService(Identity))).unwrap())
        .unwrap();
}

struct Counter(Rc<Cell<usize>>);

impl Probe for Counter {
    fn noop(&mut self) -> prebind::Result<()> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }

    fn increment(&mut self, n: u64) -> prebind::Result<u64> {
        let value = Identity.increment(n)?;
        self.noop()?;
        Ok(value)
    }

    fn echo(&mut self, bytes: Bytes) -> prebind::Result<Bytes> {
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
        vec![0; prebind::MAX_FRAME],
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
    fn exchange(&mut self, request: &[u8]) -> prebind::Result<Vec<u8>> {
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
    assert!(api.noop_many(vec![(); prebind::MAX_BATCH + 1]).is_err());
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
    fn exchange(&mut self, _: &[u8]) -> prebind::Result<Vec<u8>> {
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
        fn contract(&self) -> prebind::Contract {
            ProbeClient::contract()
        }
        fn dispatch(
            &mut self,
            name: &str,
            args: prebind::Value,
        ) -> prebind::Result<prebind::Value> {
            ProbeService(Identity).dispatch(name, args)
        }
    }
    let mut api = ProbeClient::resolve(Runtime::local(OlderService)).unwrap();
    assert_eq!(api.increment_many(vec![(2,), (5,)]).unwrap(), [3, 6]);
    assert_eq!(api.echo(Bytes(vec![0, 255])).unwrap(), Bytes(vec![0, 255]));
    assert_eq!(api.echo_ref(&[0, 255]).unwrap(), Bytes(vec![0, 255]));
    let mut output = Bytes(vec![9; 32]);
    let ptr = output.as_ptr();
    api.echo_into(&[0, 255], &mut output).unwrap();
    assert_eq!(output, Bytes(vec![0, 255]));
    assert_eq!(output.as_ptr(), ptr);
}

#[allow(clippy::too_many_arguments)]
mod borrowed_signatures {
    #[prebind::library(name = "wide", version = 1)]
    pub trait Wide {
        fn combine(
            &mut self,
            z: String,
            blob: prebind::Bytes,
            a: u8,
            b: u8,
            c: u8,
            d: u8,
            e: u8,
            f: u8,
            g: u8,
            h: u8,
            i: u8,
            j: u8,
            k: u8,
            l: u8,
            m: u8,
            n: u8,
            o: u8,
        ) -> prebind::Result<String> {
            let sum = a + b + c + d + e + f + g + h + i + j + k + l + m + n + o;
            Ok(format!("{z}:{sum}:{:02x}", blob[0]))
        }

        fn title(&mut self, text: String) -> prebind::Result<String> {
            Ok(text)
        }

        fn title_ref(&mut self) -> prebind::Result<u32> {
            Ok(34)
        }

        fn title_into(&mut self) -> prebind::Result<u32> {
            Ok(51)
        }
    }

    struct Example;

    impl Wide for Example {}

    #[test]
    fn wide_borrowed_signatures_follow_wire_order_and_preserve_user_names() -> prebind::Result<()> {
        let mut api = WideClient::resolve(prebind::Runtime::local(WideService(Example)))?;
        let result = api.combine_ref("Zoë", &[255], 1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 1, 2, 3, 4, 5)?;
        assert_eq!(result, "Zoë:60:ff");
        let mut out = String::new();
        api.combine_into(
            "Ana",
            &[5],
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            &mut out,
        )?;
        assert_eq!(out, "Ana:0:05");
        assert_eq!(api.title_ref()?, 34);
        assert_eq!(api.title_into()?, 51);
        Ok(())
    }
}

#[test]
fn invalid_numbers_cannot_silently_turn_into_null() {
    assert!(prebind::to_wire(vec![Some(f64::NAN)]).is_err());
    assert!(prebind::to_wire(Some(None::<u32>)).is_err());
    assert_eq!(
        prebind::to_wire(vec![Some(1.25f32)]).unwrap(),
        json!([1.25])
    );
}

#[prebind::data]
struct Node {
    children: Vec<Node>,
}

#[prebind::data]
struct SelfNode {
    children: Vec<Self>,
}

#[prebind::data]
pub struct T {
    n: u64,
}

#[prebind::library(name = "schema-test", version = 1)]
pub trait Shadow {
    fn dto(&mut self, value: T) -> prebind::Result<T>;
    fn float(&mut self, n: f64) -> prebind::Result<f64> {
        Ok(n)
    }
    fn float_many(&mut self) -> prebind::Result<u64> {
        Ok(12)
    }
}

struct Echo;

impl Shadow for Echo {
    fn dto(&mut self, value: T) -> prebind::Result<T> {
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
    use prebind::{LinkType, Type};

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
