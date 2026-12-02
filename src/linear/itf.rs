//! ITF (Interleaved 2 of 5) barcode encoder.
//!
//! ITF is a numeric-only barcode that encodes pairs of digits: the first digit
//! of each pair is encoded in the bars, and the second digit is encoded in the
//! spaces that separate those bars.
//!
//! # Structure
//!
//! ```text
//! start(NNNN) + digit-pairs + stop(WNN)
//! ```
//!
//! Wide = 3 modules, narrow = 1 module.
//! Input must have an even number of digits.
#![forbid(unsafe_code)]

use crate::common::{
    buffer::SliceWriter, errors::EncodeError, traits::BarcodeEncoder, types::Encoded,
};

// ---- Encoding table --------------------------------------------------------

/// ITF encoding patterns indexed by digit 0-9.
/// Each pattern is 5 booleans: false=narrow, true=wide.
/// Pattern: NNWWN, WNNNW, NWNNW, WWNNN, NNWNW, WNWNN, NWWNN, NNNWW, WNNWN, NWNWN
pub(crate) const ITF_TABLE: [[bool; 5]; 10] = [
    [false, false, true, true, false], // 0: NNWWN
    [true, false, false, false, true], // 1: WNNNW
    [false, true, false, false, true], // 2: NWNNW
    [true, true, false, false, false], // 3: WWNNN
    [false, false, true, false, true], // 4: NNWNW
    [true, false, true, false, false], // 5: WNWNN
    [false, true, true, false, false], // 6: NWWNN
    [false, false, false, true, true], // 7: NNNWW
    [true, false, false, true, false], // 8: WNNWN
    [false, true, false, true, false], // 9: NWNWN
];

// ---- Public encoder --------------------------------------------------------

/// ITF (Interleaved 2 of 5) barcode encoder.
///
/// Encodes even-length numeric strings.  If the input has an odd number of
/// digits, a leading zero is prepended automatically.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::linear::itf::Itf;
///
/// let mut buf = [false; 256];
/// let Encoded::Linear { len, .. } = Itf::encode_into("12345678", &mut buf).unwrap()
/// else { unreachable!() };
/// let bars = &buf[..len];
/// ```
pub struct Itf;

impl BarcodeEncoder for Itf {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(EncodeError::InvalidInput("ITF input must not be empty"));
        }
        if !trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Err(EncodeError::InvalidInput(
                "ITF input must contain digits only",
            ));
        }

        // Pad to even length with a virtual leading zero if necessary — no
        // allocation, handled by an index offset in `encode_bars`.
        let pad = !trimmed.len().is_multiple_of(2);
        let len = encode_bars(trimmed.as_bytes(), pad, buf)?;

        Ok(Encoded::Linear { len, height: 50 })
    }

    fn symbology_name() -> &'static str {
        "ITF"
    }
}

// ---- ITF-14 ----------------------------------------------------------------

/// ITF-14 bearer bar thickness in modules (Zint's default box width).
const ITF14_BEARER: usize = 5;
/// Quiet zone on each side of the bars, inside the bearer box (GS1 General
/// Specifications 5.3.2.2: at least 10X).
const ITF14_QUIET: usize = 10;
/// Bar height in modules, the same display height `Itf` reports.
const ITF14_BAR_HEIGHT: usize = 50;
/// Modules for 14 digits: start (4) + 7 pairs × 18 + stop (5).
const ITF14_BARS: usize = 135;

/// ITF-14 encoder: a GTIN-14 as Interleaved 2 of 5 with a bearer bar box.
///
/// Accepts 13 digits (the check digit is computed) or 14 digits (the check
/// digit is verified). ITF-14 must be printed with bearer bars, and the
/// renderers in this crate only draw modules, so the result is an
/// [`Encoded::Matrix`] that already contains the box: a 5-module bearer bar
/// around a 10-module quiet zone on each side of the bars, as Zint draws it
/// by default.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::linear::itf::Itf14;
///
/// let mut buf = [false; 165 * 60];
/// let Encoded::Matrix { width, height } = Itf14::encode_into("1234567890123", &mut buf).unwrap()
/// else { unreachable!() };
/// assert_eq!((width, height), (165, 60));
/// ```
pub struct Itf14;

impl BarcodeEncoder for Itf14 {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let trimmed = input.trim().as_bytes();
        if !trimmed.iter().all(u8::is_ascii_digit) {
            return Err(EncodeError::InvalidInput(
                "ITF-14 input must contain digits only",
            ));
        }
        let mut digits = [0u8; 14];
        match trimmed.len() {
            13 | 14 => digits[..13].copy_from_slice(&trimmed[..13]),
            _ => {
                return Err(EncodeError::InvalidInput(
                    "ITF-14 input must be 13 or 14 digits",
                ));
            }
        }
        digits[13] = gs1_check_digit(&digits[..13]);
        if trimmed.len() == 14 && trimmed[13] != digits[13] {
            return Err(EncodeError::InvalidInput("ITF-14 check digit mismatch"));
        }

        let mut bars = [false; ITF14_BARS];
        let len = encode_bars(&digits, false, &mut bars)?;
        debug_assert_eq!(len, ITF14_BARS);

        let width = 2 * (ITF14_BEARER + ITF14_QUIET) + ITF14_BARS;
        let height = 2 * ITF14_BEARER + ITF14_BAR_HEIGHT;
        let cells = buf
            .get_mut(..width * height)
            .ok_or(EncodeError::BufferTooSmall)?;
        for (y, row) in cells.chunks_mut(width).enumerate() {
            let bearer_row = y < ITF14_BEARER || y >= height - ITF14_BEARER;
            for (x, cell) in row.iter_mut().enumerate() {
                *cell = if bearer_row || x < ITF14_BEARER || x >= width - ITF14_BEARER {
                    true
                } else {
                    let bx = x.wrapping_sub(ITF14_BEARER + ITF14_QUIET);
                    bx < ITF14_BARS && bars[bx]
                };
            }
        }

        Ok(Encoded::Matrix { width, height })
    }

    fn symbology_name() -> &'static str {
        "ITF-14"
    }
}

/// GS1 mod-10 check digit (ASCII) over ASCII `digits`, weights 3, 1, 3, ...
/// from the right.
pub(crate) fn gs1_check_digit(digits: &[u8]) -> u8 {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &d)| (d - b'0') as u32 * if i % 2 == 0 { 3 } else { 1 })
        .sum();
    b'0' + ((10 - sum % 10) % 10) as u8
}

// ---- Helpers ---------------------------------------------------------------

fn encode_bars(digits: &[u8], pad: bool, buf: &mut [bool]) -> Result<usize, EncodeError> {
    let pad = pad as usize;
    let total = digits.len() + pad;
    // Logical digit at position `i`, treating a leading pad zero if present.
    let digit = |i: usize| -> usize {
        if i < pad {
            0
        } else {
            (digits[i - pad] - b'0') as usize
        }
    };

    let mut w = SliceWriter::new(buf);

    // Start pattern: 4 narrow bars/spaces = NNNN = dark, light, dark, light
    w.push(true)?;
    w.push(false)?;
    w.push(true)?;
    w.push(false)?;

    // Encode pairs: first digit in bars, second in spaces.
    let mut i = 0;
    while i + 1 < total {
        let p1 = &ITF_TABLE[digit(i)];
        let p2 = &ITF_TABLE[digit(i + 1)];
        for j in 0..5 {
            w.push_run(true, if p1[j] { 3 } else { 1 })?; // bar
            w.push_run(false, if p2[j] { 3 } else { 1 })?; // space
        }
        i += 2;
    }

    // Stop pattern: WNN = wide-bar, narrow-space, narrow-bar
    w.push_run(true, 3)?; // wide bar
    w.push(false)?; // narrow space
    w.push(true)?; // narrow bar

    Ok(w.len())
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn encode<'a>(input: &str, buf: &'a mut [bool]) -> &'a [bool] {
        match Itf::encode_into(input, buf).unwrap() {
            Encoded::Linear { len, .. } => &buf[..len],
            _ => panic!("expected linear"),
        }
    }

    #[test]
    fn test_encode_even_digits() {
        let mut buf = [false; 512];
        assert!(!encode("12345678", &mut buf).is_empty());
    }

    #[test]
    fn test_encode_odd_digits_padded() {
        // Odd length gets a virtual leading zero; bars must match the padded form.
        let mut buf_odd = [false; 512];
        let mut buf_even = [false; 512];
        let odd = encode("1234567", &mut buf_odd);
        let even = encode("01234567", &mut buf_even);
        assert_eq!(odd, even);
    }

    #[test]
    fn test_invalid_characters() {
        let mut buf = [false; 512];
        assert!(Itf::encode_into("1234A678", &mut buf).is_err());
    }

    #[test]
    fn test_empty_input() {
        let mut buf = [false; 512];
        assert!(Itf::encode_into("", &mut buf).is_err());
    }

    #[test]
    fn test_buffer_too_small() {
        let mut buf = [false; 8];
        assert_eq!(
            Itf::encode_into("12345678", &mut buf),
            Err(EncodeError::BufferTooSmall)
        );
    }

    #[test]
    fn test_symbology_name() {
        assert_eq!(Itf::symbology_name(), "ITF");
    }

    #[test]
    fn test_bar_length_two_digits() {
        // Input "12": start(4) + pair(18) + stop(5) = 27 modules.
        let mut buf = [false; 512];
        assert_eq!(encode("12", &mut buf).len(), 27);
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn test_svg_output() {
        let svg = Itf::encode("1234").unwrap().to_svg_string();
        assert!(svg.starts_with("<svg "));
    }

    fn encode_itf14(input: &str, buf: &mut [bool]) -> (usize, usize) {
        match Itf14::encode_into(input, buf).unwrap() {
            Encoded::Matrix { width, height } => (width, height),
            _ => panic!("expected matrix"),
        }
    }

    #[test]
    fn test_itf14_check_digit_and_layout() {
        let mut a = [false; 165 * 60];
        let mut b = [false; 165 * 60];
        // GS1 check digit of 1234567890123 is 1.
        assert_eq!(encode_itf14("1234567890123", &mut a), (165, 60));
        assert_eq!(encode_itf14("12345678901231", &mut b), (165, 60));
        assert_eq!(a, b);

        // Middle row: bearer, quiet zone, then the ITF bars of all 14 digits.
        let row = &a[30 * 165..31 * 165];
        assert!(row[..5].iter().all(|&m| m));
        assert!(row[5..15].iter().all(|&m| !m));
        let mut itf = [false; 512];
        let Encoded::Linear { len, .. } = Itf::encode_into("12345678901231", &mut itf).unwrap()
        else {
            panic!("expected linear")
        };
        assert_eq!(&row[15..15 + len], &itf[..len]);
        assert!(row[150..160].iter().all(|&m| !m));
        assert!(row[160..].iter().all(|&m| m));
        // Top and bottom bearer bars.
        assert!(a[..5 * 165].iter().all(|&m| m));
        assert!(a[55 * 165..].iter().all(|&m| m));
    }

    #[test]
    fn test_itf14_errors() {
        let mut buf = [false; 165 * 60];
        assert_eq!(
            Itf14::encode_into("12345678901234", &mut buf),
            Err(EncodeError::InvalidInput("ITF-14 check digit mismatch"))
        );
        assert!(Itf14::encode_into("123456789012", &mut buf).is_err());
        assert!(Itf14::encode_into("123456789012A", &mut buf).is_err());
        assert_eq!(
            Itf14::encode_into("1234567890123", &mut buf[..100]),
            Err(EncodeError::BufferTooSmall)
        );
        assert_eq!(Itf14::symbology_name(), "ITF-14");
    }
}
