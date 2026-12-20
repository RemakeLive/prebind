use std::fmt;
use std::io::{self, ErrorKind};
use std::str::FromStr;
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

macro_rules! scalar_values {
    ($(#[$attr:meta])*) => {
        #[doc = "The 16 octets of a UUID in network order."]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $(#[$attr])*
        pub struct Uuid(pub [u8; 16]);

        #[doc = "Signed days since 1970-01-01, without a timezone or time of day."]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $(#[$attr])*
        pub struct Date(pub i32);

        #[doc = "Signed Unix milliseconds since 1970-01-01T00:00:00Z."]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $(#[$attr])*
        pub struct Timestamp(pub i64);

        #[doc = "A nonnegative elapsed duration in whole milliseconds."]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        $(#[$attr])*
        pub struct Duration(pub u64);
    };
}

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

    fn from_str(value: &str) -> io::Result<Self> {
        let invalid = || scalar_input("expected a UUID in 8-4-4-4-12 hexadecimal form");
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

impl Date {
    pub const fn from_days(days: i32) -> Self {
        Self(days)
    }

    pub const fn as_days(self) -> i32 {
        self.0
    }
}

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

    fn try_from(time: SystemTime) -> io::Result<Self> {
        let millis = match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => exact_millis(duration)? as i128,
            Err(before_epoch) => -(exact_millis(before_epoch.duration())? as i128),
        };
        i64::try_from(millis)
            .map(Self)
            .map_err(|_| scalar_input("Unix milliseconds outside the i64 range"))
    }
}

impl TryFrom<Timestamp> for SystemTime {
    type Error = io::Error;

    fn try_from(time: Timestamp) -> io::Result<Self> {
        let elapsed = StdDuration::from_millis(time.0.unsigned_abs());
        let time = if time.0 < 0 {
            UNIX_EPOCH.checked_sub(elapsed)
        } else {
            UNIX_EPOCH.checked_add(elapsed)
        };
        time.ok_or_else(|| scalar_input("timestamp outside the platform SystemTime range"))
    }
}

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

    fn try_from(duration: StdDuration) -> io::Result<Self> {
        u64::try_from(exact_millis(duration)?)
            .map(Self)
            .map_err(|_| scalar_input("duration milliseconds outside the u64 range"))
    }
}

impl From<Duration> for StdDuration {
    fn from(duration: Duration) -> Self {
        Self::from_millis(duration.0)
    }
}

fn exact_millis(duration: StdDuration) -> io::Result<u128> {
    if !duration.subsec_nanos().is_multiple_of(1_000_000) {
        return Err(scalar_input("sub-millisecond precision is not representable"));
    }
    Ok(duration.as_millis())
}

fn scalar_input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}
