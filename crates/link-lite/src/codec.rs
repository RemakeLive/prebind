use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Write};

use crate::{frame_limit::MAX_BODY, invalid, Bytes, Date, Duration, Result, Timestamp, Uuid};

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
    fn byte(&mut self, byte: u8) -> Result<()> {
        self.write_all(&[byte])
    }

    fn tagged<const N: usize>(&mut self, tag: u8, data: [u8; N]) -> Result<()> {
        self.byte(tag)?;
        self.write_all(&data)
    }

    fn sized(&mut self, len: usize, fixed: Option<(u32, u8)>, tags: [u8; 3]) -> Result<()> {
        let len = length(len)?;
        if let Some((limit, base)) = fixed {
            if len < limit {
                return self.byte(base | len as u8);
            }
        }
        if tags[0] != 0 && len <= u8::MAX.into() {
            self.tagged(tags[0], [len as u8])
        } else if len <= u16::MAX.into() {
            self.tagged(tags[1], (len as u16).to_be_bytes())
        } else {
            self.tagged(tags[2], len.to_be_bytes())
        }
    }

    pub fn array(&mut self, len: usize) -> Result<()> {
        self.sized(len, Some((16, 0x90)), [0, 0xdc, 0xdd])
    }

    pub fn map(&mut self, len: usize) -> Result<()> {
        self.sized(len, Some((16, 0x80)), [0, 0xde, 0xdf])
    }

    pub fn text(&mut self, value: &str) -> Result<()> {
        self.sized(value.len(), Some((32, 0xa0)), [0xd9, 0xda, 0xdb])?;
        self.write_all(value.as_bytes())
    }

    pub fn bytes(&mut self, value: &[u8]) -> Result<()> {
        self.sized(value.len(), None, [0xc4, 0xc5, 0xc6])?;
        self.write_all(value)
    }

    fn uint(&mut self, value: u64) -> Result<()> {
        if value <= 0x7f {
            self.byte(value as u8)
        } else if let Ok(n) = u8::try_from(value) {
            self.tagged(0xcc, [n])
        } else if let Ok(n) = u16::try_from(value) {
            self.tagged(0xcd, n.to_be_bytes())
        } else if let Ok(n) = u32::try_from(value) {
            self.tagged(0xce, n.to_be_bytes())
        } else {
            self.tagged(0xcf, value.to_be_bytes())
        }
    }

    fn sint(&mut self, value: i64) -> Result<()> {
        if let Ok(n) = u64::try_from(value) {
            self.uint(n)
        } else if value >= -32 {
            self.byte(value as u8)
        } else if let Ok(n) = i8::try_from(value) {
            self.tagged(0xd0, n.to_be_bytes())
        } else if let Ok(n) = i16::try_from(value) {
            self.tagged(0xd1, n.to_be_bytes())
        } else if let Ok(n) = i32::try_from(value) {
            self.tagged(0xd2, n.to_be_bytes())
        } else {
            self.tagged(0xd3, value.to_be_bytes())
        }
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
    #[cfg(any(feature = "standard-hello", feature = "micro", test))]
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
                writer.$write((*self).into())
            }
            fn decode(reader: &mut Reader<'_>) -> Result<Self> {
                Self::try_from(reader.integer()?).map_err(|_| bad())
            }
        }
    )+};
}

ints!(sint; i8, i16, i32, i64);
ints!(uint; u8, u16, u32, u64);

macro_rules! floats {
    ($($name:ident : $tag:literal),+) => {$(
        impl Wire for $name {
            fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
                if !self.is_finite() { return Err(input("wire floats must be finite")); }
                writer.tagged($tag, self.to_be_bytes())
            }
            fn decode(reader: &mut Reader<'_>) -> Result<Self> {
                if reader.byte()? != $tag { return Err(bad()); }
                let value = Self::from_be_bytes(reader.fixed()?);
                value.is_finite().then_some(value).ok_or_else(bad)
            }
        }
    )+};
}

floats!(f32:0xca, f64:0xcb);

impl Wire for bool {
    fn encode(&self, writer: &mut Writer<'_>) -> Result<()> {
        writer.byte(if *self { 0xc3 } else { 0xc2 })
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
        writer.byte(0xc0)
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
    use serde::{Serialize, Serializer};

    #[test]
    fn deterministic_nested_values_round_trip_and_refuse_truncation_and_trailing_values() {
        let mut state = 0x5a_u64;
        for count in 0..160 {
            let mut value = BTreeMap::new();
            for i in 0..count % 9 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                value.insert(
                    format!("entrée {i}"),
                    (state as i64, Some(Bytes(state.to_le_bytes().to_vec()))),
                );
            }
            let mut data = Vec::new();
            value.encode(&mut Writer(&mut data)).unwrap();
            assert_eq!(
                check::<BTreeMap<String, (i64, Option<Bytes>)>>(&data).unwrap(),
                value
            );
            for offset in 0..data.len() {
                assert!(check::<BTreeMap<String, (i64, Option<Bytes>)>>(&data[..offset]).is_err());
            }
            data.push(0xc0);
            assert!(check::<BTreeMap<String, (i64, Option<Bytes>)>>(&data).is_err());
        }
    }

    fn conforms<T: Wire, S: Serialize + ?Sized>(value: T, reference: &S) {
        let expected = rmp_serde::to_vec_named(reference).unwrap();
        let mut actual = Vec::new();
        value.encode(&mut Writer(&mut actual)).unwrap();
        assert_eq!(actual, expected);
        assert!(check::<T>(&actual).is_ok());
    }

    struct Blob<'a>(&'a [u8]);

    impl Serialize for Blob<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
            serializer.serialize_bytes(self.0)
        }
    }

    #[test]
    fn canonical_scalars_match_reference_at_integer_cutoffs() {
        for value in [
            0_u64,
            127,
            128,
            255,
            256,
            65_535,
            65_536,
            u32::MAX.into(),
            u64::from(u32::MAX) + 1,
            u64::MAX,
        ] {
            conforms(value, &value);
        }
        for value in [
            i64::MIN,
            i64::from(i32::MIN) - 1,
            i32::MIN.into(),
            -32769,
            -32768,
            -129,
            -128,
            -33,
            -32,
            -1,
            0,
            127,
            128,
            255,
            256,
            65_535,
            65_536,
            u32::MAX.into(),
            i64::from(u32::MAX) + 1,
            i64::MAX,
        ] {
            conforms(value, &value);
        }
        for value in [f32::MIN, -0.0, 0.0, 0.125, f32::MAX] {
            conforms(value, &value);
        }
        for value in [f64::MIN, -0.0, 0.0, 0.125, f64::MAX] {
            conforms(value, &value);
        }
        conforms(false, &false);
        conforms(true, &true);
        conforms((), &());
    }

    #[test]
    fn canonical_containers_match_reference_at_length_cutoffs() {
        for len in [0, 15, 16, 31, 32, 255, 256, 65_535, 65_536] {
            let value = "é".repeat(len / 2) + if len % 2 == 1 { "x" } else { "" };
            conforms(value.clone(), &value);
            let value = vec![0xff; len];
            conforms(Bytes(value.clone()), &Blob(&value));
        }
        for len in [0, 15, 16, 65_535, 65_536] {
            let list = vec![0_i8; len];
            conforms(list.clone(), &list);
            let map: BTreeMap<String, u8> = (0..len).map(|i| (i.to_string(), 255)).collect();
            conforms(map.clone(), &map);
        }
        let mixed = (
            [7_u8, 99],
            Some(-33_i32),
            None::<String>,
            Ok::<_, String>(0.125_f64),
        );
        conforms(mixed.clone(), &mixed);
        let domain = Err::<u8, _>("domain".to_owned());
        conforms(domain.clone(), &domain);
    }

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
