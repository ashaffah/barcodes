//! GS1-128 barcode encoder.
//!
//! GS1-128 is a variant of Code 128 that uses the FNC1 character as the first
//! data character after the start code to signal GS1 application.
//!
//! Application Identifiers (AIs) are parsed from parenthesized input such as:
//! `"(01)12345678901231(10)ABC123"`
//!
//! Variable-length AIs are terminated by inserting an FNC1 separator. Subsets
//! are chosen as for [`Code128`](crate::linear::code128::Code128), so runs of
//! digits use subset C.
//!
//! # Structure
//!
//! ```text
//! Start  FNC1  [AI data]  [FNC1 separator]  [AI data...]  Check  Stop
//! ```
#![forbid(unsafe_code)]

use super::element_string::{self, AiSegment, MAX_SEGMENTS, parse_parenthesized};
use crate::common::{errors::EncodeError, traits::BarcodeEncoder, types::Encoded};
use crate::linear::code128::{
    MAX_DATA, MAX_SYMBOLS, STOP, compute_check, encode_data, symbols_to_bars,
};

// ---- Public encoder --------------------------------------------------------

/// GS1-128 barcode encoder.
///
/// [`BarcodeEncoder::encode_into`] accepts parenthesized input such as
/// `"(01)12345678901231(10)ABC123"`; [`Gs1_128::encode_segments_into`] takes
/// segments directly. Each AI must be known, predefined-length AIs must have
/// exactly their data length, and data must be printable ASCII, the same rules
/// as the GS1 2D encoders.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::gs1::gs1_128::Gs1_128;
///
/// let mut buf = [false; 1024];
/// let Encoded::Linear { len, .. } = Gs1_128::encode_into("(01)12345678901231", &mut buf).unwrap()
/// else { unreachable!() };
/// let bars = &buf[..len];
/// ```
pub struct Gs1_128;

impl Gs1_128 {
    /// Encodes `segments` into a GS1-128 symbol written to `buf`.
    ///
    /// # Errors
    ///
    /// - [`EncodeError::InvalidInput`] for an unknown AI, empty data, or
    ///   predefined-length data of the wrong length.
    /// - [`EncodeError::InvalidCharacter`] for data outside printable ASCII.
    /// - [`EncodeError::DataTooLong`] if the data needs too many symbols.
    /// - [`EncodeError::BufferTooSmall`] if `buf` is smaller than the symbol.
    pub fn encode_segments_into(
        segments: &[AiSegment<'_>],
        buf: &mut [bool],
    ) -> Result<Encoded, EncodeError> {
        let len = build_barcode(segments, buf)?;
        Ok(Encoded::Linear { len, height: 50 })
    }
}

impl BarcodeEncoder for Gs1_128 {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        if input.trim().is_empty() {
            return Err(EncodeError::InvalidInput("GS1-128 input must not be empty"));
        }

        let mut segments = [AiSegment { ai: "", data: "" }; MAX_SEGMENTS];
        let count = parse_parenthesized(input.trim(), &mut segments)?;
        Self::encode_segments_into(&segments[..count], buf)
    }

    fn symbology_name() -> &'static str {
        "GS1-128"
    }
}

// ---- Helpers ---------------------------------------------------------------

/// Build the Code 128 symbol sequence for a GS1-128 barcode, writing bars into `buf`.
fn build_barcode(segments: &[AiSegment], buf: &mut [bool]) -> Result<usize, EncodeError> {
    let mut symbols = [0u8; MAX_SYMBOLS];
    let mut n = data_symbols(segments, &mut symbols[..MAX_SYMBOLS - 2])?;

    // Check symbol, then stop.
    symbols[n] = compute_check(&symbols[..n]);
    n += 1;
    symbols[n] = STOP;
    n += 1;

    symbols_to_bars(&symbols[..n], buf)
}

/// Start code and data symbol values: the element string (GS after
/// variable-length AIs, except the last) with a leading FNC1, the GS1
/// indicator, and each GS as FNC1.
fn data_symbols(segments: &[AiSegment], out: &mut [u8]) -> Result<usize, EncodeError> {
    let mut text = [0u8; MAX_DATA];
    let text = element_string::encode_element_string(segments, &mut text)?;
    encode_data(text, true, true, out)
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_len(input: &str) -> usize {
        let mut buf = [false; 2048];
        match Gs1_128::encode_into(input, &mut buf).unwrap() {
            Encoded::Linear { len, .. } => len,
            _ => panic!("expected linear"),
        }
    }

    fn parse(input: &str) -> ([AiSegment<'_>; MAX_SEGMENTS], usize) {
        let mut segs = [AiSegment { ai: "", data: "" }; MAX_SEGMENTS];
        let n = parse_parenthesized(input, &mut segs).unwrap();
        (segs, n)
    }

    #[test]
    fn test_encode_single_ai() {
        assert!(encode_len("(01)12345678901231") > 0);
    }

    #[test]
    fn test_encode_multiple_ai() {
        assert!(encode_len("(01)12345678901231(10)ABC123") > 0);
    }

    #[test]
    fn test_parse_ai_digits_only() {
        let (segs, n) = parse("(01)12345678901231");
        assert_eq!(n, 1);
        assert_eq!(segs[0].ai, "01");
        assert_eq!(segs[0].data, "12345678901231");
    }

    #[test]
    fn test_parse_multiple_ais() {
        let (segs, n) = parse("(01)12345678901231(10)LOT123");
        assert_eq!(n, 2);
        assert_eq!(segs[0].ai, "01");
        assert_eq!(segs[1].ai, "10");
        assert_eq!(segs[1].data, "LOT123");
    }

    #[test]
    fn test_invalid_no_parens() {
        let mut buf = [false; 2048];
        assert!(Gs1_128::encode_into("0112345678901231", &mut buf).is_err());
    }

    #[test]
    fn test_empty_input() {
        let mut buf = [false; 2048];
        assert!(Gs1_128::encode_into("", &mut buf).is_err());
    }

    #[test]
    fn test_symbology_name() {
        assert_eq!(Gs1_128::symbology_name(), "GS1-128");
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn test_svg_output() {
        let svg = Gs1_128::encode("(01)12345678901231")
            .unwrap()
            .to_svg_string();
        assert!(svg.starts_with("<svg "));
    }

    /// Data symbol values (start code first, check and stop excluded).
    fn symbols(input: &str, out: &mut [u8; MAX_SYMBOLS]) -> usize {
        let (segs, n) = parse(input);
        data_symbols(&segs[..n], out).unwrap()
    }

    #[test]
    fn test_no_fnc1_after_predefined_length_ai() {
        // (3103) and (410) are predefined length by their first two digits, so
        // only the leading FNC1 (102) appears; a variable-length AI that is not
        // last adds one.
        let fnc1s = |input: &str| {
            let mut out = [0u8; MAX_SYMBOLS];
            let n = symbols(input, &mut out);
            out[1..n].iter().filter(|&&v| v == 102).count()
        };
        assert_eq!(fnc1s("(3103)000123(17)291031"), 1);
        assert_eq!(fnc1s("(410)1234567890128(17)291031"), 1);
        assert_eq!(fnc1s("(10)AB(17)291031"), 2);
    }

    #[test]
    fn test_digits_use_subset_c() {
        // Start C (105), FNC1, then 01 12 34 56 78 90 12 31 as digit pairs.
        let mut out = [0u8; MAX_SYMBOLS];
        let n = symbols("(01)12345678901231", &mut out);
        assert_eq!(&out[..n], &[105, 102, 1, 12, 34, 56, 78, 90, 12, 31]);
    }

    #[test]
    fn test_rejects_characters_outside_code_set_b() {
        let mut buf = [false; 2048];
        assert_eq!(
            Gs1_128::encode_into("(10)AB\u{e9}C", &mut buf),
            Err(EncodeError::InvalidCharacter('\u{e9}'))
        );
        assert_eq!(
            Gs1_128::encode_into("(10)A\tB", &mut buf),
            Err(EncodeError::InvalidCharacter('\t'))
        );
    }

    #[test]
    fn test_rejects_unknown_ai_and_wrong_fixed_length() {
        let mut buf = [false; 2048];
        assert_eq!(
            Gs1_128::encode_into("(05)123", &mut buf),
            Err(EncodeError::InvalidInput("unknown AI"))
        );
        assert_eq!(
            Gs1_128::encode_into("(01)1234", &mut buf),
            Err(EncodeError::InvalidInput(
                "AI data does not match its fixed length"
            ))
        );
    }

    #[test]
    fn test_segments_match_parenthesized() {
        let mut a = [false; 2048];
        let mut b = [false; 2048];
        let ra = Gs1_128::encode_into("(01)12345678901231(10)ABC", &mut a).unwrap();
        let segs = [
            AiSegment {
                ai: "01",
                data: "12345678901231",
            },
            AiSegment {
                ai: "10",
                data: "ABC",
            },
        ];
        let rb = Gs1_128::encode_segments_into(&segs, &mut b).unwrap();
        assert_eq!(ra, rb);
        assert_eq!(a, b);
    }
}
