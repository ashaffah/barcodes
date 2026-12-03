//! Decoders for the linear symbologies: Code 128 (and GS1-128), Code 39,
//! Code 93, Codabar, ITF and ITF-14.
//!
//! Bars are read as element widths. Code 39, Codabar and ITF classify each
//! element as narrow or wide against the midpoint between the narrowest and
//! widest element, so both 2:1 and 3:1 ratios read; Code 128 and Code 93 use
//! module widths.
#![forbid(unsafe_code)]

use super::codabar::{CODABAR_CHARS, CODABAR_GUARDS, Codabar, Pattern};
use super::code39::{CODE39_TABLE, Code39};
use super::code93::{CODE93_CHARS, CODE93_PATTERNS, Code93, START_STOP, check_value};
use super::code128::{Code128, FNC1, PATTERNS, STOP, compute_check};
use super::itf::{ITF_TABLE, Itf, Itf14, gs1_check_digit};
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, linear_row,
};
use crate::common::types::Encoded;
use crate::gs1::gs1_128::Gs1_128;

/// Most elements (bars and spaces) a decoded row may have.
const MAX_RUNS: usize = 4096;

/// Element widths of `row`, which starts with a bar.
fn runs(row: &[bool], out: &mut [u16; MAX_RUNS]) -> Result<usize, DecodeError> {
    let mut n = 0;
    let mut i = 0;
    while i < row.len() {
        let start = i;
        while i < row.len() && row[i] == row[start] {
            i += 1;
        }
        *out.get_mut(n).ok_or(DecodeError::Format("too many bars"))? = (i - start) as u16;
        n += 1;
    }
    Ok(n)
}

/// Narrow/wide classification: wide when above the midpoint of the narrowest
/// and widest element.
fn wide_threshold(widths: &[u16]) -> u32 {
    let min = widths.iter().copied().min().unwrap_or(1) as u32;
    let max = widths.iter().copied().max().unwrap_or(1) as u32;
    min + max
}

fn is_wide(w: u16, threshold: u32) -> bool {
    2 * w as u32 > threshold
}

// ---- Code 128 --------------------------------------------------------------

/// The data of a Code 128 symbol and the identifier modifier (1 = GS1).
fn decode_code128(row: &[bool], out: &mut ByteOut) -> Result<u8, DecodeError> {
    let mut w = [0u16; MAX_RUNS];
    let n = runs(row, &mut w)?;
    if n < 7 + 6 * 3 || (n - 7) % 6 != 0 {
        return Err(DecodeError::NotFound);
    }
    if w[n - 7..n] != [2, 3, 3, 1, 1, 1, 2] {
        return Err(DecodeError::NotFound);
    }
    let count = (n - 7) / 6;
    let mut values = [0u8; MAX_RUNS / 6];
    for (k, v) in values.iter_mut().enumerate().take(count) {
        let el = &w[6 * k..6 * k + 6];
        *v = PATTERNS[..STOP as usize]
            .iter()
            .position(|p| p.iter().zip(el).all(|(&a, &b)| a as u16 == b))
            .ok_or(DecodeError::Format("symbol pattern"))? as u8;
    }
    let values = &values[..count];
    let (start, data) = (values[0], &values[1..count - 1]);
    if !(103..=105).contains(&start) {
        return Err(DecodeError::NotFound);
    }
    if compute_check(&values[..count - 1]) != values[count - 1] {
        return Err(DecodeError::Checksum);
    }

    const A: u8 = 0;
    const B: u8 = 1;
    const C: u8 = 2;
    let mut set = start - 103;
    let mut modifier = 0u8;
    let (mut shifted, mut upper, mut shift_upper) = (false, false, false);
    for (i, &v) in data.iter().enumerate() {
        let current = if shifted {
            if set == A { B } else { A }
        } else {
            set
        };
        shifted = false;
        if v == FNC1 {
            if i == 0 {
                modifier = 1;
            } else if out.len() == 1 && modifier == 0 && i == 1 {
                modifier = 2;
            } else {
                out.push(0x1D)?;
            }
            continue;
        }
        // FNC4: one shifted character, or (twice) a latch, adds 128.
        let mut put = |c: u8, out: &mut ByteOut| -> Result<(), DecodeError> {
            let hi = if shift_upper != upper { 128 } else { 0 };
            shift_upper = false;
            out.push(c.wrapping_add(hi))
        };
        match (current, v) {
            (C, 0..=99) => {
                out.push(b'0' + v / 10)?;
                out.push(b'0' + v % 10)?;
            }
            (A, 0..=63) | (B, 0..=95) => put(v + 0x20, out)?,
            (A, 64..=95) => put(v - 64, out)?,
            (A | B, 96) => {}               // FNC3: reader programming
            (A | B, 97) => modifier = 4,    // FNC2: message append
            (A | B, 98) => shifted = true,  // SHIFT
            (A | B, 99) => set = C,         // CODE C
            (A, 100) | (C, 100) => set = B, // CODE B
            (B, 101) | (C, 101) => set = A, // CODE A
            (A, 101) | (B, 100) => {
                // FNC4
                if shift_upper {
                    upper = !upper;
                    shift_upper = false;
                } else {
                    shift_upper = true;
                }
            }
            _ => return Err(DecodeError::Format("symbol value")),
        }
    }
    Ok(modifier)
}

impl BarcodeDecoder for Code128 {
    /// Decodes the data bytes. FNC1 in first position sets `]C1` (GS1) and is
    /// not written; later FNC1 characters are written as GS (0x1D).
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut o = ByteOut::new(out);
        let modifier = decode_code128(linear_row(symbol, modules)?, &mut o)?;
        Ok(o.finish(Identifier::new(b'C', b'0' + modifier)))
    }
}

impl BarcodeDecoder for Gs1_128 {
    /// Decodes the GS1 element string (separators as GS); a Code 128 symbol
    /// without FNC1 in first position is not GS1-128.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let d = Code128::decode_into(symbol, modules, out)?;
        if d.identifier != Identifier::new(b'C', b'1') {
            return Err(DecodeError::NotFound);
        }
        Ok(d)
    }
}

// ---- Code 39 ---------------------------------------------------------------

impl BarcodeDecoder for Code39 {
    /// Decodes standard Code 39 (no full ASCII, no check digit), without the
    /// `*` start and stop characters.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut w = [0u16; MAX_RUNS];
        let n = runs(linear_row(symbol, modules)?, &mut w)?;
        // Start (9 elements), then a gap and 9 elements per character.
        if n < 19 || (n - 9) % 10 != 0 {
            return Err(DecodeError::NotFound);
        }
        let t = wide_threshold(&w[..n]);
        let char_at = |k: usize| -> Result<char, DecodeError> {
            let at = 10 * k;
            let pattern: [bool; 9] = core::array::from_fn(|j| is_wide(w[at + j], t));
            CODE39_TABLE
                .iter()
                .find(|(_, p)| *p == pattern)
                .map(|(c, _)| *c)
                .ok_or(DecodeError::Format("character pattern"))
        };
        let chars = (n - 9) / 10 + 1;
        // An unknown start or stop pattern means this is not Code 39.
        if char_at(0) != Ok('*') || char_at(chars - 1) != Ok('*') {
            return Err(DecodeError::NotFound);
        }
        let mut o = ByteOut::new(out);
        for k in 1..chars - 1 {
            match char_at(k)? {
                '*' => return Err(DecodeError::Format("start/stop inside data")),
                c => o.push(c as u8)?,
            }
        }
        Ok(o.finish(Identifier::new(b'A', b'0')))
    }
}

// ---- Code 93 ---------------------------------------------------------------

impl BarcodeDecoder for Code93 {
    /// Decodes the data, checking both check characters and expanding the
    /// full ASCII shift pairs `($)`, `(%)`, `(/)` and `(+)`.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let row = linear_row(symbol, modules)?;
        // Start, characters and stop (9 modules each), then a termination bar.
        if row.len() < 9 * 4 + 1 || (row.len() - 1) % 9 != 0 || !row[row.len() - 1] {
            return Err(DecodeError::NotFound);
        }
        let count = (row.len() - 1) / 9;
        let mut values = [0usize; MAX_RUNS / 9];
        for (k, v) in values.iter_mut().enumerate().take(count) {
            let bits = row[9 * k..9 * k + 9]
                .iter()
                .fold(0u16, |acc, &b| (acc << 1) | b as u16);
            *v = CODE93_PATTERNS
                .iter()
                .position(|&p| p == bits)
                .ok_or(DecodeError::Format("character pattern"))?;
        }
        if values[0] != START_STOP || values[count - 1] != START_STOP {
            return Err(DecodeError::NotFound);
        }
        let data = &values[1..count - 1];
        let n = data.len();
        if n < 2
            || check_value(&data[..n - 2], 20) != data[n - 2]
            || check_value(&data[..n - 1], 15) != data[n - 1]
        {
            return Err(DecodeError::Checksum);
        }
        let data = &data[..n - 2];
        let mut o = ByteOut::new(out);
        let mut i = 0;
        while i < data.len() {
            let v = data[i];
            if v == START_STOP {
                return Err(DecodeError::Format("start/stop inside data"));
            }
            if v < 43 {
                o.push(CODE93_CHARS[v])?;
                i += 1;
                continue;
            }
            // Shift character: the next character selects an ASCII value.
            let next = *data.get(i + 1).ok_or(DecodeError::Format("shift at end"))?;
            let c = if next < 43 { CODE93_CHARS[next] } else { 0 };
            let decoded = match (v, c) {
                (43, b'A'..=b'Z') => c - 64, // ($): control characters
                (44, b'A'..=b'E') => c - 38, // (%): ESC to US
                (44, b'F'..=b'J') => c - 11, // ; < = > ?
                (44, b'K'..=b'O') => c + 16, // [ \ ] ^ _
                (44, b'P'..=b'T') => c + 43, // { | } ~ DEL
                (44, b'U') => 0,
                (44, b'V') => b'@',
                (44, b'W') => b'`',
                (44, b'X'..=b'Z') => 127,
                (45, b'A'..=b'O') => c - 32, // (/): ! to /
                (45, b'Z') => b':',
                (46, b'A'..=b'Z') => c + 32, // (+): lower case
                _ => return Err(DecodeError::Format("shift pair")),
            };
            o.push(decoded)?;
            i += 2;
        }
        Ok(o.finish(Identifier::new(b'G', b'0')))
    }
}

// ---- Codabar ---------------------------------------------------------------

impl BarcodeDecoder for Codabar {
    /// Decodes the data with its start and stop characters (A to D), as
    /// ZXing reports it; [`Codabar`]'s encoder adds `A` and `B`.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut w = [0u16; MAX_RUNS];
        let n = runs(linear_row(symbol, modules)?, &mut w)?;
        // 7 elements per character with a gap between characters.
        if n < 15 || (n - 7) % 8 != 0 {
            return Err(DecodeError::NotFound);
        }
        let t = wide_threshold(&w[..n]);
        let chars = (n - 7) / 8 + 1;
        let mut o = ByteOut::new(out);
        for k in 0..chars {
            let pattern: Pattern = core::array::from_fn(|j| is_wide(w[8 * k + j], t));
            let guard = CODABAR_GUARDS.iter().find(|(_, p)| *p == pattern);
            let data = CODABAR_CHARS.iter().find(|(_, p)| *p == pattern);
            let edge = k == 0 || k == chars - 1;
            let c = match (edge, guard, data) {
                (true, Some((c, _)), _) | (false, _, Some((c, _))) => *c,
                (true, None, _) => return Err(DecodeError::NotFound),
                _ => return Err(DecodeError::Format("character pattern")),
            };
            o.push(c as u8)?;
        }
        Ok(o.finish(Identifier::new(b'F', b'0')))
    }
}

// ---- ITF and ITF-14 --------------------------------------------------------

/// Digits of an ITF symbol (start NNNN, digit pairs, stop WNN).
fn decode_itf(row: &[bool], out: &mut ByteOut) -> Result<(), DecodeError> {
    let mut w = [0u16; MAX_RUNS];
    let n = runs(row, &mut w)?;
    if n < 4 + 10 + 3 || (n - 7) % 10 != 0 {
        return Err(DecodeError::NotFound);
    }
    let t = wide_threshold(&w[..n]);
    if w[..4].iter().any(|&x| is_wide(x, t))
        || !is_wide(w[n - 3], t)
        || is_wide(w[n - 2], t)
        || is_wide(w[n - 1], t)
    {
        return Err(DecodeError::NotFound);
    }
    for p in 0..(n - 7) / 10 {
        let el = &w[4 + 10 * p..14 + 10 * p];
        for half in 0..2 {
            let pattern: [bool; 5] = core::array::from_fn(|j| is_wide(el[2 * j + half], t));
            let d = ITF_TABLE
                .iter()
                .position(|q| *q == pattern)
                .ok_or(DecodeError::Format("digit pattern"))?;
            out.push(b'0' + d as u8)?;
        }
    }
    Ok(())
}

impl BarcodeDecoder for Itf {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut o = ByteOut::new(out);
        decode_itf(linear_row(symbol, modules)?, &mut o)?;
        Ok(o.finish(Identifier::new(b'I', b'0')))
    }
}

impl BarcodeDecoder for Itf14 {
    /// Decodes the 14 digits and verifies the check digit. Takes the matrix
    /// [`Itf14`] encodes (the middle row is read and the bearer bars are
    /// skipped) or a plain linear ITF row.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let row = match symbol {
            Encoded::Matrix { width, height } => {
                let mid = modules
                    .get(height / 2 * width..(height / 2 + 1) * width)
                    .ok_or(DecodeError::NotFound)?;
                // Skip the bearer bars at both ends, then the quiet zone.
                let start = mid.iter().position(|&m| !m).ok_or(DecodeError::NotFound)?;
                let end = mid.iter().rposition(|&m| !m).ok_or(DecodeError::NotFound)? + 1;
                let inner = &mid[start..end];
                linear_row(
                    Encoded::Linear {
                        len: inner.len(),
                        height: 1,
                    },
                    inner,
                )?
            }
            Encoded::Linear { .. } => linear_row(symbol, modules)?,
        };
        let mut o = ByteOut::new(out);
        decode_itf(row, &mut o)?;
        let d = o.finish(Identifier::new(b'I', b'1'));
        if d.len != 14 {
            return Err(DecodeError::NotFound);
        }
        if gs1_check_digit(&out[..13]) != out[13] {
            return Err(DecodeError::Checksum);
        }
        Ok(d)
    }
}

crate::common::scan::linear_image_decoder!(
    Code128 => (19, MAX_RUNS),
    Gs1_128 => (25, MAX_RUNS),
    Code39 => (29, MAX_RUNS),
    Code93 => (31, MAX_RUNS),
    Codabar => (15, MAX_RUNS),
    Itf => (17, MAX_RUNS),
    Itf14 => (77, 77),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;

    /// Encodes with a quiet zone, then decodes.
    fn round_trip<T: BarcodeEncoder<Input = str> + BarcodeDecoder>(
        input: &str,
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut buf = [false; 20_000];
        let r = T::encode_into(input, &mut buf[10..]).unwrap();
        let symbol = match r {
            Encoded::Linear { len, height } => Encoded::Linear {
                len: len + 20,
                height,
            },
            m => {
                // Matrix symbols (ITF-14) are decoded from their own layout.
                let mut mbuf = [false; 20_000];
                T::encode_into(input, &mut mbuf).unwrap();
                return T::decode_into(m, &mbuf, out);
            }
        };
        T::decode_into(symbol, &buf, out)
    }

    fn text<T: BarcodeEncoder<Input = str> + BarcodeDecoder>(
        input: &str,
    ) -> ([u8; 256], usize, Identifier) {
        let mut out = [0u8; 256];
        let d = round_trip::<T>(input, &mut out).unwrap();
        (out, d.len, d.identifier)
    }

    #[test]
    fn test_code128_round_trip() {
        for input in [
            "Hello128",
            "abc\tdef 1234567890",
            "12345",
            "\x01\x7F",
            "ABC123456789012",
        ] {
            let (o, n, id) = text::<Code128>(input);
            assert_eq!(&o[..n], input.as_bytes());
            assert_eq!(id.as_str(), "]C0");
        }
    }

    #[test]
    fn test_gs1_128_round_trip() {
        let (o, n, id) = text::<Gs1_128>("(01)12345678901231(10)ABC(17)291031");
        assert_eq!(&o[..n], b"011234567890123110ABC\x1d17291031");
        assert_eq!(id.as_str(), "]C1");
        let mut out = [0u8; 64];
        assert_eq!(
            round_trip::<Gs1_128>("(01)12345678901231", &mut out).map(|d| d.len),
            Ok(16)
        );
    }

    #[test]
    fn test_other_round_trips() {
        let (o, n, id) = text::<Code39>("CODE-39 $/+%");
        assert_eq!((&o[..n], id.as_str()), (&b"CODE-39 $/+%"[..], "]A0"));
        let (o, n, id) = text::<Code93>("CODE 93.$/+%");
        assert_eq!((&o[..n], id.as_str()), (&b"CODE 93.$/+%"[..], "]G0"));
        let (o, n, id) = text::<Codabar>("40156-$:/.+");
        assert_eq!((&o[..n], id.as_str()), (&b"A40156-$:/.+B"[..], "]F0"));
        let (o, n, id) = text::<Itf>("1234567");
        assert_eq!((&o[..n], id.as_str()), (&b"01234567"[..], "]I0"));
        let (o, n, id) = text::<Itf14>("1540014128876");
        assert_eq!((&o[..n], id.as_str()), (&b"15400141288763"[..], "]I1"));
    }

    #[test]
    fn test_errors() {
        let mut buf = [false; 2000];
        let Encoded::Linear { len, height } = Code128::encode_into("Hello", &mut buf).unwrap()
        else {
            panic!()
        };
        let sym = Encoded::Linear { len, height };
        let mut out = [0u8; 64];
        // Wrong symbology.
        assert_eq!(
            Code39::decode_into(sym, &buf, &mut out),
            Err(DecodeError::NotFound)
        );
        assert_eq!(
            Gs1_128::decode_into(sym, &buf, &mut out),
            Err(DecodeError::NotFound)
        );
        // Swap two data symbols: the check symbol no longer matches.
        let mut swapped = buf;
        swapped[11..22].copy_from_slice(&buf[22..33]);
        swapped[22..33].copy_from_slice(&buf[11..22]);
        assert_eq!(
            Code128::decode_into(sym, &swapped, &mut out),
            Err(DecodeError::Checksum)
        );
        assert_eq!(
            Code128::decode_into(sym, &buf, &mut out[..2]),
            Err(DecodeError::BufferTooSmall)
        );
    }
}
