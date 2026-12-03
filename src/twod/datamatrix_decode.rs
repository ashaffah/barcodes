//! Data Matrix ECC 200 decoder, all standard square and rectangular sizes.
//!
//! The mapping matrix is read back with the encoder's own placement, the
//! interleaved blocks are corrected with Reed-Solomon, and every encodation
//! mode of ISO/IEC 16022 is decoded: ASCII, C40, Text, ANSI X12, EDIFACT and
//! Base 256, with FNC1, Upper Shift, ECI, Macro 05/06 and structured append.
//! Bytes are written as decoded, without character set conversion.
#![forbid(unsafe_code)]

use super::datamatrix::{
    DataMatrix, FNC1, Gs1DataMatrix, MAX_BLOCK_DATA, MAX_DATA_CW, MAX_EC, MAX_EC_TOTAL, RECTANGLE,
    SQUARE, Size, UPPER_SHIFT, ec_position, ecc200_placement,
};
use super::datamatrix_detect::detect_dm;
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, ImageDecoder, ImageView,
};
use crate::common::reed_solomon::{Field, correct};
use crate::common::scan::{Binary, LocalThreshold, MAX_RUNS};
use crate::common::types::Encoded;

const GS: u8 = 0x1D;

/// Reads the codewords (data then interleaved error correction) of symbol
/// `sz` from `at(row, col)`.
fn read_codewords(sz: &Size, at: &dyn Fn(usize, usize) -> bool, cw: &mut [u8]) -> usize {
    let (rr, rc) = (sz.region_rows, sz.region_cols);
    let (dr, dc) = (rr - 2, rc - 2);
    let blocks = sz.data.div_ceil(sz.block_data);
    let total = sz.data + blocks * sz.block_ec;
    cw[..total].fill(0);
    let mut sink = |mr: usize, mc: usize, tag: u16| {
        if tag > 1 {
            let pr = mr / dr * rr + 1 + mr % dr;
            let pc = mc / dc * rc + 1 + mc % dc;
            if at(pr, pc) {
                cw[(tag >> 3) as usize - 1] |= 1 << (tag & 7);
            }
        }
    };
    ecc200_placement(sz.rows / rr * dr, sz.cols / rc * dc, &mut sink);
    total
}

/// Corrects each interleaved block of `cw` in place.
fn correct_blocks(sz: &Size, cw: &mut [u8], skewed: bool) -> Result<(), DecodeError> {
    let field = Field::new(0x12D, 256, 1);
    let blocks = sz.data.div_ceil(sz.block_data);
    for b in 0..blocks {
        let mut block = [0u16; MAX_BLOCK_DATA + MAX_EC];
        let mut k = 0;
        for i in (b..sz.data).step_by(blocks) {
            block[k] = cw[i] as u16;
            k += 1;
        }
        for j in 0..sz.block_ec {
            block[k + j] = cw[ec_position(sz, blocks, b, j, skewed)] as u16;
        }
        correct(&field, &mut block[..k + sz.block_ec], sz.block_ec)?;
        for (n, i) in (b..sz.data).step_by(blocks).enumerate() {
            cw[i] = block[n] as u8;
        }
    }
    Ok(())
}

/// C40 and Text shift 2 set: punctuation, then FNC1 (27) and Upper Shift (30).
const SHIFT2: &[u8; 27] = b"!\"#$%&'()*+,-./:;<=>?@[\\]^_";

/// The 255-state algorithm reversed for Base 256 codeword `v` at 1-based
/// codeword position `pos`.
fn unrandomize_255(v: u8, pos: usize) -> u8 {
    let pseudo = ((149 * pos) % 255 + 1) as i32;
    let t = v as i32 - pseudo;
    (if t >= 0 { t } else { t + 256 }) as u8
}

/// Decodes the data codewords. Returns the AIM identifier modifier.
fn decode_data(data: &[u8], o: &mut ByteOut) -> Result<u8, DecodeError> {
    let (mut gs1, mut fnc1_second, mut eci) = (false, false, false);
    let mut upper = false;
    let mut trailer: &[u8] = b"";
    let mut i = 0;
    // Writes a decoded byte, adding 128 after an Upper Shift.
    let emit = |o: &mut ByteOut, upper: &mut bool, b: u8| -> Result<(), DecodeError> {
        let v = if *upper { b.wrapping_add(128) } else { b };
        *upper = false;
        o.push(v)
    };
    while i < data.len() {
        let c = data[i];
        i += 1;
        match c {
            1..=128 => emit(o, &mut upper, c - 1)?,
            129 => break, // pad
            130..=229 => {
                o.push(b'0' + (c - 130) / 10)?;
                o.push(b'0' + (c - 130) % 10)?;
            }
            230 | 239 => {
                // C40 (230) or Text (239): three values per codeword pair.
                let text = c == 239;
                let mut shift = 0u8;
                while i + 1 < data.len() && data[i] != 254 {
                    let v = data[i] as u32 * 256 + data[i + 1] as u32 - 1;
                    i += 2;
                    for x in [v / 1600, v / 40 % 40, v % 40] {
                        let x = x as u8;
                        match shift {
                            0 => match x {
                                0..=2 => shift = x + 1,
                                3 => emit(o, &mut upper, b' ')?,
                                4..=13 => emit(o, &mut upper, b'0' + x - 4)?,
                                _ => {
                                    let base = if text { b'a' } else { b'A' };
                                    emit(o, &mut upper, base + x - 14)?
                                }
                            },
                            1 => {
                                emit(o, &mut upper, x)?;
                                shift = 0;
                            }
                            2 => {
                                match x {
                                    0..=26 => emit(o, &mut upper, SHIFT2[x as usize])?,
                                    27 => o.push(GS)?,
                                    30 => upper = true,
                                    _ => return Err(DecodeError::Format("C40 shift 2 value")),
                                }
                                shift = 0;
                            }
                            _ => {
                                let b = match (text, x) {
                                    (_, 0) => b'`',
                                    (false, 1..=26) => b'a' + x - 1,
                                    (true, 1..=26) => b'A' + x - 1,
                                    (_, 27..=31) => b"{|}~\x7f"[x as usize - 27],
                                    _ => return Err(DecodeError::Format("C40 shift 3 value")),
                                };
                                emit(o, &mut upper, b)?;
                                shift = 0;
                            }
                        }
                    }
                }
                if i < data.len() && data[i] == 254 {
                    i += 1;
                }
            }
            238 => {
                // ANSI X12: three values per codeword pair.
                while i + 1 < data.len() && data[i] != 254 {
                    let v = data[i] as u32 * 256 + data[i + 1] as u32 - 1;
                    i += 2;
                    for x in [v / 1600, v / 40 % 40, v % 40] {
                        let b = match x as u8 {
                            0 => b'\r',
                            1 => b'*',
                            2 => b'>',
                            3 => b' ',
                            d @ 4..=13 => b'0' + d - 4,
                            l @ 14..=39 => b'A' + l - 14,
                            _ => return Err(DecodeError::Format("X12 value")),
                        };
                        o.push(b)?;
                    }
                }
                if i < data.len() && data[i] == 254 {
                    i += 1;
                }
            }
            240 => {
                // EDIFACT: four 6-bit values per three codewords; 31 returns
                // to ASCII.
                // With two codewords or fewer left the encoder returns to
                // ASCII without an unlatch (ZXing reads it the same way).
                'edifact: while data.len() - i > 2 {
                    let take = (data.len() - i).min(3);
                    let mut bits = 0u32;
                    for k in 0..3 {
                        bits = (bits << 8) | if k < take { data[i + k] as u32 } else { 0 };
                    }
                    for k in 0..4usize {
                        let v = (bits >> (18 - 6 * k)) & 0x3F;
                        if v == 31 {
                            // The unlatch ends the codeword it is in.
                            i += (k * 6 + 6).div_ceil(8).min(take);
                            break 'edifact;
                        }
                        let b = if v & 0x20 == 0 { v | 0x40 } else { v };
                        o.push(b as u8)?;
                    }
                    i += take;
                }
            }
            231 => {
                // Base 256: a length field, then the bytes, all randomised by
                // codeword position.
                let pos = |k: usize| k + 1;
                let d1 =
                    unrandomize_255(*data.get(i).ok_or(DecodeError::Format("Base 256"))?, pos(i));
                i += 1;
                let len = match d1 {
                    0 => data.len() - i,
                    1..=249 => d1 as usize,
                    _ => {
                        let d2 = unrandomize_255(
                            *data.get(i).ok_or(DecodeError::Format("Base 256"))?,
                            pos(i),
                        );
                        i += 1;
                        250 * (d1 as usize - 249) + d2 as usize
                    }
                };
                if i + len > data.len() {
                    return Err(DecodeError::Format("Base 256 length"));
                }
                for k in 0..len {
                    o.push(unrandomize_255(data[i + k], pos(i + k)))?;
                }
                i += len;
            }
            FNC1 => {
                // FNC1: first position marks GS1, second position AIM; elsewhere
                // it separates fields.
                if i == 1 {
                    gs1 = true;
                } else if (i == 2 && o.len() == 1)
                    || (i == 2 && o.len() == 2 && (130..=229).contains(&data[0]))
                {
                    fnc1_second = true;
                } else {
                    o.push(GS)?;
                }
            }
            233 => {
                // Structured append: symbol sequence and file identification.
                i += 3;
            }
            234 => {} // reader programming
            UPPER_SHIFT => upper = true,
            236 | 237 => {
                o.extend(if c == 236 {
                    b"[)>\x1e05\x1d"
                } else {
                    b"[)>\x1e06\x1d"
                })?;
                trailer = b"\x1e\x04";
            }
            241 => {
                // ECI: one to three codewords by value.
                let first = *data.get(i).ok_or(DecodeError::Format("ECI"))?;
                i += match first {
                    1..=127 => 1,
                    128..=191 => 2,
                    _ => 3,
                };
                eci = true;
            }
            _ => return Err(DecodeError::Format("codeword")),
        }
    }
    o.extend(trailer)?;
    Ok(match (gs1, fnc1_second, eci) {
        (true, _, false) => 2,
        (true, _, true) => 5,
        (false, true, false) => 3,
        (false, true, true) => 6,
        (false, false, true) => 4,
        (false, false, false) => 1,
    })
}

/// The bounding box of the dark modules: (top, left, rows, cols).
fn bounding_box(
    width: usize,
    height: usize,
    cells: &[bool],
) -> Option<(usize, usize, usize, usize)> {
    let dark = |x: usize, y: usize| cells[y * width + x];
    let rows = (0..height).filter(|&y| (0..width).any(|x| dark(x, y)));
    let cols = (0..width).filter(|&x| (0..height).any(|y| dark(x, y)));
    let (t, b) = (rows.clone().min()?, rows.max()?);
    let (l, r) = (cols.clone().min()?, cols.max()?);
    Some((t, l, b - t + 1, r - l + 1))
}

pub(super) fn decode_dm(
    symbol: Encoded,
    modules: &[bool],
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    let Encoded::Matrix { width, height } = symbol else {
        return Err(DecodeError::NotFound);
    };
    let cells = modules.get(..width * height).ok_or(DecodeError::NotFound)?;
    // The L-shaped finder makes the dark bounding box the symbol itself.
    let (top, left, rows, cols) =
        bounding_box(width, height, cells).ok_or(DecodeError::NotFound)?;
    let sz = SQUARE
        .iter()
        .chain(RECTANGLE.iter())
        .find(|s| s.rows == rows && s.cols == cols)
        .ok_or(DecodeError::NotFound)?;
    let at = |r: usize, c: usize| cells[(top + r) * width + left + c];
    // Finder: the bottom row and left column of the symbol are dark.
    if !(0..cols).all(|c| at(rows - 1, c)) || !(0..rows).all(|r| at(r, 0)) {
        return Err(DecodeError::NotFound);
    }
    let mut cw = [0u8; MAX_DATA_CW + MAX_EC_TOTAL];
    // 144×144 symbols come in two block layouts (see `ec_position`): the
    // rotated one first, as most encoders write it, then the plain one.
    let skewed = sz.rows == 144;
    read_codewords(sz, &at, &mut cw);
    if let Err(e) = correct_blocks(sz, &mut cw, skewed) {
        if !skewed {
            return Err(e);
        }
        read_codewords(sz, &at, &mut cw);
        correct_blocks(sz, &mut cw, false)?;
    }
    let mut o = ByteOut::new(out);
    let modifier = decode_data(&cw[..sz.data], &mut o)?;
    Ok(o.finish(Identifier::new(b'd', b'0' + modifier)))
}

impl BarcodeDecoder for DataMatrix {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        decode_dm(symbol, modules, out)
    }
}

impl BarcodeDecoder for Gs1DataMatrix {
    /// Decodes the GS1 element string; a Data Matrix without FNC1 first is
    /// not GS1 DataMatrix.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let d = decode_dm(symbol, modules, out)?;
        if !matches!(d.identifier.as_str(), "]d2" | "]d5") {
            return Err(DecodeError::NotFound);
        }
        Ok(d)
    }
}

/// Reads a Data Matrix from an image. The timing patterns along the top row
/// and right column alternate one module at a time and end with a light
/// module (every size has an even number of rows and columns), so their run
/// counts give the columns and rows.
fn decode_dm_image(img: &ImageView, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let bin = Binary::new(img)?;
    let bb = bin.bounding_box().ok_or(DecodeError::NotFound)?;
    let mut runs = [0u16; MAX_RUNS];
    let (n, _) = bin.row_runs(bb.top, bb.left, bb.right, &mut runs);
    let m0 = bb.width() as f32 / (n + 1) as f32;
    let (n, _) = bin.row_runs(bb.top + (m0 / 2.0) as usize, bb.left, bb.right, &mut runs);
    let cols = n + 1;
    let x = bb.right.saturating_sub((m0 / 2.0) as usize);
    let (n, _) = bin.col_runs(x, bb.top, bb.bottom, &mut runs);
    let rows = n + 1;
    let mut grid = [false; 144 * 144];
    let mut error = DecodeError::NotFound;
    for sz in SQUARE.iter().chain(RECTANGLE.iter()) {
        if sz.cols.abs_diff(cols) > 2 || sz.rows.abs_diff(rows) > 2 {
            continue;
        }
        let (mx, my) = (
            bb.width() as f32 / sz.cols as f32,
            bb.height() as f32 / sz.rows as f32,
        );
        bin.sample(
            bb.left as f32,
            bb.top as f32,
            mx,
            my,
            sz.cols,
            sz.rows,
            &mut grid,
        )?;
        let symbol = Encoded::Matrix {
            width: sz.cols,
            height: sz.rows,
        };
        match decode_dm(symbol, &grid, out) {
            Ok(d) => return Ok(d),
            Err(DecodeError::BufferTooSmall) => return Err(DecodeError::BufferTooSmall),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// A pure image first, then detection with a global threshold, a local one,
/// and a local one on the negated image.
fn read_dm(img: &ImageView, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut error = match decode_dm_image(img, out) {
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
    if let Some(r) = keep(detect_dm(&global, out)) {
        return r;
    }
    for negated in [false, true] {
        let t = LocalThreshold::new(img, negated);
        if let Some(r) = keep(detect_dm(&Binary::local(img, &t), out)) {
            return r;
        }
    }
    Err(error)
}

impl ImageDecoder for DataMatrix {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        read_dm(image, out)
    }
}

impl ImageDecoder for Gs1DataMatrix {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        let d = read_dm(image, out)?;
        if !matches!(d.identifier.as_str(), "]d2" | "]d5") {
            return Err(DecodeError::NotFound);
        }
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;
    use crate::twod::datamatrix::Shape;

    #[test]
    fn test_round_trips_every_size() {
        let mut buf = [false; 144 * 144];
        let mut out = [0u8; 4096];
        let mut text = [0u8; 1558];
        for (k, b) in text.iter_mut().enumerate() {
            *b = b"Data Matrix 0123456789 caf\xc3\xa9 "[k % 27];
        }
        for (sizes, shape) in [
            (&SQUARE[..], Shape::Square),
            (&RECTANGLE[..], Shape::Rectangle),
        ] {
            for sz in sizes {
                let mut len = sz.data - sz.data / 5;
                let input = loop {
                    if let Ok(t) = core::str::from_utf8(&text[..len]) {
                        break t;
                    }
                    len -= 1;
                };
                let r = DataMatrix::encode_into_with_shape(input, shape, &mut buf).unwrap();
                let d = DataMatrix::decode_into(r, &buf, &mut out).unwrap();
                assert_eq!(&out[..d.len], input.as_bytes(), "{}x{}", sz.rows, sz.cols);
                assert_eq!(d.identifier.as_str(), "]d1");
            }
        }
    }

    #[test]
    fn test_144_reads_both_block_layouts() {
        let mut text = [b'0'; 2800];
        for (k, b) in text.iter_mut().enumerate() {
            *b = b'0' + (k * 7 % 10) as u8;
        }
        let text = core::str::from_utf8(&text).unwrap();
        let mut buf = [false; 144 * 144];
        let mut out = [0u8; 4096];
        let r = DataMatrix::encode_into(text, &mut buf).unwrap();
        assert_eq!(
            r,
            Encoded::Matrix {
                width: 144,
                height: 144
            }
        );
        let d = DataMatrix::decode_into(r, &buf, &mut out).unwrap();
        assert_eq!(&out[..d.len], text.as_bytes());

        // Rewrite the symbol with the plain (unrotated) block layout.
        let sz = &SQUARE[SQUARE.len() - 1];
        let blocks = sz.data.div_ceil(sz.block_data);
        let mut cw = [0u8; MAX_DATA_CW + MAX_EC_TOTAL];
        read_codewords(sz, &|r, c| buf[r * 144 + c], &mut cw);
        let mut plain = cw;
        for b in 0..blocks {
            for j in 0..sz.block_ec {
                plain[ec_position(sz, blocks, b, j, false)] =
                    cw[ec_position(sz, blocks, b, j, true)];
            }
        }
        let mut grid = buf;
        let (dr, dc) = (sz.region_rows - 2, sz.region_cols - 2);
        ecc200_placement(
            144 / sz.region_rows * dr,
            144 / sz.region_cols * dc,
            &mut |mr, mc, tag| {
                if tag > 1 {
                    let pr = mr / dr * sz.region_rows + 1 + mr % dr;
                    let pc = mc / dc * sz.region_cols + 1 + mc % dc;
                    grid[pr * 144 + pc] = plain[(tag >> 3) as usize - 1] >> (tag & 7) & 1 == 1;
                }
            },
        );
        assert_ne!(grid, buf);
        let d = DataMatrix::decode_into(r, &grid, &mut out).unwrap();
        assert_eq!(&out[..d.len], text.as_bytes());
    }

    #[test]
    fn test_gs1_and_error_correction() {
        let mut buf = [false; 144 * 144];
        let mut out = [0u8; 256];
        let r =
            Gs1DataMatrix::encode_into("(01)12345678901231(10)ABC(17)291031", &mut buf).unwrap();
        let Encoded::Matrix { width, .. } = r else {
            panic!()
        };
        // Damage a few modules inside the data area.
        for (x, y) in [(3, 3), (4, 3), (5, 6), (7, 8)] {
            buf[y * width + x] = !buf[y * width + x];
        }
        let d = Gs1DataMatrix::decode_into(r, &buf, &mut out).unwrap();
        assert_eq!(&out[..d.len], b"011234567890123110ABC\x1d17291031");
        assert_eq!(d.identifier.as_str(), "]d2");
    }
}
