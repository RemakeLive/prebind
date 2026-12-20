use std::io::{self, ErrorKind, Read, Write};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::{contract::invalid, Contract, Result, Value};

/// Maximum frame size in bytes, including its four-byte length prefix.
pub const MAX_FRAME: usize = 1024 * 1024;
pub(crate) const PROTOCOL: u32 = 2;
pub(crate) const MAX_BODY: usize = MAX_FRAME - 4;
const BINARY: u32 = 1 << 31;

pub(crate) enum Packet {
    Json(Vec<u8>),
    Binary(Vec<u8>),
}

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
    let mut prefix = [0_u8; 4];
    match reader.read_exact(&mut prefix[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    reader.read_exact(&mut prefix[1..])?;
    let tag = u32::from_le_bytes(prefix);
    let size = (tag & !BINARY) as usize;
    if size == 0 || size > MAX_BODY {
        return Err(invalid("invalid frame length"));
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok(Some(if tag & BINARY == 0 {
        Packet::Json(body)
    } else {
        Packet::Binary(body)
    }))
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

pub(crate) fn write(writer: &mut impl Write, packet: &Packet) -> Result<()> {
    let (body, flag) = match packet {
        Packet::Json(body) => (body, 0),
        Packet::Binary(body) => (body, BINARY),
    };
    if body.is_empty() || body.len() > MAX_BODY {
        return Err(invalid("invalid frame length"));
    }
    writer.write_all(&((body.len() as u32) | flag).to_le_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}
