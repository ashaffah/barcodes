//! GS1 element strings: parsing and writing Application Identifier (AI) data.
//!
//! Two input forms are supported:
//!
//! - Parenthesized (human readable), e.g. `"(01)12345678901231(10)ABC123"`,
//!   via [`parse_parenthesized`].
//! - Raw element string, as delivered by a scanner, e.g.
//!   `"011234567890123110ABC123\x1d21SN1"`, with a GS character (`0x1D`)
//!   after every variable-length AI except the last, via
//!   [`parse_element_string`]. [`write_element_string`] produces this form.
//!
//! A symbology identifier such as `]C1` or `]d2` is not part of the element
//! string; strip it before parsing.
//!
//! The AI tables follow the GS1 Barcode Syntax Dictionary and the
//! `fixedAIprefixLengths` table of the GS1 Barcode Syntax Engine, both
//! maintained by GS1 AISBL:
//!
//! - <https://github.com/gs1/gs1-syntax-dictionary>
//! - <https://github.com/gs1/gs1-syntax-engine>
//!
//! # Example
//!
//! ```rust
//! use barcodes::gs1::{AiSegment, MAX_SEGMENTS, parse_element_string, write_element_string};
//!
//! let input = "011234567890123110ABC123\x1d21SN1";
//! let mut segments = [AiSegment::default(); MAX_SEGMENTS];
//! let n = parse_element_string(input, &mut segments).unwrap();
//! assert_eq!(segments[0], AiSegment { ai: "01", data: "12345678901231" });
//! assert_eq!(segments[1], AiSegment { ai: "10", data: "ABC123" });
//! assert_eq!(segments[2], AiSegment { ai: "21", data: "SN1" });
//!
//! // core::fmt::Write sink; with the `alloc` feature a String works too.
//! struct Buf { bytes: [u8; 64], len: usize }
//! impl core::fmt::Write for Buf {
//!     fn write_str(&mut self, s: &str) -> core::fmt::Result {
//!         let end = self.len + s.len();
//!         self.bytes.get_mut(self.len..end).ok_or(core::fmt::Error)?.copy_from_slice(s.as_bytes());
//!         self.len = end;
//!         Ok(())
//!     }
//! }
//! let mut out = Buf { bytes: [0; 64], len: 0 };
//! write_element_string(&segments[..n], &mut out).unwrap();
//! assert_eq!(&out.bytes[..out.len], input.as_bytes());
//! ```
#![forbid(unsafe_code)]

use core::fmt;

use crate::common::errors::EncodeError;

/// Maximum number of AI segments a parser writes into its output array.
pub const MAX_SEGMENTS: usize = 32;

/// GS (group separator), the FNC1 separator in a raw element string.
pub(crate) const GS: u8 = 0x1D;

/// An (AI, data) pair borrowing slices of the input string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AiSegment<'a> {
    /// Application Identifier digits, e.g. `"01"` or `"3103"`.
    pub ai: &'a str,
    /// Data field following the AI, without any separator.
    pub data: &'a str,
}

// ---- AI tables -------------------------------------------------------------

/// Returns the length of the AI code at the start of `s` (2, 3 or 4 digits),
/// looked up from its first two digits.
///
/// All AIs sharing the same two leading digits have the same length. Returns
/// `None` if `s` does not start with two ASCII digits or if no AI is assigned
/// to that prefix.
///
/// ```rust
/// use barcodes::gs1::ai_length;
///
/// assert_eq!(ai_length("01"), Some(2));
/// assert_eq!(ai_length("2350"), Some(3));
/// assert_eq!(ai_length("3103000123"), Some(4));
/// assert_eq!(ai_length("05"), None);
/// ```
pub fn ai_length(s: &str) -> Option<usize> {
    let prefix = digit_prefix(s)?;
    match prefix {
        "00" | "01" | "02" | "03" | "10" | "11" | "12" | "13" | "15" | "16" | "17" | "20"
        | "21" | "22" | "30" | "37" | "90" | "91" | "92" | "93" | "94" | "95" | "96" | "97"
        | "98" | "99" => Some(2),
        "23" | "24" | "25" | "40" | "41" | "42" | "71" => Some(3),
        "31" | "32" | "33" | "34" | "35" | "36" | "39" | "43" | "70" | "72" | "80" | "81"
        | "82" => Some(4),
        _ => None,
    }
}

/// Returns the data length of a predefined-length AI, looked up from its
/// first two digits, or `None` if the AI is variable length.
///
/// Predefined-length AIs are the ones that need no FNC1/GS separator after
/// their data. The table also covers the prefixes 04, 14, 18 and 19, which
/// GS1 reserves as predefined length although no AI is assigned to them yet.
///
/// ```rust
/// use barcodes::gs1::fixed_data_length;
///
/// assert_eq!(fixed_data_length("00"), Some(18));
/// assert_eq!(fixed_data_length("17"), Some(6));
/// assert_eq!(fixed_data_length("3103"), Some(6));
/// assert_eq!(fixed_data_length("10"), None);
/// ```
pub fn fixed_data_length(ai: &str) -> Option<usize> {
    let prefix = digit_prefix(ai)?;
    match prefix {
        "00" => Some(18),
        "01" | "02" | "03" => Some(14),
        "04" => Some(16),
        "11" | "12" | "13" | "14" | "15" | "16" | "17" | "18" | "19" => Some(6),
        "20" => Some(2),
        "31" | "32" | "33" | "34" | "35" | "36" => Some(6),
        "41" => Some(13),
        _ => None,
    }
}

/// The first two bytes of `s` if both are ASCII digits.
fn digit_prefix(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_digit() && b[1].is_ascii_digit() {
        Some(&s[..2])
    } else {
        None
    }
}

// ---- Parsing ---------------------------------------------------------------

/// Parses parenthesized AI format such as `"(01)12345678901231(10)ABC123"`
/// into `out`, returning the number of segments.
///
/// AIs are not checked against the AI tables; any run of digits inside the
/// parentheses is accepted.
///
/// # Errors
///
/// - [`EncodeError::InvalidInput`] for malformed input (missing `(` or `)`,
///   non-digit AI, AI without data, empty input).
/// - [`EncodeError::DataTooLong`] if there are more than [`MAX_SEGMENTS`] AIs.
pub fn parse_parenthesized<'a>(
    input: &'a str,
    out: &mut [AiSegment<'a>; MAX_SEGMENTS],
) -> Result<usize, EncodeError> {
    let bytes = input.as_bytes();
    let mut pos = 0;
    let mut count = 0;

    while pos < bytes.len() {
        if bytes[pos] != b'(' {
            return Err(EncodeError::InvalidInput("expected '(' at start of AI"));
        }
        pos += 1; // skip '('

        // Read AI digits until ')'
        let ai_start = pos;
        while pos < bytes.len() && bytes[pos] != b')' {
            if !bytes[pos].is_ascii_digit() {
                return Err(EncodeError::InvalidInput("AI must contain only digits"));
            }
            pos += 1;
        }
        if pos >= bytes.len() {
            return Err(EncodeError::InvalidInput(
                "unclosed '(' in AI specification",
            ));
        }
        let ai = &input[ai_start..pos];
        pos += 1; // skip ')'

        // Read data until next '(' or end of string
        let data_start = pos;
        while pos < bytes.len() && bytes[pos] != b'(' {
            pos += 1;
        }
        let data = &input[data_start..pos];

        if data.is_empty() {
            return Err(EncodeError::InvalidInput("AI has no data"));
        }

        if count >= MAX_SEGMENTS {
            return Err(EncodeError::DataTooLong);
        }
        out[count] = AiSegment { ai, data };
        count += 1;
    }

    if count == 0 {
        return Err(EncodeError::InvalidInput("no valid AIs found in input"));
    }

    Ok(count)
}

/// Parses a raw GS1 element string into `out`, returning the number of
/// segments.
///
/// The AI length comes from [`ai_length`]. A predefined-length AI (see
/// [`fixed_data_length`]) takes exactly that many data characters. Any other
/// AI takes data up to the next GS (`0x1D`) or the end of the input.
///
/// One GS after any element string is skipped, also after predefined-length
/// data and at the end of the input, as GS1 General Specifications section
/// 7.8.6.3 requires (the GS1 Barcode Syntax Engine and zxing-cpp do the
/// same). Two GS in a row, or a GS at the start, are rejected. For input
/// without such extra separators, [`write_element_string`] reproduces the
/// input. Data content (character set, maximum length, check digits) is not
/// validated.
///
/// # Errors
///
/// [`EncodeError::InvalidInput`] with one of these messages:
///
/// - `"unknown AI"`: the next two characters are digits but no AI is
///   assigned to that prefix.
/// - `"expected AI digits"`: the next characters are not digits.
/// - `"unexpected GS separator"`: a GS where an AI should start.
/// - `"truncated AI"`: the input ends inside an AI code.
/// - `"AI must contain only digits"`: a 3- or 4-digit AI contains a non-digit.
/// - `"AI data is shorter than its fixed length"`: a predefined-length AI is
///   followed by fewer characters than required, or a GS inside that span.
/// - `"fixed-length AI data must be ASCII"`: the fixed-length span splits a
///   multi-byte character.
/// - `"AI has no data"`: a variable-length AI is directly followed by GS or
///   the end of the input.
/// - `"no valid AIs found in input"`: the input is empty.
///
/// [`EncodeError::DataTooLong`] if there are more than [`MAX_SEGMENTS`] AIs.
pub fn parse_element_string<'a>(
    input: &'a str,
    out: &mut [AiSegment<'a>; MAX_SEGMENTS],
) -> Result<usize, EncodeError> {
    let bytes = input.as_bytes();
    let mut pos = 0;
    let mut count = 0;

    while pos < bytes.len() {
        let rest = &input[pos..];
        let ai_len = match ai_length(rest) {
            Some(n) => n,
            None if bytes[pos] == GS => {
                return Err(EncodeError::InvalidInput("unexpected GS separator"));
            }
            None if digit_prefix(rest).is_some() => {
                return Err(EncodeError::InvalidInput("unknown AI"));
            }
            None if rest.len() == 1 && bytes[pos].is_ascii_digit() => {
                return Err(EncodeError::InvalidInput("truncated AI"));
            }
            None => return Err(EncodeError::InvalidInput("expected AI digits")),
        };
        let ai_end = pos + ai_len;
        if ai_end > bytes.len() {
            return Err(EncodeError::InvalidInput("truncated AI"));
        }
        if !bytes[pos..ai_end].iter().all(u8::is_ascii_digit) {
            return Err(EncodeError::InvalidInput("AI must contain only digits"));
        }
        let ai = &input[pos..ai_end];
        pos = ai_end;

        let data = if let Some(n) = fixed_data_length(ai) {
            let end = pos + n;
            if end > bytes.len() || bytes[pos..end].contains(&GS) {
                return Err(EncodeError::InvalidInput(
                    "AI data is shorter than its fixed length",
                ));
            }
            let data = input.get(pos..end).ok_or(EncodeError::InvalidInput(
                "fixed-length AI data must be ASCII",
            ))?;
            pos = end;
            data
        } else {
            let end = bytes[pos..]
                .iter()
                .position(|&b| b == GS)
                .map_or(bytes.len(), |i| pos + i);
            if end == pos {
                return Err(EncodeError::InvalidInput("AI has no data"));
            }
            let data = &input[pos..end];
            pos = end;
            data
        };

        // GS1 General Specifications 7.8.6.3: a single separator after any
        // element string must be tolerated, whether it is needed or not.
        if bytes.get(pos) == Some(&GS) {
            pos += 1;
        }

        if count >= MAX_SEGMENTS {
            return Err(EncodeError::DataTooLong);
        }
        out[count] = AiSegment { ai, data };
        count += 1;
    }

    if count == 0 {
        return Err(EncodeError::InvalidInput("no valid AIs found in input"));
    }

    Ok(count)
}

// ---- Writing ---------------------------------------------------------------

/// Writes `segments` as a raw element string to `out`.
///
/// Each segment is written as AI then data. A GS (`0x1D`) follows every
/// segment whose AI is not predefined length (see [`fixed_data_length`]),
/// except the last one. Segments are written as given, without validation.
///
/// # Errors
///
/// Returns an error only if `out` does.
pub fn write_element_string<W: fmt::Write>(segments: &[AiSegment<'_>], out: &mut W) -> fmt::Result {
    for (i, seg) in segments.iter().enumerate() {
        out.write_str(seg.ai)?;
        out.write_str(seg.data)?;
        if i + 1 < segments.len() && fixed_data_length(seg.ai).is_none() {
            out.write_char(GS as char)?;
        }
    }
    Ok(())
}

// ---- Encoder support -------------------------------------------------------

/// Checks `segments` and writes them as an element string into `buf`.
///
/// Encoders that place the element string in a symbol (Data Matrix, QR Code)
/// use this so they never emit data a reader would split differently: each AI
/// must be known, predefined-length data must have its exact length, and data
/// must be printable ASCII (a GS or non-ASCII byte inside data would be read
/// as a separator or corrupt the symbol).
pub(crate) fn encode_element_string<'b>(
    segments: &[AiSegment<'_>],
    buf: &'b mut [u8],
) -> Result<&'b [u8], EncodeError> {
    if segments.is_empty() {
        return Err(EncodeError::InvalidInput("no valid AIs found in input"));
    }
    for seg in segments {
        if ai_length(seg.ai) != Some(seg.ai.len()) || !seg.ai.bytes().all(|b| b.is_ascii_digit()) {
            return Err(EncodeError::InvalidInput("unknown AI"));
        }
        if seg.data.is_empty() {
            return Err(EncodeError::InvalidInput("AI has no data"));
        }
        if fixed_data_length(seg.ai).is_some_and(|n| n != seg.data.len()) {
            return Err(EncodeError::InvalidInput(
                "AI data does not match its fixed length",
            ));
        }
        if let Some(c) = seg.data.chars().find(|c| !(' '..='~').contains(c)) {
            return Err(EncodeError::InvalidCharacter(c));
        }
    }

    struct Sink<'s> {
        buf: &'s mut [u8],
        len: usize,
    }
    impl fmt::Write for Sink<'_> {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            let end = self.len + s.len();
            self.buf
                .get_mut(self.len..end)
                .ok_or(fmt::Error)?
                .copy_from_slice(s.as_bytes());
            self.len = end;
            Ok(())
        }
    }

    let mut sink = Sink { buf, len: 0 };
    write_element_string(segments, &mut sink).map_err(|_| EncodeError::DataTooLong)?;
    let Sink { buf, len } = sink;
    Ok(&buf[..len])
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed-capacity `fmt::Write` sink so tests also run without `alloc`.
    struct Buf {
        bytes: [u8; 512],
        len: usize,
    }

    impl Buf {
        fn new() -> Self {
            Buf {
                bytes: [0; 512],
                len: 0,
            }
        }

        fn as_str(&self) -> &str {
            core::str::from_utf8(&self.bytes[..self.len]).unwrap()
        }
    }

    impl fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            let end = self.len + s.len();
            self.bytes
                .get_mut(self.len..end)
                .ok_or(fmt::Error)?
                .copy_from_slice(s.as_bytes());
            self.len = end;
            Ok(())
        }
    }

    fn parse(input: &str) -> Result<([AiSegment<'_>; MAX_SEGMENTS], usize), EncodeError> {
        let mut segs = [AiSegment::default(); MAX_SEGMENTS];
        let n = parse_element_string(input, &mut segs)?;
        Ok((segs, n))
    }

    fn write(segments: &[AiSegment<'_>]) -> Buf {
        let mut buf = Buf::new();
        write_element_string(segments, &mut buf).unwrap();
        buf
    }

    fn seg<'a>(ai: &'a str, data: &'a str) -> AiSegment<'a> {
        AiSegment { ai, data }
    }

    fn err(msg: &'static str) -> Result<([AiSegment<'static>; MAX_SEGMENTS], usize), EncodeError> {
        Err(EncodeError::InvalidInput(msg))
    }

    #[test]
    fn test_parse_kopler_example() {
        let (segs, n) = parse("90NIE-CONTOH\x1d10B-CONTOH\x1d1729103121CONTOH-I-0111").unwrap();
        assert_eq!(
            &segs[..n],
            &[
                seg("90", "NIE-CONTOH"),
                seg("10", "B-CONTOH"),
                seg("17", "291031"),
                seg("21", "CONTOH-I-0111"),
            ]
        );
    }

    #[test]
    fn test_round_trip() {
        for input in [
            "90NIE-CONTOH\x1d10B-CONTOH\x1d1729103121CONTOH-I-0111",
            "0112345678901231",
            "00123456789012345675",
            "011234567890123110ABC123\x1d21SN1",
            "3103000123410123456789012810LOT",
            "2351234\x1d70032501011200\x1d422203\x1d8200https://example.com",
        ] {
            let (segs, n) = parse(input).unwrap();
            assert_eq!(write(&segs[..n]).as_str(), input, "input {input:?}");
        }
    }

    #[test]
    fn test_parse_ai_lengths() {
        let (segs, n) = parse("3103000123410123456789012810LOT").unwrap();
        assert_eq!(
            &segs[..n],
            &[
                seg("3103", "000123"),
                seg("410", "1234567890128"),
                seg("10", "LOT"),
            ]
        );
    }

    #[test]
    fn test_parse_matches_parenthesized() {
        let mut a = [AiSegment::default(); MAX_SEGMENTS];
        let mut b = [AiSegment::default(); MAX_SEGMENTS];
        let na = parse_parenthesized("(01)12345678901231(10)ABC123(17)291031", &mut a).unwrap();
        let nb = parse_element_string("011234567890123110ABC123\x1d17291031", &mut b).unwrap();
        assert_eq!(&a[..na], &b[..nb]);
    }

    #[test]
    fn test_write_gs_rules() {
        // GS after variable-length AIs only, never after the last segment.
        let segs = [seg("10", "A"), seg("17", "291031"), seg("21", "B")];
        assert_eq!(write(&segs).as_str(), "10A\x1d1729103121B");
        assert_eq!(write(&segs[..1]).as_str(), "10A");
        assert_eq!(write(&[]).as_str(), "");
    }

    #[test]
    fn test_error_unknown_ai() {
        assert_eq!(parse("05123"), err("unknown AI"));
        assert_eq!(parse("10A\x1d99B\x1d14123456"), err("unknown AI"));
    }

    #[test]
    fn test_error_fixed_data_too_short() {
        assert_eq!(
            parse("0112345"),
            err("AI data is shorter than its fixed length")
        );
        assert_eq!(
            parse("17291\x1d10A"),
            err("AI data is shorter than its fixed length")
        );
    }

    #[test]
    fn test_error_too_many_segments() {
        let mut input = Buf::new();
        for _ in 0..MAX_SEGMENTS {
            fmt::Write::write_str(&mut input, "20").unwrap();
            fmt::Write::write_str(&mut input, "01").unwrap();
        }
        assert_eq!(parse(input.as_str()).unwrap().1, MAX_SEGMENTS);
        fmt::Write::write_str(&mut input, "2001").unwrap();
        assert_eq!(parse(input.as_str()), Err(EncodeError::DataTooLong));
    }

    #[test]
    fn test_extra_separator_tolerated() {
        // Same cases the GS1 Barcode Syntax Engine accepts in its tests.
        let (segs, n) = parse("0112345678901231\x1d991234").unwrap();
        assert_eq!(
            &segs[..n],
            &[seg("01", "12345678901231"), seg("99", "1234")]
        );
        assert_eq!(write(&segs[..n]).as_str(), "0112345678901231991234");

        let (segs, n) = parse("242123456\x1d").unwrap();
        assert_eq!(&segs[..n], &[seg("242", "123456")]);

        let (segs, n) = parse("17291031\x1d").unwrap();
        assert_eq!(&segs[..n], &[seg("17", "291031")]);
    }

    #[test]
    fn test_error_separators() {
        assert_eq!(parse("\x1d10A"), err("unexpected GS separator"));
        assert_eq!(parse("10A\x1d\x1d21B"), err("unexpected GS separator"));
        assert_eq!(parse("17291031\x1d\x1d10A"), err("unexpected GS separator"));
        assert_eq!(parse("10A\x1d\x1d"), err("unexpected GS separator"));
        assert_eq!(parse("10\x1d21B"), err("AI has no data"));
        assert_eq!(parse("10"), err("AI has no data"));
    }

    #[test]
    fn test_error_malformed_ai() {
        assert_eq!(parse(""), err("no valid AIs found in input"));
        assert_eq!(parse("AB12"), err("expected AI digits"));
        assert_eq!(parse("10A\x1d1"), err("truncated AI"));
        assert_eq!(parse("310"), err("truncated AI"));
        assert_eq!(parse("31A3000123"), err("AI must contain only digits"));
        assert_eq!(
            parse("201\u{e9}"),
            err("fixed-length AI data must be ASCII")
        );
    }

    #[test]
    fn test_ai_tables() {
        assert_eq!(ai_length(""), None);
        assert_eq!(ai_length("9"), None);
        assert_eq!(ai_length("90"), Some(2));
        assert_eq!(ai_length("7003"), Some(4));
        assert_eq!(ai_length("710"), Some(3));
        assert_eq!(fixed_data_length("01"), Some(14));
        assert_eq!(fixed_data_length("04"), Some(16));
        assert_eq!(fixed_data_length("20"), Some(2));
        assert_eq!(fixed_data_length("410"), Some(13));
        assert_eq!(fixed_data_length("23"), None);
        assert_eq!(fixed_data_length("422"), None);
    }

    #[test]
    fn test_encode_element_string_checks() {
        let mut buf = [0u8; 64];
        let ok = encode_element_string(&[seg("10", "A"), seg("17", "291031")], &mut buf).unwrap();
        assert_eq!(ok, b"10A\x1d17291031");

        let mut buf = [0u8; 64];
        let check = |segs: &[AiSegment<'_>]| encode_element_string(segs, &mut [0u8; 64]).err();
        assert_eq!(
            check(&[]),
            Some(EncodeError::InvalidInput("no valid AIs found in input"))
        );
        assert_eq!(
            check(&[seg("05", "1")]),
            Some(EncodeError::InvalidInput("unknown AI"))
        );
        assert_eq!(
            check(&[seg("310", "1")]),
            Some(EncodeError::InvalidInput("unknown AI"))
        );
        assert_eq!(
            check(&[seg("10", "")]),
            Some(EncodeError::InvalidInput("AI has no data"))
        );
        assert_eq!(
            check(&[seg("17", "2910")]),
            Some(EncodeError::InvalidInput(
                "AI data does not match its fixed length"
            ))
        );
        assert_eq!(
            check(&[seg("10", "A\x1dB")]),
            Some(EncodeError::InvalidCharacter('\x1d'))
        );
        assert_eq!(
            check(&[seg("10", "\u{e9}")]),
            Some(EncodeError::InvalidCharacter('\u{e9}'))
        );
        assert_eq!(
            encode_element_string(&[seg("10", "ABCDEFGH")], &mut buf[..4]),
            Err(EncodeError::DataTooLong)
        );
    }
}
