use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Write};

use crate::{invalid, process::MAX_BODY, Bytes, Date, Duration, Result, Timestamp, Uuid};

pub struct Writer<'a>(pub(crate) &'a mut Vec<u8>);

impl Write for Writer<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        if bytes.len() > MAX_BODY - self.0.len() {
            return Err(input("encoded frame exceeds 1 MiB"));
        }
        let needed = self.0.len() + bytes.len();
        if needed > self.0.capacity() {
            let target = needed
                .max(self.0.capacity().saturating_mul(2))
                .min(MAX_BODY);
            self.0.reserve_exact(target - self.0.len());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

fn length(len: usize) -> Result<u32> {
    if len > MAX_BODY {
        Err(input("encoded container exceeds frame limit"))
    } else {
        Ok(len as u32)
    }
}

impl Writer<'_> {
    pub fn array(&mut self, len: usize) -> Result<()> {
        rmp::encode::write_array_len(self, length(len)?)?;
        Ok(())
    }

    pub fn map(&mut self, len: usize) -> Result<()> {
        rmp::encode::write_map_len(self, length(len)?)?;
        Ok(())
    }

    pub fn text(&mut self, value: &str) -> Result<()> {
        length(value.len())?;
        Ok(rmp::encode::write_str(self, value)?)
    }

    pub fn bytes(&mut self, value: &[u8]) -> Result<()> {
        length(value.len())?;
        Ok(rmp::encode::write_bin(self, value)?)
    }

    pub fn batch(&mut self, count: usize) -> Result<()> {
        if count > crate::MAX_BATCH {
            return Err(input("typed batch exceeds limit"));
        }
        self.array(count)
    }
}

pub struct Reader<'a> {
    data: &'a [u8],
    budget: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            budget: 16 * crate::MAX_FRAME,
        }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.data.split_at_checked(len).ok_or_else(bad)?;
        self.data = tail;
        Ok(head)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("exact length"))
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.fixed::<1>()?[0])
    }

    fn len(&mut self, tag: u8, tags: [u8; 3]) -> Result<usize> {
        Ok(match tag {
            n if n == tags[0] => usize::from(self.byte()?),
            n if n == tags[1] => usize::from(u16::from_be_bytes(self.fixed()?)),
            n if n == tags[2] => u32::from_be_bytes(self.fixed()?) as usize,
            _ => return Err(bad()),
        })
    }

    fn array(&mut self) -> Result<usize> {
        let len = match self.byte()? {
            tag @ 0x90..=0x9f => usize::from(tag & 0xf),
            0xdc => usize::from(u16::from_be_bytes(self.fixed()?)),
            0xdd => u32::from_be_bytes(self.fixed()?) as usize,
            _ => return Err(bad()),
        };
        (len <= self.data.len()).then_some(len).ok_or_else(bad)
    }

    fn map(&mut self) -> Result<usize> {
        let len = match self.byte()? {
            tag @ 0x80..=0x8f => usize::from(tag & 0xf),
            0xde => usize::from(u16::from_be_bytes(self.fixed()?)),
            0xdf => u32::from_be_bytes(self.fixed()?) as usize,
            _ => return Err(bad()),
        };
        (len <= self.data.len() / 2).then_some(len).ok_or_else(bad)
    }

    pub fn array_exact(&mut self, len: usize) -> Result<()> {
        (self.array()? == len).then_some(()).ok_or_else(bad)
    }

    pub fn map_exact(&mut self, len: usize) -> Result<()> {
        (self.map()? == len).then_some(()).ok_or_else(bad)
    }

    pub fn text(&mut self) -> Result<&'a str> {
        let tag = self.byte()?;
        let len = match tag {
            0xa0..=0xbf => usize::from(tag & 0x1f),
            _ => self.len(tag, [0xd9, 0xda, 0xdb])?,
        };
        std::str::from_utf8(self.take(len)?).map_err(|_| bad())
    }

    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let tag = self.byte()?;
        let len = self.len(tag, [0xc4, 0xc5, 0xc6])?;
        self.take(len)
    }

    pub fn end(&self) -> Result<()> {
        self.data
            .is_empty()
            .then_some(())
            .ok_or_else(|| invalid("trailing MessagePack bytes"))
    }

    pub fn tag(&mut self) -> Result<(bool, &'a str)> {
        let payload = matches!(self.data.first(), Some(0x80..=0x8f | 0xde | 0xdf));
        if payload {
            self.map_exact(1)?;
        }
        Ok((payload, self.text()?))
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

    fn spend(&mut self, bytes: usize) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(bytes)
            .ok_or_else(|| invalid("decoded allocation budget exceeded"))?;
        Ok(())
    }

    pub fn batch<T: Wire>(&mut self, count: usize) -> Result<Vec<T>> {
        self.array_exact(count)?;
        self.sequence(count)
    }

    fn sequence<T: Wire>(&mut self, count: usize) -> Result<Vec<T>> {
        self.spend(count.saturating_mul(size_of::<T>()))?;
        let mut values = Vec::new();
        values.try_reserve_exact(count).map_err(|_| bad())?;
        for _ in 0..count {
            values.push(T::decode(self)?);
        }
        Ok(values)
    }
}

/// Implemented by the SDK for primitives/containers and by the AOT generator for DTOs.
pub trait Wire: Sized {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()>;
    fn decode(reader: &mut Reader<'_>) -> Result<Self>;
}

pub fn bad() -> io::Error {
    invalid("MessagePack value does not match its wire schema")
}

fn input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

macro_rules! ints {
    ($write:ident; $($name:ident),+) => {$(
        impl Wire for $name {
            fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
                rmp::encode::$write(writer, (*self).into())?;
                Ok(())
            }
            fn decode(reader: &mut Reader<'_>) -> Result<Self> {
                Self::try_from(reader.integer()?).map_err(|_| bad())
            }
        }
    )+};
}

ints!(write_sint; i8, i16, i32, i64);
ints!(write_uint; u8, u16, u32, u64);

macro_rules! floats {
    ($($name:ident : $write:ident : $tag:literal),+) => {$(
        impl Wire for $name {
            fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
                if !self.is_finite() { return Err(input("wire floats must be finite")); }
                Ok(rmp::encode::$write(writer, *self)?)
            }
            fn decode(reader: &mut Reader<'_>) -> Result<Self> {
                if reader.byte()? != $tag { return Err(bad()); }
                let value = Self::from_be_bytes(reader.fixed()?);
                value.is_finite().then_some(value).ok_or_else(bad)
            }
        }
    )+};
}

floats!(f32:write_f32:0xca, f64:write_f64:0xcb);

impl Wire for bool {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        rmp::encode::write_bool(writer, *self)
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        match reader.byte()? {
            0xc2 => Ok(false),
            0xc3 => Ok(true),
            _ => Err(bad()),
        }
    }
}

impl Wire for () {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        rmp::encode::write_nil(writer)
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        (reader.byte()? == 0xc0).then_some(()).ok_or_else(bad)
    }
}

impl Wire for String {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        writer.text(self)
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        let text = reader.text()?;
        reader.spend(text.len())?;
        Ok(text.to_owned())
    }
}

impl Wire for Bytes {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        writer.bytes(self)
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        let bytes = reader.bytes()?;
        reader.spend(bytes.len())?;
        Ok(Self(bytes.to_vec()))
    }
}

impl<T: Wire> Wire for Option<T> {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        match self {
            Some(value) => value.encode(writer),
            None => ().encode(writer),
        }
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        if reader.data.first() == Some(&0xc0) {
            reader.byte()?;
            Ok(None)
        } else {
            Ok(Some(T::decode(reader)?))
        }
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        writer.array(self.len())?;
        self.iter().try_for_each(|value| value.encode(writer))
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        let count = reader.array()?;
        reader.sequence(count)
    }
}

impl<T: Wire, const N: usize> Wire for [T; N] {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        writer.array(N)?;
        self.iter().try_for_each(|value| value.encode(writer))
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        reader.array_exact(N)?;
        let mut elements: [Option<T>; N] = std::array::from_fn(|_| None);
        for element in &mut elements {
            *element = Some(T::decode(reader)?);
        }
        Ok(elements.map(|element| element.expect("filled array")))
    }
}

impl<T: Wire> Wire for BTreeMap<String, T> {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        writer.map(self.len())?;
        for (key, value) in self {
            key.encode(writer)?;
            value.encode(writer)?;
        }
        Ok(())
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        let count = reader.map()?;
        reader.spend(count.saturating_mul(size_of::<(String, T)>() + 2 * size_of::<usize>()))?;
        let mut output = Self::new();
        for _ in 0..count {
            let key = String::decode(reader)?;
            if output.insert(key, T::decode(reader)?).is_some() {
                return Err(bad());
            }
        }
        Ok(output)
    }
}

impl<T: Wire, E: Wire> Wire for std::result::Result<T, E> {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        writer.map(1)?;
        match self {
            Ok(value) => {
                writer.text("Ok")?;
                value.encode(writer)
            }
            Err(error) => {
                writer.text("Err")?;
                error.encode(writer)
            }
        }
    }
    fn decode(reader: &mut Reader<'_>) -> Result<Self> {
        match reader.tag()? {
            (true, "Ok") => Ok(Ok(T::decode(reader)?)),
            (true, "Err") => Ok(Err(E::decode(reader)?)),
            _ => Err(bad()),
        }
    }
}

macro_rules! tuples {
    ($($n:literal $($ty:ident : $idx:tt),+);+) => {$(
        impl<$($ty: Wire),+> Wire for ($($ty,)+) {
            fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
                writer.array($n)?;
                $(self.$idx.encode(writer)?;)+
                Ok(())
            }
            fn decode(reader: &mut Reader<'_>) -> Result<Self> {
                reader.array_exact($n)?;
                Ok(($($ty::decode(reader)?,)+))
            }
        }
    )+};
}

tuples!(
    1 A:0;
    2 A:0,B:1;
    3 A:0,B:1,C:2;
    4 A:0,B:1,C:2,D:3;
    5 A:0,B:1,C:2,D:3,E:4;
    6 A:0,B:1,C:2,D:3,E:4,F:5;
    7 A:0,B:1,C:2,D:3,E:4,F:5,G:6;
    8 A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7;
    9 A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8;
    10 A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8,J:9;
    11 A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8,J:9,K:10;
    12 A:0,B:1,C:2,D:3,E:4,F:5,G:6,H:7,I:8,J:9,K:10,L:11
);

macro_rules! scalars {
    ($($name:ident),+) => {$(
        impl Wire for $name {
            fn encode(&self, writer: &mut Writer<'_>) -> Result<()> { self.0.encode(writer) }
            fn decode(reader: &mut Reader<'_>) -> Result<Self> { Ok(Self(Wire::decode(reader)?)) }
        }
    )+};
}

scalars!(Uuid, Date, Timestamp, Duration);

#[cfg(test)]
mod tests {
    use super::*;

    fn check<T: Wire>(body: &[u8]) -> Result<T> {
        let mut r = Reader::new(body);
        let value = T::decode(&mut r)?;
        r.end()?;
        Ok(value)
    }

    #[test]
    fn rejects_malformed_messagepack() {
        assert!(check::<Vec<u64>>(&[0xdd, 0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(check::<[u8; 2]>(&[0x91, 0]).is_err());
        assert!(check::<BTreeMap<String, u8>>(&[0x82, 0xa1, b'a', 1, 0xa1, b'a', 2]).is_err());
        assert!(check::<BTreeMap<String, u8>>(&[0xdf, 0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(check::<u8>(&[0xcd, 1, 0]).is_err());
        assert!(check::<u8>(&[0xff]).is_err());
        assert!(check::<u8>(&[0, 0]).is_err());
        assert!(check::<f32>(&[0xca, 0x7f, 0x80, 0, 0]).is_err());
        assert!(check::<f64>(&[0xca, 0, 0, 0, 0]).is_err());
        assert!(check::<String>(&[0xa1, 0xff]).is_err());
        assert!(check::<String>(&[0xc4, 0]).is_err());
        assert!(check::<Bytes>(&[0xa0]).is_err());
        assert!(check::<crate::Outcome<u64, ()>>(&[0xa3, b'E', b'r', b'r']).is_err());
        assert!(
            check::<crate::Outcome<u64, ()>>(&[0x81, 0xa3, b'E', b'r', b'r', 0xc0])
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn limits_decoded_expansion_and_request_encoding() {
        let mut body = vec![0xdd, 0, 0x0c, 0, 0];
        body.resize(5 + 0xc0000, 0xa0);
        assert!(check::<Vec<String>>(&body)
            .unwrap_err()
            .to_string()
            .contains("allocation budget"));
        let mut frame = vec![0; MAX_BODY - 1];
        assert!(Writer(&mut frame).text("large").is_err());
        assert!(Writer(&mut frame).batch(crate::MAX_BATCH + 1).is_err());
    }
}
