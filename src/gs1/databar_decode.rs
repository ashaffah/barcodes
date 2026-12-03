//! Decoders for the GS1 DataBar family: Omnidirectional, Stacked, Stacked
//! Omnidirectional, Limited, Expanded and Expanded Stacked.
//!
//! Element widths are turned back into character values with the inverse of
//! the width generation (`getRSSvalue` in ISO/IEC 24724 Annex B, as in ZXing),
//! the checksums and finder patterns are verified, and the data is written as
//! a GS1 element string (`]e0`).
#![forbid(unsafe_code)]

use super::databar::{
    CHECKSUM_WEIGHT, DataBar, DataBarLimited, DataBarStacked, DataBarStackedOmni, FINDER, G_SUM,
    LTD_CHECKSUM_WEIGHT, LTD_FINDER, LTD_G_SUM, LTD_MODULES, LTD_T_EVEN, LTD_WIDEST, MODULES,
    T_EVEN_ODD, WIDEST, combins, gs1_check_digit,
};
use super::databar_expanded::{
    ALNUM_PUNCT, DataBarExpanded, DataBarExpandedStacked, EXP_CHECKSUM_WEIGHT, EXP_FINDER,
    EXP_FINDER_SEQUENCE, EXP_G_SUM, EXP_MODULES, EXP_T_EVEN, EXP_WEIGHT_ROWS, EXP_WIDEST,
    ISOIEC_PUNCT,
};
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, ImageDecoder, ImageView, linear_row,
};
use crate::common::scan::{
    Binary, MAX_RUNS, ModuleDecoder, Rect, barcode_region, each_view, fit_modules, module_count,
    round,
};
use crate::common::types::Encoded;

const ID: Identifier = Identifier::new(b'e', b'0');
const GS: u8 = 0x1D;
/// Most elements in a row (Expanded with 22 symbol characters has 235).
const MAX_ELEMENTS: usize = 256;
/// Most symbol rows a stacked symbol has once repeated rows are merged.
const MAX_ROWS: usize = 64;

// ---- Element widths --------------------------------------------------------

/// Element widths of `row`, returning the count and whether the first element
/// is dark.
fn runs(row: &[bool], out: &mut [u16; MAX_ELEMENTS]) -> Result<(usize, bool), DecodeError> {
    let mut n = 0;
    let mut i = 0;
    while i < row.len() {
        let start = i;
        while i < row.len() && row[i] == row[start] {
            i += 1;
        }
        *out.get_mut(n).ok_or(DecodeError::NotFound)? = (i - start) as u16;
        n += 1;
    }
    Ok((n, row.first() == Some(&true)))
}

/// The value encoded by element `widths` (inverse of `getRSSwidths`).
fn rss_value(widths: &[u16], max_width: i32, no_narrow: bool) -> i32 {
    let elements = widths.len() as i32;
    let mut n: i32 = widths.iter().map(|&w| w as i32).sum();
    let mut val = 0;
    let mut narrow_mask = 0i32;
    for bar in 0..elements - 1 {
        let mut elm_width = 1;
        narrow_mask |= 1 << bar;
        while elm_width < widths[bar as usize] as i32 {
            let mut sub_val = combins(n - elm_width - 1, elements - bar - 2);
            if no_narrow
                && narrow_mask == 0
                && n - elm_width - (elements - bar - 1) >= elements - bar - 1
            {
                sub_val -= combins(n - elm_width - (elements - bar), elements - bar - 2);
            }
            if elements - bar - 1 > 1 {
                let mut less_val = 0;
                let mut mxw = n - elm_width - (elements - bar - 2);
                while mxw > max_width {
                    less_val += combins(n - elm_width - mxw - 1, elements - bar - 3);
                    mxw -= 1;
                }
                sub_val -= less_val * (elements - 1 - bar);
            } else if n - elm_width > max_width {
                sub_val -= 1;
            }
            val += sub_val;
            elm_width += 1;
            narrow_mask &= !(1 << bar);
        }
        n -= elm_width;
    }
    val
}

/// Splits interleaved widths into odd (bar) and even elements.
fn split<const N: usize>(w: &[u16]) -> ([u16; N], [u16; N]) {
    (
        core::array::from_fn(|i| w[2 * i]),
        core::array::from_fn(|i| w[2 * i + 1]),
    )
}

/// Writes "01" and the GTIN-14 of a 13-digit `value`.
fn write_gtin(value: u64, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut digits = [0u8; 14];
    let mut v = value;
    for d in digits[..13].iter_mut().rev() {
        *d = (v % 10) as u8;
        v /= 10;
    }
    digits[13] = gs1_check_digit(&digits[..13]);
    let mut o = ByteOut::new(out);
    o.push(b'0')?;
    o.push(b'1')?;
    for d in digits {
        o.push(b'0' + d)?;
    }
    Ok(o.finish(ID))
}

// ---- Omnidirectional, Stacked, Stacked Omnidirectional ---------------------

/// Decodes the 46 element widths of an Omnidirectional symbol (guards
/// included, starting with the light guard).
fn decode_omni(tw: &[u16; 46], out: &mut [u8]) -> Result<Decoded, DecodeError> {
    if tw[..2] != [1, 1] || tw[44..] != [1, 1] {
        return Err(DecodeError::NotFound);
    }
    let rev = |s: &[u16]| -> [u16; 8] { core::array::from_fn(|i| s[7 - i]) };
    let widths: [[u16; 8]; 4] = [
        tw[2..10].try_into().unwrap_or([0; 8]),
        rev(&tw[15..23]),
        rev(&tw[36..44]),
        tw[23..31].try_into().unwrap_or([0; 8]),
    ];
    let mut chars = [0i32; 4];
    for (i, w) in widths.iter().enumerate() {
        let outside = i % 2 == 0;
        let (odd, even) = split::<4>(w);
        let odd_sum: i32 = odd.iter().map(|&x| x as i32).sum();
        let even_sum: i32 = even.iter().map(|&x| x as i32).sum();
        let groups = if outside { 0..5 } else { 5..9 };
        let g = groups
            .clone()
            .find(|&g| MODULES[g] == odd_sum && MODULES[g + 9] == even_sum)
            .ok_or(DecodeError::Format("character widths"))?;
        let v_odd = rss_value(&odd, WIDEST[g], !outside);
        let v_even = rss_value(&even, 9 - WIDEST[g], outside);
        chars[i] = G_SUM[g]
            + if outside {
                v_odd * T_EVEN_ODD[g] + v_even
            } else {
                v_even * T_EVEN_ODD[g] + v_odd
            };
    }
    // The checksum selects both finder patterns.
    let mut checksum = 0;
    for i in 0..4 {
        for j in 0..8 {
            checksum += CHECKSUM_WEIGHT[i][j] * widths[i][j] as i32;
        }
    }
    checksum %= 79;
    if checksum >= 8 {
        checksum += 1;
    }
    if checksum >= 72 {
        checksum += 1;
    }
    let left_finder: [i32; 5] = core::array::from_fn(|i| tw[10 + i] as i32);
    let right_finder: [i32; 5] = core::array::from_fn(|i| tw[35 - i] as i32);
    if FINDER[(checksum / 9) as usize] != left_finder
        || FINDER[(checksum % 9) as usize] != right_finder
    {
        return Err(DecodeError::Checksum);
    }
    let left = chars[0] as u64 * 1597 + chars[1] as u64;
    let right = chars[2] as u64 * 1597 + chars[3] as u64;
    write_gtin(left * 4_537_077 + right, out)
}

/// Rows of a matrix symbol with consecutive repeated rows merged.
fn distinct_rows<'a>(
    symbol: Encoded,
    modules: &'a [bool],
    rows: &mut [&'a [bool]; MAX_ROWS],
) -> Result<usize, DecodeError> {
    let Encoded::Matrix { width, height } = symbol else {
        return Err(DecodeError::NotFound);
    };
    let cells = modules.get(..width * height).ok_or(DecodeError::NotFound)?;
    let mut n = 0;
    for row in cells.chunks(width) {
        if n == 0 || rows[n - 1] != row {
            *rows.get_mut(n).ok_or(DecodeError::NotFound)? = row;
            n += 1;
        }
    }
    Ok(n)
}

impl BarcodeDecoder for DataBar {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let row = linear_row(symbol, modules)?;
        let mut w = [0u16; MAX_ELEMENTS];
        let (n, _) = runs(row, &mut w)?;
        if n != 45 {
            return Err(DecodeError::NotFound);
        }
        // The light guard at the start was trimmed with the quiet zone.
        let tw: [u16; 46] = core::array::from_fn(|i| if i == 0 { 1 } else { w[i - 1] });
        decode_omni(&tw, out)
    }
}

/// Decodes the two halves of a stacked symbol: `top` holds the first 23
/// elements and a dark-light pair, `bottom` a dark-light pair and the rest.
fn decode_halves(top: &[bool], bottom: &[bool], out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let (mut a, mut b) = ([0u16; MAX_ELEMENTS], [0u16; MAX_ELEMENTS]);
    let (na, a_dark) = runs(top, &mut a)?;
    let (nb, b_dark) = runs(bottom, &mut b)?;
    // Top: light guard first, 23 elements, then 1 dark and the trailing light
    // (merged with any light padding). Bottom: 1 dark, 1 light, 23 elements.
    if a_dark || na != 25 || !b_dark || nb < 25 || b[..2] != [1, 1] {
        return Err(DecodeError::NotFound);
    }
    let tw: [u16; 46] = core::array::from_fn(|i| if i < 23 { a[i] } else { b[i - 21] });
    decode_omni(&tw, out)
}

impl BarcodeDecoder for DataBarStacked {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut rows = [&[][..]; MAX_ROWS];
        if distinct_rows(symbol, modules, &mut rows)? != 3 {
            return Err(DecodeError::NotFound);
        }
        decode_halves(rows[0], rows[2], out)
    }
}

impl BarcodeDecoder for DataBarStackedOmni {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut rows = [&[][..]; MAX_ROWS];
        if distinct_rows(symbol, modules, &mut rows)? != 5 {
            return Err(DecodeError::NotFound);
        }
        decode_halves(rows[0], rows[4], out)
    }
}

// ---- Limited ---------------------------------------------------------------

impl BarcodeDecoder for DataBarLimited {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let row = linear_row(symbol, modules)?;
        let mut w = [0u16; MAX_ELEMENTS];
        let (n, _) = runs(row, &mut w)?;
        // Guards and the trailing light element were trimmed: 45 elements
        // starting with the dark guard.
        if n != 45 || w[0] != 1 || w[43..45] != [1, 1] {
            return Err(DecodeError::NotFound);
        }
        let pairs = [&w[1..15], &w[29..43]];
        let mut vals = [0u64; 2];
        let mut checksum = 0;
        for (k, p) in pairs.iter().enumerate() {
            let (odd, even) = split::<7>(p);
            let odd_sum: i32 = odd.iter().map(|&x| x as i32).sum();
            let g = (0..7)
                .find(|&g| LTD_MODULES[g] == odd_sum)
                .ok_or(DecodeError::Format("character widths"))?;
            let v_odd = rss_value(&odd, LTD_WIDEST[g], false);
            let v_even = rss_value(&even, 9 - LTD_WIDEST[g], true);
            vals[k] = (LTD_G_SUM[g] + v_odd * LTD_T_EVEN[g] + v_even) as u64;
            for (i, &x) in p.iter().enumerate() {
                checksum += LTD_CHECKSUM_WEIGHT[k][i] as i32 * x as i32;
            }
        }
        let finder: [u8; 14] = core::array::from_fn(|i| w[15 + i] as u8);
        if LTD_FINDER[(checksum % 89) as usize] != finder {
            return Err(DecodeError::Checksum);
        }
        write_gtin(vals[0] * 2_013_571 + vals[1], out)
    }
}

// ---- Expanded --------------------------------------------------------------

/// Value of an Expanded symbol character from its 8 widths.
fn exp_value(w: &[u16; 8]) -> Result<i32, DecodeError> {
    let (odd, even) = split::<4>(w);
    let odd_sum: i32 = odd.iter().map(|&x| x as i32).sum();
    let even_sum: i32 = even.iter().map(|&x| x as i32).sum();
    let g = (0..5)
        .find(|&g| EXP_MODULES[g] == odd_sum && 17 - EXP_MODULES[g] == even_sum)
        .ok_or(DecodeError::Format("character widths"))?;
    let v_odd = rss_value(&odd, EXP_WIDEST[g], true);
    let v_even = rss_value(&even, 9 - EXP_WIDEST[g], false);
    Ok(EXP_G_SUM[g] + v_odd * EXP_T_EVEN[g] + v_even)
}

/// Bit string of up to 21 data characters.
struct Bits {
    bits: [bool; 21 * 12],
    len: usize,
}

impl Bits {
    fn get(&self, pos: usize, count: usize) -> Option<u32> {
        (pos + count <= self.len).then(|| {
            self.bits[pos..pos + count]
                .iter()
                .fold(0, |v, &b| (v << 1) | b as u32)
        })
    }
}

/// Decodes the element widths between the guards (`elements[2..pw - 2]` of
/// the linear pattern) into the element string.
fn decode_expanded(inner: &[u16], out: &mut [u8]) -> Result<Decoded, DecodeError> {
    // Find the symbol character count whose layout has this many elements:
    // check character, then per pair a finder and up to two characters.
    let sc = (4..=22)
        .find(|&sc: &usize| (sc.div_ceil(2) * 5 + sc * 8) == inner.len())
        .ok_or(DecodeError::NotFound)?;
    let at = |k: usize| -> [u16; 8] { core::array::from_fn(|i| inner[k + i]) };
    let rev = |k: usize| -> [u16; 8] { core::array::from_fn(|i| inner[k + 7 - i]) };
    // Layout (offsets into `inner`): check at 0, finder b at 21b + 8, data
    // character 2b (reversed) at 21b + 13, data character 2b + 1 at 21b + 21.
    let data_chars = sc - 1;
    let mut widths = [[0u16; 8]; 21];
    for (i, w) in widths.iter_mut().enumerate().take(data_chars) {
        *w = if i % 2 == 0 {
            rev(i / 2 * 21 + 13)
        } else {
            at((i - 1) / 2 * 21 + 21)
        };
    }
    let sequence = &EXP_FINDER_SEQUENCE[(sc - 1) / 2 - 1];
    for b in 0..sc.div_ceil(2) {
        let f: [u8; 5] = core::array::from_fn(|j| inner[21 * b + 8 + j] as u8);
        if EXP_FINDER[sequence[b] as usize - 1] != f {
            return Err(DecodeError::Format("finder pattern"));
        }
    }

    let mut checksum = 0;
    for (i, w) in widths.iter().enumerate().take(data_chars) {
        let row = EXP_WEIGHT_ROWS[(data_chars - 2) / 2][i] as usize;
        for j in 0..8 {
            checksum += w[j] as i32 * EXP_CHECKSUM_WEIGHT[row][j] as i32;
        }
    }
    if exp_value(&at(0))? != 211 * (sc as i32 - 4) + checksum % 211 {
        return Err(DecodeError::Checksum);
    }

    let mut bits = Bits {
        bits: [false; 21 * 12],
        len: data_chars * 12,
    };
    for (i, w) in widths.iter().enumerate().take(data_chars) {
        let v = exp_value(w)?;
        for b in 0..12 {
            bits.bits[i * 12 + b] = v & (0x800 >> b) != 0;
        }
    }
    let mut o = ByteOut::new(out);
    decode_expanded_bits(&bits, &mut o)?;
    Ok(o.finish(ID))
}

fn push_digits(o: &mut ByteOut, value: u32, count: u32) -> Result<(), DecodeError> {
    for k in (0..count).rev() {
        o.push(b'0' + (value / 10u32.pow(k) % 10) as u8)?;
    }
    Ok(())
}

/// Writes "01" and the GTIN-14 for a GTIN whose first digit is `first` and
/// whose next 12 digits are four 10-bit triplets from `pos`.
fn push_gtin(bits: &Bits, pos: usize, first: u8, o: &mut ByteOut) -> Result<usize, DecodeError> {
    let mut digits = [0u8; 13];
    digits[0] = first;
    for t in 0..4 {
        let v = bits
            .get(pos + 10 * t, 10)
            .ok_or(DecodeError::Format("short data"))?;
        if v > 999 {
            return Err(DecodeError::Format("GTIN digits"));
        }
        digits[1 + 3 * t] = (v / 100) as u8;
        digits[2 + 3 * t] = (v / 10 % 10) as u8;
        digits[3 + 3 * t] = (v % 10) as u8;
    }
    o.push(b'0')?;
    o.push(b'1')?;
    for d in digits {
        o.push(b'0' + d)?;
    }
    o.push(b'0' + gs1_check_digit(&digits))?;
    Ok(pos + 40)
}

/// Decodes the encodation method's compressed data field, then the general
/// purpose field (ISO/IEC 24724 7.2.5), into the element string.
fn decode_expanded_bits(bits: &Bits, o: &mut ByteOut) -> Result<(), DecodeError> {
    let get = |pos: usize, n: usize| bits.get(pos, n).ok_or(DecodeError::Format("short data"));
    // Bit 0 is the composite linkage flag.
    let gp = if get(1, 1)? == 1 {
        // Method 1: (01), indicator digit in 4 bits.
        let first = get(4, 4)?;
        push_gtin(bits, 8, first as u8, o)?
    } else if get(2, 1)? == 0 {
        5 // Method 2: general purpose field only.
    } else {
        match get(1, 4)? {
            0b0100 => {
                // Method 3: (01) and (3103).
                let p = push_gtin(bits, 5, 9, o)?;
                o.extend(b"3103")?;
                push_digits(o, get(p, 15)?, 6)?;
                p + 15
            }
            0b0101 => {
                // Method 4: (01) and (3202) or (3203).
                let p = push_gtin(bits, 5, 9, o)?;
                let w = get(p, 15)?;
                if w < 10_000 {
                    o.extend(b"3202")?;
                    push_digits(o, w, 6)?;
                } else {
                    o.extend(b"3203")?;
                    push_digits(o, w - 10_000, 6)?;
                }
                p + 15
            }
            _ => match get(1, 7)? {
                m @ (0b0110000..=0b0110011) | m @ (0b0110100..=0b0110111) => {
                    // Methods 5 and 6: (01) and (392x) or (393x).
                    let p = push_gtin(bits, 8, 9, o)?;
                    let x = get(p, 2)?;
                    if m < 0b0110100 {
                        o.extend(b"392")?;
                        o.push(b'0' + x as u8)?;
                        p + 2
                    } else {
                        o.extend(b"393")?;
                        o.push(b'0' + x as u8)?;
                        push_digits(o, get(p + 2, 10)?, 3)?;
                        p + 12
                    }
                }
                m @ 0b0111000..=0b0111111 => {
                    // Methods 7 to 14: (01), weight (310x or 320x) and date.
                    let method = 7 + (m - 0b0111000);
                    let p = push_gtin(bits, 8, 9, o)?;
                    let weight = get(p, 20)?;
                    o.extend(if method % 2 == 1 { b"310" } else { b"320" })?;
                    o.push(b'0' + (weight / 100_000) as u8)?;
                    push_digits(o, weight % 100_000, 6)?;
                    let date = get(p + 20, 16)?;
                    if date != 38_400 {
                        // (11), (13), (15) or (17) by method.
                        let ai = b"11357"[((method - 7) / 2 + 1) as usize];
                        o.push(b'1')?;
                        o.push(ai)?;
                        push_digits(o, date / 384, 2)?;
                        push_digits(o, date % 384 / 32 + 1, 2)?;
                        push_digits(o, date % 32, 2)?;
                    }
                    p + 36
                }
                _ => return Err(DecodeError::Format("encodation method")),
            },
        }
    };
    general_field(bits, gp, o)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Numeric,
    Alpha,
    Iso,
}

/// Decodes the general purpose field from `pos` (ISO/IEC 24724 7.2.5.5),
/// writing FNC1 as GS and dropping a trailing FNC1.
fn general_field(bits: &Bits, mut pos: usize, o: &mut ByteOut) -> Result<(), DecodeError> {
    /// FNC1 ends a variable-length field and returns to numeric mode.
    fn fnc1(o: &mut ByteOut, mode: &mut Mode) -> Result<(), DecodeError> {
        *mode = Mode::Numeric;
        o.push(GS)
    }
    let start = o.len();
    let mut mode = Mode::Numeric;
    loop {
        let remaining = bits.len - pos;
        match mode {
            Mode::Numeric => {
                if remaining >= 7 && bits.get(pos, 4) != Some(0) {
                    let v = bits.get(pos, 7).unwrap_or(0);
                    if v < 8 {
                        return Err(DecodeError::Format("numeric value"));
                    }
                    for d in [(v - 8) / 11, (v - 8) % 11] {
                        if d == 10 {
                            fnc1(o, &mut mode)?;
                        } else {
                            o.push(b'0' + d as u8)?;
                        }
                    }
                    pos += 7;
                } else if remaining >= 4 && bits.get(pos, 4) != Some(0) && remaining < 7 {
                    // A final odd digit in 4 bits (value + 1).
                    o.push(b'0' + bits.get(pos, 4).unwrap_or(1) as u8 - 1)?;
                    break;
                } else if remaining >= 4 {
                    // 0000: alphanumeric latch (also the start of padding).
                    mode = Mode::Alpha;
                    pos += 4;
                } else {
                    break;
                }
            }
            Mode::Alpha | Mode::Iso => {
                if bits.get(pos, 3) == Some(0) {
                    mode = Mode::Numeric;
                    pos += 3;
                    continue;
                }
                let Some(v5) = bits.get(pos, 5) else { break };
                if v5 == 0b00100 {
                    mode = if mode == Mode::Alpha {
                        Mode::Iso
                    } else {
                        Mode::Alpha
                    };
                    pos += 5;
                } else if v5 == 15 {
                    fnc1(o, &mut mode)?;
                    pos += 5;
                } else if (5..15).contains(&v5) {
                    o.push(b'0' + v5 as u8 - 5)?;
                    pos += 5;
                } else if mode == Mode::Alpha {
                    let Some(v6) = bits.get(pos, 6) else { break };
                    match v6 {
                        32..=57 => o.push(v6 as u8 + 33)?,
                        58..=62 => o.push(ALNUM_PUNCT[v6 as usize - 58])?,
                        _ => return Err(DecodeError::Format("alphanumeric value")),
                    }
                    pos += 6;
                } else {
                    let v7 = bits.get(pos, 7);
                    match v7 {
                        Some(64..=89) => {
                            o.push(v7.unwrap_or(0) as u8 + 1)?;
                            pos += 7;
                        }
                        Some(90..=115) => {
                            o.push(v7.unwrap_or(0) as u8 + 7)?;
                            pos += 7;
                        }
                        _ => {
                            let v8 = bits.get(pos, 8).ok_or(DecodeError::Format("short data"))?;
                            let c = v8
                                .checked_sub(232)
                                .and_then(|i| ISOIEC_PUNCT.get(i as usize))
                                .ok_or(DecodeError::Format("ISO/IEC 646 value"))?;
                            o.push(*c)?;
                            pos += 8;
                        }
                    }
                }
            }
        }
    }
    o.trim_trailing(start, GS);
    Ok(())
}

impl BarcodeDecoder for DataBarExpanded {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let row = linear_row(symbol, modules)?;
        let mut w = [0u16; MAX_ELEMENTS];
        let (n, _) = runs(row, &mut w)?;
        // Trimmed row: dark guard, the inner elements, then one or two guard
        // elements depending on whether the last one is dark.
        for guards in [1, 2] {
            if n > 1 + guards
                && let Ok(d) = decode_expanded(&w[1..n - guards], out)
            {
                return Ok(d);
            }
        }
        Err(DecodeError::NotFound)
    }
}

impl BarcodeDecoder for DataBarExpandedStacked {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        // A single row is laid out exactly like DataBar Expanded.
        if let Encoded::Linear { .. } = symbol {
            return DataBarExpanded::decode_into(symbol, modules, out);
        }
        let mut rows = [&[][..]; MAX_ROWS];
        let n = distinct_rows(symbol, modules, &mut rows)?;
        if n == 1 {
            let width = rows[0].len();
            return DataBarExpanded::decode_into(
                Encoded::Linear {
                    len: width,
                    height: 1,
                },
                rows[0],
                out,
            );
        }
        if n % 4 != 1 {
            return Err(DecodeError::NotFound);
        }
        let stack_rows = n.div_ceil(4);
        // Logical inner elements gathered row by row.
        let mut inner = [0u16; MAX_ELEMENTS];
        let mut len = 0;
        let mut columns = 0;
        for r in 0..stack_rows {
            let mut w = [0u16; MAX_ELEMENTS];
            let (count, _) = runs(rows[4 * r], &mut w)?;
            // Row elements: two guards, pairs of 21 elements (the last pair may
            // have 13), two guards; a light last guard merges with padding.
            let pairs_len = (0..=11)
                .flat_map(|k| [21 * k, 21 * k + 13])
                .find(|&p| p > 0 && (count == p + 4 || count == p + 5))
                .ok_or(DecodeError::NotFound)?;
            if r == 0 {
                columns = pairs_len / 21;
            }
            let special = w[0] == 2;
            let row_number = r + 1;
            let left_to_right = columns % 2 == 1 || row_number % 2 == 1 || special;
            let seg = &w[2..2 + pairs_len];
            for k in 0..pairs_len {
                let v = if left_to_right {
                    seg[k]
                } else {
                    seg[pairs_len - 1 - k]
                };
                *inner.get_mut(len).ok_or(DecodeError::NotFound)? = v;
                len += 1;
            }
        }
        decode_expanded(&inner[..len], out)
    }
}

/// Reads a stacked DataBar symbol from an image: the module size comes from
/// a row of the top stack row, then the whole symbol is sampled with repeated
/// rows merged. The left edge is tried as the symbol's first module and one
/// module further left, since the first column can be light in every row.
fn decode_stacked_image(
    img: &ImageView,
    out: &mut [u8],
    decode: ModuleDecoder,
) -> Result<Decoded, DecodeError> {
    each_view(img, |bin| decode_stacked(bin, out, decode))
}

/// Reads a stacked symbol from `bin` as seen.
fn decode_stacked(
    bin: &Binary,
    out: &mut [u8],
    decode: ModuleDecoder,
) -> Result<Decoded, DecodeError> {
    // The whole image's dark pixels first (a clean image), then the area
    // around the most barcode-like row.
    let whole = bin.bounding_box().ok_or(DecodeError::NotFound)?;
    let error = match decode_stacked_in(bin, whole, out, decode) {
        Err(e @ DecodeError::BufferTooSmall) => return Err(e),
        Err(e) => e,
        ok => return ok,
    };
    let Some(region) = barcode_region(bin) else {
        return Err(error);
    };
    match decode_stacked_in(bin, region, out, decode) {
        Err(DecodeError::NotFound) => Err(error),
        r => r,
    }
}

fn decode_stacked_in(
    bin: &Binary,
    bb: Rect,
    out: &mut [u8],
    decode: ModuleDecoder,
) -> Result<Decoded, DecodeError> {
    let mut runs = [0u16; MAX_RUNS];
    let y = bb.top + (bb.height() / 10).max(1).min(bb.height() - 1);
    let (n, x) = bin.row_runs(y, bb.left, bb.right, &mut runs);
    let k = module_count(&runs[..n]).ok_or(DecodeError::NotFound)?;
    let (m, first) = fit_modules(&runs[..n], x, k).ok_or(DecodeError::NotFound)?;
    let rows = round(bb.height() as f32 / m).max(1);
    let my = bb.height() as f32 / rows as f32;
    let mut grid = [false; 600 * MAX_ROWS];
    let mut error = DecodeError::NotFound;
    for lead in [0f32, 1.0] {
        // The fitted row starts at `first`; other rows may start whole
        // modules further left.
        let shift = round((first - bb.left as f32) / m) as f32;
        let x0 = first - (shift + lead) * m;
        let cols = round((bb.right as f32 + 1.0 - x0) / m) + 1;
        let Ok(kept) = bin.sample_distinct_rows(x0, bb.top as f32, m, my, cols, rows, &mut grid)
        else {
            continue;
        };
        let symbol = Encoded::Matrix {
            width: cols,
            height: kept,
        };
        match decode(symbol, &grid, out) {
            Ok(d) => return Ok(d),
            Err(DecodeError::BufferTooSmall) => return Err(DecodeError::BufferTooSmall),
            Err(DecodeError::NotFound) => {}
            Err(e) => error = e,
        }
    }
    Err(error)
}

macro_rules! stacked_image_decoder {
    ($($t:ty),*) => {
        $(
            impl ImageDecoder for $t {
                fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
                    decode_stacked_image(image, out, <$t as BarcodeDecoder>::decode_into)
                }
            }
        )*
    };
}
stacked_image_decoder!(DataBarStacked, DataBarStackedOmni, DataBarExpandedStacked);

crate::common::scan::linear_image_decoder!(
    DataBar => (45, 45),
    DataBarLimited => (45, 45),
    DataBarExpanded => (25, MAX_RUNS),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;

    fn round_trip<T: BarcodeEncoder<Input = str> + BarcodeDecoder>(
        input: &str,
    ) -> ([u8; 128], usize) {
        let mut buf = [false; 40_000];
        let r = T::encode_into(input, &mut buf).unwrap();
        let mut out = [0u8; 128];
        let d = T::decode_into(r, &buf, &mut out).unwrap();
        assert_eq!(d.identifier.as_str(), "]e0");
        (out, d.len)
    }

    #[test]
    fn test_gtin_round_trips() {
        let (o, n) = round_trip::<DataBar>("0950110153001");
        assert_eq!(&o[..n], b"0109501101530010");
        let (o, n) = round_trip::<DataBarStacked>("2001234567890");
        assert_eq!(&o[..n], b"0120012345678909");
        let (o, n) = round_trip::<DataBarStackedOmni>("0950110153001");
        assert_eq!(&o[..n], b"0109501101530010");
        let (o, n) = round_trip::<DataBarLimited>("1501234567890");
        assert_eq!(&o[..n], b"0115012345678907");
    }

    #[test]
    fn test_expanded_round_trips() {
        for (input, raw) in [
            (
                "(01)98898765432106(3202)012345(15)991231",
                &b"0198898765432106320201234515991231"[..],
            ),
            (
                "(01)90012345678908(3103)001750",
                b"01900123456789083103001750",
            ),
            ("(01)90012345678908(3922)795", b"01900123456789083922795"),
            (
                "(01)90012345678908(3932)978795(10)ABC",
                b"01900123456789083932978795\x1d10ABC",
            ),
            ("(10)abc-DEF+12345(21)A!B%C", b"10abc-DEF+12345\x1d21A!B%C"),
            ("(21)1234567", b"211234567"),
        ] {
            let (o, n) = round_trip::<DataBarExpanded>(input);
            assert_eq!(&o[..n], raw, "{input}");
            let (o, n) = round_trip::<DataBarExpandedStacked>(input);
            assert_eq!(&o[..n], raw, "{input} stacked");
        }
    }
}
