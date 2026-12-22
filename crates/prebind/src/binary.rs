use std::io::{self, ErrorKind, Write};

use serde::{de::DeserializeOwned, Serialize};

use crate::contract::{invalid, Method};
use crate::transport::{Frame, MAX_BODY};
use crate::{Contract, LinkType, Result, Service, Type};

#[path = "binary_shape.rs"]
mod shape;
use shape::Reader;

/// Maximum number of calls in a typed batch.
pub const MAX_BATCH: usize = 8192;

/// Synchronously exchange protocol 2 typed bodies without stdio length prefixes.
/// The request starts with a batch flag (0/1) and a little-endian u32 method
/// index in the normalized contract, followed by MessagePack arguments.
/// The reply starts with 0 for MessagePack results or 1 for a UTF-8 call error.
pub trait BinaryTransport {
    fn exchange(&mut self, request: &[u8]) -> Result<Vec<u8>>;
}

/// Dispatch typed requests with a contract normalized once at construction.
pub struct BinaryDispatcher<S> {
    service: S,
    contract: Contract,
}

impl<S: Service> BinaryDispatcher<S> {
    pub fn new(service: S) -> Result<Self> {
        let mut contract = service.contract();
        contract.normalize()?;
        Ok(Self { service, contract })
    }

    pub fn contract(&self) -> &Contract {
        &self.contract
    }

    pub fn dispatch(&mut self, request: &[u8]) -> Result<Vec<u8>> {
        dispatch_normalized(&mut self.service, &self.contract, request)
    }
}

/// Validate and dispatch one unframed typed request against a service.
/// Use [`BinaryDispatcher`] to reuse the normalized contract across calls.
pub fn dispatch_binary(service: &mut impl Service, request: &[u8]) -> Result<Vec<u8>> {
    let mut contract = service.contract();
    contract.normalize()?;
    dispatch_normalized(service, &contract, request)
}

pub(crate) fn dispatch_normalized(
    service: &mut (impl Service + ?Sized),
    contract: &Contract,
    request: &[u8],
) -> Result<Vec<u8>> {
    let mut response = Vec::new();
    dispatch_normalized_into(service, contract, request, &mut response)?;
    Ok(response)
}

pub(crate) fn dispatch_normalized_into(
    service: &mut (impl Service + ?Sized),
    contract: &Contract,
    request: &[u8],
    response: &mut Vec<u8>,
) -> Result<()> {
    response.clear();
    let [mode, a, b, c, d, payload @ ..] = request else {
        return Err(invalid("truncated typed request"));
    };
    let batch = match mode {
        0 => false,
        1 => true,
        _ => return Err(invalid("unknown typed request mode")),
    };
    let id = u32::from_le_bytes([*a, *b, *c, *d]);
    let method = contract
        .methods
        .get(id as usize)
        .ok_or_else(|| invalid("unknown typed method ID"))?;
    let count = validate_request(method, payload, batch)?;
    match service.dispatch_typed_into(&method.name, BinaryRequest { batch, payload }, response) {
        Ok(()) => {
            let _ = validate_response(method, response, count)?;
            Ok(())
        }
        Err(error) => {
            let text = error.to_string();
            let text = if text.len() < MAX_BODY {
                &text
            } else {
                "call error exceeds frame limit"
            };
            response.clear();
            let mut out = Frame(response);
            out.write_all(&[1])?;
            out.write_all(text.as_bytes())
        }
    }
}

/// A typed request whose entire payload has already been checked against its schema.
pub struct BinaryRequest<'a> {
    batch: bool,
    payload: &'a [u8],
}

impl BinaryRequest<'_> {
    pub fn is_batch(&self) -> bool {
        self.batch
    }

    pub fn decode<T: DeserializeOwned>(&self) -> Result<T> {
        decode(self.payload)
    }
}

fn write_value(out: &mut impl Write, value: &impl Serialize) -> Result<()> {
    value
        .serialize(&mut rmp_serde::Serializer::new(out).with_struct_map())
        .map_err(|e| invalid(format!("cannot encode MessagePack: {e}")))
}

/// Encode one schema-checked, named MessagePack value into a bounded byte buffer.
pub fn encode_value<T: LinkType>(value: &T, limit: usize) -> Result<Vec<u8>> {
    if limit > MAX_BODY || !value.valid_wire_value() {
        return Err(invalid("invalid MessagePack value or limit"));
    }
    let mut out = LimitedValue {
        body: Vec::new(),
        limit,
    };
    write_value(&mut out, value)?;
    check_value::<T>(&out.body, limit)?;
    Ok(out.body)
}

/// Decode exactly one schema-checked MessagePack value, within the supplied byte limit.
pub fn decode_value<T: LinkType>(body: &[u8], limit: usize) -> Result<T> {
    check_value::<T>(body, limit)?;
    decode(body)
}

fn check_value<T: LinkType>(body: &[u8], limit: usize) -> Result<()> {
    if limit > MAX_BODY || body.len() > limit {
        return Err(invalid("MessagePack value exceeds limit"));
    }
    let mut schema = T::schema();
    schema.normalize(0)?;
    let mut reader = Reader(body);
    reader.value(&schema)?;
    reader.end()
}

struct LimitedValue {
    body: Vec<u8>,
    limit: usize,
}

impl Write for LimitedValue {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.limit - self.body.len() {
            return Err(invalid("MessagePack value exceeds limit"));
        }
        self.body.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    // The byte range has already been checked for an exact, bounded wire value.
    let mut decoder = rmp_serde::Deserializer::from_read_ref(body);
    decoder.set_max_depth(72);
    T::deserialize(&mut decoder).map_err(|e| invalid(format!("invalid MessagePack value: {e}")))
}

pub(crate) fn encode_request_into(
    buffer: &mut Vec<u8>,
    id: u32,
    batch: bool,
    args: &impl Serialize,
) -> Result<()> {
    buffer.clear();
    let mut out = Frame(buffer);
    out.write_all(&[u8::from(batch)])?;
    out.write_all(&id.to_le_bytes())?;
    write_value(&mut out, args)
}

pub fn check_batch(count: usize) -> Result<()> {
    if count > MAX_BATCH {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "batch exceeds 8192 items",
        ));
    }
    Ok(())
}

pub fn finish<T: crate::LinkType>(value: Result<T>) -> Result<Vec<u8>> {
    let mut response = Vec::new();
    finish_into(&mut response, value)?;
    Ok(response)
}

pub fn finish_into<T: crate::LinkType>(response: &mut Vec<u8>, value: Result<T>) -> Result<()> {
    response.clear();
    let value = value?;
    let mut out = Frame(response);
    out.write_all(&[0])?;
    write_result(&mut out, &value)
}

pub fn finish_many<T: crate::LinkType>(
    values: impl ExactSizeIterator<Item = Result<T>>,
) -> Result<Vec<u8>> {
    let mut response = Vec::new();
    finish_many_into(&mut response, values)?;
    Ok(response)
}

pub fn finish_many_into<T: crate::LinkType>(
    response: &mut Vec<u8>,
    values: impl ExactSizeIterator<Item = Result<T>>,
) -> Result<()> {
    response.clear();
    let size = values.len();
    check_batch(size)?;
    let mut out = Frame(response);
    out.write_all(&[0])?;
    if size < 16 {
        out.write_all(&[0x90 | size as u8])?;
    } else {
        out.write_all(&[0xdc])?;
        out.write_all(&(size as u16).to_be_bytes())?;
    }
    for value in values {
        write_result(&mut out, &value?)?;
    }
    Ok(())
}

fn write_result<T: crate::LinkType>(out: &mut Frame<'_>, value: &T) -> Result<()> {
    if !value.valid_wire_value() {
        return Err(invalid("invalid typed result"));
    }
    write_value(out, value)
}

pub(crate) fn string_into(payload: &[u8], output: &mut String) -> Result<()> {
    let mut reader = Reader(payload);
    let value = reader.text()?;
    reader.end()?;
    output.clear();
    output.push_str(value);
    Ok(())
}

pub(crate) fn bytes_into(payload: &[u8], output: &mut crate::Bytes) -> Result<()> {
    let mut reader = Reader(payload);
    let value = reader.bytes()?;
    reader.end()?;
    output.0.clear();
    output.0.extend_from_slice(value);
    Ok(())
}

pub(crate) fn validate_request(
    method: &Method,
    payload: &[u8],
    batch: bool,
) -> Result<Option<usize>> {
    if payload.len() > MAX_BODY - 5 {
        return Err(invalid("typed request exceeds limit"));
    }
    let mut reader = Reader(payload);
    let count = if batch {
        let count = reader.array()?;
        check_batch(count)?;
        Some(count)
    } else {
        None
    };
    for _ in 0..count.unwrap_or(1) {
        if method.params.is_empty() {
            reader.value(&Type::Unit)?;
        } else {
            if reader.array()? != method.params.len() {
                return Err(invalid("wrong typed argument count"));
            }
            for field in &method.params {
                reader.value(&field.ty)?;
            }
        }
    }
    reader.end()?;
    Ok(count)
}

pub(crate) fn validate_response<'a>(
    method: &Method,
    response: &'a [u8],
    count: Option<usize>,
) -> Result<Result<&'a [u8]>> {
    if response.len() > MAX_BODY {
        return Err(invalid("typed reply exceeds limit"));
    }
    match response {
        [0, payload @ ..] => {
            let mut reader = Reader(payload);
            if let Some(count) = count {
                if reader.array()? != count {
                    return Err(invalid("wrong typed batch reply count"));
                }
            }
            for _ in 0..count.unwrap_or(1) {
                reader.value(&method.output)?;
            }
            reader.end()?;
            Ok(Ok(payload))
        }
        [1, message @ ..] => {
            let text =
                std::str::from_utf8(message).map_err(|_| invalid("invalid UTF-8 call error"))?;
            Ok(Err(io::Error::other(text)))
        }
        _ => Err(invalid("invalid typed reply tag")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Bytes;

    #[test]
    fn historical_messagepack_and_deterministic_shapes_are_checked_exactly() {
        type Value = (String, Bytes, i64, f32);
        // ["é", bin(0, 255), -33, 1.5f32] written against protocol 2.
        let historic = [
            0x94, 0xa2, 0xc3, 0xa9, 0xc4, 2, 0, 255, 0xd0, 0xdf, 0xca, 0x3f, 0xc0, 0, 0,
        ];
        let value = ("é".into(), Bytes(vec![0, 255]), -33, 1.5_f32);
        assert_eq!(
            decode_value::<Value>(&historic, historic.len()).unwrap(),
            value
        );
        assert_eq!(encode_value(&value, historic.len()).unwrap(), historic);
        for (offset, invalid) in [(0, 0x95), (2, 0xff), (4, 0xc1), (5, 0xff), (11, 0x7f)] {
            let mut malformed = historic;
            malformed[offset] = invalid;
            assert!(decode_value::<Value>(&malformed, 64).is_err());
        }

        let mut state = 0x9819_u64;
        for len in 0..180 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let bytes = Bytes(state.to_le_bytes().repeat(len % 16));
            let value = (
                "⚙".repeat(len % 11),
                bytes,
                state as i64,
                (state >> 35) as f32 / 8.0,
            );
            let mut encoded = encode_value(&value, 1024).unwrap();
            assert_eq!(decode_value::<Value>(&encoded, 1024).unwrap(), value);
            for end in 0..encoded.len() {
                assert!(decode_value::<Value>(&encoded[..end], 1024).is_err());
            }
            assert!(decode_value::<Value>(&encoded, encoded.len() - 1).is_err());
            encoded.push(0xc0);
            assert!(decode_value::<Value>(&encoded, 1024).is_err());
        }
    }
}
