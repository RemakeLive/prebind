use std::io::{self, Read, Write};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub(crate) use crate::process::{write, Packet, MAX_BODY};
use crate::{contract::invalid, Contract, Result, Value};

pub(crate) const PROTOCOL: u32 = 2;

impl Packet {
    pub fn json<T: DeserializeOwned>(self) -> Result<T> {
        match self {
            Self::Json(body) => serde_json::from_slice(&body)
                .map_err(|e| invalid(format!("invalid JSON frame: {e}"))),
            Self::Binary(_) => Err(invalid("expected a JSON frame")),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Call { method: String, args: Value },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    Hello { protocol: u32, contract: Contract },
    Ok { value: Value },
    Error { message: String },
}

pub(crate) fn read(reader: &mut impl Read) -> Result<Option<Packet>> {
    crate::process::read(reader, Vec::new())
}

pub(crate) struct Frame(pub Vec<u8>);

impl Write for Frame {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_BODY - self.0.len() {
            return Err(invalid("encoded frame exceeds limit"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn encode(value: &impl Serialize) -> Result<Packet> {
    let mut frame = Frame(Vec::new());
    serde_json::to_writer(&mut frame, value).map_err(|e| invalid(e.to_string()))?;
    Ok(Packet::Json(frame.0))
}
