//! GS1-128 barcode encoder.
//!
//! GS1-128 is a variant of Code 128 that uses the FNC1 character as the first
//! data character after the start code to signal GS1 application.
//!
//! Application Identifiers (AIs) are parsed from parenthesized input such as:
//! `"(01)12345678901231(10)ABC123"`
//!
//! Variable-length AIs are terminated by inserting an FNC1 separator.
//!
//! # Structure
//!
//! ```text
//! Start-B  FNC1  [AI data]  [FNC1 separator]  [AI data...]  Check  Stop
//! ```
#![forbid(unsafe_code)]

use super::element_string::{AiSegment, MAX_SEGMENTS, fixed_data_length, parse_parenthesized};
use crate::common::{errors::EncodeError, traits::BarcodeEncoder, types::Encoded};
use crate::linear::code128::{FNC1, MAX_SYMBOLS, START_B, STOP, compute_check, symbols_to_bars};

// ---- Public encoder --------------------------------------------------------

/// GS1-128 barcode encoder.
///
/// Accepts parenthesized AI format such as `"(01)12345678901231(10)ABC123"`.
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

impl BarcodeEncoder for Gs1_128 {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        if input.trim().is_empty() {
            return Err(EncodeError::InvalidInput("GS1-128 input must not be empty"));
        }

        let mut segments = [AiSegment { ai: "", data: "" }; MAX_SEGMENTS];
        let count = parse_parenthesized(input.trim(), &mut segments)?;
        let len = build_barcode(&segments[..count], buf)?;

        Ok(Encoded::Linear { len, height: 50 })
    }

    fn symbology_name() -> &'static str {
        "GS1-128"
    }
}

// ---- Helpers ---------------------------------------------------------------

/// Build the Code 128 symbol sequence for a GS1-128 barcode, writing bars into `buf`.
///
/// The whole message is encoded in Code Set B with a leading FNC1 (the GS1
/// indicator) and FNC1 separators after variable-length AIs.  Code B encodes
/// every AI and data byte consistently, so the symbol decodes correctly (Code C
/// numeric compaction is intentionally not used to avoid mode-switch errors).
fn build_barcode(segments: &[AiSegment], buf: &mut [bool]) -> Result<usize, EncodeError> {
    let mut symbols = [0u8; MAX_SYMBOLS];
    let mut n = 0;
    macro_rules! push {
        ($v:expr) => {{
            if n >= MAX_SYMBOLS {
                return Err(EncodeError::DataTooLong);
            }
            symbols[n] = $v;
            n += 1;
        }};
    }

    // Start Code B, then FNC1 to mark the symbol as GS1.
    push!(START_B);
    push!(FNC1);

    for (i, seg) in segments.iter().enumerate() {
        // AI digits, then data — all as Code B values.
        for byte in seg.ai.bytes() {
            push!(byte - 0x20);
        }
        for c in seg.data.chars() {
            if !(' '..='~').contains(&c) {
                return Err(EncodeError::InvalidCharacter(c));
            }
            push!(c as u8 - 0x20);
        }

        // FNC1 separator after a variable-length AI (not after the last one).
        if i + 1 < segments.len() && fixed_data_length(seg.ai).is_none() {
            push!(FNC1);
        }
    }

    // Check symbol, then stop.
    let check = compute_check(&symbols[..n]);
    push!(check);
    push!(STOP);

    symbols_to_bars(&symbols[..n], buf)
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

    #[test]
    fn test_no_fnc1_after_predefined_length_ai() {
        // (3103) and (410) are predefined length by their first two digits,
        // so no FNC1 follows them and both orders need the same symbol count.
        assert_eq!(
            encode_len("(3103)000123(17)291031"),
            encode_len("(17)291031(3103)000123")
        );
        assert_eq!(
            encode_len("(410)1234567890128(17)291031"),
            encode_len("(17)291031(410)1234567890128")
        );
        // A variable-length AI that is not last adds one FNC1 (11 modules).
        assert_eq!(
            encode_len("(10)AB(17)291031"),
            encode_len("(17)291031(10)AB") + 11
        );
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
}
