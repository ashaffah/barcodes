//! Code 128 barcode encoder.
//!
//! Code 128 is a high-density linear barcode capable of encoding the full 128
//! ASCII character set.  It uses three subsets:
//!
//! - **Code 128A** — ASCII 00–95 (control codes + uppercase + digits).
//! - **Code 128B** — ASCII 32–127 (all printable ASCII).
//! - **Code 128C** — pairs of digits 00–99 (compact numeric encoding).
//!
//! The encoder switches between subsets (start code, CODE A/B/C latches and
//! SHIFT) so that the symbol has the fewest symbol characters possible.
//!
//! # Symbol layout
//!
//! Each of the 103 data symbols (and 3 start codes) is 11 modules wide (3
//! dark bars + 3 light spaces).  The stop symbol is 13 modules wide.
//!
//! # Example
//!
//! ```rust
//! use barcodes::common::traits::BarcodeEncoder;
//! use barcodes::common::types::Encoded;
//! use barcodes::linear::code128::Code128;
//!
//! let mut buf = [false; 512];
//! let Encoded::Linear { len, .. } = Code128::encode_into("Hello", &mut buf).unwrap()
//! else { unreachable!() };
//! let bars = &buf[..len];
//! ```
#![forbid(unsafe_code)]

use crate::common::{
    buffer::SliceWriter, errors::EncodeError, traits::BarcodeEncoder, types::Encoded,
};

/// Maximum number of input bytes supported in a single symbol.
pub(crate) const MAX_DATA: usize = 512;
/// Maximum number of Code 128 symbols (data + start + check + stop).
pub(crate) const MAX_SYMBOLS: usize = MAX_DATA + 3;

// ---- Symbol table ----------------------------------------------------------

/// Code 128 symbol bar patterns (indices 0–106).
///
/// Each entry is a 6-element array of bar/space widths in modules:
/// [bar, space, bar, space, bar, space] — always sums to 11.
/// Index 106 is the stop symbol (sums to 13, 7 elements).
///
/// Source: ISO/IEC 15417:2007 Annex A.
pub(crate) const PATTERNS: &[[u8; 6]; 107] = &[
    [2, 1, 2, 2, 2, 2], // 0
    [2, 2, 2, 1, 2, 2], // 1
    [2, 2, 2, 2, 2, 1], // 2
    [1, 2, 1, 2, 2, 3], // 3
    [1, 2, 1, 3, 2, 2], // 4
    [1, 3, 1, 2, 2, 2], // 5
    [1, 2, 2, 2, 1, 3], // 6
    [1, 2, 2, 3, 1, 2], // 7
    [1, 3, 2, 2, 1, 2], // 8
    [2, 2, 1, 2, 1, 3], // 9
    [2, 2, 1, 3, 1, 2], // 10
    [2, 3, 1, 2, 1, 2], // 11
    [1, 1, 2, 2, 3, 2], // 12
    [1, 2, 2, 1, 3, 2], // 13
    [1, 2, 2, 2, 3, 1], // 14
    [1, 1, 3, 2, 2, 2], // 15
    [1, 2, 3, 1, 2, 2], // 16
    [1, 2, 3, 2, 2, 1], // 17
    [2, 2, 3, 2, 1, 1], // 18
    [2, 2, 1, 1, 3, 2], // 19  (corrected)
    [2, 2, 1, 2, 3, 1], // 20
    [2, 1, 3, 2, 1, 2], // 21
    [2, 2, 3, 1, 1, 2], // 22
    [3, 1, 2, 1, 3, 1], // 23
    [3, 1, 1, 2, 2, 2], // 24
    [3, 2, 1, 1, 2, 2], // 25
    [3, 2, 1, 2, 2, 1], // 26
    [3, 1, 2, 2, 1, 2], // 27
    [3, 2, 2, 1, 1, 2], // 28
    [3, 2, 2, 2, 1, 1], // 29
    [2, 1, 2, 1, 2, 3], // 30
    [2, 1, 2, 3, 2, 1], // 31
    [2, 3, 2, 1, 2, 1], // 32
    [1, 1, 1, 3, 2, 3], // 33
    [1, 3, 1, 1, 2, 3], // 34
    [1, 3, 1, 3, 2, 1], // 35
    [1, 1, 2, 3, 1, 3], // 36
    [1, 3, 2, 1, 1, 3], // 37
    [1, 3, 2, 3, 1, 1], // 38
    [2, 1, 1, 3, 1, 3], // 39
    [2, 3, 1, 1, 1, 3], // 40
    [2, 3, 1, 3, 1, 1], // 41
    [1, 1, 2, 1, 3, 3], // 42
    [1, 1, 2, 3, 3, 1], // 43
    [1, 3, 2, 1, 3, 1], // 44
    [1, 1, 3, 1, 2, 3], // 45
    [1, 1, 3, 3, 2, 1], // 46
    [1, 3, 3, 1, 2, 1], // 47
    [3, 1, 3, 1, 2, 1], // 48
    [2, 1, 1, 3, 3, 1], // 49
    [2, 3, 1, 1, 3, 1], // 50
    [2, 1, 3, 1, 1, 3], // 51
    [2, 1, 3, 3, 1, 1], // 52
    [2, 1, 3, 1, 3, 1], // 53
    [3, 1, 1, 1, 2, 3], // 54
    [3, 1, 1, 3, 2, 1], // 55
    [3, 3, 1, 1, 2, 1], // 56
    [3, 1, 2, 1, 1, 3], // 57
    [3, 1, 2, 3, 1, 1], // 58
    [3, 3, 2, 1, 1, 1], // 59
    [3, 1, 4, 1, 1, 1], // 60
    [2, 2, 1, 4, 1, 1], // 61
    [4, 3, 1, 1, 1, 1], // 62
    [1, 1, 1, 2, 2, 4], // 63
    [1, 1, 1, 4, 2, 2], // 64
    [1, 2, 1, 1, 2, 4], // 65
    [1, 2, 1, 4, 2, 1], // 66
    [1, 4, 1, 1, 2, 2], // 67
    [1, 4, 1, 2, 2, 1], // 68
    [1, 1, 2, 2, 1, 4], // 69
    [1, 1, 2, 4, 1, 2], // 70
    [1, 2, 2, 1, 1, 4], // 71
    [1, 2, 2, 4, 1, 1], // 72
    [1, 4, 2, 1, 1, 2], // 73
    [1, 4, 2, 2, 1, 1], // 74
    [2, 4, 1, 2, 1, 1], // 75
    [2, 2, 1, 1, 1, 4], // 76
    [4, 1, 3, 1, 1, 1], // 77
    [2, 4, 1, 1, 1, 2], // 78
    [1, 3, 4, 1, 1, 1], // 79
    [1, 1, 1, 2, 4, 2], // 80
    [1, 2, 1, 1, 4, 2], // 81
    [1, 2, 1, 2, 4, 1], // 82
    [1, 1, 4, 2, 1, 2], // 83
    [1, 2, 4, 1, 1, 2], // 84
    [1, 2, 4, 2, 1, 1], // 85
    [4, 1, 1, 2, 1, 2], // 86
    [4, 2, 1, 1, 1, 2], // 87
    [4, 2, 1, 2, 1, 1], // 88
    [2, 1, 2, 1, 4, 1], // 89
    [2, 1, 4, 1, 2, 1], // 90
    [4, 1, 2, 1, 2, 1], // 91
    [1, 1, 1, 1, 4, 3], // 92
    [1, 1, 1, 3, 4, 1], // 93
    [1, 3, 1, 1, 4, 1], // 94
    [1, 1, 4, 1, 1, 3], // 95
    [1, 1, 4, 3, 1, 1], // 96
    [4, 1, 1, 1, 1, 3], // 97
    [4, 1, 1, 3, 1, 1], // 98
    [1, 1, 3, 1, 4, 1], // 99
    [1, 1, 4, 1, 3, 1], // 100
    [3, 1, 1, 1, 4, 1], // 101
    [4, 1, 1, 1, 3, 1], // 102
    // Start codes
    [2, 1, 1, 4, 1, 2], // 103 — Start A
    [2, 1, 1, 2, 1, 4], // 104 — Start B
    [2, 1, 1, 2, 3, 2], // 105 — Start C
    // Stop (13 modules: 6 bars + 6 spaces + 1 final bar; stored as 6 elements here,
    // with a trailing bar implied)
    [2, 3, 3, 1, 1, 1], // 106 — Stop (partial; appended with a final bar of width 2)
];

/// Final termination bar appended after the stop symbol pattern.
pub(crate) const STOP_TERMINATION: u8 = 2;

// ---- Start code constants --------------------------------------------------

pub(crate) const START_A: u8 = 103;
pub(crate) const START_B: u8 = 104;
pub(crate) const START_C: u8 = 105;
pub(crate) const STOP: u8 = 106;
/// FNC1 special function character (symbol value 102).
pub(crate) const FNC1: u8 = 102;

// ---- Special symbol values ------------------------------------------------

/// SHIFT: the next character is taken from the other of subsets A and B.
const SHIFT: u8 = 98;
/// Latch to subset C (in A and B).
const CODE_C: u8 = 99;
/// Latch to subset B (in A and C).
const CODE_B: u8 = 100;
/// Latch to subset A (in B and C).
const CODE_A: u8 = 101;

// ---- Shortest encodation ---------------------------------------------------

const A: usize = 0;
const B: usize = 1;
const C: usize = 2;

/// One input position: a byte, or an FNC1 function character.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    Byte(u8),
    Fnc1,
}

/// How a DP state was reached, for backtracking.
#[derive(Clone, Copy)]
enum Step {
    Start,
    Latch { from: usize },
    Fnc1,
    Char,
    Shift,
    Pair,
}

fn in_a(b: u8) -> bool {
    b < 0x60
}

fn in_b(b: u8) -> bool {
    (0x20..0x80).contains(&b)
}

fn value_a(b: u8) -> u8 {
    if b < 0x20 { b + 64 } else { b - 0x20 }
}

fn value_b(b: u8) -> u8 {
    b - 0x20
}

/// Encodes `data` (ASCII 0-127) into Code 128 symbol values, start code
/// included and check and stop excluded, using the fewest symbols. With
/// `gs_is_fnc1` a GS byte (0x1D) becomes FNC1; with `leading_fnc1` an FNC1
/// follows the start code (GS1-128). Returns the number of values written.
pub(crate) fn encode_data(
    data: &[u8],
    gs_is_fnc1: bool,
    leading_fnc1: bool,
    out: &mut [u8],
) -> Result<usize, EncodeError> {
    let lead = leading_fnc1 as usize;
    let n = data.len() + lead;
    if n > MAX_DATA {
        return Err(EncodeError::DataTooLong);
    }
    let token = |i: usize| -> Token {
        if i < lead {
            return Token::Fnc1;
        }
        let b = data[i - lead];
        if gs_is_fnc1 && b == 0x1D {
            Token::Fnc1
        } else {
            Token::Byte(b)
        }
    };
    let digit = |i: usize| i < n && matches!(token(i), Token::Byte(b) if b.is_ascii_digit());

    // cost[i][s]: fewest symbols that encode the first i tokens and leave
    // subset s active. prev[i][s] records the step that reached it.
    const INF: u16 = u16::MAX;
    let mut cost = [[INF; 3]; MAX_DATA + 1];
    let mut prev = [[(0u16, 0u8, Step::Start); 3]; MAX_DATA + 1];
    cost[0] = [1; 3];

    for i in 0..=n {
        // Latching costs one symbol and changes subset without consuming input.
        let base = cost[i];
        for t in 0..3 {
            for (s, &c) in base.iter().enumerate() {
                if s != t && c != INF && c + 1 < cost[i][t] {
                    cost[i][t] = c + 1;
                    prev[i][t] = (i as u16, s as u8, Step::Latch { from: s });
                }
            }
        }
        if i == n {
            break;
        }
        for s in 0..3 {
            let c = cost[i][s];
            if c == INF {
                continue;
            }
            let mut relax = |j: usize, add: u16, step: Step| {
                if c + add < cost[j][s] {
                    cost[j][s] = c + add;
                    prev[j][s] = (i as u16, s as u8, step);
                }
            };
            match token(i) {
                Token::Fnc1 => relax(i + 1, 1, Step::Fnc1),
                Token::Byte(b) => match s {
                    C => {
                        if digit(i) && digit(i + 1) {
                            relax(i + 2, 1, Step::Pair);
                        }
                    }
                    A if in_a(b) => relax(i + 1, 1, Step::Char),
                    A if in_b(b) => relax(i + 1, 2, Step::Shift),
                    B if in_b(b) => relax(i + 1, 1, Step::Char),
                    B if in_a(b) => relax(i + 1, 2, Step::Shift),
                    _ => {}
                },
            }
        }
    }

    let mut s = (0..3).min_by_key(|&s| cost[n][s]).unwrap_or(B);
    let total = cost[n][s] as usize;
    if total == INF as usize {
        return Err(EncodeError::InvalidInput(
            "input contains characters outside the Code 128 character set",
        ));
    }
    let out = out.get_mut(..total).ok_or(EncodeError::DataTooLong)?;

    // Walk back from the end, writing symbol values from the right.
    let (mut i, mut k) = (n, total);
    let mut put = |v: u8| {
        k -= 1;
        out[k] = v;
    };
    loop {
        let (pi, ps, step) = prev[i][s];
        let (pi, ps) = (pi as usize, ps as usize);
        match step {
            Step::Start => {
                put([START_A, START_B, START_C][s]);
                break;
            }
            Step::Latch { from } => put(match (from, s) {
                (_, A) => CODE_A,
                (_, B) => CODE_B,
                _ => CODE_C,
            }),
            Step::Fnc1 => put(FNC1),
            Step::Pair => {
                let (Token::Byte(t), Token::Byte(u)) = (token(pi), token(pi + 1)) else {
                    unreachable!("pairs are only formed from digits")
                };
                put((t - b'0') * 10 + (u - b'0'));
            }
            Step::Char | Step::Shift => {
                let Token::Byte(b) = token(pi) else {
                    unreachable!("characters come from bytes")
                };
                // A shifted character takes its value from the other subset.
                let use_a = (s == A) == matches!(step, Step::Char);
                put(if use_a { value_a(b) } else { value_b(b) });
                if matches!(step, Step::Shift) {
                    put(SHIFT);
                }
            }
        }
        i = pi;
        s = ps;
    }
    Ok(total)
}

// ---- Public encoder --------------------------------------------------------

/// Code 128 barcode encoder.
///
/// Encodes ASCII 0-127 and picks start code, latches and shifts for the
/// shortest symbol. Characters above 127 (which would need FNC4) are rejected.
pub struct Code128;

impl BarcodeEncoder for Code128 {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        if input.is_empty() {
            return Err(EncodeError::InvalidInput(
                "Code 128 input must not be empty",
            ));
        }
        if let Some(c) = input.chars().find(|c| !c.is_ascii()) {
            return Err(EncodeError::InvalidCharacter(c));
        }

        let mut symbols = [0u8; MAX_SYMBOLS];
        let mut n = encode_data(
            input.as_bytes(),
            false,
            false,
            &mut symbols[..MAX_SYMBOLS - 2],
        )?;

        // Check symbol (weighted modulo-103 sum), then stop.
        symbols[n] = compute_check(&symbols[..n]);
        n += 1;
        symbols[n] = STOP;
        n += 1;

        let len = symbols_to_bars(&symbols[..n], buf)?;
        Ok(Encoded::Linear { len, height: 50 })
    }

    fn symbology_name() -> &'static str {
        "Code 128"
    }
}

// ---- Helpers ---------------------------------------------------------------

pub(crate) fn compute_check(symbols: &[u8]) -> u8 {
    // The start symbol contributes its own value at weight 1.
    // Each subsequent data symbol is multiplied by its 1-based position.
    let start_val = symbols[0] as u32;
    let weighted: u32 = symbols[1..]
        .iter()
        .enumerate()
        .map(|(i, &s)| (i as u32 + 1) * s as u32)
        .sum();
    ((start_val + weighted) % 103) as u8
}

/// Expand symbol indices into dark/light modules written into `buf`.
///
/// Returns the number of modules written.
pub(crate) fn symbols_to_bars(symbols: &[u8], buf: &mut [bool]) -> Result<usize, EncodeError> {
    let mut w = SliceWriter::new(buf);

    for &sym in symbols.iter() {
        let is_stop = sym == STOP;
        let pattern = &PATTERNS[sym as usize];

        // Alternate dark/light starting with dark for every symbol.
        let mut dark = true;
        for &width in pattern.iter() {
            w.push_run(dark, width as usize)?;
            dark = !dark;
        }

        // The stop symbol has a final termination bar (2 dark modules).
        if is_stop {
            w.push_run(true, STOP_TERMINATION as usize)?;
        }
    }

    Ok(w.len())
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_len(input: &str) -> usize {
        let mut buf = [false; 4096];
        match Code128::encode_into(input, &mut buf).unwrap() {
            Encoded::Linear { len, .. } => len,
            _ => panic!("expected linear"),
        }
    }

    #[test]
    fn test_encode_subset_b_basic() {
        // Start B + 5 data + check + stop = 7 non-stop symbols (11 mod) + stop (13).
        assert_eq!(encode_len("Hello"), 7 * 11 + 13);
    }

    #[test]
    fn test_encode_subset_c() {
        // Start C + 3 pairs + check + stop = 5 × 11 + 13.
        assert_eq!(encode_len("123456"), 5 * 11 + 13);
    }

    #[test]
    fn test_encode_subset_a_control() {
        // Contains a control character (BEL = 0x07)
        assert!(encode_len("\x07ABC") > 0);
    }

    #[test]
    fn test_empty_input_error() {
        let mut buf = [false; 4096];
        assert!(Code128::encode_into("", &mut buf).is_err());
    }

    #[test]
    fn test_invalid_high_byte() {
        let mut buf = [false; 4096];
        assert!(Code128::encode_into("caf\u{00E9}", &mut buf).is_err());
    }

    #[test]
    fn test_buffer_too_small() {
        let mut buf = [false; 16];
        assert_eq!(
            Code128::encode_into("Hello", &mut buf),
            Err(EncodeError::BufferTooSmall)
        );
    }

    #[test]
    fn test_check_computation() {
        // "PJJ123C" — known Code 128B example; just verify it encodes.
        assert!(encode_len("PJJ123C") > 0);
    }

    #[test]
    fn test_symbology_name() {
        assert_eq!(Code128::symbology_name(), "Code 128");
    }

    /// Decodes start and data symbol values back to bytes (FNC1 as 0x1D),
    /// following ISO/IEC 15417 subset rules. Returns the byte count.
    fn decode(values: &[u8], out: &mut [u8]) -> usize {
        let mut subset = match values[0] {
            START_A => A,
            START_B => B,
            _ => C,
        };
        let (mut n, mut shift) = (0, false);
        let mut push = |b: u8| {
            out[n] = b;
            n += 1;
        };
        for &v in &values[1..] {
            let active = if shift { [B, A, C][subset] } else { subset };
            shift = false;
            match (active, v) {
                (_, FNC1) => push(0x1D),
                (C, 0..=99) => {
                    push(b'0' + v / 10);
                    push(b'0' + v % 10);
                }
                (A, 0..=63) | (B, 0..=95) => push(v + 0x20),
                (A, 64..=95) => push(v - 64),
                (A | B, SHIFT) => shift = true,
                (_, CODE_A) => subset = A,
                (_, CODE_B) => subset = B,
                (_, CODE_C) => subset = C,
                _ => panic!("unexpected value {v} in subset {active}"),
            }
        }
        n
    }

    fn values(input: &[u8], out: &mut [u8; MAX_SYMBOLS]) -> usize {
        encode_data(input, false, false, out).unwrap()
    }

    #[test]
    fn test_random_round_trip() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..2000 {
            let mut input = [0u8; 64];
            let len = 1 + (next() % 64) as usize;
            for b in input[..len].iter_mut() {
                // Mostly digits and letters, some control characters and DEL.
                *b = match next() % 10 {
                    0..=4 => b'0' + (next() % 10) as u8,
                    5 => (next() % 32) as u8,
                    6 => 0x7F,
                    _ => 0x20 + (next() % 95) as u8,
                };
            }
            let mut v = [0u8; MAX_SYMBOLS];
            let n = values(&input[..len], &mut v);
            let mut back = [0u8; 128];
            let m = decode(&v[..n], &mut back);
            assert_eq!(&back[..m], &input[..len]);
        }
    }

    #[test]
    fn test_mixed_control_and_lower_case() {
        // Start B, a b c, SHIFT, TAB (A value 73), d e f.
        let mut v = [0u8; MAX_SYMBOLS];
        let n = values(b"abc\tdef", &mut v);
        assert_eq!(&v[..n], &[START_B, 65, 66, 67, SHIFT, 73, 68, 69, 70]);
        let n = values(b"line1\nline2\nline3", &mut v);
        let mut back = [0u8; 64];
        let m = decode(&v[..n], &mut back);
        assert_eq!(&back[..m], b"line1\nline2\nline3");
    }

    #[test]
    fn test_del_is_encoded_in_subset_b() {
        // DEL is value 95 in subset B; in subset A value 95 is US (0x1F).
        let mut v = [0u8; MAX_SYMBOLS];
        let n = values(b"\x01\x7F", &mut v);
        let mut back = [0u8; 8];
        let m = decode(&v[..n], &mut back);
        assert_eq!(&back[..m], b"\x01\x7F");
    }

    #[test]
    fn test_shortest_switching() {
        // Letters then digits: Start B, A B C, CODE C, 6 pairs (11 values)
        // instead of 19 data values in subset B alone.
        let mut v = [0u8; MAX_SYMBOLS];
        let n = values(b"ABC123456789012", &mut v);
        assert_eq!(n, 11);
        // An odd digit run: the extra digit goes before the pairs.
        let n = values(b"12345", &mut v);
        assert_eq!(n, 5); // Start B/A, 1, CODE C, 23, 45
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn test_svg_output() {
        let svg = Code128::encode("Test").unwrap().to_svg_string();
        assert!(svg.starts_with("<svg "));
    }
}
