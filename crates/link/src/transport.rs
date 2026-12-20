use std::io::{self, Write};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub(crate) use crate::process::{Packet, MAX_BODY};
use crate::{contract::invalid, Contract, Result, Value};

pub(crate) const PROTOCOL: u32 = 2;

impl Packet {
    pub fn json<T: DeserializeOwned>(self) -> Result<T> {
        match self {
            Self::Json(body) => decode(&body),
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

pub(crate) struct Frame<'a>(pub &'a mut Vec<u8>);

impl Write for Frame<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_BODY - self.0.len() {
            return Err(invalid("encoded frame exceeds limit"));
        }
        let needed = self.0.len() + buf.len();
        if needed > self.0.capacity() {
            let capacity = needed
                .max(self.0.capacity().saturating_mul(2))
                .min(MAX_BODY);
            self.0.reserve_exact(capacity - self.0.len());
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn encode_into(buffer: &mut Vec<u8>, value: &impl Serialize) -> Result<()> {
    buffer.clear();
    serde_json::to_writer(Frame(buffer), value).map_err(|e| invalid(e.to_string()))
}

pub(crate) fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| invalid(format!("invalid JSON frame: {e}")))
}
