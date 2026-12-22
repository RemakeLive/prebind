#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io;

use prebind::{data, library, Bytes, LinkType, Result};

#[data]
#[derive(Debug, Eq, PartialEq)]
pub enum State {
    Online,
    Offline,
}

#[derive(
    Debug, Eq, PartialEq, LinkType, prebind::serde::Serialize, prebind::serde::Deserialize,
)]
#[serde(crate = "::prebind::serde")]
pub struct Info {
    pub name: String,
    pub active: bool,
}

#[data]
#[derive(Debug, Eq, PartialEq)]
pub struct Nested {
    pub records: Vec<Info>,
    pub a_state: Option<State>,
}

#[library(name = "sample", version = 1)]
pub trait Sample {
    fn double(&mut self, n: u64) -> Result<u64>;
    fn title(&mut self, text: String) -> Result<String>;
    fn info(&mut self) -> Result<Info>;
    fn statuses(&mut self, groups: BTreeMap<String, Vec<Option<State>>>) -> Result<()>;
    fn mixed(&mut self, z: Nested, a: u64) -> Result<Nested>;
}

pub struct Example;

impl Sample for Example {
    fn double(&mut self, n: u64) -> Result<u64> {
        n.checked_mul(2).ok_or_else(|| io::Error::other("overflow"))
    }

    fn title(&mut self, text: String) -> Result<String> {
        Ok(text.to_uppercase())
    }

    fn info(&mut self) -> Result<Info> {
        Ok(Info {
            name: "example".into(),
            active: true,
        })
    }

    fn statuses(&mut self, _: BTreeMap<String, Vec<Option<State>>>) -> Result<()> {
        Ok(())
    }

    fn mixed(&mut self, mut z: Nested, a: u64) -> Result<Nested> {
        z.records.push(Info {
            name: a.to_string(),
            active: false,
        });
        Ok(z)
    }
}

#[library(name = "probe", version = 1)]
pub trait Probe {
    fn noop(&mut self) -> Result<()>;
    fn increment(&mut self, n: u64) -> Result<u64>;
    fn echo(&mut self, bytes: Bytes) -> Result<Bytes>;
}

pub struct Identity;

impl Probe for Identity {
    fn noop(&mut self) -> Result<()> {
        Ok(())
    }

    fn increment(&mut self, n: u64) -> Result<u64> {
        n.checked_add(1).ok_or_else(|| io::Error::other("overflow"))
    }

    fn echo(&mut self, bytes: Bytes) -> Result<Bytes> {
        Ok(bytes)
    }
}

/// Exercise the generated probe client without assuming any particular transport.
pub fn check_probe(api: &mut ProbeClient) -> Result<()> {
    fn expect(valid: bool, check: &'static str) -> Result<()> {
        if valid {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::InvalidData, check))
        }
    }

    api.noop()?;
    expect(api.noop_many(vec![(), ()])? == [(), ()], "unit batch")?;
    expect(api.echo(Bytes::default())?.is_empty(), "empty echo")?;
    expect(api.increment_many(vec![])?.is_empty(), "empty batch")?;
    expect(
        api.increment_many(vec![(0,), (4,)])? == [1, 5],
        "small scalar batch",
    )?;
    let overflow = api.increment_many(vec![(1,), (u64::MAX,), (3,)]).err();
    expect(
        overflow.is_some_and(|e| e.to_string() == "overflow"),
        "overflow call error",
    )?;
    expect(api.increment(41)? == 42, "call after overflow")?;
    expect(
        api.increment_many((0..1024).map(|n| (n,)).collect())?
            .into_iter()
            .eq(1..=1024),
        "large scalar batch",
    )?;
    let bytes = Bytes((0..768 * 1024).map(|index| index as u8).collect());
    expect(api.echo(bytes.clone())? == bytes, "large binary echo")?;
    let binary = Bytes(vec![0, 127, 255]);
    expect(
        api.echo_many(vec![(Bytes::default(),), (binary.clone(),)])? == [Bytes::default(), binary],
        "binary batch",
    )?;
    expect(
        api.echo(Bytes(vec![0; prebind::MAX_FRAME])).is_err(),
        "frame size limit",
    )?;
    expect(
        api.noop_many(vec![(); prebind::MAX_BATCH + 1]).is_err(),
        "batch size limit",
    )?;
    expect(
        api.runtime_mut()
            .call("increment", prebind::json!({"n": "not an integer"}))
            .is_err(),
        "wrong dynamic argument",
    )?;
    expect(api.increment(1)? == 2, "call after invalid input")
}

#[data]
#[derive(Debug, PartialEq)]
pub struct User {
    pub id: u64,
    pub name: String,
}

#[prebind::error]
#[derive(Debug, PartialEq)]
pub enum LookupError {
    NotFound,
    Invalid { id: u64, reason: String },
    Range(f64, f64),
}

#[derive(Debug, PartialEq, LinkType, prebind::serde::Serialize, prebind::serde::Deserialize)]
#[serde(crate = "::prebind::serde")]
pub enum Payload {
    Unit,
    TaggedUnit(()),
    Scalar(u64),
    One((u64,)),
    Pair(u64, [u8; 2]),
    Named { label: String, code: u8 },
    EmptyRecord {},
    EmptyArray([u8; 0]),
    Nested(Vec<BTreeMap<String, [(f64,); 1]>>),
}

#[library(name = "portable", version = 1)]
pub trait Portable {
    fn lookup(&mut self, id: u64) -> Result<std::result::Result<User, LookupError>>;
    fn echo(&mut self, value: Payload) -> Result<Payload>;
    fn count(&mut self) -> Result<u32>;
    fn confirm(&mut self) -> Result<prebind::Outcome<(), LookupError>>;
}

#[derive(Default)]
pub struct PortableProvider(u32);

impl Portable for PortableProvider {
    fn lookup(&mut self, id: u64) -> Result<prebind::Outcome<User, LookupError>> {
        match id {
            1 => Ok(Ok(User {
                id,
                name: "Renée".into(),
            })),
            2 => Ok(Err(LookupError::Range(f64::INFINITY, 7.0))),
            3 => Err(io::Error::other("lookup unavailable")),
            4 => Ok(Err(LookupError::Invalid {
                id,
                reason: "reserved".into(),
            })),
            _ => Ok(Err(LookupError::NotFound)),
        }
    }

    fn echo(&mut self, value: Payload) -> Result<Payload> {
        self.0 += 1;
        Ok(value)
    }

    fn count(&mut self) -> Result<u32> {
        Ok(self.0)
    }

    fn confirm(&mut self) -> Result<prebind::Outcome<(), LookupError>> {
        Ok(Ok(()))
    }
}
