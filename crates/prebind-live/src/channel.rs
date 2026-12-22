//! Cooperative typed streams over ordinary Prebind protocol 2 requests.

mod remote;
mod server;

use std::io::{self, ErrorKind};

use prebind::{Bytes, Contract, Field, LinkType, Method, Result};

pub use remote::{Controls, EventSubscription, RemoteStream};
pub use server::{Cancellation, ChannelServer, Producer};

pub const MAX_PAYLOAD: usize = 64 * 1024;
pub const MAX_CAPACITY: u16 = 16;
pub const MAX_STREAMS: usize = 8;
pub const MAX_POLL_MS: u16 = 100;
const MAX_SCHEMA: usize = 8192;

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamId {
    pub session: u64,
    pub generation: u64,
}

#[prebind::data]
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Pending,
    Item(Bytes),
    Event(Bytes),
    Done,
    Failed(String),
}

#[prebind::library(name = "channel", version = 1)]
pub trait Channel {
    fn schema(&mut self) -> Result<Bytes>;
    fn open(&mut self, request: Bytes, capacity: u16) -> Result<StreamId>;
    fn poll(&mut self, id: StreamId, wait_ms: u16) -> Result<Frame>;
    fn send(&mut self, id: StreamId, event: Bytes) -> Result<bool>;
    fn cancel(&mut self, id: StreamId) -> Result<()>;
}

/// Create the v1 descriptor for the owned types of an application stream.
pub fn schema<Q: LinkType, T: LinkType, E: LinkType, C: LinkType>(
    name: &str,
    version: u32,
) -> Result<Bytes> {
    let mut contract = Contract {
        name: name.into(),
        version,
        methods: vec![Method {
            name: "produce".into(),
            params: vec![
                Field {
                    name: "request".into(),
                    ty: Q::schema(),
                },
                Field {
                    name: "event".into(),
                    ty: E::schema(),
                },
                Field {
                    name: "control".into(),
                    ty: C::schema(),
                },
            ],
            output: T::schema(),
        }],
    };
    contract.normalize()?;
    let descriptor = prebind::serde_json::to_vec(&(1_u32, contract))?;
    if descriptor.len() > MAX_SCHEMA {
        return Err(invalid("stream schema exceeds 8 KiB"));
    }
    Ok(Bytes(descriptor))
}

/// Construct the low-level `open` envelope using an application descriptor.
pub fn request<Q: LinkType>(descriptor: &Bytes, value: &Q) -> Result<Bytes> {
    if descriptor.0.is_empty() || descriptor.0.len() > MAX_SCHEMA {
        return Err(invalid("invalid stream schema size"));
    }
    let data = encode(value)?;
    let mut bytes = Vec::with_capacity(2 + descriptor.0.len() + data.0.len());
    bytes.extend_from_slice(&(descriptor.0.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&descriptor.0);
    bytes.extend(data.0);
    Ok(Bytes(bytes))
}

fn unpack<Q: LinkType>(descriptor: &Bytes, bytes: Bytes) -> Result<Q> {
    let [lo, hi, rest @ ..] = bytes.as_ref() else {
        return Err(invalid("missing stream schema"));
    };
    let len = usize::from(u16::from_le_bytes([*lo, *hi]));
    let (actual, payload) = rest
        .split_at_checked(len)
        .ok_or_else(|| invalid("missing stream schema"))?;
    if actual != descriptor.as_ref() {
        return Err(invalid("stream schema mismatch"));
    }
    prebind::binary::decode_value(payload, MAX_PAYLOAD)
}

fn encode<T: LinkType>(value: &T) -> Result<Bytes> {
    prebind::binary::encode_value(value, MAX_PAYLOAD).map(Bytes)
}

fn decode<T: LinkType>(bytes: &Bytes) -> Result<T> {
    prebind::binary::decode_value(bytes.as_ref(), MAX_PAYLOAD)
}

fn capacity(value: u16) -> Result<usize> {
    if !(1..=MAX_CAPACITY).contains(&value) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "channel capacity must be between 1 and 16",
        ));
    }
    Ok(usize::from(value))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}
