use std::fmt;
use std::io::{self, ErrorKind};
use std::str::FromStr;
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{LinkType, Result, Type};

/// The 16 octets of a UUID in network order.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Uuid(pub [u8; 16]);

impl Uuid {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub const fn into_bytes(self) -> [u8; 16] {
        self.0
    }
}

impl From<[u8; 16]> for Uuid {
    fn from(bytes: [u8; 16]) -> Self {
        Self::from_bytes(bytes)
    }
}

impl From<Uuid> for [u8; 16] {
    fn from(uuid: Uuid) -> Self {
        uuid.into_bytes()
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().enumerate() {
            if matches!(index, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for Uuid {
    type Err = io::Error;

    fn from_str(value: &str) -> Result<Self> {
        let invalid = || input("expected a UUID in 8-4-4-4-12 hexadecimal form");
        if value.len() != 36 {
            return Err(invalid());
        }
        let mut result = [0; 16];
        let mut hex_index = 0;
        for (offset, byte) in value.bytes().enumerate() {
            if matches!(offset, 8 | 13 | 18 | 23) {
                if byte != b'-' {
                    return Err(invalid());
                }
                continue;
            }
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => return Err(invalid()),
            };
            let octet = &mut result[hex_index / 2];
            *octet = (*octet << 4) | digit;
            hex_index += 1;
        }
        Ok(Self(result))
    }
}

impl LinkType for Uuid {
    fn schema() -> Type {
        <[u8; 16]>::schema()
    }
}

/// Signed days since 1970-01-01, with no timezone or time-of-day component.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Date(pub i32);

impl Date {
    pub const fn from_days(days: i32) -> Self {
        Self(days)
    }

    pub const fn as_days(self) -> i32 {
        self.0
    }
}

/// Signed Unix milliseconds since 1970-01-01T00:00:00Z.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(pub i64);

impl Timestamp {
    pub const fn from_millis(millis: i64) -> Self {
        Self(millis)
    }

    pub const fn as_millis(self) -> i64 {
        self.0
    }
}

impl TryFrom<SystemTime> for Timestamp {
    type Error = io::Error;

    fn try_from(time: SystemTime) -> Result<Self> {
        let millis = match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => exact_millis(duration)? as i128,
            Err(before_epoch) => -(exact_millis(before_epoch.duration())? as i128),
        };
        i64::try_from(millis)
            .map(Self)
            .map_err(|_| input("Unix milliseconds outside the i64 range"))
    }
}

impl TryFrom<Timestamp> for SystemTime {
    type Error = io::Error;

    fn try_from(time: Timestamp) -> Result<Self> {
        let elapsed = StdDuration::from_millis(time.0.unsigned_abs());
        let time = if time.0 < 0 {
            UNIX_EPOCH.checked_sub(elapsed)
        } else {
            UNIX_EPOCH.checked_add(elapsed)
        };
        time.ok_or_else(|| input("timestamp outside the platform SystemTime range"))
    }
}

/// A nonnegative elapsed duration in whole milliseconds.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Duration(pub u64);

impl Duration {
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    pub const fn as_millis(self) -> u64 {
        self.0
    }
}

impl TryFrom<StdDuration> for Duration {
    type Error = io::Error;

    fn try_from(duration: StdDuration) -> Result<Self> {
        u64::try_from(exact_millis(duration)?)
            .map(Self)
            .map_err(|_| input("duration milliseconds outside the u64 range"))
    }
}

impl From<Duration> for StdDuration {
    fn from(duration: Duration) -> Self {
        Self::from_millis(duration.0)
    }
}

fn exact_millis(duration: StdDuration) -> Result<u128> {
    if !duration.subsec_nanos().is_multiple_of(1_000_000) {
        return Err(input("sub-millisecond precision is not representable"));
    }
    Ok(duration.as_millis())
}

fn input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

impl LinkType for Date {
    fn schema() -> Type {
        Type::I32
    }
}

impl LinkType for Timestamp {
    fn schema() -> Type {
        Type::I64
    }
}

impl LinkType for Duration {
    fn schema() -> Type {
        Type::U64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{binary, json, serde_json};

    #[test]
    fn uuid_uses_network_order_and_formats_canonically() -> Result<()> {
        let value = "00112233-4455-6677-8899-AABBCCDDEEFF".parse::<Uuid>()?;
        let bytes = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        assert_eq!(value.as_bytes(), &bytes);
        assert_eq!(<[u8; 16]>::from(value), bytes);
        assert_eq!(Uuid::from(bytes), value);
        assert_eq!(value.to_string(), "00112233-4455-6677-8899-aabbccddeeff");
        assert_eq!(value.to_string().parse::<Uuid>()?, value);
        for malformed in [
            "",
            " 00112233-4455-6677-8899-aabbccddeeff",
            "{00112233-4455-6677-8899-aabbccddeeff}",
            "00112233445566778899aabbccddeeff",
            "00112233+4455-6677-8899-aabbccddeeff",
            "00112233-4455-6677-8899-aabbccddeefg",
            "00112233-4455-6677-8899-aabbccddeé",
        ] {
            assert!(malformed.parse::<Uuid>().is_err(), "{malformed}");
        }
        Ok(())
    }

    #[test]
    fn timestamp_is_exact_on_both_sides_of_the_epoch() -> Result<()> {
        for millis in [-12_345, -1, 0, 1, 12_345] {
            let timestamp = Timestamp::from_millis(millis);
            let time = SystemTime::try_from(timestamp)?;
            assert_eq!(Timestamp::try_from(time)?.as_millis(), millis);
        }
        // Windows SystemTime has a 100 ns representation, unlike Linux.
        let fractional = StdDuration::from_micros(500);
        assert!(Timestamp::try_from(UNIX_EPOCH + fractional).is_err());
        assert!(Timestamp::try_from(UNIX_EPOCH - fractional).is_err());
        #[cfg(target_os = "linux")]
        {
            for millis in [i64::MIN, i64::MAX] {
                let timestamp = Timestamp(millis);
                assert_eq!(
                    Timestamp::try_from(SystemTime::try_from(timestamp)?)?,
                    timestamp
                );
            }
            let beyond = StdDuration::from_millis(i64::MIN.unsigned_abs() + 1);
            assert!(Timestamp::try_from(UNIX_EPOCH + beyond).is_err());
            assert!(Timestamp::try_from(UNIX_EPOCH - beyond).is_err());
            assert!(Timestamp::try_from(
                UNIX_EPOCH + StdDuration::from_millis(i64::MIN.unsigned_abs())
            )
            .is_err());
        }
        Ok(())
    }

    #[test]
    fn duration_is_exact_and_rejects_overflow() -> Result<()> {
        for millis in [0, 1, 1_025, u64::MAX] {
            let duration = Duration::from_millis(millis);
            assert_eq!(
                Duration::try_from(StdDuration::from(duration))?.as_millis(),
                millis
            );
        }
        assert!(Duration::try_from(StdDuration::from_nanos(999_999)).is_err());
        assert!(Duration::try_from(
            StdDuration::from_millis(u64::MAX) + StdDuration::from_millis(1)
        )
        .is_err());
        assert!(Duration::try_from(StdDuration::MAX).is_err());
        Ok(())
    }

    #[test]
    fn json_and_messagepack_use_only_the_structural_wire_values() -> Result<()> {
        fn same<T: LinkType + PartialEq + fmt::Debug, W: LinkType>(
            semantic: T,
            raw: W,
        ) -> Result<()> {
            let bytes = binary::encode_value(&semantic, 256)?;
            assert_eq!(bytes, binary::encode_value(&raw, 256)?);
            assert_eq!(semantic, binary::decode_value(&bytes, 256)?);
            assert_eq!(serde_json::to_value(&semantic)?, serde_json::to_value(raw)?);
            Ok(())
        }
        same(Uuid([255; 16]), [255_u8; 16])?;
        for days in [i32::MIN, i32::MAX] {
            assert_eq!(Date::from_days(days).as_days(), days);
            same(Date(days), days)?;
        }
        for millis in [i64::MIN, i64::MAX] {
            same(Timestamp(millis), millis)?;
        }
        same(Duration(u64::MAX), u64::MAX)?;
        assert!(serde_json::from_value::<Uuid>(json!([0, 1])).is_err());
        assert!(
            serde_json::from_value::<Uuid>(json!("00000000-0000-0000-0000-000000000000")).is_err()
        );
        assert!(serde_json::from_value::<Date>(json!(i64::from(i32::MAX) + 1)).is_err());
        assert!(serde_json::from_value::<Timestamp>(json!(i64::MAX as u64 + 1)).is_err());
        assert!(serde_json::from_value::<Duration>(json!(-1)).is_err());
        Ok(())
    }
}
