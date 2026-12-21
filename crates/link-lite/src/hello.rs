use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use crate::{invalid, Result};

pub(crate) struct Contract {
    name: String,
    version: u32,
    methods: BTreeMap<String, Value>,
}

pub(crate) fn parse(body: &[u8]) -> Result<Contract> {
    let Strict(mut value) = serde_json::from_slice(body)?;
    let object = fields(&value, &["kind", "protocol", "contract"])?;
    if object["kind"] != "hello" || object["protocol"].as_u64() != Some(2) {
        return Err(invalid("expected a protocol 2 hello"));
    }
    Contract::new(std::mem::take(&mut value["contract"]))
}

impl Contract {
    pub(crate) fn from_json(body: &[u8]) -> Result<Self> {
        let Strict(value) = serde_json::from_slice(body)?;
        Self::new(value)
    }

    fn new(mut value: Value) -> Result<Self> {
        fields(&value, &["name", "version", "methods"])?;
        let name = text(&value["name"])?.to_owned();
        let version = number(&value["version"])?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || version == 0
        {
            return Err(invalid("invalid library identity"));
        }
        let mut methods = BTreeMap::new();
        for mut method in std::mem::take(&mut value["methods"])
            .as_array_mut()
            .ok_or_else(|| invalid("expected method array"))?
            .drain(..)
        {
            fields(&method, &["name", "params", "output"])?;
            let name = identifier(&method["name"])?.to_owned();
            normalize_fields(&mut method["params"], 0)?;
            shape(&mut method["output"], 0)?;
            if methods.insert(name, method).is_some() {
                return Err(invalid("duplicate typed method"));
            }
        }
        Ok(Self {
            name,
            version,
            methods,
        })
    }

    pub(crate) fn bind<const N: usize>(
        &self,
        expected: &Self,
        names: [&str; N],
    ) -> Result<[u32; N]> {
        if self.name != expected.name
            || self.version != expected.version
            || N != expected.methods.len()
        {
            return Err(invalid(format!(
                "contract name, major version or selected method count mismatch: expected {} v{} ({} methods), advertised {} v{}",
                expected.name, expected.version, N, self.name, self.version,
            )));
        }
        for (name, required) in &expected.methods {
            if self.methods.get(name) != Some(required) {
                return Err(invalid(format!(
                    "missing method or signature mismatch: {name} ({} v{})",
                    self.name, self.version,
                )));
            }
        }
        let indices: BTreeMap<_, _> = self
            .methods
            .keys()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i as u32))
            .collect();
        let mut result = [0; N];
        for (slot, name) in result.iter_mut().zip(names) {
            if !expected.methods.contains_key(name) {
                return Err(invalid("unknown generated method"));
            }
            *slot = indices[name];
        }
        Ok(result)
    }
}

fn fields<'a>(value: &'a Value, names: &[&str]) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .filter(|fields| {
            fields.len() == names.len() && names.iter().all(|key| fields.contains_key(*key))
        })
        .ok_or_else(|| invalid("unexpected or missing handshake field"))
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .ok_or_else(|| invalid("expected handshake text"))
}

fn number(value: &Value) -> Result<u32> {
    value
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| invalid("expected handshake u32"))
}

fn identifier(value: &Value) -> Result<&str> {
    let name = text(value)?;
    if name.is_empty()
        || !name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit()))
    {
        return Err(invalid("invalid handshake identifier"));
    }
    Ok(name)
}

fn list(value: &mut Value) -> Result<&mut Vec<Value>> {
    value
        .as_array_mut()
        .ok_or_else(|| invalid("expected handshake array"))
}

fn sort(values: &mut [Value], name: impl Fn(&Value) -> &str) -> Result<()> {
    values.sort_unstable_by(|left, right| name(left).cmp(name(right)));
    if values
        .windows(2)
        .any(|pair| name(&pair[0]) == name(&pair[1]))
    {
        return Err(invalid("duplicate handshake name"));
    }
    Ok(())
}

fn normalize_fields(value: &mut Value, depth: usize) -> Result<()> {
    let values = list(value)?;
    for field in &mut *values {
        fields(field, &["name", "ty"])?;
        identifier(&field["name"])?;
        shape(&mut field["ty"], depth + 1)?;
    }
    sort(values, |field| {
        field["name"].as_str().expect("checked name")
    })
}

fn shape(value: &mut Value, depth: usize) -> Result<()> {
    if depth >= 64 {
        return Err(invalid("handshake schema nesting limit exceeded"));
    }
    let tag = text(&value["kind"])?;
    match tag {
        "unit" | "bool" | "string" | "bytes" | "i8" | "i16" | "i32" | "i64" | "u8" | "u16"
        | "u32" | "u64" | "f32" | "f64" => {
            fields(value, &["kind"])?;
            return Ok(());
        }
        _ => {
            fields(value, &["kind", "shape"])?;
        }
    }
    let tag = tag.to_owned();
    let value = &mut value["shape"];
    match tag.as_str() {
        "vec" | "map" => shape(value, depth + 1),
        "option" if !matches!(value["kind"].as_str(), Some("unit" | "option")) => {
            shape(value, depth + 1)
        }
        "array" => {
            fields(value, &["element", "len"])?;
            if number(&value["len"])? > 32 {
                return Err(invalid("wire array limit exceeded"));
            }
            shape(&mut value["element"], depth + 1)
        }
        "tuple" => {
            let items = list(value)?;
            if !(1..=12).contains(&items.len()) {
                return Err(invalid("invalid wire tuple length"));
            }
            items.iter_mut().try_for_each(|item| shape(item, depth + 1))
        }
        "record" => normalize_fields(value, depth),
        "enum" => {
            let items = list(value)?;
            if items.is_empty() {
                return Err(invalid("empty wire enum"));
            }
            for item in &*items {
                identifier(item)?;
            }
            sort(items, |name| name.as_str().expect("checked name"))
        }
        "union" => {
            let items = list(value)?;
            let mut tagged = false;
            for variant in &mut *items {
                fields(variant, &["name", "payload"])?;
                identifier(&variant["name"])?;
                if !variant["payload"].is_null() {
                    tagged = true;
                    shape(&mut variant["payload"], depth + 1)?;
                }
            }
            if !tagged {
                return Err(invalid("wire union requires a payload variant"));
            }
            sort(items, |case| case["name"].as_str().expect("checked name"))
        }
        _ => Err(invalid("invalid or unsupported wire shape")),
    }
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
    fn visit_i64<E: de::Error>(self, value: i64) -> std::result::Result<Strict, E> {
        Ok(Strict(value.into()))
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> std::result::Result<Strict, E> {
        Ok(Strict(value.into()))
    }
    fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Strict, E> {
        Ok(Strict(value.into()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Strict, A::Error> {
        let mut values = Vec::new();
        while let Some(Strict(value)) = seq.next_element()? {
            values.push(value);
        }
        Ok(Strict(Value::Array(values)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Strict, A::Error> {
        let mut values = Map::new();
        while let Some((name, Strict(value))) = map.next_entry()? {
            if values.insert(name, value).is_some() {
                return Err(de::Error::custom("duplicate JSON object key"));
            }
        }
        Ok(Strict(Value::Object(values)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_signatures_and_rejects_duplicate_keys_and_bad_shapes() {
        const GOOD: &str = r#"{"kind":"hello","protocol":2,"contract":{"name":"math","version":1,"methods":[{"name":"z","params":[{"name":"n","ty":{"kind":"u64"}}],"output":{"kind":"unit"}},{"name":"a","params":[],"output":{"kind":"unit"}}]}}"#;
        let parsed = parse(GOOD.as_bytes()).unwrap();
        let required = Contract::from_json(br#"{"version":1,"methods":[{"name":"z","params":[{"name":"n","ty":{"kind":"u64"}}],"output":{"kind":"unit"}}],"name":"math"}"#).unwrap();
        assert_eq!(parsed.bind(&required, ["z"]).unwrap(), [1]);
        let spoofed = GOOD.replace(r#""u64""#, r#""i64""#);
        assert!(parse(spoofed.as_bytes())
            .unwrap()
            .bind(&required, ["z"])
            .is_err());
        for bad in [
            GOOD.replace("\"protocol\":2", "\"protocol\":2,\"protocol\":2"),
            GOOD.replace("\"output\":", "\"output\":null,\"output\":"),
            GOOD.replace("\"name\":\"a\"", "\"name\":\"z\""),
            GOOD.replace("\"kind\":\"u64\"", "\"kind\":\"unit\",\"shape\":[]"),
            GOOD.replace(
                r#"{"kind":"u64"}"#,
                r#"{"kind":"array","shape":{"element":{"kind":"u8"},"len":33}}"#,
            ),
            GOOD.replace(
                r#"{"kind":"u64"}"#,
                r#"{"kind":"option","shape":{"kind":"option","shape":{"kind":"u8"}}}"#,
            ),
            GOOD.replace(
                r#"{"kind":"u64"}"#,
                &format!(
                    "{}{{\"kind\":\"u64\"}}{}",
                    r#"{"kind":"vec","shape":"#.repeat(65),
                    "}".repeat(65)
                ),
            ),
            GOOD.to_owned() + "null",
        ] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
