//! EAN-2 and EAN-5 add-on symbols.
//!
//! An add-on carries two or five extra digits (an issue number, or a price as
//! on books) next to an EAN-13, UPC-A or UPC-E symbol. These encoders produce
//! the add-on bars on their own. To print it with a main symbol, place it to
//! the right of the main symbol's end guard, separated by light modules: Zint
//! uses a gap of 7 to 12 modules after EAN-13 and UPC-E, and 9 to 12 after
//! UPC-A.
//!
//! # Structure
//!
//! ```text
//! start-guard(1011)  digit  [separator(01)  digit]...
//! ```
//!
//! Each digit is an L (odd parity) or G (even parity) EAN pattern. The parity
//! sequence carries a check value: the number mod 4 for EAN-2, and
//! `(3 × (d1 + d3 + d5) + 9 × (d2 + d4)) mod 10` for EAN-5.
#![forbid(unsafe_code)]

use super::ean13::{G_CODE, L_CODE};
use crate::common::{
    buffer::SliceWriter, errors::EncodeError, traits::BarcodeEncoder, types::Encoded,
};

/// Parity per digit for EAN-2, indexed by value mod 4 (`true` = G).
pub(crate) const EAN2_PARITY: [[bool; 2]; 4] =
    [[false, false], [false, true], [true, false], [true, true]];

/// Parity per digit for EAN-5, indexed by the check value (`true` = G).
pub(crate) const EAN5_PARITY: [[bool; 5]; 10] = [
    [true, true, false, false, false],
    [true, false, true, false, false],
    [true, false, false, true, false],
    [true, false, false, false, true],
    [false, true, true, false, false],
    [false, false, true, true, false],
    [false, false, false, true, true],
    [false, true, false, true, false],
    [false, true, false, false, true],
    [false, false, true, false, true],
];

/// Bar height reported for both add-ons (same as EAN-13).
const HEIGHT: u32 = 69;

/// Writes the add-on bars for `digits` (ASCII) with the given parity.
fn encode_addon(digits: &[u8], parity: &[bool], buf: &mut [bool]) -> Result<usize, EncodeError> {
    let mut w = SliceWriter::new(buf);
    w.extend([true, false, true, true])?;
    for (i, (&d, &g)) in digits.iter().zip(parity).enumerate() {
        if i > 0 {
            w.extend([false, true])?;
        }
        let code = if g { &G_CODE } else { &L_CODE };
        w.extend(code[(d - b'0') as usize])?;
    }
    Ok(w.len())
}

/// Returns the trimmed input as `N` ASCII digits.
fn digits<const N: usize>(input: &str) -> Result<[u8; N], EncodeError> {
    let t = input.trim().as_bytes();
    if !t.iter().all(u8::is_ascii_digit) {
        return Err(EncodeError::InvalidInput(
            "add-on input must contain digits only",
        ));
    }
    t.try_into()
        .map_err(|_| EncodeError::InvalidInput("add-on input has the wrong number of digits"))
}

/// EAN-2 add-on encoder (2 digits, 20 modules).
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::ean_upc::addon::Ean2;
///
/// let mut buf = [false; 20];
/// let Encoded::Linear { len, .. } = Ean2::encode_into("12", &mut buf).unwrap()
/// else { unreachable!() };
/// assert_eq!(len, 20);
/// ```
pub struct Ean2;

impl BarcodeEncoder for Ean2 {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let d = digits::<2>(input)?;
        let value = (d[0] - b'0') * 10 + (d[1] - b'0');
        let len = encode_addon(&d, &EAN2_PARITY[(value % 4) as usize], buf)?;
        Ok(Encoded::Linear {
            len,
            height: HEIGHT,
        })
    }

    fn symbology_name() -> &'static str {
        "EAN-2"
    }
}

/// EAN-5 add-on encoder (5 digits, 47 modules).
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::ean_upc::addon::Ean5;
///
/// let mut buf = [false; 47];
/// let Encoded::Linear { len, .. } = Ean5::encode_into("52495", &mut buf).unwrap()
/// else { unreachable!() };
/// assert_eq!(len, 47);
/// ```
pub struct Ean5;

impl BarcodeEncoder for Ean5 {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let d = digits::<5>(input)?;
        let v = d.map(|c| (c - b'0') as u32);
        let check = (3 * (v[0] + v[2] + v[4]) + 9 * (v[1] + v[3])) % 10;
        let len = encode_addon(&d, &EAN5_PARITY[check as usize], buf)?;
        Ok(Encoded::Linear {
            len,
            height: HEIGHT,
        })
    }

    fn symbology_name() -> &'static str {
        "EAN-5"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bars<T: BarcodeEncoder<Input = str>>(input: &str, buf: &mut [bool]) -> usize {
        match T::encode_into(input, buf).unwrap() {
            Encoded::Linear { len, .. } => len,
            _ => panic!("expected linear"),
        }
    }

    #[test]
    fn test_lengths() {
        let mut buf = [false; 64];
        assert_eq!(bars::<Ean2>("00", &mut buf), 20);
        assert_eq!(bars::<Ean5>("00000", &mut buf), 47);
    }

    #[test]
    fn test_ean2_parity_from_value_mod_4() {
        // 12 mod 4 = 0: both digits L. 13 mod 4 = 1: L then G.
        let mut buf = [false; 64];
        bars::<Ean2>("12", &mut buf);
        assert_eq!(&buf[4..11], &L_CODE[1]);
        assert_eq!(&buf[13..20], &L_CODE[2]);
        bars::<Ean2>("13", &mut buf);
        assert_eq!(&buf[4..11], &L_CODE[1]);
        assert_eq!(&buf[13..20], &G_CODE[3]);
    }

    #[test]
    fn test_errors() {
        let mut buf = [false; 64];
        assert!(Ean2::encode_into("1", &mut buf).is_err());
        assert!(Ean5::encode_into("1234A", &mut buf).is_err());
        assert_eq!(
            Ean5::encode_into("12345", &mut buf[..10]),
            Err(EncodeError::BufferTooSmall)
        );
        assert_eq!(Ean2::symbology_name(), "EAN-2");
        assert_eq!(Ean5::symbology_name(), "EAN-5");
    }
}
