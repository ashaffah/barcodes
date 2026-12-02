//! GS1 DataBar Expanded and DataBar Expanded Stacked encoders.
//!
//! DataBar Expanded carries any GS1 element string of up to 74 numeric or 41
//! alphanumeric characters (ISO/IEC 24724 section 7). The data is compressed
//! into 12-bit symbol characters: a compressed data field for common GTIN,
//! weight and date combinations (encodation methods 1 to 14), then a general
//! purpose field with numeric, alphanumeric and ISO/IEC 646 modes. Method
//! selection, compaction and layout follow Zint's implementation, and the
//! output is compared module for module with Zint in this crate's checks.
#![forbid(unsafe_code)]

use super::databar::{Grid, MAX_GRID_ROWS, interleave};
use super::element_string::{self, AiSegment, MAX_SEGMENTS, parse_parenthesized};
use crate::common::{
    buffer::SliceWriter, errors::EncodeError, traits::BarcodeEncoder, types::Encoded,
};

// ---- Tables (ISO/IEC 24724, via zint) --------------------------------------

/// Group start values for data characters (Table 8).
pub(crate) const EXP_G_SUM: [i32; 5] = [0, 348, 1388, 2948, 3988];

/// Divisor between odd and even subset values, per group.
pub(crate) const EXP_T_EVEN: [i32; 5] = [4, 20, 52, 104, 204];

/// Modules in the odd subset (even is 17 - odd), per group.
pub(crate) const EXP_MODULES: [i32; 5] = [12, 10, 8, 6, 4];

/// Widest odd element (widest even is 9 - this), per group.
pub(crate) const EXP_WIDEST: [i32; 5] = [7, 5, 4, 3, 1];

/// Checksum weights per character position (Table 14).
pub(crate) const EXP_CHECKSUM_WEIGHT: [[u8; 8]; 23] = [
    [1, 3, 9, 27, 81, 32, 96, 77],
    [20, 60, 180, 118, 143, 7, 21, 63],
    [189, 145, 13, 39, 117, 140, 209, 205],
    [193, 157, 49, 147, 19, 57, 171, 91],
    [62, 186, 136, 197, 169, 85, 44, 132],
    [185, 133, 188, 142, 4, 12, 36, 108],
    [113, 128, 173, 97, 80, 29, 87, 50],
    [150, 28, 84, 41, 123, 158, 52, 156],
    [46, 138, 203, 187, 139, 206, 196, 166],
    [76, 17, 51, 153, 37, 111, 122, 155],
    [43, 129, 176, 106, 107, 110, 119, 146],
    [16, 48, 144, 10, 30, 90, 59, 177],
    [109, 116, 137, 200, 178, 112, 125, 164],
    [70, 210, 208, 202, 184, 130, 179, 115],
    [134, 191, 151, 31, 93, 68, 204, 190],
    [148, 22, 66, 198, 172, 94, 71, 2],
    [6, 18, 54, 162, 64, 192, 154, 40],
    [120, 149, 25, 75, 14, 42, 126, 167],
    [79, 26, 78, 23, 69, 207, 199, 175],
    [103, 98, 83, 38, 114, 131, 182, 124],
    [161, 61, 183, 127, 170, 88, 53, 159],
    [55, 165, 73, 8, 24, 72, 5, 15],
    [45, 135, 194, 160, 58, 174, 100, 89],
];

/// Finder patterns A1, A2, B1, B2, ... F2 (Table 15).
pub(crate) const EXP_FINDER: [[u8; 5]; 12] = [
    [1, 8, 4, 1, 1],
    [1, 1, 4, 8, 1],
    [3, 6, 4, 1, 1],
    [1, 1, 4, 6, 3],
    [3, 4, 6, 1, 1],
    [1, 1, 6, 4, 3],
    [3, 2, 8, 1, 1],
    [1, 1, 8, 2, 3],
    [2, 6, 5, 1, 1],
    [1, 1, 5, 6, 2],
    [2, 2, 9, 1, 1],
    [1, 1, 9, 2, 2],
];

/// Finder pattern sequence by symbol size (Table 16).
pub(crate) const EXP_FINDER_SEQUENCE: [[u8; 11]; 10] = [
    [1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 4, 3, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 6, 3, 8, 0, 0, 0, 0, 0, 0, 0],
    [1, 10, 3, 8, 5, 0, 0, 0, 0, 0, 0],
    [1, 10, 3, 8, 7, 12, 0, 0, 0, 0, 0],
    [1, 10, 3, 8, 9, 12, 11, 0, 0, 0, 0],
    [1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0],
    [1, 2, 3, 4, 5, 6, 7, 10, 9, 0, 0],
    [1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 0],
    [1, 2, 3, 4, 5, 8, 7, 10, 9, 12, 11],
];

/// Checksum weight row for each data character, by symbol size.
pub(crate) const EXP_WEIGHT_ROWS: [[u8; 21]; 10] = [
    [
        0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 5, 6, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 9, 10, 3, 4, 13, 14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 17, 18, 3, 4, 13, 14, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 17, 18, 3, 4, 13, 14, 11, 12, 21, 22, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 17, 18, 3, 4, 13, 14, 15, 16, 21, 22, 19, 20, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 17, 18, 15, 16, 0, 0, 0, 0,
    ],
    [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 17, 18, 19, 20, 21, 22, 0, 0,
    ],
    [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 13, 14, 11, 12, 17, 18, 15, 16, 21, 22, 19, 20,
    ],
];

// ---- Bounds ----------------------------------------------------------------

/// Longest element string a symbol can carry (ISO/IEC 24724 4.2.d.2).
const MAX_INPUT: usize = 77;
/// Most symbol characters (data plus check).
const MAX_SYMBOL_CHARS: usize = 22;
/// Most data bits: 21 data characters of 12 bits.
const MAX_DATA_BITS: usize = 252;
/// Element widths for the largest symbol: 11 finders, 22 characters, guards.
const MAX_ELEMENTS: usize = 11 * 5 + MAX_SYMBOL_CHARS * 8 + 4;
/// Most rows of an Expanded Stacked symbol (one column per row).
const MAX_STACK_ROWS: usize = 11;
/// Height of each data row (ISO/IEC 24724 7.2.1 and 7.2.8: at least 34X).
const ROW_HEIGHT: usize = 34;

// ---- Bit string ------------------------------------------------------------

struct Bits {
    // Room for the general field before the 252-bit limit is checked.
    bits: [bool; 1024],
    len: usize,
}

impl Bits {
    fn push(&mut self, value: u32, count: u32) -> Result<(), EncodeError> {
        for i in (0..count).rev() {
            *self
                .bits
                .get_mut(self.len)
                .ok_or(EncodeError::DataTooLong)? = (value >> i) & 1 == 1;
            self.len += 1;
        }
        Ok(())
    }
}

/// Decimal value of `s`, or -1 if it contains a non-digit.
fn to_int(s: &[u8]) -> i32 {
    let mut v = 0;
    for &c in s {
        if !c.is_ascii_digit() {
            return -1;
        }
        v = v * 10 + (c - b'0') as i32;
    }
    v
}

/// Date value YY×384 + (MM-1)×32 + DD of the 6 digits at `pos`, or -1 if
/// they are not a valid date (day 00 is allowed).
fn date_value(s: &[u8], pos: usize) -> i32 {
    let Some(d) = s.get(pos..pos + 6) else {
        return -1;
    };
    let (yy, mm, dd) = (to_int(&d[..2]), to_int(&d[2..4]), to_int(&d[4..]));
    if yy < 0 || !(1..=12).contains(&mm) || !(0..=31).contains(&dd) {
        return -1;
    }
    yy * 384 + (mm - 1) * 32 + dd
}

// ---- General purpose field (ISO/IEC 24724 7.2.5.5) -------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Numeric,
    Alphanumeric,
    IsoIec,
}

const GS: u8 = element_string::GS;
pub(crate) const ALNUM_PUNCT: &[u8] = b"*,-./";
pub(crate) const ISOIEC_PUNCT: &[u8] = b"!\"%&'()*+,-./:;<=>?_ ";

/// The smallest mode that encodes `c` (FNC1 counts as numeric), if any.
fn char_type(c: u8) -> Option<Mode> {
    if c == GS || c.is_ascii_digit() {
        Some(Mode::Numeric)
    } else if c.is_ascii_uppercase() || ALNUM_PUNCT.contains(&c) {
        Some(Mode::Alphanumeric)
    } else if c.is_ascii_lowercase() || ISOIEC_PUNCT.contains(&c) {
        Some(Mode::IsoIec)
    } else {
        None
    }
}

/// True if the `num` characters from `i` exist and are all of type `t` or `t2`.
fn next_are(f: &[u8], i: usize, num: usize, t: Mode, t2: Option<Mode>) -> bool {
    i + num <= f.len()
        && f[i..i + num].iter().all(|&c| {
            let ct = char_type(c);
            ct == Some(t) || (t2.is_some() && ct == t2)
        })
}

/// True if the rest of `f` from `i` has between `num` and `max_num`
/// characters, all of type `t`.
fn rest_are(f: &[u8], i: usize, num: usize, max_num: usize, t: Mode) -> bool {
    let rest = &f[i..];
    rest.len() <= max_num && rest.len() >= num && rest.iter().all(|&c| char_type(c) == Some(t))
}

/// True if none of the next `num` characters (or up to the end) has type `t`.
fn next_none(f: &[u8], i: usize, num: usize, t: Mode) -> bool {
    f[i..].iter().take(num).all(|&c| char_type(c) != Some(t))
}

/// Encodes the general purpose field. Returns the final mode and a trailing
/// odd digit that the caller still has to place.
fn general_field(f: &[u8], bits: &mut Bits) -> Result<(Mode, Option<u8>), EncodeError> {
    let mut mode = Mode::Numeric;
    let mut i = 0;
    while i < f.len() {
        let c = f[i];
        let t = char_type(c).ok_or(EncodeError::InvalidCharacter(c as char))?;
        match mode {
            Mode::Numeric => {
                if i + 1 < f.len() {
                    if t != Mode::Numeric || char_type(f[i + 1]) != Some(Mode::Numeric) {
                        bits.push(0, 4)?; // alphanumeric latch
                        mode = Mode::Alphanumeric;
                    } else {
                        let d = |c: u8| if c == GS { 10 } else { (c - b'0') as u32 };
                        bits.push(11 * d(c) + d(f[i + 1]) + 8, 7)?;
                        i += 2;
                    }
                } else if t != Mode::Numeric {
                    bits.push(0, 4)?; // alphanumeric latch
                    mode = Mode::Alphanumeric;
                } else {
                    return Ok((mode, Some(c)));
                }
            }
            Mode::Alphanumeric => {
                if c == GS {
                    bits.push(15, 5)?;
                    mode = Mode::Numeric;
                    i += 1;
                } else if t == Mode::IsoIec {
                    bits.push(4, 5)?; // ISO/IEC 646 latch
                    mode = Mode::IsoIec;
                } else if next_are(f, i, 6, Mode::Numeric, None)
                    || rest_are(f, i, 4, 5, Mode::Numeric)
                {
                    bits.push(0, 3)?; // numeric latch
                    mode = Mode::Numeric;
                } else if c.is_ascii_digit() {
                    bits.push((c - 43) as u32, 5)?;
                    i += 1;
                } else if c.is_ascii_uppercase() {
                    bits.push((c - 33) as u32, 6)?;
                    i += 1;
                } else {
                    let p = ALNUM_PUNCT.iter().position(|&x| x == c).unwrap_or(0);
                    bits.push(p as u32 + 58, 6)?;
                    i += 1;
                }
            }
            Mode::IsoIec => {
                if c == GS {
                    bits.push(15, 5)?;
                    mode = Mode::Numeric;
                    i += 1;
                } else {
                    let next_10_not_iso = next_none(f, i, 10, Mode::IsoIec);
                    if next_10_not_iso && next_are(f, i, 4, Mode::Numeric, None) {
                        bits.push(0, 3)?; // numeric latch
                        mode = Mode::Numeric;
                    } else if next_10_not_iso
                        && next_are(f, i, 5, Mode::Alphanumeric, Some(Mode::Numeric))
                    {
                        bits.push(4, 5)?; // alphanumeric latch
                        mode = Mode::Alphanumeric;
                    } else if c.is_ascii_digit() {
                        bits.push((c - 43) as u32, 5)?;
                        i += 1;
                    } else if c.is_ascii_uppercase() {
                        bits.push((c - 1) as u32, 7)?;
                        i += 1;
                    } else if c.is_ascii_lowercase() {
                        bits.push((c - 7) as u32, 7)?;
                        i += 1;
                    } else {
                        let p = ISOIEC_PUNCT.iter().position(|&x| x == c).unwrap_or(0);
                        bits.push(p as u32 + 232, 8)?;
                        i += 1;
                    }
                }
            }
        }
    }
    Ok((mode, None))
}

// ---- Data encodation (ISO/IEC 24724 7.2.5) ---------------------------------

/// Picks the encodation method for element string `s` (Table 10).
fn method(s: &[u8]) -> u32 {
    let len = s.len();
    let mut m = if len >= 16 && s[0] == b'0' && s[1] == b'1' {
        1
    } else {
        2
    };
    if len >= 20 && m == 1 && s[2] == b'9' && s[16] == b'3' {
        let dated = |base: u32| -> Option<u32> {
            (len == 34
                && s[26] == b'1'
                && matches!(s[27], b'1' | b'3' | b'5' | b'7')
                && date_value(s, 28) >= 0)
                .then(|| base + (s[27] - b'0') as u32)
        };
        if len >= 26 && s[17] == b'1' && s[18] == b'0' {
            // (01) with (310x): metric weight.
            let weight = to_int(&s[20..26]);
            if (0..=99_999).contains(&weight) {
                if len == 26 {
                    m = if s[19] == b'3' && weight <= 32_767 {
                        3
                    } else {
                        7
                    };
                } else if let Some(d) = dated(6) {
                    m = d;
                }
            }
        } else if len >= 26 && s[17] == b'2' && s[18] == b'0' {
            // (01) with (320x): weight in pounds.
            let weight = to_int(&s[20..26]);
            if (0..=99_999).contains(&weight) {
                if len == 26 {
                    let fits =
                        (s[19] == b'2' && weight <= 9_999) || (s[19] == b'3' && weight <= 22_767);
                    m = if fits { 4 } else { 8 };
                } else if let Some(d) = dated(7) {
                    m = d;
                }
            }
        } else if s[17] == b'9' && (b'0'..=b'3').contains(&s[19]) {
            // (01) with (392x) price, or (393x) price with currency.
            if s[18] == b'2' {
                m = 5;
            } else if len >= 23 && s[18] == b'3' && to_int(&s[20..23]) >= 0 {
                m = 6;
            }
        }
    }
    m
}

/// Builds the data bit string, padded to whole symbol characters. With
/// `chars_per_row` set (Expanded Stacked), avoids a last row holding a single
/// character. Returns the bit string and the number of symbol characters.
fn encode_data(s: &[u8], chars_per_row: usize) -> Result<(Bits, usize), EncodeError> {
    let mut bits = Bits {
        bits: [false; 1024],
        len: 0,
    };
    bits.push(0, 1)?; // linkage flag: no composite component

    let m = method(s);
    let read_posn = match m {
        1 => {
            bits.push(4, 3)?; // "1XX"
            16
        }
        2 => {
            bits.push(0, 4)?; // "00XX"
            0
        }
        3 | 4 => {
            bits.push(4 + (m - 3), 4)?;
            26
        }
        5 => {
            bits.push(0x30, 7)?; // "01100XX"
            20
        }
        6 => {
            bits.push(0x34, 7)?; // "01101XX"
            23
        }
        _ => {
            bits.push(56 + (m - 7), 7)?;
            s.len()
        }
    };
    if !s[..read_posn]
        .iter()
        .all(|&c| c.is_ascii_digit() || c == GS)
    {
        return Err(EncodeError::InvalidInput(
            "compressed DataBar Expanded fields must be digits",
        ));
    }

    // Compressed data field: GTIN without its indicator 9 or check digit.
    let gtin_triplets = |bits: &mut Bits| -> Result<(), EncodeError> {
        for i in (3..15).step_by(3) {
            bits.push(to_int(&s[i..i + 3]) as u32, 10)?;
        }
        Ok(())
    };
    match m {
        1 => {
            bits.push((s[2] - b'0') as u32, 4)?;
            gtin_triplets(&mut bits)?;
        }
        3 | 4 => {
            gtin_triplets(&mut bits)?;
            let weight = to_int(&s[20..26]) as u32;
            let offset = if m == 4 && s[19] == b'3' { 10_000 } else { 0 };
            bits.push(weight + offset, 15)?;
        }
        5 | 6 => {
            gtin_triplets(&mut bits)?;
            bits.push((s[19] - b'0') as u32, 2)?;
            if m == 6 {
                bits.push(to_int(&s[20..23]) as u32, 10)?;
            }
        }
        7..=14 => {
            gtin_triplets(&mut bits)?;
            let mut weight = [s[19], 0, 0, 0, 0, 0];
            weight[1..].copy_from_slice(&s[21..26]);
            bits.push(to_int(&weight) as u32, 20)?;
            let date = if s.len() == 34 {
                date_value(s, 28)
            } else {
                38_400
            };
            bits.push(date as u32, 16)?;
        }
        _ => {}
    }

    let (mode, last_digit) = general_field(&s[read_posn..], &mut bits)?;

    let symbol_chars = |len: usize| -> usize {
        let mut n = len.div_ceil(12) + 1;
        if chars_per_row > 0 && n % chars_per_row == 1 {
            n += 1;
        }
        n.max(4)
    };
    let mut chars = symbol_chars(bits.len);
    let mut remainder = 12 * (chars - 1) as isize - bits.len as isize;
    if let Some(d) = last_digit {
        let d = (d - b'0') as u32;
        if (4..=6).contains(&remainder) {
            bits.push(d + 1, 4)?;
        } else {
            bits.push(d * 11 + 10 + 8, 7)?; // digit followed by FNC1
        }
        chars = symbol_chars(bits.len);
        remainder = 12 * (chars - 1) as isize - bits.len as isize;
    }
    if bits.len > MAX_DATA_BITS {
        return Err(EncodeError::DataTooLong);
    }

    // Padding (7.2.5.5.4).
    if mode == Mode::Numeric {
        bits.push(0, 4)?;
        remainder -= 4;
    }
    while remainder > 0 {
        bits.push(4, 5)?;
        remainder -= 5;
    }

    // Variable length symbol field: symbol character count parity and size.
    let at = match m {
        1 => Some(2),
        2 => Some(3),
        5 | 6 => Some(6),
        _ => None,
    };
    if let Some(at) = at {
        bits.bits[at] = chars % 2 == 1;
        bits.bits[at + 1] = chars > 14;
    }
    Ok((bits, chars))
}

/// Element widths of a 12-bit symbol character value.
fn char_widths(value: i32, out: &mut [i32; 8]) {
    let g = (0..5).rev().find(|&g| value >= EXP_G_SUM[g]).unwrap_or(0);
    let v = value - EXP_G_SUM[g];
    interleave(
        out,
        v / EXP_T_EVEN[g],
        v % EXP_T_EVEN[g],
        EXP_MODULES[g],
        17 - EXP_MODULES[g],
        EXP_WIDEST[g],
        true,
    );
}

/// Element widths of a whole DataBar Expanded symbol (guards at 0, 1 and the
/// last two positions still zero), and the symbol character count.
fn symbol_elements(
    segments: &[AiSegment<'_>],
    chars_per_row: usize,
    elements: &mut [i32; MAX_ELEMENTS],
) -> Result<(usize, usize), EncodeError> {
    let mut text = [0u8; MAX_INPUT];
    let s = element_string::encode_element_string(segments, &mut text)?;
    if let Some(&c) = s.iter().find(|&&c| c != GS && char_type(c).is_none()) {
        return Err(EncodeError::InvalidCharacter(c as char));
    }
    let (bits, symbol_chars) = encode_data(s, chars_per_row)?;

    let data_chars = bits.len / 12;
    debug_assert_eq!(data_chars + 1, symbol_chars);
    let mut widths = [[0i32; 8]; MAX_SYMBOL_CHARS];
    for (i, w) in widths.iter_mut().enumerate().take(data_chars) {
        let value = bits.bits[i * 12..i * 12 + 12]
            .iter()
            .fold(0, |v, &b| (v << 1) | b as i32);
        char_widths(value, w);
    }

    // Check character (7.2.6): weighted sum of element widths mod 211.
    let mut checksum = 0;
    for (i, w) in widths.iter().enumerate().take(data_chars) {
        let row = EXP_WEIGHT_ROWS[(data_chars - 2) / 2][i] as usize;
        for j in 0..8 {
            checksum += w[j] * EXP_CHECKSUM_WEIGHT[row][j] as i32;
        }
    }
    let mut check = [0i32; 8];
    char_widths(211 * (symbol_chars as i32 - 4) + checksum % 211, &mut check);

    let codeblocks = symbol_chars.div_ceil(2);
    let pattern_width = codeblocks * 5 + symbol_chars * 8 + 4;
    elements.fill(0);
    let sequence = &EXP_FINDER_SEQUENCE[(symbol_chars - 1) / 2 - 1];
    for i in 0..codeblocks {
        let finder = &EXP_FINDER[sequence[i] as usize - 1];
        for j in 0..5 {
            elements[21 * i + j + 10] = finder[j] as i32;
        }
    }
    elements[2..10].copy_from_slice(&check);
    for i in (1..data_chars).step_by(2) {
        let k = (i - 1) / 2 * 21 + 23;
        elements[k..k + 8].copy_from_slice(&widths[i]);
    }
    for i in (0..data_chars).step_by(2) {
        let k = i / 2 * 21 + 15;
        for j in 0..8 {
            elements[k + j] = widths[i][7 - j];
        }
    }
    Ok((pattern_width, symbol_chars))
}

// ---- DataBar Expanded ------------------------------------------------------

/// GS1 DataBar Expanded encoder (one row, 34X high).
///
/// [`BarcodeEncoder::encode_into`] accepts parenthesized input such as
/// `"(01)98898765432106(3202)012345(15)991231"`;
/// [`DataBarExpanded::encode_segments_into`] takes segments directly, for
/// example from [`parse_element_string`](crate::gs1::parse_element_string).
/// Each AI must be known, predefined-length AIs must have exactly their data
/// length, and data must use GS1 AI encodable characters (CSET 82) or space.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::gs1::databar_expanded::DataBarExpanded;
///
/// let mut buf = [false; 600];
/// let Encoded::Linear { len, .. } =
///     DataBarExpanded::encode_into("(01)98898765432106(3202)012345(15)991231", &mut buf).unwrap()
/// else { unreachable!() };
/// assert!(len > 0);
/// ```
pub struct DataBarExpanded;

impl DataBarExpanded {
    /// Encodes `segments` into a DataBar Expanded symbol written to `buf`.
    ///
    /// # Errors
    ///
    /// - [`EncodeError::InvalidInput`] for an unknown AI, empty data,
    ///   predefined-length data of the wrong length, or non-digits where the
    ///   symbol compresses numeric data.
    /// - [`EncodeError::InvalidCharacter`] for a character DataBar cannot
    ///   encode.
    /// - [`EncodeError::DataTooLong`] if the data needs more than 22 symbol
    ///   characters or the element string is longer than 77 characters.
    /// - [`EncodeError::BufferTooSmall`] if `buf` is smaller than the symbol.
    pub fn encode_segments_into(
        segments: &[AiSegment<'_>],
        buf: &mut [bool],
    ) -> Result<Encoded, EncodeError> {
        let mut elements = [0i32; MAX_ELEMENTS];
        let (pattern_width, _) = symbol_elements(segments, 0, &mut elements)?;
        elements[0] = 1;
        elements[1] = 1;
        elements[pattern_width - 2] = 1;
        elements[pattern_width - 1] = 1;

        let mut w = SliceWriter::new(buf);
        let mut dark = false;
        for &width in &elements[..pattern_width] {
            w.push_run(dark, width as usize)?;
            dark = !dark;
        }
        Ok(Encoded::Linear {
            len: w.len(),
            height: ROW_HEIGHT as u32,
        })
    }
}

impl BarcodeEncoder for DataBarExpanded {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let mut segments = [AiSegment::default(); MAX_SEGMENTS];
        let count = parse_parenthesized(input.trim(), &mut segments)?;
        Self::encode_segments_into(&segments[..count], buf)
    }

    fn symbology_name() -> &'static str {
        "GS1 DataBar Expanded"
    }
}

// ---- DataBar Expanded Stacked ----------------------------------------------

/// Separator row between Expanded Stacked rows (ISO/IEC 24724 7.2.8): the
/// complement of `module_row`, with the finder regions alternating.
#[allow(clippy::too_many_arguments)]
fn stacked_separator(
    g: &mut Grid,
    width: usize,
    cols: usize,
    sep: usize,
    module_row: usize,
    special_case_row: bool,
    left_to_right: bool,
    odd_last_row: bool,
    v2_latch: &mut bool,
) {
    let special = special_case_row as usize;
    for j in 4 + special..width - 4 {
        let dark = !g.get(module_row, j);
        g.set(sep, j, dark);
    }
    let mut v2 = *v2_latch;
    let mut space_latch = false;
    let mut adjust = |g: &mut Grid, x: usize| {
        if g.get(module_row, x) {
            g.set(sep, x, false);
            space_latch = false;
        } else {
            g.set(sep, x, !space_latch);
            space_latch = !space_latch;
        }
    };
    for j in 0..cols {
        // 49 = character (17) + finder (15) + character (17); 19 = guard (2)
        // + first character (17).
        let mut k = 49 * j + 19 + special;
        if left_to_right {
            let (start, end) = if v2 { (2, 15) } else { (0, 13) };
            for i in start..end {
                adjust(g, i + k);
            }
        } else {
            if odd_last_row {
                k -= 17; // the row starts with a finder
            }
            let (start, end) = if v2 { (14, 2) } else { (12, 0) };
            for i in (end..=start).rev() {
                adjust(g, i + k);
            }
        }
        v2 = !v2;
    }
    *v2_latch = v2;
}

/// GS1 DataBar Expanded Stacked encoder: DataBar Expanded split over rows of
/// `columns` segment pairs, 34X per row with three 1X separator rows between.
///
/// [`BarcodeEncoder::encode_into`] uses 2 columns per row (4 data segments),
/// Zint's default. Input rules are the same as [`DataBarExpanded`].
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::gs1::databar_expanded::DataBarExpandedStacked;
///
/// let mut buf = [false; 200 * 300];
/// let Encoded::Matrix { width, height } = DataBarExpandedStacked::encode_into(
///     "(01)98898765432106(3202)012345(15)991231(10)ABC123",
///     &mut buf,
/// ).unwrap()
/// else { unreachable!() };
/// assert!(height > 34);
/// ```
pub struct DataBarExpandedStacked;

impl DataBarExpandedStacked {
    /// Encodes `segments` with `columns` (1 to 11) segment pairs per row.
    ///
    /// # Errors
    ///
    /// The same as [`DataBarExpanded::encode_segments_into`], plus
    /// [`EncodeError::InvalidInput`] if `columns` is outside 1 to 11.
    pub fn encode_segments_into(
        segments: &[AiSegment<'_>],
        columns: usize,
        buf: &mut [bool],
    ) -> Result<Encoded, EncodeError> {
        if !(1..=11).contains(&columns) {
            return Err(EncodeError::InvalidInput(
                "DataBar Expanded Stacked needs 1 to 11 columns",
            ));
        }
        let mut elements = [0i32; MAX_ELEMENTS];
        let (pattern_width, symbol_chars) = symbol_elements(segments, columns * 2, &mut elements)?;
        let data_chars = symbol_chars - 1;
        let codeblocks = symbol_chars.div_ceil(2);
        let stack_rows = codeblocks.div_ceil(columns);

        // Element widths of each row, built before drawing so the symbol
        // width is known.
        struct Row {
            elements: [i32; 2 + 21 * 11 + 2],
            len: usize,
            columns: usize,
            special_case: bool,
            left_to_right: bool,
            width: usize,
        }
        let mut rows = [const {
            Row {
                elements: [0; 2 + 21 * 11 + 2],
                len: 0,
                columns: 0,
                special_case: false,
                left_to_right: false,
                width: 0,
            }
        }; MAX_STACK_ROWS];
        let mut block = 0;
        for (r, row) in rows.iter_mut().enumerate().take(stack_rows) {
            let current = r + 1;
            let num_columns = if current * columns > codeblocks {
                codeblocks - block
            } else {
                columns
            };
            row.elements[0] = 1;
            row.elements[1] = 1;
            // Last row, partial, even-numbered, even columns and an odd number
            // of finders: shifted one module right.
            row.special_case = current == stack_rows
                && num_columns != columns
                && current.is_multiple_of(2)
                && columns.is_multiple_of(2)
                && num_columns % 2 == 1;
            if row.special_case {
                row.elements[0] = 2;
            }
            row.left_to_right = columns % 2 == 1 || current % 2 == 1 || row.special_case;

            let mut len = 2;
            let mut reader = 0;
            loop {
                let start = 2 + block * 21;
                for j in 0..21 {
                    if start + j < pattern_width {
                        let at = if row.left_to_right {
                            j + reader * 21 + 2
                        } else {
                            (20 - j) + (num_columns - 1 - reader) * 21 + 2
                        };
                        row.elements[at] = elements[start + j];
                    }
                    len += 1;
                }
                reader += 1;
                block += 1;
                if reader >= columns || block >= codeblocks {
                    break;
                }
            }
            row.elements[len] = 1;
            row.elements[len + 1] = 1;
            row.len = len + 2;
            row.columns = reader;
            row.width = row.elements[..row.len].iter().sum::<i32>() as usize;
        }

        let width = rows[..stack_rows]
            .iter()
            .map(|r| r.width)
            .max()
            .unwrap_or(0);
        let mut heights = [1usize; MAX_GRID_ROWS];
        let grid_rows = 4 * stack_rows - 3;
        for r in 0..stack_rows {
            heights[4 * r] = ROW_HEIGHT;
        }
        let mut g = Grid::new(buf, width, &heights[..grid_rows])?;

        let mut v2_latch = false;
        for (r, row) in rows.iter().enumerate().take(stack_rows) {
            let current = r + 1;
            let y = 4 * r;
            let dark = !(current % 2 == 1 || row.special_case);
            let row_width = g.expand(y, 0, dark, &row.elements[..row.len]);

            if current != 1 {
                for j in (5..49 * columns).step_by(2) {
                    g.set(y - 2, j, true);
                }
                let odd_last_row = current == stack_rows && data_chars.is_multiple_of(2);
                // Separator above this row; only the one below a row updates
                // the finder alternation state.
                let mut latch = v2_latch;
                stacked_separator(
                    &mut g,
                    row_width,
                    row.columns,
                    y - 1,
                    y,
                    row.special_case,
                    row.left_to_right,
                    odd_last_row,
                    &mut latch,
                );
            }
            if current != stack_rows {
                stacked_separator(
                    &mut g,
                    row_width,
                    row.columns,
                    y + 1,
                    y,
                    false,
                    row.left_to_right,
                    false,
                    &mut v2_latch,
                );
            }
        }

        Ok(Encoded::Matrix {
            width,
            height: heights[..grid_rows].iter().sum(),
        })
    }
}

impl BarcodeEncoder for DataBarExpandedStacked {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let mut segments = [AiSegment::default(); MAX_SEGMENTS];
        let count = parse_parenthesized(input.trim(), &mut segments)?;
        Self::encode_segments_into(&segments[..count], 2, buf)
    }

    fn symbology_name() -> &'static str {
        "GS1 DataBar Expanded Stacked"
    }
}

#[cfg(test)]
mod tests {
    use super::super::databar::assert_zint_row;
    use super::*;

    // Expected rows below are `zint --dump` output from Zint 2.16.0.

    #[test]
    fn test_expanded_matches_zint() {
        let mut buf = [false; 600];
        let Encoded::Linear { len, height } =
            DataBarExpanded::encode_into("(01)98898765432106(3202)012345(15)991231", &mut buf)
                .unwrap()
        else {
            panic!("expected linear")
        };
        assert_eq!(height, 34);
        assert_zint_row(
            &buf[..len],
            "48 63 6F F0 B8 65 1A 06 2B F0 E9 C0 94 FB 98 FC 2E C1 24 79 62 FF 38 DE 85",
        );
    }

    #[test]
    fn test_expanded_stacked_matches_zint() {
        let mut buf = [false; 200 * 200];
        let Encoded::Matrix { width, height } = DataBarExpandedStacked::encode_into(
            "(01)98898765432106(3202)012345(15)991231(10)ABC123",
            &mut buf,
        )
        .unwrap() else {
            panic!("expected matrix")
        };
        let rows = [
            "4E C3 AF F0 B4 C3 1A 06 2B E0 69 C0 94",
            "01 3C 50 0A 4B 3C E5 F9 D4 15 16 3F 40",
            "05 55 55 55 55 55 55 55 55 55 55 55 40",
            "04 38 61 00 B9 C6 9E 7A 89 40 A6 20 C0",
            "AB C7 9C FF 46 39 61 85 74 3F 19 DF 28",
            "04 38 61 00 B9 C6 9E 7A 89 40 A6 20 C0",
            "05 55 55 55 55 55 55 55 55 55 55 55 40",
            "00 D3 D0 15 53 7D E3 21 D4 01 10 E4 40",
            "5F 2C 27 E0 AC 82 1C DE 2B FE 6F 1B 94",
            "00 D3 D0 15 53 7D E3 21 D4 01 10 E4 40",
            "05 55 55 55 55 55 55 55 55 55 55 55 40",
            "03 17 88 AA A7 7B 00 00 00 00 00 00 00",
            "2C E8 73 00 58 84 E8 00 00 00 00 00 00",
        ];
        // Four rows of 34X with three 1X separator rows between each pair.
        assert_eq!(height, 4 * ROW_HEIGHT + 3 * 3);
        let mut y = 0;
        for (r, line) in rows.iter().enumerate() {
            let h = if r % 4 == 0 { ROW_HEIGHT } else { 1 };
            assert_zint_row(&buf[y * width..(y + 1) * width], line);
            y += h;
        }
        assert_eq!(y, height);
    }

    #[test]
    fn test_method_selection() {
        assert_eq!(method(b"0198898765432106"), 1);
        assert_eq!(method(b"10ABC"), 2);
        assert_eq!(method(b"0190012345678908310300175"), 1);
        assert_eq!(method(b"01900123456789083103001750"), 3);
        assert_eq!(method(b"01900123456789083203022767"), 4);
        assert_eq!(method(b"01900123456789083922795"), 5);
        assert_eq!(method(b"01900123456789083932978795"), 6);
        assert_eq!(method(b"01900123456789083102001750"), 7);
        assert_eq!(method(b"0190012345678908310100175017100312"), 13);
        assert_eq!(method(b"0190012345678908320100175011100312"), 8);
    }

    #[test]
    fn test_errors() {
        let mut buf = [false; 2048];
        assert_eq!(
            DataBarExpanded::encode_into("(05)123", &mut buf),
            Err(EncodeError::InvalidInput("unknown AI"))
        );
        assert_eq!(
            DataBarExpanded::encode_into("(10)AB#C", &mut buf),
            Err(EncodeError::InvalidCharacter('#'))
        );
        // 70 digits in (91) need 22 symbol characters; the maximum is 21.
        let long = "(91)0123456789012345678901234567890123456789012345678901234567890123456789";
        assert_eq!(
            DataBarExpanded::encode_into(long, &mut buf),
            Err(EncodeError::DataTooLong)
        );
        let segs = [AiSegment {
            ai: "10",
            data: "A",
        }];
        assert!(DataBarExpandedStacked::encode_segments_into(&segs, 0, &mut buf).is_err());
        assert!(DataBarExpandedStacked::encode_segments_into(&segs, 12, &mut buf).is_err());
        assert_eq!(
            DataBarExpanded::encode_into("(10)A", &mut buf[..10]),
            Err(EncodeError::BufferTooSmall)
        );
        assert_eq!(DataBarExpanded::symbology_name(), "GS1 DataBar Expanded");
        assert_eq!(
            DataBarExpandedStacked::symbology_name(),
            "GS1 DataBar Expanded Stacked"
        );
    }
}
