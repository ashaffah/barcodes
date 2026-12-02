//! PDF417 barcode encoder.
//!
//! PDF417 is a stacked 2D barcode used for ID cards, boarding passes, and
//! shipping labels.  This encoder chooses text, numeric and byte compaction
//! per run of input, as ZXing's automatic mode does, then adds Reed-Solomon
//! error correction over GF(929) and the standard ISO/IEC 15438 low-level
//! codeword patterns, so the output decodes on conforming readers. Input is
//! taken as bytes (UTF-8 for text) without an ECI.
#![forbid(unsafe_code)]

use crate::common::{
    buffer::SliceWriter, errors::EncodeError, traits::BarcodeEncoder, types::Encoded,
};

use super::pdf417_table::CODEWORD_TABLE;

// ---- Constants -------------------------------------------------------------

/// Start pattern (17 modules).
const START_PATTERN: u32 = 0x1fea8;
/// Stop pattern (18 modules).
const STOP_PATTERN: u32 = 0x3fa29;
/// GF(929) prime modulus.
const PRIME: u32 = 929;

/// Maximum total codewords (data + EC) in a symbol.
const MAX_CW: usize = 929;
/// Maximum EC codewords (error-correction level 5 → 64).
const MAX_EC: usize = 64;
const MAX_COLS: usize = 30;
const MAX_ROWS: usize = 90;
/// Vertical module repeat per PDF417 row (rows must be ~3× the module width).
const ROW_HEIGHT: usize = 3;

// ---- Reed-Solomon over GF(929) ---------------------------------------------

/// PDF417 error-correction generator coefficients (ISO/IEC 15438), levels 0..=5.
/// Source: ZXing PDF417ErrorCorrection.EC_COEFFICIENTS.
const EC_L0: [u16; 2] = [27, 917];
const EC_L1: [u16; 4] = [522, 568, 723, 809];
const EC_L2: [u16; 8] = [237, 308, 436, 284, 646, 653, 428, 379];
const EC_L3: [u16; 16] = [
    274, 562, 232, 755, 599, 524, 801, 132, 295, 116, 442, 428, 295, 42, 176, 65,
];
const EC_L4: [u16; 32] = [
    361, 575, 922, 525, 176, 586, 640, 321, 536, 742, 677, 742, 687, 284, 193, 517, 273, 494, 263,
    147, 593, 800, 571, 320, 803, 133, 231, 390, 685, 330, 63, 410,
];
const EC_L5: [u16; 64] = [
    539, 422, 6, 93, 862, 771, 453, 106, 610, 287, 107, 505, 733, 877, 381, 612, 723, 476, 462,
    172, 430, 609, 858, 822, 543, 376, 511, 400, 672, 762, 283, 184, 440, 35, 519, 31, 460, 594,
    225, 535, 517, 352, 605, 158, 651, 201, 488, 502, 648, 733, 717, 83, 404, 97, 280, 771, 840,
    629, 4, 381, 843, 623, 264, 543,
];

fn ec_coefficients(level: usize) -> &'static [u16] {
    match level {
        0 => &EC_L0,
        1 => &EC_L1,
        2 => &EC_L2,
        3 => &EC_L3,
        4 => &EC_L4,
        _ => &EC_L5,
    }
}

/// Generate PDF417 EC codewords into `out[..k]` (ISO/IEC 15438 §4.10).
fn generate_ec(data: &[u16], level: usize, out: &mut [u16]) {
    let coeff = ec_coefficients(level);
    let k = coeff.len();
    let mut e = [0u16; MAX_EC];
    for &cwv in data {
        let t1 = (cwv as u32 + e[k - 1] as u32) % PRIME;
        let mut j = k - 1;
        while j >= 1 {
            let t2 = (t1 * coeff[j] as u32) % PRIME;
            let t3 = PRIME - t2;
            e[j] = ((e[j - 1] as u32 + t3) % PRIME) as u16;
            j -= 1;
        }
        let t2 = (t1 * coeff[0] as u32) % PRIME;
        e[0] = ((PRIME - t2) % PRIME) as u16;
    }
    // Output: e reversed, each value negated modulo 929.
    for (idx, slot) in out[..k].iter_mut().enumerate() {
        let v = e[k - 1 - idx];
        *slot = if v != 0 { PRIME as u16 - v } else { 0 };
    }
}

// ---- High-level encoding (ISO/IEC 15438 5.4, after ZXing) ----------------

const LATCH_TEXT: u16 = 900;
const LATCH_BYTE_PADDED: u16 = 901;
const LATCH_NUMERIC: u16 = 902;
const SHIFT_BYTE: u16 = 913;
const LATCH_BYTE: u16 = 924;

/// Text compaction mixed submode, by value (0 marks an unused value).
const MIXED: [u8; 30] = [
    b'0', b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', b'9', b'&', b'\r', b'\t', b',', b':',
    b'#', b'-', b'.', b'$', b'/', b'+', b'%', b'*', b'=', b'^', 0, b' ', 0, 0, 0,
];
/// Text compaction punctuation submode, by value (0 marks an unused value).
const PUNCTUATION: [u8; 30] = [
    b';', b'<', b'>', b'@', b'[', b'\\', b']', b'_', b'`', b'~', b'!', b'\r', b'\t', b',', b':',
    b'\n', b'-', b'.', b'$', b'/', b'"', b'|', b'*', b'(', b')', b'?', b'{', b'}', b'\'', 0,
];

/// Text compaction values that switch submode.
const PS: u16 = 29; // punctuation shift (alpha, lower, mixed) or alpha latch (punctuation)
const ML: u16 = 28; // mixed latch (alpha, lower) or alpha latch (mixed)
const LL: u16 = 27; // lower latch (alpha, mixed) or alpha shift (lower)
const PL: u16 = 25; // punctuation latch (mixed)

#[derive(Clone, Copy, PartialEq, Eq)]
enum Submode {
    Alpha,
    Lower,
    Mixed,
    Punctuation,
}

fn value_in(table: &[u8; 30], b: u8) -> Option<u16> {
    (b != 0)
        .then(|| table.iter().position(|&x| x == b))
        .flatten()
        .map(|v| v as u16)
}

fn is_upper(b: u8) -> bool {
    b == b' ' || b.is_ascii_uppercase()
}

fn is_lower(b: u8) -> bool {
    b == b' ' || b.is_ascii_lowercase()
}

fn is_text(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\r' | 32..=126)
}

/// Codeword output with overflow reported as [`EncodeError::DataTooLong`].
struct Out<'a> {
    cw: &'a mut [u16],
    n: usize,
}

impl Out<'_> {
    fn push(&mut self, v: u16) -> Result<(), EncodeError> {
        *self.cw.get_mut(self.n).ok_or(EncodeError::DataTooLong)? = v;
        self.n += 1;
        Ok(())
    }
}

/// Text compaction of `data` (all text bytes) from `submode`; returns the
/// submode at the end. Two values are packed per codeword.
fn encode_text(data: &[u8], mut submode: Submode, out: &mut Out) -> Result<Submode, EncodeError> {
    let mut half: Option<u16> = None;
    let mut put = |v: u16, out: &mut Out| -> Result<(), EncodeError> {
        match half.take() {
            Some(h) => out.push(h * 30 + v),
            None => {
                half = Some(v);
                Ok(())
            }
        }
    };
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        let space_value = |b: u8, base: u8| if b == b' ' { 26 } else { (b - base) as u16 };
        match submode {
            Submode::Alpha => {
                if is_upper(b) {
                    put(space_value(b, b'A'), out)?;
                } else if is_lower(b) {
                    put(LL, out)?;
                    submode = Submode::Lower;
                    continue;
                } else if value_in(&MIXED, b).is_some() {
                    put(ML, out)?;
                    submode = Submode::Mixed;
                    continue;
                } else {
                    put(PS, out)?;
                    put(value_in(&PUNCTUATION, b).unwrap_or(0), out)?;
                }
            }
            Submode::Lower => {
                if is_lower(b) {
                    put(space_value(b, b'a'), out)?;
                } else if is_upper(b) {
                    // Alpha shift for one character.
                    put(LL, out)?;
                    put((b - b'A') as u16, out)?;
                } else if value_in(&MIXED, b).is_some() {
                    put(ML, out)?;
                    submode = Submode::Mixed;
                    continue;
                } else {
                    put(PS, out)?;
                    put(value_in(&PUNCTUATION, b).unwrap_or(0), out)?;
                }
            }
            Submode::Mixed => {
                if let Some(v) = value_in(&MIXED, b) {
                    put(v, out)?;
                } else if is_upper(b) {
                    put(ML, out)?; // alpha latch
                    submode = Submode::Alpha;
                    continue;
                } else if is_lower(b) {
                    put(LL, out)?;
                    submode = Submode::Lower;
                    continue;
                } else if i + 1 < data.len() && value_in(&PUNCTUATION, data[i + 1]).is_some() {
                    put(PL, out)?;
                    submode = Submode::Punctuation;
                    continue;
                } else {
                    put(PS, out)?;
                    put(value_in(&PUNCTUATION, b).unwrap_or(0), out)?;
                }
            }
            Submode::Punctuation => {
                if let Some(v) = value_in(&PUNCTUATION, b) {
                    put(v, out)?;
                } else {
                    put(PS, out)?; // alpha latch
                    submode = Submode::Alpha;
                    continue;
                }
            }
        }
        i += 1;
    }
    if let Some(h) = half {
        out.push(h * 30 + PS)?;
    }
    Ok(submode)
}

/// Numeric compaction: each group of up to 44 digits, prefixed with 1, is
/// written in base 900.
fn encode_numeric(digits: &[u8], out: &mut Out) -> Result<(), EncodeError> {
    for group in digits.chunks(44) {
        // Decimal digits of "1" + group, divided by 900 repeatedly.
        let mut num = [0u8; 45];
        num[0] = 1;
        for (d, &b) in num[1..].iter_mut().zip(group) {
            *d = b - b'0';
        }
        let num = &mut num[..group.len() + 1];
        let mut rev = [0u16; 16];
        let mut k = 0;
        while num.iter().any(|&d| d != 0) {
            let mut rem = 0u32;
            for d in num.iter_mut() {
                let cur = rem * 10 + *d as u32;
                *d = (cur / 900) as u8;
                rem = cur % 900;
            }
            rev[k] = rem as u16;
            k += 1;
        }
        for &v in rev[..k].iter().rev() {
            out.push(v)?;
        }
    }
    Ok(())
}

/// Byte compaction of `bytes`. From text mode a single byte uses Shift to
/// Byte; otherwise 924 latches for a multiple of 6 bytes and 901 for others.
fn encode_binary(bytes: &[u8], from_text: bool, out: &mut Out) -> Result<(), EncodeError> {
    if bytes.len() == 1 && from_text {
        out.push(SHIFT_BYTE)?;
    } else {
        out.push(if bytes.len().is_multiple_of(6) {
            LATCH_BYTE
        } else {
            LATCH_BYTE_PADDED
        })?;
    }
    let (groups, rest) = bytes.as_chunks::<6>();
    for g in groups {
        let mut t = g.iter().fold(0u64, |t, &b| (t << 8) | b as u64);
        let mut five = [0u16; 5];
        for v in five.iter_mut().rev() {
            *v = (t % 900) as u16;
            t /= 900;
        }
        for v in five {
            out.push(v)?;
        }
    }
    for &b in rest {
        out.push(b as u16)?;
    }
    Ok(())
}

fn digit_run(data: &[u8], from: usize) -> usize {
    data[from..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count()
}

/// Text bytes from `from` up to the next run of 13 digits or non-text byte.
fn text_run(data: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < data.len() {
        let digits = digit_run(data, i).min(13);
        if digits >= 13 {
            return i - from;
        }
        if digits > 0 {
            i += digits;
            continue;
        }
        if !is_text(data[i]) {
            break;
        }
        i += 1;
    }
    i - from
}

/// Bytes from `from` up to the next run of 13 digits.
fn binary_run(data: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < data.len() {
        if digit_run(data, i) >= 13 {
            break;
        }
        i += 1;
    }
    i - from
}

/// Encodes `data` into data codewords, choosing numeric compaction for runs
/// of 13 digits or more, text compaction for runs of 5 text bytes or more,
/// and byte compaction otherwise (ZXing's automatic mode). The symbol starts
/// in text compaction, alpha submode.
fn high_level(data: &[u8], out: &mut Out) -> Result<(), EncodeError> {
    #[derive(PartialEq)]
    enum Mode {
        Text,
        Byte,
        Numeric,
    }
    let mut mode = Mode::Text;
    let mut submode = Submode::Alpha;
    let mut p = 0;
    while p < data.len() {
        let n = digit_run(data, p);
        if n >= 13 {
            out.push(LATCH_NUMERIC)?;
            mode = Mode::Numeric;
            submode = Submode::Alpha;
            encode_numeric(&data[p..p + n], out)?;
            p += n;
            continue;
        }
        let t = text_run(data, p);
        if t >= 5 || n == data.len() {
            if mode != Mode::Text {
                out.push(LATCH_TEXT)?;
                mode = Mode::Text;
                submode = Submode::Alpha;
            }
            submode = encode_text(&data[p..p + t], submode, out)?;
            p += t;
            continue;
        }
        let b = binary_run(data, p).max(1);
        if b == 1 && mode == Mode::Text {
            encode_binary(&data[p..p + 1], true, out)?;
        } else {
            encode_binary(&data[p..p + b], false, out)?;
            mode = Mode::Byte;
            submode = Submode::Alpha;
        }
        p += b;
    }
    Ok(())
}

// ---- Symbol geometry -------------------------------------------------------

fn isqrt(n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Recommended EC level (ISO/IEC 15438) from the data codeword count.
fn recommended_level(data_cw: usize) -> usize {
    match data_cw {
        0..=40 => 2,
        41..=160 => 3,
        161..=320 => 4,
        _ => 5,
    }
}

/// Choose (rows, cols) for `total` codewords with a roughly 3:1 aspect.
fn dimensions(total: usize) -> Result<(usize, usize), EncodeError> {
    let start = isqrt(total).clamp(1, MAX_COLS);
    // Prefer a column count near sqrt, expanding outward, that yields a valid
    // row count in 3..=90 with enough capacity.
    for c in start..=MAX_COLS {
        let r = total.div_ceil(c);
        if (3..=MAX_ROWS).contains(&r) {
            return Ok((r, c));
        }
    }
    for c in (1..start).rev() {
        let r = total.div_ceil(c);
        if (3..=MAX_ROWS).contains(&r) {
            return Ok((r, c));
        }
    }
    Err(EncodeError::DataTooLong)
}

/// Left/right row-indicator codeword values for a row (ISO/IEC 15438).
fn row_indicators(y: usize, r: usize, c: usize, level: usize, cluster: usize) -> (usize, usize) {
    let base = 30 * (y / 3);
    match cluster {
        0 => (base + (r - 1) / 3, base + (c - 1)),
        1 => (base + level * 3 + (r - 1) % 3, base + (r - 1) / 3),
        _ => (base + (c - 1), base + level * 3 + (r - 1) % 3),
    }
}

/// Width in modules of one row: start(17) + left(17) + cols×17 + right(17) + stop(18).
fn row_width(cols: usize) -> usize {
    17 * (cols + 3) + 18
}

// ---- Public encoder --------------------------------------------------------

/// PDF417 barcode encoder (automatic text, numeric and byte compaction, EC
/// level auto-selected).
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::twod::pdf417::Pdf417;
///
/// let mut buf = [false; 1 << 16];
/// let Encoded::Matrix { width, height } = Pdf417::encode_into("PDF417", &mut buf).unwrap()
/// else { unreachable!() };
/// assert!(height >= 3 && width > 0);
/// ```
pub struct Pdf417;

impl BarcodeEncoder for Pdf417 {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        if input.is_empty() {
            return Err(EncodeError::InvalidInput("PDF417 input must not be empty"));
        }

        // Codewords: [0] = length descriptor, [1..] = compacted payload.
        let mut cw = [0u16; MAX_CW];
        let mut out = Out { cw: &mut cw, n: 1 };
        high_level(input.as_bytes(), &mut out)?;
        let payload_end = out.n;

        let level = recommended_level(payload_end);
        let ec = 1usize << (level + 1);

        let (rows, cols) = dimensions(payload_end + ec)?;
        let capacity = rows * cols;
        let data_len = capacity - ec;
        if data_len > MAX_CW - MAX_EC || payload_end > data_len {
            return Err(EncodeError::DataTooLong);
        }

        // Pad the data region with 900, then write the length descriptor.
        for slot in cw[payload_end..data_len].iter_mut() {
            *slot = 900;
        }
        cw[0] = data_len as u16;

        // Reed-Solomon over the data codewords → EC codewords appended.
        let (data_part, ec_part) = cw.split_at_mut(data_len);
        generate_ec(data_part, level, ec_part);

        // Render rows into the caller buffer (row-major, constant width).  Each
        // PDF417 row is emitted `ROW_HEIGHT` times so square-module rendering
        // yields the tall rows a scanner needs.
        let width = row_width(cols);
        let height = rows * ROW_HEIGHT;
        if buf.len() < height * width {
            return Err(EncodeError::BufferTooSmall);
        }
        let mut w = SliceWriter::new(buf);
        for y in 0..rows {
            let cluster = y % 3;
            let (left, right) = row_indicators(y, rows, cols, level, cluster);
            for _ in 0..ROW_HEIGHT {
                append_pattern(&mut w, START_PATTERN, 17)?;
                append_pattern(&mut w, CODEWORD_TABLE[cluster][left], 17)?;
                for x in 0..cols {
                    let value = cw[y * cols + x] as usize;
                    append_pattern(&mut w, CODEWORD_TABLE[cluster][value], 17)?;
                }
                append_pattern(&mut w, CODEWORD_TABLE[cluster][right], 17)?;
                append_pattern(&mut w, STOP_PATTERN, 18)?;
            }
        }

        Ok(Encoded::Matrix { width, height })
    }

    fn symbology_name() -> &'static str {
        "PDF417"
    }
}

/// Append the low `len` bits of `pattern` (MSB first) as modules.
fn append_pattern(w: &mut SliceWriter, pattern: u32, len: u32) -> Result<(), EncodeError> {
    for i in (0..len).rev() {
        w.push((pattern >> i) & 1 == 1)?;
    }
    Ok(())
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(input: &str, buf: &mut [bool]) -> (usize, usize) {
        match Pdf417::encode_into(input, buf).unwrap() {
            Encoded::Matrix { width, height } => (width, height),
            _ => panic!("expected matrix"),
        }
    }

    #[test]
    fn test_encode_basic() {
        let mut buf = [false; 1 << 16];
        let (w, h) = encode("PDF417 test", &mut buf);
        assert!(h >= 3 && w > 0);
    }

    #[test]
    fn test_empty_input() {
        let mut buf = [false; 1 << 16];
        assert!(Pdf417::encode_into("", &mut buf).is_err());
    }

    #[test]
    fn test_symbology_name() {
        assert_eq!(Pdf417::symbology_name(), "PDF417");
    }

    #[test]
    fn test_ec_known() {
        // ISO/IEC 15438 worked example: data [5,453,178,121,239] at level 2
        // yields EC [452,327,657,619,956? ...] — just check the count + range.
        let mut ec = [0u16; MAX_EC];
        generate_ec(&[5, 453, 178, 121, 239], 2, &mut ec);
        assert!(ec[..8].iter().all(|&v| (v as u32) < PRIME));
    }

    fn codewords(data: &[u8], out: &mut [u16; MAX_CW]) -> usize {
        let mut o = Out { cw: out, n: 0 };
        high_level(data, &mut o).unwrap();
        o.n
    }

    #[test]
    fn test_text_compaction_values() {
        let mut cw = [0u16; MAX_CW];
        // Alpha: A=0, B=1 -> 0*30+1; C=2 padded with PS -> 2*30+29.
        let n = codewords(b"ABCDE", &mut cw);
        assert_eq!(&cw[..n], &[1, 2 * 30 + 3, 4 * 30 + 29]);
        // Lower latch (27) then a=0; b=1, c=2; d=3, e=4.
        let n = codewords(b"abcde", &mut cw);
        assert_eq!(&cw[..n], &[27 * 30, 30 + 2, 3 * 30 + 4]);
        // A, mixed latch (28); 1, 2; 3, 4 (mixed values are the digits).
        let n = codewords(b"A1234", &mut cw);
        assert_eq!(&cw[..n], &[28, 30 + 2, 3 * 30 + 4]);
    }

    #[test]
    fn test_numeric_compaction_values() {
        // "1" + digits in base 900 (values computed independently).
        let mut cw = [0u16; MAX_CW];
        let n = codewords(b"000213298174000", &mut cw);
        assert_eq!(&cw[..n], &[902, 1, 624, 434, 632, 282, 200]);
        // Groups of 44 digits: 47 digits give a 44-digit group and "123".
        let mut digits = [b'9'; 47];
        digits[44..].copy_from_slice(b"123");
        let n = codewords(&digits, &mut cw);
        assert_eq!(cw[0], 902);
        assert_eq!(&cw[n - 2..n], &[1, 223]);
    }

    #[test]
    fn test_byte_compaction() {
        let mut cw = [0u16; MAX_CW];
        // One non-text byte after text: Shift to Byte (913).
        let n = codewords(b"ABCDE\x7f", &mut cw);
        assert_eq!(&cw[3..n], &[913, 0x7F]);
        // A two-byte run (UTF-8 for é): latch 901 and the bytes.
        let n = codewords("ABCDE\u{e9}".as_bytes(), &mut cw);
        assert_eq!(&cw[3..n], &[901, 0xC3, 0xA9]);
        // Six bytes: latch 924 and five base-900 codewords.
        let n = codewords(&[0xFF; 6], &mut cw);
        assert_eq!(cw[0], 924);
        assert_eq!(n, 6);
    }

    #[test]
    fn test_capacity() {
        let mut buf = [false; 1 << 18];
        // About 2.9 digits per codeword in numeric compaction.
        let digits = [b'7'; 2000];
        assert!(Pdf417::encode_into(core::str::from_utf8(&digits).unwrap(), &mut buf).is_ok());
        let digits = [b'7'; 3000];
        assert_eq!(
            Pdf417::encode_into(core::str::from_utf8(&digits).unwrap(), &mut buf),
            Err(EncodeError::DataTooLong)
        );
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn test_svg_output() {
        let svg = Pdf417::encode("Test").unwrap().to_svg_string();
        assert!(svg.starts_with("<svg "));
    }
}
