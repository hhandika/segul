//! Colors with opacity, `0xAARRGGBB`, as hex text in JSON.
//!
//! Writes `#RRGGBB`, or `#RRGGBBAA` when see-through. Reads both, and the
//! numbers files had before. Use as `#[serde(with = "argb")]`, or
//! `#[serde(default, with = "argb::option")]` for optional colors.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serializer, de::Error};

use super::Rgb;

/// Format `0xAARRGGBB` as `#RRGGBB`, or `#RRGGBBAA` when see-through.
pub fn to_hex(argb: u32) -> String {
    let hex = Rgb::from_argb(argb).to_hex();
    match argb >> 24 {
        0xFF => hex,
        alpha => format!("{hex}{alpha:02X}"),
    }
}

/// Parse `#RRGGBB` or `#RRGGBBAA` as `0xAARRGGBB`.
pub fn from_hex(hex: &str) -> Result<u32> {
    let digits = hex.strip_prefix('#').unwrap_or(hex);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("Invalid hex color: {hex}");
    }
    let value = || u32::from_str_radix(digits, 16).context("Failed parsing the hex color");
    match digits.len() {
        6 => Ok(0xFF00_0000 | value()?),
        // The opacity moves from the end to the start.
        8 => Ok(value()?.rotate_right(8)),
        _ => bail!("Invalid hex color: {hex}"),
    }
}

pub fn serialize<S: Serializer>(argb: &u32, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&to_hex(*argb))
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    Stored::deserialize(deserializer)?
        .argb()
        .map_err(D::Error::custom)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Hex(String),
    Number(u32),
}

impl Stored {
    fn argb(self) -> Result<u32> {
        match self {
            Self::Hex(hex) => from_hex(&hex),
            Self::Number(argb) => Ok(argb),
        }
    }
}

/// Same for optional colors.
pub mod option {
    use super::*;

    pub fn serialize<S: Serializer>(argb: &Option<u32>, serializer: S) -> Result<S::Ok, S::Error> {
        match argb {
            Some(argb) => super::serialize(argb, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u32>, D::Error> {
        Option::<Stored>::deserialize(deserializer)?
            .map(Stored::argb)
            .transpose()
            .map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod test {
    use serde::Serialize;
    use serde_json::json;

    use super::*;
    use crate::color::argb;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Mark {
        #[serde(with = "argb")]
        color: u32,
        #[serde(default, with = "argb::option")]
        bar: Option<u32>,
    }

    fn read(value: serde_json::Value) -> serde_json::Result<Mark> {
        serde_json::from_value(value)
    }

    #[test]
    fn test_hex_and_numbers_read_the_same() {
        let mark = Mark {
            color: 0xFF1B_9E77,
            bar: Some(0x40E7_298A),
        };
        let hex = json!({"color": "#1B9E77", "bar": "#E7298A40"});
        assert_eq!(serde_json::to_value(&mark).unwrap(), hex);
        assert_eq!(read(hex).unwrap(), mark);
        let numbers = json!({"color": 4280000119u32, "bar": 1088891274u32});
        assert_eq!(read(numbers).unwrap(), mark);
    }

    #[test]
    fn test_no_color() {
        let mark = read(json!({"color": "#000000"})).unwrap();
        assert_eq!(mark.bar, None);
        assert_eq!(
            read(json!({"color": "#000000", "bar": null})).unwrap(),
            mark
        );
    }

    #[test]
    fn test_bad_hex() {
        for hex in [
            "",
            "#FFF",
            "#GGGGGG",
            "#éééé",
            "#+12345",
            "#1B9E7",
            "##1B9E7",
        ] {
            assert!(from_hex(hex).is_err(), "{hex}");
            assert!(read(json!({"color": hex})).is_err(), "{hex}");
        }
    }
}
