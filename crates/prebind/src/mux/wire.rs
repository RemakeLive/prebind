use std::collections::BTreeSet;
use std::io::{self, Cursor, ErrorKind};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::binary;
use crate::transport::{self, Frame, Packet, MAX_BODY, PROTOCOL};
use crate::{invalid, Bytes, Contract, Result};

pub(super) const CAPABILITY: &str = "prebind.mux.v1";
pub(super) const MAX_WINDOW: u16 = 64;
pub(super) const MAX_WORKERS: u16 = 64;
pub(super) const MAX_PAYLOAD: usize = MAX_BODY - 64;

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Hello {
    pub capability: String,
    pub protocol: u32,
    pub contract: Contract,
    pub parallel: Vec<String>,
    pub workers: u16,
    pub inflight: u16,
    pub payload: usize,
}

impl Hello {
    pub fn validate(&mut self) -> Result<Vec<bool>> {
        if self.protocol != PROTOCOL
            || self.capability != CAPABILITY
            || self.payload != MAX_PAYLOAD
            || !(1..=MAX_WINDOW).contains(&self.inflight)
            || self.workers > MAX_WORKERS
            || self.parallel.is_empty() != (self.workers == 0)
        {
            return Err(invalid("unsupported prebind.mux.v1 capability or limits"));
        }
        self.contract.normalize()?;
        let mut parallel = vec![false; self.contract.methods.len()];
        let mut names = BTreeSet::new();
        for name in &self.parallel {
            if !names.insert(name) {
                return Err(invalid("duplicate mux parallel method"));
            }
            let index = self
                .contract
                .methods
                .binary_search_by(|method| method.name.cmp(name))
                .map_err(|_| invalid("unknown mux parallel method"))?;
            parallel[index] = true;
        }
        self.parallel.sort_unstable();
        Ok(parallel)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Agreement {
    pub capability: String,
    pub protocol: u32,
    pub inflight: u16,
}

impl Agreement {
    pub fn new(inflight: u16) -> Self {
        Self {
            capability: CAPABILITY.into(),
            protocol: PROTOCOL,
            inflight,
        }
    }

    pub fn validate(&self, max: u16) -> Result<()> {
        if self.capability != CAPABILITY
            || self.protocol != PROTOCOL
            || !(1..=max).contains(&self.inflight)
        {
            return Err(invalid("wrong mux agreement"));
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Call { id: u64, body: Bytes },
    Cancel { id: u64 },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Response {
    Reply { id: u64, body: Bytes },
    Cancelled { id: u64 },
    Fault { id: u64 },
}

pub(super) fn json(value: &impl Serialize) -> Result<Packet> {
    let mut body = Vec::new();
    transport::encode_into(&mut body, value)?;
    Ok(Packet::Json(body))
}

pub(super) fn encode(value: &impl Serialize) -> Result<Packet> {
    let mut body = Vec::new();
    value
        .serialize(&mut rmp_serde::Serializer::new(Frame(&mut body)).with_struct_map())
        .map_err(|error| invalid(format!("cannot encode mux envelope: {error}")))?;
    Ok(Packet::Binary(body))
}

pub(super) fn decode<T: DeserializeOwned>(packet: Packet) -> Result<T> {
    let Packet::Binary(body) = packet else {
        return Err(invalid("expected a binary mux envelope"));
    };
    let mut decoder = rmp_serde::Deserializer::new(Cursor::new(body.as_slice()));
    decoder.set_max_depth(8);
    let value = T::deserialize(&mut decoder)
        .map_err(|error| invalid(format!("invalid mux envelope: {error}")))?;
    if decoder.position() != body.len() as u64 {
        return Err(invalid("trailing mux envelope data"));
    }
    Ok(value)
}

pub(super) fn typed_request(contract: &Contract, body: &[u8]) -> Result<(usize, Option<usize>)> {
    if body.len() > MAX_PAYLOAD {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "typed mux payload exceeds frame limit",
        ));
    }
    let [batch, a, b, c, d, payload @ ..] = body else {
        return Err(invalid("truncated mux typed request"));
    };
    if *batch > 1 {
        return Err(invalid("invalid mux typed request mode"));
    }
    let index = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
    let method = contract
        .methods
        .get(index)
        .ok_or_else(|| invalid("unknown mux method ID"))?;
    Ok((
        index,
        binary::validate_request(method, payload, *batch == 1)?,
    ))
}
