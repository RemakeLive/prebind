use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::Result;

use super::{bounded, Object, Value};

pub(super) fn read(body: &[u8]) -> Result<Value> {
    bounded(body)?;
    let Strict(value) = serde_json::from_slice(body)?;
    Ok(value)
}

struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Strict;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a protocol header with no duplicate keys")
    }

    fn visit_unit<E: de::Error>(self) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> std::result::Result<Strict, E> {
        u32::try_from(value)
            .map(|value| Strict(Value::Number(value)))
            .map_err(|_| E::custom("expected handshake u32"))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Strict, E> {
        Ok(Strict(Value::Text(value.into())))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Strict, A::Error> {
        let mut values = Vec::new();
        while let Some(Strict(value)) = seq.next_element()? {
            values.push(value);
        }
        Ok(Strict(Value::Array(values)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Strict, A::Error> {
        let mut values = Object::new();
        while let Some((name, Strict(value))) = map.next_entry()? {
            if values.insert(name, value).is_some() {
                return Err(de::Error::custom("duplicate JSON object key"));
            }
        }
        Ok(Strict(Value::Object(values)))
    }
}
