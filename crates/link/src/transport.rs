use std::io::{self, ErrorKind, Read, Write};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::{contract::invalid, Contract, Result, Value};

/// Maximum frame size in bytes, including its four-byte length prefix.
pub const MAX_FRAME: usize = 1024 * 1024;
pub(crate) const PROTOCOL: u32 = 1;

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

pub(crate) fn read<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<Option<T>> {
    let mut prefix = [0_u8; 4];
    match reader.read_exact(&mut prefix[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    reader.read_exact(&mut prefix[1..])?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size == 0 || size > MAX_FRAME - prefix.len() {
        return Err(invalid("invalid frame length"));
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| invalid(format!("invalid protocol frame: {e}")))
}

struct Frame(Vec<u8>);

impl Write for Frame {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_FRAME - self.0.len() {
            return Err(invalid("encoded frame exceeds limit"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut frame = Frame(vec![0; 4]);
    serde_json::to_writer(&mut frame, value).map_err(|e| invalid(e.to_string()))?;
    let size = (frame.0.len() - 4) as u32;
    frame.0[..4].copy_from_slice(&size.to_le_bytes());
    Ok(frame.0)
}

pub(crate) fn write(writer: &mut impl Write, frame: &[u8]) -> Result<()> {
    writer.write_all(frame)?;
    writer.flush()
}
