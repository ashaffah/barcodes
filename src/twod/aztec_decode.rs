//! Aztec Code decoder, compact (1-4 layers) and full-range (1-32 layers).
//!
//! The bull's-eye tells compact from full-range, the mode message gives the
//! layer and data word counts, and the data spiral is read with the same
//! reference grid map as the encoder. After Reed-Solomon correction and bit
//! unstuffing, the high-level data is decoded with all five character tables,
//! Binary Shift, FLG(0) as FNC1 and FLG(1) to FLG(6) as ECI, following
//! ISO/IEC 24778 and zxing-cpp. Bytes are written as decoded, without
//! character set conversion. Aztec Runes are not supported.
#![forbid(unsafe_code)]

use super::aztec::{Aztec, Gs1Aztec, WORD_SIZE, total_bits_in_layer};
use super::aztec_detect::detect_aztec;
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, ImageDecoder, ImageView,
};
use crate::common::reed_solomon::{Field, correct};
use crate::common::scan::{Binary as BinaryImage, LocalThreshold, MAX_RUNS};
use crate::common::types::Encoded;

/// Bits in a full-range 32-layer symbol.
const MAX_BITS: usize = 19_968;
/// Codewords in a 32-layer symbol (12-bit words).
const MAX_WORDS: usize = MAX_BITS / 12;
/// Base symbol side (without reference grid lines) of 32 layers.
const MAX_BASE: usize = 14 + 4 * 32;
const GS: u8 = 0x1D;

/// A character table entry: a string of bytes, or a control code.
#[derive(Clone, Copy)]
enum Code {
    Text(&'static [u8]),
    /// Shift (`latch == false`) or latch to a table.
    Switch(Table, bool),
    /// Punctuation code 0: FLG(n).
    Flag,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Table {
    Upper,
    Lower,
    Mixed,
    Punct,
    Digit,
    Binary,
}

use Code::{Flag, Switch, Text};
use Table::{Binary, Digit, Lower, Mixed, Punct, Upper};

/// Upper or Lower table: P/S, space, 26 letters, then the controls.
const fn letters(lower: bool) -> [Code; 32] {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let first = if lower { 26 } else { 0 };
    let mut t = [Text(b" "); 32];
    let mut i = 0;
    while i < 26 {
        t[i + 2] = Text(ALPHA.split_at(first + i).1.split_at(1).0);
        i += 1;
    }
    t[0] = Switch(Punct, false);
    t[29] = Switch(Mixed, true);
    t[30] = Switch(Digit, true);
    t[31] = Switch(Binary, false);
    t
}

const UPPER: [Code; 32] = {
    let mut t = letters(false);
    t[28] = Switch(Lower, true);
    t
};

const LOWER: [Code; 32] = {
    let mut t = letters(true);
    t[28] = Switch(Upper, false);
    t
};

const MIXED: [Code; 32] = {
    const BYTES: &[u8; 26] =
        b"\x01\x02\x03\x04\x05\x06\x07\x08\t\n\x0b\x0c\r\x1b\x1c\x1d\x1e\x1f@\\^_`|~\x7f";
    let mut t = [Text(b" "); 32];
    let mut i = 0;
    while i < 26 {
        t[i + 2] = Text(BYTES.split_at(i).1.split_at(1).0);
        i += 1;
    }
    t[0] = Switch(Punct, false);
    t[28] = Switch(Lower, true);
    t[29] = Switch(Upper, true);
    t[30] = Switch(Punct, true);
    t[31] = Switch(Binary, false);
    t
};

const PUNCT: [Code; 32] = [
    Flag,
    Text(b"\r"),
    Text(b"\r\n"),
    Text(b". "),
    Text(b", "),
    Text(b": "),
    Text(b"!"),
    Text(b"\""),
    Text(b"#"),
    Text(b"$"),
    Text(b"%"),
    Text(b"&"),
    Text(b"'"),
    Text(b"("),
    Text(b")"),
    Text(b"*"),
    Text(b"+"),
    Text(b","),
    Text(b"-"),
    Text(b"."),
    Text(b"/"),
    Text(b":"),
    Text(b";"),
    Text(b"<"),
    Text(b"="),
    Text(b">"),
    Text(b"?"),
    Text(b"["),
    Text(b"]"),
    Text(b"{"),
    Text(b"}"),
    Switch(Upper, true),
];

const DIGIT: [Code; 16] = [
    Switch(Punct, false),
    Text(b" "),
    Text(b"0"),
    Text(b"1"),
    Text(b"2"),
    Text(b"3"),
    Text(b"4"),
    Text(b"5"),
    Text(b"6"),
    Text(b"7"),
    Text(b"8"),
    Text(b"9"),
    Text(b","),
    Text(b"."),
    Switch(Upper, true),
    Switch(Upper, false),
];

/// Reads bits most significant first; `None` past the end.
struct BitReader<'a> {
    bits: &'a [bool],
    pos: usize,
}

impl BitReader<'_> {
    fn remaining(&self) -> usize {
        self.bits.len() - self.pos
    }

    fn read(&mut self, n: usize) -> Result<u32, DecodeError> {
        let bits = self
            .bits
            .get(self.pos..self.pos + n)
            .ok_or(DecodeError::Format("truncated data"))?;
        self.pos += n;
        Ok(bits.iter().fold(0, |v, &b| (v << 1) | b as u32))
    }
}

/// Decodes the high-level bit stream. Returns whether FNC1 and ECI occur.
fn decode_content(bits: &[bool], o: &mut ByteOut) -> Result<(bool, bool), DecodeError> {
    let (mut fnc1, mut eci) = (false, false);
    let mut latch = Upper;
    let mut shift = Upper;
    let mut r = BitReader { bits, pos: 0 };
    // Fewer bits than one character are padding (ISO/IEC 24778 7.3.1.2).
    while r.remaining() >= if shift == Digit { 4 } else { 5 } {
        if shift == Binary {
            if r.remaining() <= 6 {
                break;
            }
            let mut len = r.read(5)?;
            if len == 0 {
                len = r.read(11)? + 31;
            }
            for _ in 0..len {
                o.push(r.read(8)? as u8)?;
            }
            shift = latch;
            continue;
        }
        let code = r.read(if shift == Digit { 4 } else { 5 })? as usize;
        let entry = match shift {
            Upper => UPPER[code],
            Lower => LOWER[code],
            Mixed => MIXED[code],
            Punct => PUNCT[code],
            Digit | Binary => DIGIT[code],
        };
        match entry {
            Switch(table, is_latch) => {
                // A shift returns to the mode it was invoked from, which can
                // itself be a shift (U/S then B/S in Lower).
                latch = shift;
                shift = table;
                if is_latch {
                    latch = table;
                }
            }
            Flag => {
                let n = r.read(3)?;
                match n {
                    0 => {
                        fnc1 = true;
                        o.push(GS)?;
                    }
                    1..=6 => {
                        for _ in 0..n {
                            let digit = r.read(4)?;
                            if !(2..=11).contains(&digit) {
                                return Err(DecodeError::Format("ECI digit"));
                            }
                        }
                        eci = true;
                    }
                    _ => return Err(DecodeError::Format("FLG(7)")),
                }
                shift = latch;
            }
            Text(s) => {
                o.extend(s)?;
                shift = latch;
            }
        }
    }
    Ok((fnc1, eci))
}

/// Whether the ring at Chebyshev distance `r` from `c` is all `dark`.
fn ring_is(at: &dyn Fn(usize, usize) -> bool, c: usize, r: usize, dark: bool) -> bool {
    (c - r..=c + r).all(|i| {
        at(i, c - r) == dark && at(i, c + r) == dark && at(c - r, i) == dark && at(c + r, i) == dark
    })
}

/// Reads and corrects the mode message around the bull's-eye. Returns
/// (layers, data words).
fn read_mode_message(
    at: &dyn Fn(usize, usize) -> bool,
    c: usize,
    compact: bool,
) -> Result<(usize, usize), DecodeError> {
    let mut bits = [false; 40];
    if compact {
        for i in 0..7 {
            let offset = c - 3 + i;
            bits[i] = at(offset, c - 5);
            bits[i + 7] = at(c + 5, offset);
            bits[20 - i] = at(offset, c + 5);
            bits[27 - i] = at(c - 5, offset);
        }
    } else {
        for i in 0..10 {
            let offset = c - 5 + i + i / 5;
            bits[i] = at(offset, c - 7);
            bits[i + 10] = at(c + 7, offset);
            bits[29 - i] = at(offset, c + 7);
            bits[39 - i] = at(c - 7, offset);
        }
    }
    let (n, data) = if compact { (7, 2) } else { (10, 4) };
    let mut words = [0u16; 10];
    for (k, w) in words.iter_mut().enumerate().take(n) {
        *w = bits[4 * k..4 * k + 4]
            .iter()
            .fold(0, |v, &b| (v << 1) | b as u16);
    }
    correct(&Field::new(0x13, 16, 1), &mut words[..n], n - data)?;
    let v = words[..data]
        .iter()
        .fold(0usize, |v, &w| (v << 4) | w as usize);
    Ok(if compact {
        ((v >> 6) + 1, (v & 0x3F) + 1)
    } else {
        ((v >> 11) + 1, (v & 0x7FF) + 1)
    })
}

fn field_for(word_size: usize) -> Field {
    match word_size {
        6 => Field::new(0x43, 64, 1),
        8 => Field::new(0x12D, 256, 1),
        10 => Field::new(0x409, 1024, 1),
        _ => Field::new(0x1069, 4096, 1),
    }
}

/// Decodes a symbol centred in a square matrix (any quiet zone must be the
/// same on all sides).
pub(super) fn decode_aztec(
    symbol: Encoded,
    modules: &[bool],
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    let Encoded::Matrix { width, height } = symbol else {
        return Err(DecodeError::NotFound);
    };
    if width != height || width % 2 == 0 || width < 15 {
        return Err(DecodeError::NotFound);
    }
    let cells = modules.get(..width * height).ok_or(DecodeError::NotFound)?;
    let at = |x: usize, y: usize| cells[y * width + x];
    let c = width / 2;

    // Bull's-eye: dark rings at even distances up to 4 (compact) or 6
    // (full-range). Compact symbols have orientation marks at distance 5.
    if !(0..=4).all(|r| ring_is(&at, c, r, r % 2 == 0)) {
        return Err(DecodeError::NotFound);
    }
    let compact = !(c >= 7 && ring_is(&at, c, 5, false) && ring_is(&at, c, 6, true));
    let (layers, data_words) = read_mode_message(&at, c, compact)?;
    if compact && layers > 4 {
        return Err(DecodeError::Format("mode message"));
    }

    // Base size and the map from base coordinates to symbol coordinates,
    // which skips the reference grid lines of full-range symbols.
    let base = if compact { 11 } else { 14 } + 4 * layers;
    let size = if compact {
        base
    } else {
        base + 1 + 2 * ((base / 2 - 1) / 15)
    };
    if size > width {
        return Err(DecodeError::Format("mode message"));
    }
    let origin = c - size / 2;
    let mut map = [0usize; MAX_BASE];
    if compact {
        for (i, m) in map.iter_mut().enumerate().take(base) {
            *m = origin + i;
        }
    } else {
        let (orig_center, center) = (base / 2, size / 2);
        for i in 0..orig_center {
            let offset = i + i / 15;
            map[orig_center - i - 1] = origin + center - offset - 1;
            map[orig_center + i] = origin + center + offset + 1;
        }
    }

    // The data spiral, outermost layer first in bit order.
    let total_bits = total_bits_in_layer(layers, compact);
    let mut raw = [false; MAX_BITS];
    let mut row_offset = 0;
    for i in 0..layers {
        let row_size = (layers - i) * 4 + if compact { 9 } else { 12 };
        let (low, high) = (i * 2, base - 1 - i * 2);
        for j in 0..row_size {
            for k in 0..2 {
                let p = row_offset + j * 2 + k;
                raw[p] = at(map[low + k], map[low + j]);
                raw[p + 2 * row_size] = at(map[low + j], map[high - k]);
                raw[p + 4 * row_size] = at(map[high - k], map[high - j]);
                raw[p + 6 * row_size] = at(map[high - j], map[low + k]);
            }
        }
        row_offset += row_size * 8;
    }

    // Codewords after the leading pad bits, then Reed-Solomon.
    let word_size = WORD_SIZE[layers];
    let total_words = total_bits / word_size;
    if data_words >= total_words {
        return Err(DecodeError::Format("mode message"));
    }
    let pad = total_bits % word_size;
    let mut words = [0u16; MAX_WORDS];
    for (k, w) in words.iter_mut().enumerate().take(total_words) {
        let start = pad + k * word_size;
        *w = raw[start..start + word_size]
            .iter()
            .fold(0, |v, &b| (v << 1) | b as u16);
    }
    correct(
        &field_for(word_size),
        &mut words[..total_words],
        total_words - data_words,
    )?;

    // Unstuffing: 1 and all-ones-but-last stand for word_size - 1 equal bits.
    let mut bits = [false; MAX_BITS];
    let mut n = 0;
    let all_ones = (1u16 << word_size) - 1;
    for &w in &words[..data_words] {
        if w == 0 || w == all_ones {
            return Err(DecodeError::Format("stuffed word"));
        }
        let (value, count) = if w == 1 || w == all_ones - 1 {
            (w >> 1, word_size - 1)
        } else {
            (w, word_size)
        };
        for b in (0..count).rev() {
            bits[n] = value >> b & 1 == 1;
            n += 1;
        }
    }

    let mut o = ByteOut::new(out);
    let (fnc1, eci) = decode_content(&bits[..n], &mut o)?;
    let len = o.len();
    let text = &out[..len];
    if text.is_empty() {
        return Err(DecodeError::Format("empty symbol"));
    }
    let mut skip = 0; // bytes to drop from the front
    let mut remove = None; // one byte to drop
    let mut modifier = 0u8;

    // Structured append: the data starts with M/L U/L (two 5-bit 29s), then
    // an optional space-delimited message ID, the index and the count.
    let word5 = |at: usize| bits[at..at + 5].iter().fold(0, |v, &b| (v << 1) | b as u8);
    if n > 20 && word5(0) == 29 && word5(5) == 29 {
        let mut i = 0;
        if text[0] == b' ' {
            i = text[1..]
                .iter()
                .position(|&b| b == b' ')
                .map_or(len, |p| p + 2);
        }
        if i + 1 < len && text[i].is_ascii_uppercase() && text[i + 1].is_ascii_uppercase() {
            skip = i + 2;
            modifier += 6;
        }
    }
    let body = &text[skip..];
    if body.is_empty() {
        return Err(DecodeError::Format("empty symbol"));
    }
    if fnc1 {
        if body[0] == GS {
            modifier += 1;
            remove = Some(skip);
        } else if body.len() > 1 && body[0].is_ascii_alphabetic() && body[1] == GS {
            modifier += 2;
            remove = Some(skip + 1);
        } else if body.len() > 2
            && body[0].is_ascii_digit()
            && body[1].is_ascii_digit()
            && body[2] == GS
        {
            modifier += 2;
            remove = Some(skip + 2);
        }
    }
    if eci {
        modifier += 3;
    }

    // Compact the output in place.
    let mut w = 0;
    for r in skip..len {
        if Some(r) != remove {
            out[w] = out[r];
            w += 1;
        }
    }
    let code = if modifier < 10 {
        b'0' + modifier
    } else {
        b'A' + modifier - 10
    };
    Ok(Decoded {
        len: w,
        identifier: Identifier::new(b'z', code),
    })
}

impl BarcodeDecoder for Aztec {
    /// Decodes an Aztec Code symbol that fills the matrix or sits centred in
    /// it with an equal quiet zone on every side.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        decode_aztec(symbol, modules, out)
    }
}

impl BarcodeDecoder for Gs1Aztec {
    /// Decodes the GS1 element string; an Aztec Code without FNC1 first is
    /// not GS1 Aztec Code.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let d = decode_aztec(symbol, modules, out)?;
        if !matches!(d.identifier.as_str(), "]z1" | "]z4") {
            return Err(DecodeError::NotFound);
        }
        Ok(d)
    }
}

/// Finds the bull's-eye centre on a line of `runs` starting at `origin`: 7
/// runs of about equal width, light, dark, light, dark (the centre module),
/// light, dark, light. Returns the centre and the module size of the
/// candidate closest to `near`.
fn bulls_eye(runs: &[u16], origin: usize, near: f32) -> Option<(f32, f32)> {
    let mut best: Option<(f32, f32)> = None;
    let mut pos = origin as f32;
    let mut starts = [0f32; MAX_RUNS];
    for (i, &r) in runs.iter().enumerate() {
        starts[i] = pos;
        pos += r as f32;
    }
    for i in (1..runs.len().saturating_sub(6)).step_by(2) {
        let w = &runs[i..i + 7];
        let mean = w.iter().map(|&r| r as f32).sum::<f32>() / 7.0;
        if w.iter()
            .any(|&r| (r as f32) < 0.5 * mean || (r as f32) > 1.5 * mean)
        {
            continue;
        }
        // Edge to similar edge over 6 modules, and the middle of the dark
        // rings at distance 2, so a threshold that thickens bars cancels out.
        let module = (starts[i + 6] - starts[i]) / 6.0;
        let centre = (starts[i + 1] + starts[i + 6]) / 2.0;
        if best.is_none_or(|(c, _)| (centre - near).abs() < (c - near).abs()) {
            best = Some((centre, module));
        }
    }
    best
}

/// In full-range symbols the centre row and column are reference grid lines
/// that alternate one module at a time from edge to edge, which measures the
/// module size over the whole symbol. Returns that size when `runs` look like
/// such a line, else `m`.
fn grid_line_module(runs: &[u16], m: f32) -> f32 {
    let span: u32 = runs.iter().map(|&r| r as u32).sum();
    let line = span as f32 / runs.len().max(1) as f32;
    let even = runs
        .iter()
        .all(|&r| (r as f32) > 0.5 * line && (r as f32) < 1.5 * line);
    if runs.len() > 15 && even && (line - m).abs() < 0.25 * m {
        line
    } else {
        m
    }
}

/// Reads an Aztec Code from an image: the bull's-eye gives the centre and
/// module size, and a square grid around it goes to the module decoder,
/// which reads the size from the mode message.
fn decode_aztec_image(img: &ImageView, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let bin = BinaryImage::new(img)?;
    let bb = bin.bounding_box().ok_or(DecodeError::NotFound)?;
    let mut runs = [0u16; MAX_RUNS];
    let mid_x = (bb.left + bb.right) as f32 / 2.0;
    let mid_y = (bb.top + bb.bottom) as f32 / 2.0;
    let (n, x0) = bin.row_runs(mid_y as usize, bb.left, bb.right, &mut runs);
    let (cx, _) = bulls_eye(&runs[..n], x0, mid_x).ok_or(DecodeError::NotFound)?;
    let (n, y0) = bin.col_runs(cx as usize, bb.top, bb.bottom, &mut runs);
    let (cy, my) = bulls_eye(&runs[..n], y0, mid_y).ok_or(DecodeError::NotFound)?;
    let (n, x0) = bin.row_runs(cy as usize, bb.left, bb.right, &mut runs);
    let (cx, mut mx) = bulls_eye(&runs[..n], x0, cx).ok_or(DecodeError::NotFound)?;
    mx = grid_line_module(&runs[..n], mx);
    let (n, _) = bin.col_runs(cx as usize, bb.top, bb.bottom, &mut runs);
    let my = grid_line_module(&runs[..n], my);
    let reach = [
        cx - bb.left as f32,
        bb.right as f32 + 1.0 - cx,
        cy - bb.top as f32,
        bb.bottom as f32 + 1.0 - cy,
    ]
    .into_iter()
    .fold(0f32, f32::max);
    let half = (reach / mx.min(my)) as usize + 2;
    let size = 2 * half + 1;
    const MAX: usize = 161;
    if size > MAX {
        return Err(DecodeError::NotFound);
    }
    let mut grid = [false; MAX * MAX];
    let (x0, y0) = (cx - (half as f32 + 0.5) * mx, cy - (half as f32 + 0.5) * my);
    bin.sample(x0, y0, mx, my, size, size, &mut grid)?;
    let symbol = Encoded::Matrix {
        width: size,
        height: size,
    };
    decode_aztec(symbol, &grid, out)
}

/// A pure image first, then detection with a global threshold, a local one,
/// and a local one on the negated image.
fn read_aztec(img: &ImageView, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut error = match decode_aztec_image(img, out) {
        Ok(d) => return Ok(d),
        Err(e @ DecodeError::BufferTooSmall) => return Err(e),
        Err(e) => e,
    };
    let global = BinaryImage::new(img)?;
    let mut keep = |r: Result<Decoded, DecodeError>| match r {
        Ok(d) => Some(Ok(d)),
        Err(e @ DecodeError::BufferTooSmall) => Some(Err(e)),
        Err(DecodeError::NotFound) => None,
        Err(e) => {
            error = e;
            None
        }
    };
    if let Some(r) = keep(detect_aztec(&global, out)) {
        return r;
    }
    for negated in [false, true] {
        let t = LocalThreshold::new(img, negated);
        if let Some(r) = keep(detect_aztec(&BinaryImage::local(img, &t), out)) {
            return r;
        }
    }
    Err(error)
}

impl ImageDecoder for Aztec {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        read_aztec(image, out)
    }
}

impl ImageDecoder for Gs1Aztec {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        let d = read_aztec(image, out)?;
        if !matches!(d.identifier.as_str(), "]z1" | "]z4") {
            return Err(DecodeError::NotFound);
        }
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;

    const MAX: usize = 151 * 151;

    #[test]
    fn test_round_trips_compact_and_full_range() {
        let mut buf = [false; MAX];
        let mut out = [0u8; 2400];
        let mut text = [0u8; 2400];
        for (k, b) in text.iter_mut().enumerate() {
            *b = b"Aztec 0123456789 caf\xc3\xa9 "[k % 23];
        }
        let mut seen = [false; 152];
        let mut len = 1;
        while len < text.len() {
            let input = core::str::from_utf8(&text[..len]).unwrap_or("Aztec");
            let Ok(r) = Aztec::encode_into(input, &mut buf) else {
                break;
            };
            let Encoded::Matrix { width, .. } = r else {
                panic!()
            };
            seen[width] = true;
            let d = Aztec::decode_into(r, &buf, &mut out).unwrap();
            assert_eq!(&out[..d.len], input.as_bytes(), "len {len}");
            assert_eq!(d.identifier.as_str(), "]z0");
            len += 1 + len / 16;
        }
        // Compact, full-range and the largest size are all covered.
        assert!(seen[15] && seen[19] && seen[27] && seen[31] && seen[151]);
    }

    #[test]
    fn test_gs1_error_correction_and_quiet_zone() {
        let mut buf = [false; MAX];
        let mut out = [0u8; 256];
        let r = Gs1Aztec::encode_into("(01)12345678901231(10)ABC(17)291031", &mut buf).unwrap();
        let Encoded::Matrix { width, .. } = r else {
            panic!()
        };
        // Damage two modules of the outer layer.
        buf[0] = !buf[0];
        buf[width * (width - 1) + 3] = !buf[width * (width - 1) + 3];
        let d = Gs1Aztec::decode_into(r, &buf, &mut out).unwrap();
        assert_eq!(&out[..d.len], b"011234567890123110ABC\x1d17291031");
        assert_eq!(d.identifier.as_str(), "]z1");

        // The same symbol with a 2-module quiet zone.
        let q = width + 4;
        let mut padded = [false; MAX];
        for y in 0..width {
            for x in 0..width {
                padded[(y + 2) * q + x + 2] = buf[y * width + x];
            }
        }
        let r = Encoded::Matrix {
            width: q,
            height: q,
        };
        let d = Gs1Aztec::decode_into(r, &padded, &mut out).unwrap();
        assert_eq!(d.identifier.as_str(), "]z1");

        // Plain Aztec is not GS1.
        let r = Aztec::encode_into("ABC", &mut buf).unwrap();
        assert_eq!(
            Gs1Aztec::decode_into(r, &buf, &mut out),
            Err(DecodeError::NotFound)
        );
    }
}
