use std::collections::BTreeSet;

use crate::{contract::invalid, Result, Type};

pub(super) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len).ok_or_else(bad)?;
        self.0 = rest;
        Ok(head)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("exact length"))
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.fixed::<1>()?[0])
    }

    fn len(&mut self, marker: u8, tags: [u8; 3]) -> Result<usize> {
        let len = match marker {
            m if m == tags[0] => u32::from(self.byte()?),
            m if m == tags[1] => u32::from(u16::from_be_bytes(self.fixed()?)),
            m if m == tags[2] => u32::from_be_bytes(self.fixed()?),
            _ => return Err(bad()),
        };
        Ok(len as usize)
    }

    pub fn array(&mut self) -> Result<usize> {
        let tag = self.byte()?;
        let size = match tag {
            0x90..=0x9f => usize::from(tag & 0xf),
            0xdc => usize::from(u16::from_be_bytes(self.fixed()?)),
            0xdd => u32::from_be_bytes(self.fixed()?) as usize,
            _ => return Err(bad()),
        };
        (size <= self.0.len()).then_some(size).ok_or_else(bad)
    }

    fn map(&mut self) -> Result<usize> {
        let size = match self.byte()? {
            tag @ 0x80..=0x8f => usize::from(tag & 0xf),
            0xde => usize::from(u16::from_be_bytes(self.fixed()?)),
            0xdf => u32::from_be_bytes(self.fixed()?) as usize,
            _ => return Err(bad()),
        };
        (size <= self.0.len() / 2).then_some(size).ok_or_else(bad)
    }

    pub(super) fn text(&mut self) -> Result<&'a str> {
        let tag = self.byte()?;
        let size = match tag {
            0xa0..=0xbf => usize::from(tag & 0x1f),
            _ => self.len(tag, [0xd9, 0xda, 0xdb])?,
        };
        std::str::from_utf8(self.take(size)?).map_err(|_| bad())
    }

    pub(super) fn bytes(&mut self) -> Result<&'a [u8]> {
        let tag = self.byte()?;
        let size = self.len(tag, [0xc4, 0xc5, 0xc6])?;
        self.take(size)
    }

    fn integer(&mut self) -> Result<i128> {
        Ok(match self.byte()? {
            pos @ 0..=0x7f => pos.into(),
            neg @ 0xe0..=0xff => (neg as i8).into(),
            0xcc => self.byte()?.into(),
            0xcd => u16::from_be_bytes(self.fixed()?).into(),
            0xce => u32::from_be_bytes(self.fixed()?).into(),
            0xcf => u64::from_be_bytes(self.fixed()?).into(),
            0xd0 => (self.byte()? as i8).into(),
            0xd1 => i16::from_be_bytes(self.fixed()?).into(),
            0xd2 => i32::from_be_bytes(self.fixed()?).into(),
            0xd3 => i64::from_be_bytes(self.fixed()?).into(),
            _ => return Err(bad()),
        })
    }

    // Recursion follows an already normalized, depth-limited schema, not
    // arbitrary packet nesting. Container lengths must fit in the input.
    pub fn value(&mut self, ty: &Type) -> Result<()> {
        let valid = match ty {
            Type::Invalid => false,
            Type::Unit => self.byte()? == 0xc0,
            Type::Bool => matches!(self.byte()?, 0xc2 | 0xc3),
            Type::String => {
                self.text()?;
                true
            }
            Type::Bytes => {
                self.bytes()?;
                true
            }
            Type::I8 => i8::try_from(self.integer()?).is_ok(),
            Type::I16 => i16::try_from(self.integer()?).is_ok(),
            Type::I32 => i32::try_from(self.integer()?).is_ok(),
            Type::I64 => i64::try_from(self.integer()?).is_ok(),
            Type::U8 => u8::try_from(self.integer()?).is_ok(),
            Type::U16 => u16::try_from(self.integer()?).is_ok(),
            Type::U32 => u32::try_from(self.integer()?).is_ok(),
            Type::U64 => u64::try_from(self.integer()?).is_ok(),
            Type::F32 => self.byte()? == 0xca && f32::from_be_bytes(self.fixed()?).is_finite(),
            Type::F64 => self.byte()? == 0xcb && f64::from_be_bytes(self.fixed()?).is_finite(),
            Type::Option(inner) => {
                if self.0.first() == Some(&0xc0) {
                    self.byte()?;
                } else {
                    self.value(inner)?;
                }
                true
            }
            Type::Enum(variants) => {
                let name = self.text()?;
                variants
                    .binary_search_by(|variant| variant.as_str().cmp(name))
                    .is_ok()
            }
            Type::Union(variants) => {
                let has_payload = matches!(self.0.first(), Some(0x80..=0x8f | 0xde | 0xdf));
                if has_payload && self.map()? != 1 {
                    return Err(bad());
                }
                let name = self.text()?;
                let index = variants
                    .binary_search_by(|variant| variant.name.as_str().cmp(name))
                    .map_err(|_| bad())?;
                match (&variants[index].payload, has_payload) {
                    (None, false) => true,
                    (Some(payload), true) => {
                        self.value(payload)?;
                        true
                    }
                    _ => false,
                }
            }
            Type::Tuple(items) => {
                if self.array()? != items.len() {
                    return Err(bad());
                }
                for item in items {
                    self.value(item)?;
                }
                true
            }
            Type::Array { element, len } => {
                if self.array()? != *len as usize {
                    return Err(bad());
                }
                for _ in 0..*len {
                    self.value(element)?;
                }
                true
            }
            Type::Vec(inner) => {
                for _ in 0..self.array()? {
                    self.value(inner)?;
                }
                true
            }
            Type::Map(inner) => {
                let mut keys = BTreeSet::new();
                for _ in 0..self.map()? {
                    if !keys.insert(self.text()?) {
                        return Err(bad());
                    }
                    self.value(inner)?;
                }
                true
            }
            Type::Record(fields) => {
                if self.map()? != fields.len() {
                    return Err(bad());
                }
                let mut seen = 0u64;
                let mut large = if fields.len() > 64 {
                    vec![false; fields.len()]
                } else {
                    Vec::new()
                };
                for _ in fields {
                    let name = self.text()?;
                    let index = fields
                        .binary_search_by(|field| field.name.as_str().cmp(name))
                        .map_err(|_| bad())?;
                    let duplicate = if large.is_empty() {
                        let bit = 1 << index;
                        let duplicate = seen & bit != 0;
                        seen |= bit;
                        duplicate
                    } else {
                        std::mem::replace(&mut large[index], true)
                    };
                    if duplicate {
                        return Err(bad());
                    }
                    self.value(&fields[index].ty)?;
                }
                true
            }
        };
        valid.then_some(()).ok_or_else(bad)
    }

    pub fn end(self) -> Result<()> {
        self.0
            .is_empty()
            .then_some(())
            .ok_or_else(|| invalid("trailing bytes in MessagePack payload"))
    }
}

fn bad() -> std::io::Error {
    invalid("MessagePack value does not match its wire schema")
}
