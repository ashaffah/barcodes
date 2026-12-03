//! PDF417 decoder.
//!
//! Rows are read from the modules (each row may span several module rows),
//! codewords are looked up in the cluster table of their row, the row
//! indicators give the error correction level, and Reed-Solomon over GF(929)
//! corrects the codewords. Text, byte and numeric compaction, ECI, reader
//! initialisation and the Macro PDF417 control block are decoded following
//! ISO/IEC 15438 and zxing-cpp. Bytes are written as decoded, without
//! character set conversion. Compact (truncated) PDF417 is not supported.
#![forbid(unsafe_code)]

use super::pdf417::Pdf417;
use super::pdf417_detect::detect_pdf417;
use super::pdf417_table::CODEWORD_TABLE;
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, ImageDecoder, ImageView,
};
use crate::common::scan::{Binary, LocalThreshold, MAX_RUNS, round};
use crate::common::types::Encoded;

const START_PATTERN: u32 = 0x1fea8;
const STOP_PATTERN: u32 = 0x3fa29;
const MAX_ROWS: usize = 90;
const MAX_COLS: usize = 30;
/// Most codewords in a symbol, data and error correction together.
const MAX_CW: usize = 928;
/// Error correction codewords at level 8.
const MAX_EC: usize = 512;

const TEXT_LATCH: u16 = 900;
const BYTE_LATCH: u16 = 901;
const NUMERIC_LATCH: u16 = 902;
const BYTE_SHIFT: u16 = 913;
const LINKAGE_GS1: u16 = 920;
const READER_INIT: u16 = 921;
const MACRO_TERMINATOR: u16 = 922;
const MACRO_OPTIONAL_FIELD: u16 = 923;
const BYTE_LATCH_6: u16 = 924;
const ECI_USER_DEFINED: u16 = 925;
const ECI_GENERAL_PURPOSE: u16 = 926;
const ECI_CHARSET: u16 = 927;
const MACRO_CONTROL_BLOCK: u16 = 928;

const MIXED_CHARS: &[u8; 25] = b"0123456789&\r\t,:#-.$/+%*=^";
const PUNCT_CHARS: &[u8; 29] = b";<>@[\\]_`~!\r\t,:\n-.$/\"|*()?{}'";

// ---- Reed-Solomon over GF(929) ---------------------------------------------

const P: u32 = 929;

/// Powers and logarithms of the generator 3.
struct Gf929 {
    exp: [u16; 928],
    log: [u16; 929],
}

impl Gf929 {
    fn new() -> Gf929 {
        let mut f = Gf929 {
            exp: [0; 928],
            log: [0; 929],
        };
        let mut x = 1u32;
        for i in 0..928 {
            f.exp[i] = x as u16;
            f.log[x as usize] = i as u16;
            x = x * 3 % P;
        }
        f
    }

    fn mul(&self, a: u16, b: u16) -> u16 {
        (a as u32 * b as u32 % P) as u16
    }

    fn inv(&self, a: u16) -> u16 {
        self.exp[(928 - self.log[a as usize] as usize) % 928]
    }

    fn pow(&self, e: usize) -> u16 {
        self.exp[e % 928]
    }
}

fn add(a: u16, b: u16) -> u16 {
    ((a as u32 + b as u32) % P) as u16
}

fn sub(a: u16, b: u16) -> u16 {
    ((a as u32 + P - b as u32) % P) as u16
}

/// Corrects `block` (data then `ec` check codewords) in place. Syndromes are
/// taken at 3^1..3^ec. Returns the number of corrected codewords.
fn correct(block: &mut [u16], ec: usize) -> Result<usize, DecodeError> {
    let f = Gf929::new();
    let n = block.len();
    let eval_high_first = |x: u16| block.iter().fold(0u16, |v, &c| add(f.mul(v, x), c));
    let mut syn = [0u16; MAX_EC];
    for (j, s) in syn.iter_mut().enumerate().take(ec) {
        *s = eval_high_first(f.pow(j + 1));
    }
    if syn[..ec].iter().all(|&s| s == 0) {
        return Ok(0);
    }

    // Berlekamp-Massey: error locator Λ(x), low degree first.
    let mut lambda = [0u16; MAX_EC + 1];
    let mut prev = [0u16; MAX_EC + 1];
    lambda[0] = 1;
    prev[0] = 1;
    let (mut l, mut m, mut b) = (0usize, 1usize, 1u16);
    for k in 0..ec {
        let mut d = syn[k];
        for i in 1..=l {
            d = add(d, f.mul(lambda[i], syn[k - i]));
        }
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = f.mul(d, f.inv(b));
        let saved = lambda;
        for i in 0..=ec - m {
            lambda[i + m] = sub(lambda[i + m], f.mul(coef, prev[i]));
        }
        if 2 * l <= k {
            l = k + 1 - l;
            prev = saved;
            b = d;
            m = 1;
        } else {
            m += 1;
        }
    }
    if 2 * l > ec {
        return Err(DecodeError::TooManyErrors);
    }

    // Ω(x) = S(x) Λ(x) mod x^ec.
    let mut omega = [0u16; MAX_EC];
    for i in 0..ec {
        let mut v = 0u16;
        for j in 0..=i.min(l) {
            v = add(v, f.mul(lambda[j], syn[i - j]));
        }
        omega[i] = v;
    }
    let eval = |poly: &[u16], x: u16| poly.iter().rev().fold(0u16, |v, &c| add(f.mul(v, x), c));

    let mut found = 0;
    for (p, c) in block.iter_mut().enumerate() {
        let x_inv = f.inv(f.pow(n - 1 - p));
        if eval(&lambda[..=l], x_inv) != 0 {
            continue;
        }
        // Λ'(x) = Σ i λ_i x^(i-1).
        let mut deriv = 0u16;
        let mut xp = 1u16;
        for (i, &li) in lambda[..=l].iter().enumerate().skip(1) {
            deriv = add(deriv, f.mul(f.mul(i as u16 % P as u16, li), xp));
            xp = f.mul(xp, x_inv);
        }
        if deriv == 0 {
            return Err(DecodeError::TooManyErrors);
        }
        // Forney with the first root at 3^1: e = -Ω(X^-1) / Λ'(X^-1).
        let e = sub(0, f.mul(eval(&omega[..ec], x_inv), f.inv(deriv)));
        *c = sub(*c, e);
        found += 1;
    }
    if found != l {
        return Err(DecodeError::TooManyErrors);
    }
    Ok(found)
}

// ---- High-level decoding ---------------------------------------------------

fn is_eci(c: u16) -> bool {
    (ECI_USER_DEFINED..=ECI_CHARSET).contains(&c)
}

/// Whether `c` ends a compaction mode (ISO/IEC 15438 5.4.2.5, 5.4.3.4, 5.4.4.3).
fn terminates(c: u16) -> bool {
    matches!(
        c,
        TEXT_LATCH
            | BYTE_LATCH
            | NUMERIC_LATCH
            | BYTE_LATCH_6
            | MACRO_CONTROL_BLOCK
            | MACRO_OPTIONAL_FIELD
            | MACRO_TERMINATOR
    )
}

/// Skips the parameters of ECI codeword `code` starting at `i`.
fn skip_eci(cw: &[u16], i: usize, code: u16) -> Result<usize, DecodeError> {
    let n = if code == ECI_GENERAL_PURPOSE { 2 } else { 1 };
    let params = cw.get(i..i + n).ok_or(DecodeError::Format("ECI"))?;
    if params.iter().any(|&p| p >= TEXT_LATCH) {
        return Err(DecodeError::Format("ECI"));
    }
    Ok(i + n)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sub {
    Alpha,
    Lower,
    Mixed,
    Punct,
    AlphaShift,
    PunctShift,
}

/// Text compaction from `i`. Values are collected first, as zxing-cpp does,
/// because a trailing Punctuation Shift depends on the value after it.
fn text(cw: &[u16], mut i: usize, o: &mut ByteOut, eci: &mut bool) -> Result<usize, DecodeError> {
    // Two values per codeword, plus markers for Byte Shift and ECI.
    let mut vals = [0u16; 2 * MAX_CW];
    let mut n = 0;
    while i < cw.len() {
        let code = cw[i];
        i += 1;
        if code < TEXT_LATCH {
            vals[n] = code / 30;
            vals[n + 1] = code % 30;
            n += 2;
        } else if code == BYTE_SHIFT || is_eci(code) {
            let start = i;
            if is_eci(code) {
                i = skip_eci(cw, i, code)?;
            } else {
                while i < cw.len() && is_eci(cw[i]) {
                    i = skip_eci(cw, i + 1, cw[i])?;
                    *eci = true;
                }
                let &byte = cw.get(i).ok_or(DecodeError::Format("byte shift"))?;
                if byte > 255 {
                    return Err(DecodeError::Format("byte shift"));
                }
                i += 1;
            }
            vals[n] = code;
            n += 1;
            for &c in &cw[start..i] {
                vals[n] = c;
                n += 1;
            }
        } else if terminates(code) {
            i -= 1;
            break;
        } else {
            return Err(DecodeError::Format("reserved codeword"));
        }
    }

    let vals = &vals[..n];
    let mut mode = Sub::Alpha;
    let mut prior = Sub::Alpha;
    let mut k = 0;
    while k < n {
        let v = vals[k];
        if is_eci(v) {
            k = skip_eci(vals, k + 1, v)?;
            *eci = true;
            continue;
        }
        if v == BYTE_SHIFT {
            k += 1;
            while k < n && is_eci(vals[k]) {
                k = skip_eci(vals, k + 1, vals[k])?;
            }
            if k < n {
                o.push(vals[k] as u8)?;
                k += 1;
            }
            continue;
        }
        // PS is padding when it is last or followed by Byte Shift (5.4.2.4).
        let ps_is_shift = k + 1 < n && vals[k + 1] != BYTE_SHIFT;
        let mut ch = None;
        match mode {
            Sub::Alpha | Sub::Lower => match v {
                0..=25 => ch = Some(if mode == Sub::Alpha { b'A' } else { b'a' } + v as u8),
                26 => ch = Some(b' '),
                27 if mode == Sub::Alpha => mode = Sub::Lower,
                27 => {
                    prior = mode;
                    mode = Sub::AlphaShift;
                }
                28 => mode = Sub::Mixed,
                _ if ps_is_shift => {
                    prior = mode;
                    mode = Sub::PunctShift;
                }
                _ => {}
            },
            Sub::Mixed => match v {
                0..=24 => ch = Some(MIXED_CHARS[v as usize]),
                25 => mode = Sub::Punct,
                26 => ch = Some(b' '),
                27 => mode = Sub::Lower,
                28 => mode = Sub::Alpha,
                _ if ps_is_shift => {
                    prior = mode;
                    mode = Sub::PunctShift;
                }
                _ => {}
            },
            Sub::Punct => match v {
                0..=28 => ch = Some(PUNCT_CHARS[v as usize]),
                _ => mode = Sub::Alpha,
            },
            Sub::AlphaShift => {
                mode = prior;
                match v {
                    0..=25 => ch = Some(b'A' + v as u8),
                    26 => ch = Some(b' '),
                    _ => {} // padding
                }
            }
            Sub::PunctShift => {
                mode = prior;
                match v {
                    0..=28 => ch = Some(PUNCT_CHARS[v as usize]),
                    _ => mode = Sub::Alpha,
                }
            }
        }
        if let Some(c) = ch {
            o.push(c)?;
        }
        k += 1;
    }
    Ok(i)
}

/// Byte compaction (901 or 924) from `i`.
fn bytes(
    mode: u16,
    cw: &[u16],
    mut i: usize,
    o: &mut ByteOut,
    eci: &mut bool,
) -> Result<usize, DecodeError> {
    // Count the data codewords up to the next terminator.
    let mut count = 0;
    let mut j = i;
    while j < cw.len() {
        let code = cw[j];
        j += 1;
        if code >= TEXT_LATCH {
            if mode == BYTE_LATCH_6 && count % 5 != 0 {
                return Err(DecodeError::Format("byte compaction"));
            }
            if is_eci(code) {
                j = skip_eci(cw, j, code)?;
                continue;
            }
            if !terminates(code) {
                return Err(DecodeError::Format("byte compaction"));
            }
            break;
        }
        count += 1;
    }
    // With 901 the last group of up to 5 codewords holds one byte each.
    let (groups, trailing) = match (mode, count % 5) {
        (_, _) if count == 0 => (0, 0),
        (BYTE_LATCH, 0) => (count / 5 - 1, 5),
        (BYTE_LATCH, t) => (count / 5, t),
        (_, 0) => (count / 5, 0),
        _ => return Err(DecodeError::Format("byte compaction")),
    };
    let skip_ecis = |cw: &[u16], mut i: usize, eci: &mut bool| -> Result<usize, DecodeError> {
        while i < cw.len() && cw[i] >= TEXT_LATCH && !terminates(cw[i]) {
            if !is_eci(cw[i]) {
                return Err(DecodeError::Format("byte compaction"));
            }
            i = skip_eci(cw, i + 1, cw[i])?;
            *eci = true;
        }
        Ok(i)
    };
    i = skip_ecis(cw, i, eci)?;
    for _ in 0..groups {
        let mut value = 0u64;
        for _ in 0..5 {
            let &c = cw.get(i).ok_or(DecodeError::Format("byte compaction"))?;
            if c >= TEXT_LATCH {
                return Err(DecodeError::Format("byte compaction"));
            }
            value = value * 900 + c as u64;
            i += 1;
        }
        for k in (0..6).rev() {
            o.push((value >> (8 * k)) as u8)?;
        }
        i = skip_ecis(cw, i, eci)?;
    }
    for _ in 0..trailing {
        let Some(&c) = cw.get(i) else { break };
        if c > 255 {
            return Err(DecodeError::Format("byte compaction"));
        }
        o.push(c as u8)?;
        i = skip_ecis(cw, i + 1, eci)?;
    }
    Ok(i)
}

/// Writes the decimal value of up to 15 base-900 codewords without its
/// leading 1.
fn base900_to_decimal(group: &[u16], o: &mut ByteOut) -> Result<(), DecodeError> {
    // 900^15 < 10^45; digits are least significant first.
    let mut digits = [0u8; 46];
    let mut len = 1;
    for &c in group {
        let mut carry = c as u32;
        for d in digits[..len].iter_mut() {
            let v = *d as u32 * 900 + carry;
            *d = (v % 10) as u8;
            carry = v / 10;
        }
        while carry > 0 {
            digits[len] = (carry % 10) as u8;
            carry /= 10;
            len += 1;
        }
    }
    while len > 1 && digits[len - 1] == 0 {
        len -= 1;
    }
    if digits[len - 1] != 1 {
        return Err(DecodeError::Format("numeric compaction"));
    }
    for &d in digits[..len - 1].iter().rev() {
        o.push(b'0' + d)?;
    }
    Ok(())
}

/// Numeric compaction from `i`, in groups of up to 15 codewords.
fn numeric(
    cw: &[u16],
    mut i: usize,
    o: &mut ByteOut,
    eci: &mut bool,
) -> Result<usize, DecodeError> {
    let mut start = i;
    while i < cw.len() {
        let code = cw[i];
        if code < TEXT_LATCH {
            i += 1;
        }
        let count = i - start;
        if count > 0 && (count == 15 || i == cw.len() || code >= TEXT_LATCH) {
            base900_to_decimal(&cw[start..i], o)?;
            start = i;
        }
        if code >= TEXT_LATCH {
            if is_eci(code) {
                i = skip_eci(cw, i + 1, code)?;
                *eci = true;
                start = i;
            } else if terminates(code) {
                break;
            } else {
                return Err(DecodeError::Format("numeric compaction"));
            }
        }
    }
    Ok(i)
}

/// Decodes the data codewords `cw[1..]` (`cw[0]` is the length descriptor).
/// Returns whether an ECI was present.
fn decode_data(cw: &[u16], o: &mut ByteOut) -> Result<bool, DecodeError> {
    let mut eci = false;
    let mut i = 1;
    while i < cw.len() {
        let code = cw[i];
        i += 1;
        i = match code {
            TEXT_LATCH => text(cw, i, o, &mut eci)?,
            BYTE_SHIFT => text(cw, i - 1, o, &mut eci)?,
            BYTE_LATCH | BYTE_LATCH_6 => bytes(code, cw, i, o, &mut eci)?,
            NUMERIC_LATCH => numeric(cw, i, o, &mut eci)?,
            ECI_USER_DEFINED..=ECI_CHARSET => {
                eci = true;
                skip_eci(cw, i, code)?
            }
            // Macro PDF417 control block: segment index, file ID and optional
            // fields, the end of the data. It carries no message data.
            MACRO_CONTROL_BLOCK => break,
            READER_INIT | LINKAGE_GS1 if i == 2 => i,
            0..TEXT_LATCH => text(cw, i - 1, o, &mut eci)?,
            _ => return Err(DecodeError::Format("reserved codeword")),
        };
    }
    Ok(eci)
}

// ---- Symbol ----------------------------------------------------------------

/// Value of the 17-module codeword at `x` in `row`, looked up in `cluster`.
fn codeword(row: &[bool], x: usize, cluster: usize) -> Option<u16> {
    let pattern = row[x..x + 17]
        .iter()
        .fold(0u32, |v, &b| (v << 1) | b as u32);
    CODEWORD_TABLE[cluster]
        .iter()
        .position(|&p| p == pattern)
        .map(|v| v as u16)
}

pub(super) fn decode_pdf417(
    symbol: Encoded,
    modules: &[bool],
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    let Encoded::Matrix { width, height } = symbol else {
        return Err(DecodeError::NotFound);
    };
    let cells = modules.get(..width * height).ok_or(DecodeError::NotFound)?;

    // Distinct rows: a symbol row may repeat over several module rows, and
    // neighbouring symbol rows always differ (they use different clusters).
    let mut row_at = [0usize; MAX_ROWS];
    let mut rows = 0;
    let mut start = None;
    let mut cols = 0;
    for y in 0..height {
        let row = &cells[y * width..(y + 1) * width];
        let Some(s) = row.iter().position(|&m| m) else {
            continue;
        };
        if rows > 0 && row == &cells[row_at[rows - 1] * width..][..width] {
            continue;
        }
        let e = row.iter().rposition(|&m| m).unwrap_or(s);
        let len = e + 1 - s;
        if len < 17 * 4 + 18 || (len - 69) % 17 != 0 {
            return Err(DecodeError::NotFound);
        }
        let c = (len - 69) / 17;
        if *start.get_or_insert(s) != s || (rows > 0 && c != cols) || !(1..=MAX_COLS).contains(&c) {
            return Err(DecodeError::NotFound);
        }
        cols = c;
        let pattern =
            |x: usize, n: usize| row[x..x + n].iter().fold(0u32, |v, &b| (v << 1) | b as u32);
        if pattern(s, 17) != START_PATTERN || pattern(e + 1 - 18, 18) != STOP_PATTERN {
            return Err(DecodeError::NotFound);
        }
        *row_at.get_mut(rows).ok_or(DecodeError::NotFound)? = y;
        rows += 1;
    }
    let s = start.ok_or(DecodeError::NotFound)?;
    if rows < 3 {
        return Err(DecodeError::NotFound);
    }
    let total = rows * cols;
    if total > MAX_CW {
        return Err(DecodeError::Format("too many codewords"));
    }

    // Codewords; an unreadable one is left as 0 for the error correction.
    let mut cw = [0u16; MAX_CW];
    let mut level = None;
    for (r, &y) in row_at[..rows].iter().enumerate() {
        let row = &cells[y * width..(y + 1) * width];
        let cluster = r % 3;
        for k in 0..cols {
            cw[r * cols + k] = codeword(row, s + 17 * (k + 2), cluster).unwrap_or(0);
        }
        // The level is in the left indicator of cluster 1 rows and the right
        // indicator of cluster 2 rows: 3 × level + (rows - 1) % 3.
        let indicator = match cluster {
            1 => codeword(row, s + 17, cluster),
            2 => codeword(row, s + 17 * (cols + 2), cluster),
            _ => None,
        };
        if level.is_none()
            && let Some(v) = indicator
        {
            let v = (v % 30) as usize;
            if v >= (rows - 1) % 3 && (v - (rows - 1) % 3).is_multiple_of(3) {
                level = Some((v - (rows - 1) % 3) / 3);
            }
        }
    }
    let level = level.ok_or(DecodeError::Format("row indicator"))?;
    let ec = 2usize << level;
    if level > 8 || ec >= total {
        return Err(DecodeError::Format("row indicator"));
    }
    correct(&mut cw[..total], ec)?;
    let data_len = cw[0] as usize;
    if data_len == 0 || data_len > total - ec {
        return Err(DecodeError::Format("length descriptor"));
    }

    let mut o = ByteOut::new(out);
    let eci = decode_data(&cw[..data_len], &mut o)?;
    Ok(o.finish(Identifier::new(b'L', if eci { b'1' } else { b'2' })))
}

impl BarcodeDecoder for Pdf417 {
    /// Decodes a PDF417 symbol. Each symbol row may span any number of module
    /// rows, and light modules may surround the symbol.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        decode_pdf417(symbol, modules, out)
    }
}

/// Reads a pure image: the module size from the start pattern (17
/// modules), rows sampled at that pitch, repeated rows merged.
fn decode_pdf417_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let bin = Binary::new(image)?;
    let bb = bin.bounding_box().ok_or(DecodeError::NotFound)?;
    let mut runs = [0u16; MAX_RUNS];
    let (n, x) = bin.row_runs(bb.top + bb.height() / 2, bb.left, bb.right, &mut runs);
    if n < 8 || x != bb.left {
        return Err(DecodeError::NotFound);
    }
    let m = runs[..8].iter().map(|&r| r as f32).sum::<f32>() / 17.0;
    let c = round((bb.width() as f32 / m - 69.0) / 17.0);
    if !(1..=MAX_COLS).contains(&c) {
        return Err(DecodeError::NotFound);
    }
    let width = 17 * c + 69;
    let mx = bb.width() as f32 / width as f32;
    let rows = round(bb.height() as f32 / mx).max(1);
    let my = bb.height() as f32 / rows as f32;
    let mut grid = [false; (17 * MAX_COLS + 69) * 2 * MAX_ROWS];
    let kept = bin.sample_distinct_rows(
        bb.left as f32,
        bb.top as f32,
        mx,
        my,
        width,
        rows,
        &mut grid,
    )?;
    let symbol = Encoded::Matrix {
        width,
        height: kept,
    };
    decode_pdf417(symbol, &grid, out)
}

/// A pure image first, then detection with a global threshold, a local one,
/// and a local one on the negated image.
fn read_pdf417(img: &ImageView, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut error = match decode_pdf417_image(img, out) {
        Ok(d) => return Ok(d),
        Err(e @ DecodeError::BufferTooSmall) => return Err(e),
        Err(e) => e,
    };
    let global = Binary::new(img)?;
    let mut keep = |r: Result<Decoded, DecodeError>| match r {
        Ok(d) => Some(Ok(d)),
        Err(e @ DecodeError::BufferTooSmall) => Some(Err(e)),
        Err(DecodeError::NotFound) => None,
        Err(e) => {
            error = e;
            None
        }
    };
    if let Some(r) = keep(detect_pdf417(&global, out)) {
        return r;
    }
    for negated in [false, true] {
        let t = LocalThreshold::new(img, negated);
        if let Some(r) = keep(detect_pdf417(&Binary::local(img, &t), out)) {
            return r;
        }
    }
    Err(error)
}

impl ImageDecoder for Pdf417 {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        read_pdf417(image, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;

    const MAX: usize = 90 * 3 * (17 * 33 + 18);

    fn round_trip(input: &str, buf: &mut [bool], out: &mut [u8]) -> usize {
        let r = Pdf417::encode_into(input, buf).unwrap();
        let d = Pdf417::decode_into(r, buf, out).unwrap();
        assert_eq!(&out[..d.len], input.as_bytes(), "{input}");
        assert_eq!(d.identifier.as_str(), "]L2");
        d.len
    }

    #[test]
    fn test_round_trips_all_compaction_modes() {
        let mut buf = [false; MAX];
        let mut out = [0u8; 2048];
        for input in [
            "A",
            "PDF417",
            "Hello, World! 123 abc DEF \t\r\n ;<>@[\\]_`~{}'",
            "1234567890123",
            "12345678901234567890123456789012345678901234567890",
            "caf\u{e9} \u{65e5}\u{672c} 0x\u{1F600}",
            "abc\u{e9}",
            "ABCDEF\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}abc 0123456789012345 end",
        ] {
            round_trip(input, &mut buf, &mut out);
        }
        let mut text = [0u8; 1000];
        for (k, b) in text.iter_mut().enumerate() {
            *b = b"PDF417 mixed Text 0123456789012345 ~!"[k % 37];
        }
        for len in [100, 400, 700] {
            round_trip(
                core::str::from_utf8(&text[..len]).unwrap(),
                &mut buf,
                &mut out,
            );
        }
    }

    #[test]
    fn test_error_correction() {
        let mut buf = [false; MAX];
        let mut out = [0u8; 256];
        let input = "Error correction test 0123456789";
        let r = Pdf417::encode_into(input, &mut buf).unwrap();
        let Encoded::Matrix { width, .. } = r else {
            panic!()
        };
        // Damage one codeword in two symbol rows (all module rows of each).
        for row in [0, 2] {
            for y in row * 3..row * 3 + 3 {
                let x = 17 * 3 + 5;
                buf[y * width + x] = !buf[y * width + x];
            }
        }
        let d = Pdf417::decode_into(r, &buf, &mut out).unwrap();
        assert_eq!(&out[..d.len], input.as_bytes());
    }
}
