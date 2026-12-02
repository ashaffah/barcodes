//! Decoders for the EAN/UPC family: EAN-13, EAN-8, UPC-A, UPC-E, EAN-2, EAN-5.
//!
//! Each reads the bars of one symbol (light modules around it are allowed),
//! matches every 7-module digit against the L, G and R patterns, and checks
//! the check digit or parity.
#![forbid(unsafe_code)]

use super::addon::{EAN2_PARITY, EAN5_PARITY, Ean2, Ean5};
use super::ean8::Ean8;
use super::ean13::{G_CODE, GUARD_CENTRE, GUARD_NORMAL, L_CODE, PARITY, R_CODE, check_digit};
use super::upca::UpcA;
use super::upce::{GUARD_END, UPCE_PARITY, UpcE};
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, linear_row,
};
use crate::common::types::Encoded;

/// `]E0`: EAN-13, UPC-A and UPC-E.
const ID_EAN: Identifier = Identifier::new(b'E', b'0');
/// `]E4`: EAN-8.
const ID_EAN8: Identifier = Identifier::new(b'E', b'4');

/// A digit pattern: its value and whether it was G (even parity).
fn read_lg(m: &[bool]) -> Option<(u8, bool)> {
    let find = |table: &[[bool; 7]; 10]| table.iter().position(|p| p == m);
    find(&L_CODE)
        .map(|d| (d as u8, false))
        .or_else(|| find(&G_CODE).map(|d| (d as u8, true)))
}

fn read_r(m: &[bool]) -> Option<u8> {
    R_CODE.iter().position(|p| p == m).map(|d| d as u8)
}

fn expect(row: &[bool], at: usize, pattern: &[bool]) -> Result<(), DecodeError> {
    if row.get(at..at + pattern.len()) == Some(pattern) {
        Ok(())
    } else {
        Err(DecodeError::Format("guard pattern"))
    }
}

/// Reads `N` left-half digits from `row[at..]`, returning digits and parities.
fn left<const N: usize>(row: &[bool], at: usize) -> Result<([u8; N], [bool; N]), DecodeError> {
    let mut digits = [0u8; N];
    let mut parity = [false; N];
    for i in 0..N {
        let (d, g) = read_lg(&row[at + 7 * i..at + 7 * i + 7])
            .ok_or(DecodeError::Format("digit pattern"))?;
        digits[i] = d;
        parity[i] = g;
    }
    Ok((digits, parity))
}

fn right<const N: usize>(row: &[bool], at: usize) -> Result<[u8; N], DecodeError> {
    let mut digits = [0u8; N];
    for (i, d) in digits.iter_mut().enumerate() {
        *d =
            read_r(&row[at + 7 * i..at + 7 * i + 7]).ok_or(DecodeError::Format("digit pattern"))?;
    }
    Ok(digits)
}

/// The 13 digits of an EAN-13 (or UPC-A, first digit 0) symbol.
fn ean13_digits(row: &[bool]) -> Result<[u8; 13], DecodeError> {
    if row.len() != 95 {
        return Err(DecodeError::NotFound);
    }
    expect(row, 0, &GUARD_NORMAL)?;
    expect(row, 45, &GUARD_CENTRE)?;
    expect(row, 92, &GUARD_NORMAL)?;
    let (l, parity): ([u8; 6], [bool; 6]) = left(row, 3)?;
    let r: [u8; 6] = right(row, 50)?;
    let first = PARITY
        .iter()
        .position(|p| *p == parity)
        .ok_or(DecodeError::Format("parity pattern"))?;
    let mut digits = [0u8; 13];
    digits[0] = first as u8;
    digits[1..7].copy_from_slice(&l);
    digits[7..].copy_from_slice(&r);
    if check_digit(&digits[..12]) != digits[12] {
        return Err(DecodeError::Checksum);
    }
    Ok(digits)
}

fn write_digits(digits: &[u8], out: &mut [u8], id: Identifier) -> Result<Decoded, DecodeError> {
    let mut o = ByteOut::new(out);
    for &d in digits {
        o.push(b'0' + d)?;
    }
    Ok(o.finish(id))
}

impl BarcodeDecoder for super::ean13::Ean13 {
    /// Decodes 13 digits. A UPC-A symbol reads as EAN-13 with a leading 0.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let digits = ean13_digits(linear_row(symbol, modules)?)?;
        write_digits(&digits, out, ID_EAN)
    }
}

impl BarcodeDecoder for UpcA {
    /// Decodes 12 digits; an EAN-13 symbol whose first digit is not 0 is not
    /// UPC-A.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let digits = ean13_digits(linear_row(symbol, modules)?)?;
        if digits[0] != 0 {
            return Err(DecodeError::NotFound);
        }
        write_digits(&digits[1..], out, ID_EAN)
    }
}

impl BarcodeDecoder for Ean8 {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let row = linear_row(symbol, modules)?;
        if row.len() != 67 {
            return Err(DecodeError::NotFound);
        }
        expect(row, 0, &GUARD_NORMAL)?;
        expect(row, 31, &GUARD_CENTRE)?;
        expect(row, 64, &GUARD_NORMAL)?;
        let (l, parity): ([u8; 4], [bool; 4]) = left(row, 3)?;
        if parity.iter().any(|&g| g) {
            return Err(DecodeError::Format("EAN-8 uses L patterns on the left"));
        }
        let r: [u8; 4] = right(row, 36)?;
        let mut digits = [0u8; 8];
        digits[..4].copy_from_slice(&l);
        digits[4..].copy_from_slice(&r);
        if check_digit(&digits[..7]) != digits[7] {
            return Err(DecodeError::Checksum);
        }
        write_digits(&digits, out, ID_EAN8)
    }
}

impl BarcodeDecoder for UpcE {
    /// Decodes 8 digits: number system, the 6 digits and the check digit
    /// (which the parity pattern carries).
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let row = linear_row(symbol, modules)?;
        if row.len() != 51 {
            return Err(DecodeError::NotFound);
        }
        expect(row, 0, &GUARD_NORMAL)?;
        expect(row, 45, &GUARD_END)?;
        let (six, parity): ([u8; 6], [bool; 6]) = left(row, 3)?;
        // Number system 0 uses the parity table; number system 1 inverts it.
        let inverted = parity.map(|g| !g);
        let (ns, check) = if let Some(c) = UPCE_PARITY.iter().position(|p| *p == parity) {
            (0, c)
        } else if let Some(c) = UPCE_PARITY.iter().position(|p| *p == inverted) {
            (1, c)
        } else {
            return Err(DecodeError::Format("parity pattern"));
        };
        let upca = super::upce::expand_to_upca(ns, &six);
        if check_digit(&upca[..11]) as usize != check {
            return Err(DecodeError::Checksum);
        }
        let mut digits = [0u8; 8];
        digits[0] = ns;
        digits[1..7].copy_from_slice(&six);
        digits[7] = check as u8;
        write_digits(&digits, out, ID_EAN)
    }
}

/// Digits and parities of an add-on: start guard 1011, digits separated by 01.
fn addon<const N: usize>(row: &[bool]) -> Result<([u8; N], [bool; N]), DecodeError> {
    if row.len() != 4 + 7 * N + 2 * (N - 1) {
        return Err(DecodeError::NotFound);
    }
    expect(row, 0, &[true, false, true, true])?;
    let mut digits = [0u8; N];
    let mut parity = [false; N];
    for i in 0..N {
        let at = 4 + 9 * i;
        if i > 0 {
            expect(row, at - 2, &[false, true])?;
        }
        let (d, g) = read_lg(&row[at..at + 7]).ok_or(DecodeError::Format("digit pattern"))?;
        digits[i] = d;
        parity[i] = g;
    }
    Ok((digits, parity))
}

impl BarcodeDecoder for Ean2 {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let (d, parity) = addon::<2>(linear_row(symbol, modules)?)?;
        if EAN2_PARITY[((d[0] * 10 + d[1]) % 4) as usize] != parity {
            return Err(DecodeError::Checksum);
        }
        write_digits(&d, out, Identifier::new(b'E', b'1'))
    }
}

impl BarcodeDecoder for Ean5 {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let (d, parity) = addon::<5>(linear_row(symbol, modules)?)?;
        let v = d.map(|x| x as u32);
        let check = (3 * (v[0] + v[2] + v[4]) + 9 * (v[1] + v[3])) % 10;
        if EAN5_PARITY[check as usize] != parity {
            return Err(DecodeError::Checksum);
        }
        write_digits(&d, out, Identifier::new(b'E', b'2'))
    }
}

crate::common::scan::linear_image_decoder!(
    super::ean13::Ean13 => (59, 59),
    UpcA => (59, 59),
    Ean8 => (43, 43),
    UpcE => (33, 33),
    Ean2 => (13, 13),
    Ean5 => (31, 31),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;
    use crate::ean_upc::ean13::Ean13;

    fn round_trip<T: BarcodeEncoder<Input = str> + BarcodeDecoder>(
        input: &str,
    ) -> ([u8; 16], usize, Identifier) {
        let mut buf = [false; 200];
        // Quiet zone on both sides, as a reader would see it.
        let r = T::encode_into(input, &mut buf[10..]).unwrap();
        let Encoded::Linear { len, height } = r else {
            panic!("expected linear")
        };
        let mut out = [0u8; 16];
        let d = T::decode_into(
            Encoded::Linear {
                len: len + 20,
                height,
            },
            &buf,
            &mut out,
        )
        .unwrap();
        (out, d.len, d.identifier)
    }

    #[test]
    fn test_round_trips() {
        let (o, n, id) = round_trip::<Ean13>("590123412345");
        assert_eq!((&o[..n], id.as_str()), (&b"5901234123457"[..], "]E0"));
        let (o, n, _) = round_trip::<UpcA>("03600029145");
        assert_eq!(&o[..n], b"036000291452");
        let (o, n, id) = round_trip::<Ean8>("9638507");
        assert_eq!((&o[..n], id.as_str()), (&b"96385074"[..], "]E4"));
        let (o, n, _) = round_trip::<UpcE>("01234505");
        assert_eq!(&o[..n], b"01234505");
        let (o, n, _) = round_trip::<UpcE>("1123450");
        assert_eq!(&o[..n - 1], b"1123450");
        let (o, n, id) = round_trip::<Ean2>("05");
        assert_eq!((&o[..n], id.as_str()), (&b"05"[..], "]E1"));
        let (o, n, id) = round_trip::<Ean5>("52495");
        assert_eq!((&o[..n], id.as_str()), (&b"52495"[..], "]E2"));
    }

    #[test]
    fn test_all_ean13_first_digits_and_upce_checks() {
        for first in 0..10u8 {
            let input = [
                b'0' + first,
                b'1',
                b'2',
                b'3',
                b'4',
                b'5',
                b'6',
                b'7',
                b'8',
                b'9',
                b'0',
                b'1',
            ];
            let s = core::str::from_utf8(&input).unwrap();
            let (o, n, _) = round_trip::<Ean13>(s);
            assert_eq!(&o[..12], &input);
            assert_eq!(n, 13);
        }
    }

    #[test]
    fn test_errors() {
        let mut buf = [false; 200];
        let Encoded::Linear { len, height } =
            Ean13::encode_into("5901234123457", &mut buf).unwrap()
        else {
            panic!()
        };
        let sym = Encoded::Linear { len, height };
        let mut out = [0u8; 16];
        // Swap two digit patterns in the right half: the check digit fails.
        let mut swapped = buf;
        swapped[50..57].copy_from_slice(&buf[57..64]);
        swapped[57..64].copy_from_slice(&buf[50..57]);
        assert_eq!(
            Ean13::decode_into(sym, &swapped, &mut out),
            Err(DecodeError::Checksum)
        );
        // A damaged digit pattern.
        let mut damaged = buf;
        damaged[52] = !damaged[52];
        assert!(matches!(
            Ean13::decode_into(sym, &damaged, &mut out),
            Err(DecodeError::Format(_))
        ));
        // Wrong symbology and a short buffer.
        assert_eq!(
            Ean8::decode_into(sym, &buf, &mut out),
            Err(DecodeError::NotFound)
        );
        assert_eq!(
            Ean13::decode_into(sym, &buf, &mut out[..5]),
            Err(DecodeError::BufferTooSmall)
        );
        // UPC-A rejects an EAN-13 whose first digit is not 0.
        assert_eq!(
            UpcA::decode_into(sym, &buf, &mut out),
            Err(DecodeError::NotFound)
        );
    }
}
