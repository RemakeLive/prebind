use std::any::TypeId;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};

use serde::{Deserialize, Serialize};

use crate::{Result, Value};

const MAX_SCHEMA_DEPTH: usize = 64;

thread_local! {
    static SCHEMA_PATH: RefCell<Vec<TypeId>> = const { RefCell::new(Vec::new()) };
}

#[doc(hidden)]
pub fn dto_schema<T: 'static>(schema: impl FnOnce() -> Type) -> Type {
    struct Entry;
    impl Drop for Entry {
        fn drop(&mut self) {
            SCHEMA_PATH.with(|path| path.borrow_mut().pop());
        }
    }

    let current = TypeId::of::<T>();
    let entered = SCHEMA_PATH.with(|path| {
        let mut path = path.borrow_mut();
        if path.len() >= MAX_SCHEMA_DEPTH || path.contains(&current) {
            return false;
        }
        path.push(current);
        true
    });
    if !entered {
        return Type::Invalid;
    }
    let _entry = Entry;
    schema()
}

/// A service's wire identity and structural method descriptors.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub name: String,
    pub version: u32,
    pub methods: Vec<Method>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Method {
    pub name: String,
    pub params: Vec<Field>,
    pub output: Type,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub ty: Type,
}

/// Schema for owned JSON values. Record and argument field order is canonicalized
/// by name; unit is `null`, and optional values use `null` for absence.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    content = "shape",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Type {
    /// Sentinel produced by recursive DTO description; never a valid wire type.
    Invalid,
    Unit,
    Bool,
    String,
    Bytes,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Vec(Box<Type>),
    Option(Box<Type>),
    Map(Box<Type>),
    Record(Vec<Field>),
    Enum(Vec<String>),
}

/// Structural description of a wire type. Implementations must match its Serde shape.
pub trait LinkType: Serialize + serde::de::DeserializeOwned {
    fn schema() -> Type;

    #[doc(hidden)]
    fn valid_wire_value(&self) -> bool {
        true
    }

    #[doc(hidden)]
    fn wire_null(&self) -> bool {
        false
    }
}

macro_rules! primitives {
    ($($ty:ty => $kind:ident),+ $(,)?) => {
        $(impl LinkType for $ty {
            fn schema() -> Type { Type::$kind }
        })+
    };
}

primitives! {
    bool => Bool, String => String,
    i8 => I8, i16 => I16, i32 => I32, i64 => I64,
    u8 => U8, u16 => U16, u32 => U32, u64 => U64
}

impl LinkType for () {
    fn schema() -> Type {
        Type::Unit
    }
    fn wire_null(&self) -> bool {
        true
    }
}

macro_rules! floats {
    ($($ty:ty => $kind:ident),+ $(,)?) => {
        $(impl LinkType for $ty {
            fn schema() -> Type { Type::$kind }
            fn valid_wire_value(&self) -> bool { self.is_finite() }
        })+
    };
}

floats!(f32 => F32, f64 => F64);

impl<T: LinkType> LinkType for Vec<T> {
    fn schema() -> Type {
        Type::Vec(Box::new(T::schema()))
    }
    fn valid_wire_value(&self) -> bool {
        self.iter().all(LinkType::valid_wire_value)
    }
}
impl<T: LinkType> LinkType for Option<T> {
    fn schema() -> Type {
        Type::Option(Box::new(T::schema()))
    }
    fn valid_wire_value(&self) -> bool {
        self.as_ref()
            .is_none_or(|value| !value.wire_null() && value.valid_wire_value())
    }
    fn wire_null(&self) -> bool {
        self.is_none()
    }
}
impl<T: LinkType> LinkType for BTreeMap<String, T> {
    fn schema() -> Type {
        Type::Map(Box::new(T::schema()))
    }
    fn valid_wire_value(&self) -> bool {
        self.values().all(LinkType::valid_wire_value)
    }
}

/// Implemented by the generated service adapter, not the provider trait itself.
pub trait Service {
    fn contract(&self) -> Contract;
    fn dispatch(&mut self, name: &str, args: Value) -> Result<Value>;

    #[doc(hidden)]
    fn supports_binary(&self) -> bool {
        false
    }

    #[doc(hidden)]
    fn dispatch_typed(
        &mut self,
        _name: &str,
        _request: crate::binary::BinaryRequest<'_>,
    ) -> Result<Vec<u8>> {
        Err(ErrorKind::Unsupported.into())
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit()))
}

fn unique<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    let mut seen = BTreeSet::new();
    names
        .into_iter()
        .all(|name| identifier(name) && seen.insert(name))
}

impl Contract {
    /// Rejects invalid names, zero versions, and duplicates; sorts method and field names.
    pub fn normalize(&mut self) -> Result<()> {
        if self.version == 0
            || self.name.is_empty()
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || !unique(self.methods.iter().map(|method| method.name.as_str()))
        {
            return Err(invalid("invalid contract identity or duplicate method"));
        }
        for method in &mut self.methods {
            normalize_fields(&mut method.params, 0)?;
            method.output.normalize(0)?;
        }
        self.methods.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }

    pub(crate) fn require(&self, mut expected: Self) -> Result<()> {
        expected.normalize()?;
        if self.name != expected.name || self.version != expected.version {
            return Err(invalid("contract name or major version mismatch"));
        }
        for method in expected.methods {
            match self.method(&method.name) {
                Some(actual) if actual == &method => {}
                Some(_) => return Err(invalid(format!("signature mismatch: {}", method.name))),
                None => return Err(invalid(format!("missing method: {}", method.name))),
            }
        }
        Ok(())
    }

    pub(crate) fn method(&self, name: &str) -> Option<&Method> {
        self.methods.iter().find(|method| method.name == name)
    }
}

fn normalize_fields(fields: &mut [Field], depth: usize) -> Result<()> {
    if !unique(fields.iter().map(|field| field.name.as_str())) {
        return Err(invalid("invalid or duplicate field"));
    }
    for field in fields.iter_mut() {
        field.ty.normalize(depth + 1)?;
    }
    fields.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(())
}

impl Type {
    fn normalize(&mut self, depth: usize) -> Result<()> {
        if depth >= MAX_SCHEMA_DEPTH {
            return Err(invalid("schema nesting limit exceeded"));
        }
        match self {
            Self::Invalid => Err(invalid("recursive or invalid wire type")),
            Self::Option(inner) if matches!(inner.as_ref(), Self::Unit | Self::Option(_)) => {
                Err(invalid("ambiguous nullable wire type"))
            }
            Self::Vec(inner) | Self::Option(inner) | Self::Map(inner) => inner.normalize(depth + 1),
            Self::Record(fields) => normalize_fields(fields, depth),
            Self::Enum(variants) => {
                if variants.is_empty() || !unique(variants.iter().map(String::as_str)) {
                    return Err(invalid("invalid or duplicate enum variant"));
                }
                variants.sort_unstable();
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn accepts(&self, value: &Value) -> bool {
        match self {
            Self::Invalid => false,
            Self::Unit => value.is_null(),
            Self::Bool => value.is_boolean(),
            Self::String => value.is_string(),
            Self::Bytes => value
                .as_str()
                .is_some_and(|value| base64_simd::STANDARD.check(value.as_bytes()).is_ok()),
            Self::I8 => value.as_i64().is_some_and(|n| i8::try_from(n).is_ok()),
            Self::I16 => value.as_i64().is_some_and(|n| i16::try_from(n).is_ok()),
            Self::I32 => value.as_i64().is_some_and(|n| i32::try_from(n).is_ok()),
            Self::I64 => value.as_i64().is_some(),
            Self::U8 => value.as_u64().is_some_and(|n| u8::try_from(n).is_ok()),
            Self::U16 => value.as_u64().is_some_and(|n| u16::try_from(n).is_ok()),
            Self::U32 => value.as_u64().is_some_and(|n| u32::try_from(n).is_ok()),
            Self::U64 => value.as_u64().is_some(),
            Self::F32 => value.as_f64().is_some_and(|n| (n as f32).is_finite()),
            Self::F64 => value.as_f64().is_some_and(f64::is_finite),
            Self::Vec(inner) => value
                .as_array()
                .is_some_and(|v| v.iter().all(|v| inner.accepts(v))),
            Self::Option(inner) => value.is_null() || inner.accepts(value),
            Self::Map(inner) => value
                .as_object()
                .is_some_and(|m| m.values().all(|v| inner.accepts(v))),
            Self::Record(fields) => accepts_fields(fields, value),
            Self::Enum(variants) => value
                .as_str()
                .is_some_and(|name| variants.iter().any(|v| v == name)),
        }
    }
}

pub(crate) fn accepts_fields(fields: &[Field], value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.len() == fields.len()
            && fields
                .iter()
                .all(|field| map.get(&field.name).is_some_and(|v| field.ty.accepts(v)))
    })
}
