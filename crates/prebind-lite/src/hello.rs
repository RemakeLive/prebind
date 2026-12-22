use std::collections::BTreeMap;

use crate::{frame_limit::MAX_BODY, invalid, Result};

#[cfg(any(all(feature = "micro", not(feature = "standard-hello")), test))]
mod micro;
#[cfg(any(feature = "standard-hello", test))]
mod standard;

#[cfg(all(feature = "micro", not(feature = "standard-hello")))]
use micro::read;
#[cfg(any(feature = "standard-hello", all(not(feature = "micro"), test)))]
use standard::read;

type Object = BTreeMap<String, Value>;

#[derive(Debug, Eq, PartialEq)]
enum Value {
    Null,
    Number(u32),
    Text(String),
    Array(Vec<Self>),
    Object(Object),
}

impl Value {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    fn get(&self, name: &str) -> Option<&Self> {
        match self {
            Self::Object(fields) => fields.get(name),
            _ => None,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Contract {
    name: String,
    version: u32,
    methods: BTreeMap<String, Value>,
}

pub(crate) fn parse(body: &[u8]) -> Result<Contract> {
    Contract::from_hello(read(body)?)
}

fn bounded(body: &[u8]) -> Result<()> {
    if body.len() > MAX_BODY {
        return Err(invalid("handshake exceeds frame limit"));
    }
    Ok(())
}

impl Contract {
    fn from_hello(mut value: Value) -> Result<Self> {
        fields(&value, &["kind", "protocol", "contract"])?;
        if field(&value, "kind")?.as_str() != Some("hello")
            || number(field(&value, "protocol")?)? != 2
        {
            return Err(invalid("expected a protocol 2 hello"));
        }
        Self::new(take(&mut value, "contract")?)
    }

    pub(crate) fn from_json(body: &[u8]) -> Result<Self> {
        Self::new(read(body)?)
    }

    fn new(mut value: Value) -> Result<Self> {
        fields(&value, &["name", "version", "methods"])?;
        let name = text(field(&value, "name")?)?.to_owned();
        let version = number(field(&value, "version")?)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || version == 0
        {
            return Err(invalid("invalid library identity"));
        }
        let mut methods = BTreeMap::new();
        let Value::Array(declared) = take(&mut value, "methods")? else {
            return Err(invalid("expected method array"));
        };
        for mut method in declared {
            fields(&method, &["name", "params", "output"])?;
            let name = identifier(field(&method, "name")?)?.to_owned();
            normalize_fields(field_mut(&mut method, "params")?, 0)?;
            shape(field_mut(&mut method, "output")?, 0)?;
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
            *slot = *indices.get(name).ok_or_else(missing)?;
        }
        Ok(result)
    }
}

fn missing() -> std::io::Error {
    invalid("unexpected or missing handshake field")
}

fn fields(value: &Value, names: &[&str]) -> Result<()> {
    match value {
        Value::Object(fields)
            if fields.len() == names.len() && names.iter().all(|key| fields.contains_key(*key)) =>
        {
            Ok(())
        }
        _ => Err(missing()),
    }
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a Value> {
    value.get(name).ok_or_else(missing)
}

fn field_mut<'a>(value: &'a mut Value, name: &str) -> Result<&'a mut Value> {
    match value {
        Value::Object(fields) => fields.get_mut(name).ok_or_else(missing),
        _ => Err(missing()),
    }
}

fn take(value: &mut Value, name: &str) -> Result<Value> {
    Ok(std::mem::replace(field_mut(value, name)?, Value::Null))
}

fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .ok_or_else(|| invalid("expected handshake text"))
}

fn number(value: &Value) -> Result<u32> {
    match value {
        Value::Number(number) => Ok(*number),
        _ => Err(invalid("expected handshake u32")),
    }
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

fn list(value: &mut Value) -> Result<&mut [Value]> {
    match value {
        Value::Array(values) => Ok(values),
        _ => Err(invalid("expected handshake array")),
    }
}

fn sort(values: &mut [Value], name: impl Fn(&Value) -> Option<&str>) -> Result<()> {
    values.sort_unstable_by(|left, right| name(left).cmp(&name(right)));
    if values
        .windows(2)
        .any(|pair| name(&pair[0]) == name(&pair[1]))
    {
        return Err(invalid("duplicate handshake name"));
    }
    Ok(())
}

fn named(value: &Value) -> Option<&str> {
    value.get("name").and_then(Value::as_str)
}

fn normalize_fields(value: &mut Value, depth: usize) -> Result<()> {
    let values = list(value)?;
    for item in &mut *values {
        fields(item, &["name", "ty"])?;
        identifier(field(item, "name")?)?;
        shape(field_mut(item, "ty")?, depth + 1)?;
    }
    sort(values, named)
}

fn shape(value: &mut Value, depth: usize) -> Result<()> {
    if depth >= 64 {
        return Err(invalid("handshake schema nesting limit exceeded"));
    }
    let tag = text(field(value, "kind")?)?;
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
    let value = field_mut(value, "shape")?;
    match tag.as_str() {
        "vec" | "map" => shape(value, depth + 1),
        "option"
            if !matches!(
                value.get("kind").and_then(Value::as_str),
                Some("unit" | "option")
            ) =>
        {
            shape(value, depth + 1)
        }
        "array" => {
            fields(value, &["element", "len"])?;
            if number(field(value, "len")?)? > 32 {
                return Err(invalid("wire array limit exceeded"));
            }
            shape(field_mut(value, "element")?, depth + 1)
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
            sort(items, Value::as_str)
        }
        "union" => {
            let items = list(value)?;
            let mut tagged = false;
            for variant in &mut *items {
                fields(variant, &["name", "payload"])?;
                identifier(field(variant, "name")?)?;
                let payload = field_mut(variant, "payload")?;
                if *payload != Value::Null {
                    tagged = true;
                    shape(payload, depth + 1)?;
                }
            }
            if !tagged {
                return Err(invalid("wire union requires a payload variant"));
            }
            sort(items, named)
        }
        _ => Err(invalid("invalid or unsupported wire shape")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"kind":"hello","protocol":2,"contract":{"name":"math","version":1,"methods":[{"name":"z","params":[{"name":"n","ty":{"kind":"u64"}}],"output":{"kind":"unit"}},{"name":"a","params":[],"output":{"kind":"unit"}}]}}"#;

    fn differential(body: &[u8], accepts: bool) {
        let standard = standard::read(body).and_then(Contract::from_hello);
        let micro = micro::read(body).and_then(Contract::from_hello);
        assert_eq!(standard.is_ok(), accepts, "standard: {standard:?}");
        assert_eq!(micro.is_ok(), accepts, "micro: {micro:?}");
        if accepts {
            assert_eq!(standard.unwrap(), micro.unwrap());
        }
    }

    #[test]
    fn both_readers_match_historical_hello_and_all_wire_shapes() {
        const HISTORY: &str =
            include_str!("../../../examples/portable/tests/fixtures/history-v1.json");
        differential(HISTORY.as_bytes(), true);
        differential(
            include_bytes!("../../../examples/lite/tests/fixtures/hello.json"),
            true,
        );
        differential(
            include_bytes!("../../../examples/lite/tests/fixtures/hello-escaped.json"),
            true,
        );
        differential(
            include_bytes!("../../../examples/lite/tests/fixtures/hello-duplicate.json"),
            false,
        );
        differential(GOOD.as_bytes(), true);
        let escaped = GOOD
            .replace("protocol", "pr\\u006Ftocol")
            .replace("math", "\\u006Dath")
            .replace("\"z\"", "\"\\u007a\"")
            .replace("u64", "u\\u00364")
            .replace("\"version\":1", "\"version\":4294967295");
        differential(format!(" \r\n\t{escaped}\r\n").as_bytes(), true);

        for kind in [
            "unit", "bool", "string", "bytes", "i8", "i16", "i32", "i64", "u8", "u16", "u32",
            "u64", "f32", "f64",
        ] {
            differential(
                GOOD.replace("\"u64\"", &format!("\"{kind}\"")).as_bytes(),
                true,
            );
        }
        for shape in [
            r#"{"kind":"vec","shape":{"kind":"u64"}}"#,
            r#"{"kind":"option","shape":{"kind":"string"}}"#,
            r#"{"kind":"map","shape":{"kind":"bytes"}}"#,
            r#"{"kind":"array","shape":{"element":{"kind":"f64"},"len":0}}"#,
            r#"{"kind":"array","shape":{"element":{"kind":"f64"},"len":32}}"#,
            r#"{"kind":"record","shape":[{"name":"z","ty":{"kind":"unit"}},{"name":"a","ty":{"kind":"i8"}}]}"#,
            r#"{"kind":"enum","shape":["Zulu","Alpha"]}"#,
            r#"{"kind":"tuple","shape":[{"kind":"bool"},{"kind":"unit"}]}"#,
            r#"{"kind":"union","shape":[{"name":"Some","payload":{"kind":"u64"}},{"name":"None","payload":null}]}"#,
        ] {
            differential(GOOD.replace(r#"{"kind":"u64"}"#, shape).as_bytes(), true);
        }
    }

    #[test]
    fn both_readers_fail_closed_on_invalid_json_and_schema_without_panicking() {
        for malformed in [
            "",
            "{}",
            "[]",
            "null",
            "12",
            r#"{"kind":"hello","protocol":2,"contract":null}"#,
            r#"{"kind":"hello","protocol":2,"contract":{"name":"good","version":1,"methods":[0]}}"#,
        ] {
            differential(malformed.as_bytes(), false);
        }
        for number in [
            "-0",
            "-1",
            "00",
            "01",
            "1.0",
            "1e0",
            "+1",
            "4294967296",
            "1_0",
            "18446744073709551616",
            "true",
            "null",
        ] {
            differential(
                GOOD.replace("\"version\":1", &format!("\"version\":{number}"))
                    .as_bytes(),
                false,
            );
        }
        for shape in [
            "[]",
            "null",
            "4",
            "\"kind\"",
            "{}",
            r#"{"kind":[]}"#,
            r#"{"kind":"vec","shape":[]}"#,
            r#"{"kind":"option","shape":null}"#,
            r#"{"kind":"array","shape":{"len":1}}"#,
            r#"{"kind":"union","shape":[{"name":"Only","payload":[]}]}"#,
        ] {
            differential(GOOD.replace(r#"{"kind":"u64"}"#, shape).as_bytes(), false);
        }
        for malformed in [
            GOOD.replace("\"protocol\":2", "\"protocol\":2,\"pr\\u006ftocol\":2"),
            GOOD.replace("\"name\":\"z\"", "\"name\":\"z\",\"n\\u0061me\":\"z\""),
            GOOD.replace("\"math\"", "\"m\\u00E9\""),
            GOOD.replace("\"math\"", "\"m\\uD800\""),
            GOOD.replace("\"math\"", "\"m\\uD834\\uDD1E\""),
            GOOD.replace("\"math\"", "\"m\\u0Z00\""),
            GOOD.replace("\"math\"", "\"m\\u0000\""),
            GOOD.replace("\"math\"", "\"m\\n\""),
            GOOD.replace("\"math\"", "\"m\n\""),
            GOOD.replace("\"math\"", "\"mé\""),
            GOOD.replace("\"math\"", "\"m\\/a\""),
            GOOD.replace("\"params\":[]", "\"params\":[null,]"),
            GOOD.replace("\"params\":[]", "\"params\":[{}]"),
            GOOD.replace("\"protocol\":2,", "\"protocol\" 2,"),
            GOOD.replace("\"protocol\":2,", "\"protocol\":2"),
            GOOD.replace("\"version\":1,", "\"version\":1,,"),
            GOOD.replace("\"protocol\":2", "\"protocol\":2,\"extra\":42"),
            GOOD.to_owned() + " null",
        ] {
            differential(malformed.as_bytes(), false);
        }
        let mut bad_utf8 = GOOD.as_bytes().to_vec();
        bad_utf8[2] = 0xff;
        differential(&bad_utf8, false);
        for offset in 0..GOOD.len() {
            differential(&GOOD.as_bytes()[..offset], false);
        }
    }

    #[test]
    fn both_readers_enforce_wire_size_and_json_container_depth() {
        let mut body = GOOD.as_bytes().to_vec();
        body.resize(MAX_BODY, b' ');
        differential(&body, true);
        body.push(b' ');
        differential(&body, false);

        let nested = |depth| format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
        for depth in [126, 127, 128, 129, 2048] {
            let body = nested(depth);
            assert_eq!(micro::read(body.as_bytes()).is_ok(), depth < 128);
            assert_eq!(standard::read(body.as_bytes()).is_ok(), depth < 128);
        }
    }

    #[test]
    fn validates_all_signatures_and_rejects_duplicate_keys_and_bad_shapes() {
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
