#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use prebind::{digest, json, BinaryDispatcher, Runtime};
use prebind_typed_example::{
    LookupError, Payload, PortableClient, PortableDirect, PortableProvider, PortableService, User,
};

fn payloads() -> Vec<(Payload, prebind::Value)> {
    vec![
        (Payload::Unit, json!("Unit")),
        (Payload::TaggedUnit(()), json!({"TaggedUnit": null})),
        (Payload::Scalar(u64::MAX), json!({"Scalar": u64::MAX})),
        (Payload::One((7,)), json!({"One": [7]})),
        (Payload::Pair(8, [3, 4]), json!({"Pair": [8, [3, 4]]})),
        (
            Payload::Named {
                label: "é".into(),
                code: 9,
            },
            json!({"Named": {"label": "é", "code": 9}}),
        ),
        (Payload::EmptyRecord {}, json!({"EmptyRecord": {}})),
        (Payload::EmptyArray([]), json!({"EmptyArray": []})),
        (
            Payload::Nested(vec![BTreeMap::from([("x".into(), [(1.25,)])])]),
            json!({"Nested": [{"x": [[1.25]]}]}),
        ),
    ]
}

fn invalid_json() -> Vec<prebind::Value> {
    vec![
        json!("Scalar"),
        json!({"Unit": null}),
        json!({"TaggedUnit": []}),
        json!({"Scalar": 1, "Unit": null}),
        json!({"Unknown": 1}),
        json!({"One": 2}),
        json!({"One": [2, 3]}),
        json!({"EmptyRecord": []}),
        json!({"EmptyArray": null}),
        json!({"Pair": [8, [3]]}),
        json!({"Pair": [8, [3, 4, 5]]}),
        json!({"Named": {"label": "x", "code": 9, "extra": 1}}),
        json!({"Named": {"label": "x"}}),
        json!({"Nested": [{"x": [[-1.0e50, 3]]}]}),
    ]
}

fn check_client(mut api: PortableClient) -> prebind::Result<()> {
    for (typed, dynamic) in payloads() {
        assert_eq!(
            api.runtime_mut().call("echo", json!({"value": dynamic}))?,
            dynamic
        );
        assert_eq!(api.echo(prebind::serde_json::from_value(dynamic)?)?, typed);
    }
    let count = api.count()?;
    for input in invalid_json() {
        assert!(api
            .runtime_mut()
            .call("echo", json!({"value": input}))
            .is_err());
    }
    assert!(api
        .echo(Payload::Nested(vec![BTreeMap::from([(
            "x".into(),
            [(f64::NAN,)]
        )])]))
        .is_err());
    assert_eq!(api.count()?, count);

    assert_eq!(api.confirm()?, Ok(()));
    assert_eq!(
        api.runtime_mut().call("confirm", json!({}))?,
        json!({"Ok": null})
    );
    assert_eq!(api.lookup(0)?, Err(LookupError::NotFound));
    assert_eq!(
        api.runtime_mut().call("lookup", json!({"id": 4}))?,
        json!({"Err": {"Invalid": {"id": 4, "reason": "reserved"}}})
    );
    assert_eq!(
        api.lookup_many(vec![(0,), (4,), (1,)])?,
        [
            Err(LookupError::NotFound),
            Err(LookupError::Invalid {
                id: 4,
                reason: "reserved".into()
            }),
            Ok(User {
                id: 1,
                name: "Renée".into()
            }),
        ]
    );
    assert!(api.lookup(2).is_err());
    assert!(api.runtime_mut().call("lookup", json!({"id": 2})).is_err());
    assert_eq!(api.lookup(3).unwrap_err().to_string(), "lookup unavailable");
    assert!(api.lookup(1)?.is_ok());
    Ok(())
}

#[test]
fn round_trips_portable_types_over_local_and_real_stdio() -> prebind::Result<()> {
    check_client(PortableClient::resolve(Runtime::local(PortableService(
        PortableProvider::default(),
    )))?)?;
    let executable = Path::new(env!("CARGO_BIN_EXE_prebind-portable"));
    check_client(PortableClient::resolve(Runtime::spawn(
        executable,
        &digest(executable)?,
        Duration::from_secs(5),
    )?)?)
}

#[test]
fn direct_preserves_domain_outcomes_and_rust_values() -> prebind::Result<()> {
    let mut api = PortableDirect(PortableProvider::default());
    for (value, json) in payloads() {
        assert_eq!(api.echo(prebind::serde_json::from_value(json)?)?, value);
    }
    assert_eq!(api.lookup(0)?, Err(LookupError::NotFound));
    assert_eq!(api.confirm()?, Ok(()));
    assert!(api.lookup(3).is_err());
    Ok(())
}

#[test]
fn malformed_messagepack_is_rejected_before_any_effects() -> prebind::Result<()> {
    let mut dispatcher = BinaryDispatcher::new(PortableService(PortableProvider::default()))?;
    let id = |name| {
        let index = dispatcher
            .contract()
            .methods
            .iter()
            .position(|m| m.name == name)
            .unwrap();
        u32::try_from(index).unwrap().to_le_bytes()
    };
    let echo = id("echo");
    let count = id("count");
    let request = |batch: u8, method: [u8; 4], payload: &[u8]| {
        [&[batch], method.as_slice(), payload].concat()
    };
    for bad in [
        b"\x91\xa4Pair".as_slice(),
        b"\x91\x81\xa4Unit\xc0",
        b"\x91\x81\xa3One\x01",
        b"\x91\x81\xa4Pair\x92\x01\x91\x02",
        b"\x91\x81\xa5Named\x82\xa4code\x01\xa4code\x02",
        b"\x91\x81\xa5Named\x83\xa4code\x01\xa5label\xa1x\xa5extra\x02",
        b"\x91\x81\xa6Nested\x91\x81\xa1x\x91\x91\xcb\x7f\xf8\0\0\0\0\0\0",
        b"\x91\xa4Unit\xc0",
    ] {
        assert!(
            dispatcher.dispatch(&request(0, echo, bad)).is_err(),
            "{bad:?}"
        );
    }
    assert!(dispatcher
        .dispatch(&request(1, echo, b"\x92\x91\xa4Unit\x91\xa3Bad"))
        .is_err());
    assert_eq!(dispatcher.dispatch(&request(0, count, b"\xc0"))?, [0, 0]);
    assert_eq!(
        dispatcher.dispatch(&request(0, echo, b"\x91\xa4Unit"))?,
        b"\0\xa4Unit"
    );
    assert_eq!(dispatcher.dispatch(&request(0, count, b"\xc0"))?, [0, 1]);
    Ok(())
}
