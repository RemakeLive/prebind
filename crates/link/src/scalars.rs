use serde::{Deserialize, Serialize};

use crate::{LinkType, Type};

include!("scalar_values.rs");

scalar_values! {
    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
}

macro_rules! schema {
    ($($name:ident : $raw:ty),+) => {$(
        impl LinkType for $name {
            fn schema() -> Type { <$raw>::schema() }
        }
    )+};
}

schema!(Uuid: [u8; 16], Date: i32, Timestamp: i64, Duration: u64);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{binary, json, serde_json, Result};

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
