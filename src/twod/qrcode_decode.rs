//! QR Code decoder (Model 2, versions 1 to 40).
//!
//! Reads the format information (BCH-corrected), unmasks the data modules in
//! the zigzag order of ISO/IEC 18004, splits the codewords into blocks,
//! corrects each block with Reed-Solomon and decodes the segments: numeric,
//! alphanumeric, byte, kanji (written as Shift JIS bytes), ECI, FNC1 in first
//! and second position, and structured append. Byte and ECI data are written
//! as is, without character set conversion.
#![forbid(unsafe_code)]

use super::qrcode::{
    ALPHANUMERIC_CHARSET, ECC_CODEWORDS_PER_BLOCK, Gs1QrCode, NUM_ERROR_CORRECTION_BLOCKS, QrCode,
    QrCodeEcc, Version,
};
use super::qrcode_detect::detect_qr;
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, ImageDecoder, ImageView,
};
use crate::common::reed_solomon::{Field, correct};
use crate::common::scan::{Binary, LocalThreshold, MAX_RUNS, round};
use crate::common::types::Encoded;

const GS: u8 = 0x1D;
/// Codewords in a version 40 symbol.
const MAX_CODEWORDS: usize = 3706;

/// The 15-bit format word for an error correction level and mask, as drawn
/// by the encoder.
fn format_word(ecl: QrCodeEcc, mask: u8) -> u32 {
    let data = u32::from((ecl.format_bits() << 3) | mask);
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ ((rem >> 9) * 0x537);
    }
    ((data << 10) | rem) ^ 0x5412
}

/// Whether the mask pattern inverts module (x, y).
fn mask_bit(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (x + y).is_multiple_of(3),
        4 => (x / 3 + y / 2).is_multiple_of(2),
        5 => (x * y) % 2 + (x * y) % 3 == 0,
        6 => ((x * y) % 2 + (x * y) % 3).is_multiple_of(2),
        _ => ((x + y) % 2 + (x * y) % 3).is_multiple_of(2),
    }
}

/// Bit reader over the data codewords.
struct BitReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl BitReader<'_> {
    fn remaining(&self) -> usize {
        self.bytes.len() * 8 - self.pos
    }

    fn read(&mut self, n: usize) -> Result<u32, DecodeError> {
        if n > self.remaining() {
            return Err(DecodeError::Format("segment runs past the data"));
        }
        let mut v = 0u32;
        for _ in 0..n {
            let bit = (self.bytes[self.pos / 8] >> (7 - self.pos % 8)) & 1;
            v = (v << 1) | bit as u32;
            self.pos += 1;
        }
        Ok(v)
    }
}

/// Decodes the segments of the data codewords into `o`. Returns the AIM
/// identifier modifier.
fn decode_segments(data: &[u8], version: u8, o: &mut ByteOut) -> Result<u8, DecodeError> {
    let group = match version {
        1..=9 => 0,
        10..=26 => 1,
        _ => 2,
    };
    let mut r = BitReader {
        bytes: data,
        pos: 0,
    };
    let (mut eci, mut fnc1_first, mut fnc1_second) = (false, false, false);
    let charset = ALPHANUMERIC_CHARSET.as_bytes();
    while r.remaining() >= 4 {
        match r.read(4)? {
            0 => break,
            1 => {
                let mut count = r.read([10, 12, 14][group])? as usize;
                while count > 0 {
                    let (bits, digits) = match count {
                        1 => (4, 1),
                        2 => (7, 2),
                        _ => (10, 3),
                    };
                    let v = r.read(bits)?;
                    if v >= 10u32.pow(digits) {
                        return Err(DecodeError::Format("numeric value"));
                    }
                    for k in (0..digits).rev() {
                        o.push(b'0' + (v / 10u32.pow(k) % 10) as u8)?;
                    }
                    count -= digits as usize;
                }
            }
            2 => {
                let count = r.read([9, 11, 13][group])? as usize;
                let start = o.len();
                let mut k = 0;
                while k < count {
                    let (a, b) = if count - k >= 2 {
                        let v = r.read(11)?;
                        (v / 45, Some(v % 45))
                    } else {
                        (r.read(6)?, None)
                    };
                    for c in [Some(a), b].into_iter().flatten() {
                        let ch = *charset
                            .get(c as usize)
                            .ok_or(DecodeError::Format("alphanumeric value"))?;
                        o.push(ch)?;
                    }
                    k += 2;
                }
                if fnc1_first || fnc1_second {
                    o.replace_percent_with_fnc1(start, GS);
                }
            }
            4 => {
                let count = r.read([8, 16, 16][group])? as usize;
                for _ in 0..count {
                    o.push(r.read(8)? as u8)?;
                }
            }
            8 => {
                let count = r.read([8, 10, 12][group])? as usize;
                for _ in 0..count {
                    let v = r.read(13)?;
                    let mut sjis = ((v / 0xC0) << 8) | (v % 0xC0);
                    sjis += if sjis < 0x1F00 { 0x8140 } else { 0xC140 };
                    o.push((sjis >> 8) as u8)?;
                    o.push(sjis as u8)?;
                }
            }
            7 => {
                // ECI designator: 1, 2 or 3 bytes by its leading bits.
                let first = r.read(8)?;
                if first & 0x80 != 0 {
                    if first & 0x40 == 0 {
                        r.read(8)?;
                    } else if first & 0x20 == 0 {
                        r.read(16)?;
                    } else {
                        return Err(DecodeError::Format("ECI designator"));
                    }
                }
                eci = true;
            }
            5 => fnc1_first = true,
            9 => {
                // Application indicator: two digits, or a letter as 100 + value.
                let ind = r.read(8)?;
                match ind {
                    0..=99 => {
                        o.push(b'0' + (ind / 10) as u8)?;
                        o.push(b'0' + (ind % 10) as u8)?;
                    }
                    165..=190 | 197..=222 => o.push((ind - 100) as u8)?,
                    _ => return Err(DecodeError::Format("application indicator")),
                }
                fnc1_second = true;
            }
            3 => {
                // Structured append: index, count and parity.
                r.read(16)?;
            }
            _ => return Err(DecodeError::Format("segment mode")),
        }
    }
    Ok(match (fnc1_first, fnc1_second, eci) {
        (true, _, false) => 3,
        (true, _, true) => 4,
        (false, true, false) => 5,
        (false, true, true) => 6,
        (false, false, true) => 2,
        (false, false, false) => 1,
    })
}

/// Decodes a QR Code from its `size` × `size` modules.
pub(super) fn decode_qr(
    modules: &[bool],
    size: usize,
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    if !(21..=177).contains(&size) || !(size - 17).is_multiple_of(4) {
        return Err(DecodeError::NotFound);
    }
    let version = Version::new(((size - 17) / 4) as u8);
    let at = |x: usize, y: usize| modules[y * size + x];

    // Format information: both copies, nearest valid word within 3 bits.
    let mut copy1 = 0u32;
    let mut copy2 = 0u32;
    let first: [(usize, usize); 15] = core::array::from_fn(|i| match i {
        0..=5 => (8, i),
        6 => (8, 7),
        7 => (8, 8),
        8 => (7, 8),
        _ => (14 - i, 8),
    });
    let second: [(usize, usize); 15] = core::array::from_fn(|i| {
        if i < 8 {
            (size - 1 - i, 8)
        } else {
            (8, size - 15 + i)
        }
    });
    for i in 0..15 {
        copy1 |= (at(first[i].0, first[i].1) as u32) << i;
        copy2 |= (at(second[i].0, second[i].1) as u32) << i;
    }
    let ecls = [
        QrCodeEcc::Low,
        QrCodeEcc::Medium,
        QrCodeEcc::Quartile,
        QrCodeEcc::High,
    ];
    let (ecl, mask) = ecls
        .iter()
        .flat_map(|&e| (0..8).map(move |m| (e, m)))
        .map(|(e, m)| {
            let w = format_word(e, m);
            let d = (w ^ copy1).count_ones().min((w ^ copy2).count_ones());
            (d, e, m)
        })
        .min_by_key(|&(d, _, _)| d)
        .filter(|&(d, _, _)| d <= 3)
        .map(|(_, e, m)| (e, m))
        .ok_or(DecodeError::Format("format information"))?;

    // Function modules, as the encoder marks them.
    let mut fbuf = [0u8; Version::MAX.buffer_len()];
    let func = QrCode::function_modules_marked(&mut fbuf[..version.buffer_len()], version);

    // Zigzag read of the data modules, unmasked.
    let raw = QrCode::get_num_raw_data_modules(version) / 8;
    let mut cw = [0u8; MAX_CODEWORDS];
    let mut i = 0;
    let mut right = size as i32 - 1;
    while right >= 1 {
        if right == 6 {
            right = 5;
        }
        for vert in 0..size {
            for j in 0..2 {
                let x = (right - j) as usize;
                let upward = (right + 1) & 2 == 0;
                let y = if upward { size - 1 - vert } else { vert };
                if !func.get_module(x as i32, y as i32) && i < raw * 8 {
                    if at(x, y) ^ mask_bit(mask, x, y) {
                        cw[i >> 3] |= 0x80 >> (i & 7);
                    }
                    i += 1;
                }
            }
        }
        right -= 2;
    }

    // Undo the interleaving and correct each block.
    let blocks = QrCode::table_get(&NUM_ERROR_CORRECTION_BLOCKS, version, ecl);
    let ec = QrCode::table_get(&ECC_CODEWORDS_PER_BLOCK, version, ecl);
    let short_blocks = blocks - raw % blocks;
    let short_len = raw / blocks - ec;
    let data_len = QrCode::get_num_data_codewords(version, ecl);
    let field = Field::new(0x11D, 256, 0);
    let mut data = [0u8; MAX_CODEWORDS];
    let mut d = 0;
    for b in 0..blocks {
        let len = short_len + usize::from(b >= short_blocks);
        let mut block = [0u16; 160];
        let mut k = b;
        for (j, slot) in block.iter_mut().enumerate().take(len) {
            if j == short_len {
                k -= short_blocks;
            }
            *slot = cw[k] as u16;
            k += blocks;
        }
        for j in 0..ec {
            block[len + j] = cw[data_len + b + j * blocks] as u16;
        }
        correct(&field, &mut block[..len + ec], ec)?;
        for &v in &block[..len] {
            data[d] = v as u8;
            d += 1;
        }
    }

    let mut o = ByteOut::new(out);
    let modifier = decode_segments(&data[..d], version.value(), &mut o)?;
    Ok(o.finish(Identifier::new(b'Q', b'0' + modifier)))
}

/// The symbol's modules: the given matrix, or its dark bounding box when a
/// quiet zone surrounds it.
fn matrix(symbol: Encoded, modules: &[bool]) -> Result<(usize, usize, usize), DecodeError> {
    let Encoded::Matrix { width, height } = symbol else {
        return Err(DecodeError::NotFound);
    };
    let cells = modules.get(..width * height).ok_or(DecodeError::NotFound)?;
    let dark = |x: usize, y: usize| cells[y * width + x];
    let rows = (0..height).filter(|&y| (0..width).any(|x| dark(x, y)));
    let (top, bottom) = (rows.clone().min(), rows.max());
    let cols = (0..width).filter(|&x| (0..height).any(|y| dark(x, y)));
    let (left, right) = (cols.clone().min(), cols.max());
    match (top, bottom, left, right) {
        (Some(t), Some(b), Some(l), Some(r)) if b - t == r - l => Ok((t, l, b - t + 1)),
        _ => Err(DecodeError::NotFound),
    }
}

impl BarcodeDecoder for QrCode<'_> {
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let Encoded::Matrix { width, .. } = symbol else {
            return Err(DecodeError::NotFound);
        };
        let (top, left, size) = matrix(symbol, modules)?;
        if size > 177 {
            return Err(DecodeError::NotFound);
        }
        let mut grid = [false; 177 * 177];
        for y in 0..size {
            for x in 0..size {
                grid[y * size + x] = modules[(top + y) * width + left + x];
            }
        }
        decode_qr(&grid[..size * size], size, out)
    }
}

impl BarcodeDecoder for Gs1QrCode {
    /// Decodes the GS1 element string; a QR Code without FNC1 in first
    /// position is not GS1 QR.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let d = QrCode::decode_into(symbol, modules, out)?;
        if !matches!(d.identifier.as_str(), "]Q3" | "]Q4") {
            return Err(DecodeError::NotFound);
        }
        Ok(d)
    }
}

/// Reads a QR Code from an image: the top edge of the top-left finder
/// pattern is 7 modules wide, which gives the module size and so the version.
fn decode_qr_image(img: &ImageView, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let bin = Binary::new(img)?;
    let bb = bin.bounding_box().ok_or(DecodeError::NotFound)?;
    let mut runs = [0u16; MAX_RUNS];
    // First along the top edge, then through the middle of the finder's
    // outer ring, away from blended edge pixels.
    let (n, x) = bin.row_runs(bb.top, bb.left, bb.right, &mut runs);
    if n == 0 || x != bb.left {
        return Err(DecodeError::NotFound);
    }
    let y = bb.top + (runs[0] as f32 / 14.0) as usize;
    let (n, x) = bin.row_runs(y, bb.left, bb.right, &mut runs);
    if n == 0 || x != bb.left {
        return Err(DecodeError::NotFound);
    }
    let m = runs[0] as f32 / 7.0;
    let estimate = round((bb.width() as f32 / m - 17.0) / 4.0);
    let mut grid = [false; 177 * 177];
    let mut error = DecodeError::NotFound;
    for v in [estimate, estimate + 1, estimate.saturating_sub(1)] {
        if !(1..=40).contains(&v) {
            continue;
        }
        let size = 17 + 4 * v;
        let (mx, my) = (
            bb.width() as f32 / size as f32,
            bb.height() as f32 / size as f32,
        );
        bin.sample(bb.left as f32, bb.top as f32, mx, my, size, size, &mut grid)?;
        match decode_qr(&grid[..size * size], size, out) {
            Ok(d) => return Ok(d),
            Err(DecodeError::BufferTooSmall) => return Err(DecodeError::BufferTooSmall),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// A pure image first, then detection with a global threshold, a local one,
/// and a local one on the negated image.
fn read_qr(img: &ImageView, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut error = match decode_qr_image(img, out) {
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
    if let Some(r) = keep(detect_qr(&global, out)) {
        return r;
    }
    for negated in [false, true] {
        let t = LocalThreshold::new(img, negated);
        if let Some(r) = keep(detect_qr(&Binary::local(img, &t), out)) {
            return r;
        }
    }
    Err(error)
}

impl ImageDecoder for QrCode<'_> {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        read_qr(image, out)
    }
}

impl ImageDecoder for Gs1QrCode {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        let d = read_qr(image, out)?;
        if !matches!(d.identifier.as_str(), "]Q3" | "]Q4") {
            return Err(DecodeError::NotFound);
        }
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;

    fn round_trip(input: &str) -> ([u8; 4096], usize, Identifier) {
        let mut buf = [false; 177 * 177];
        let r = QrCode::encode_into(input, &mut buf).unwrap();
        let mut out = [0u8; 4096];
        let d = QrCode::decode_into(r, &buf, &mut out).unwrap();
        (out, d.len, d.identifier)
    }

    #[test]
    fn test_round_trips() {
        for input in [
            "https://example.com",
            "12345678901234567890",
            "HELLO WORLD $%*+-./:",
            "Caf\u{e9} \u{65e5}\u{672c}",
        ] {
            let (o, n, id) = round_trip(input);
            assert_eq!(&o[..n], input.as_bytes());
            assert_eq!(id.as_str(), "]Q1");
        }
        let long = [b'7'; 3000];
        let (o, n, _) = round_trip(core::str::from_utf8(&long).unwrap());
        assert_eq!(&o[..n], &long[..]);
    }

    #[test]
    fn test_gs1_round_trip() {
        let mut buf = [false; 177 * 177];
        let mut out = [0u8; 256];
        for input in [
            "(01)12345678901231(10)AB%1(21)X-Y",
            "(01)12345678901231(17)291031",
            "(10)abc(21)x-y",
        ] {
            let r = Gs1QrCode::encode_into(input, &mut buf).unwrap();
            let d = Gs1QrCode::decode_into(r, &buf, &mut out).unwrap();
            assert_eq!(d.identifier.as_str(), "]Q3");
            let mut segs = [crate::gs1::AiSegment::default(); crate::gs1::MAX_SEGMENTS];
            let raw = core::str::from_utf8(&out[..d.len]).unwrap();
            let n = crate::gs1::parse_element_string(raw, &mut segs).unwrap();
            let mut p = [crate::gs1::AiSegment::default(); crate::gs1::MAX_SEGMENTS];
            let m = crate::gs1::parse_parenthesized(input, &mut p).unwrap();
            assert_eq!(&segs[..n], &p[..m], "{input}");
        }
    }

    #[test]
    fn test_error_correction() {
        let mut buf = [false; 177 * 177];
        let r = QrCode::encode_into("error correction test 1234567890", &mut buf).unwrap();
        let Encoded::Matrix { width, .. } = r else {
            panic!()
        };
        // Damage a 4x4 area away from the finder patterns.
        for y in 12..16 {
            for x in 12..16 {
                buf[y * width + x] = !buf[y * width + x];
            }
        }
        let mut out = [0u8; 256];
        let d = QrCode::decode_into(r, &buf, &mut out).unwrap();
        assert_eq!(&out[..d.len], b"error correction test 1234567890");
    }

    /// A logo whose dots were removed, as QR styling tools do: the dark modules under it
    /// are light at their centre, but the logo's ink covers the left third of each.
    #[test]
    fn test_image_with_modules_hidden_under_ink() {
        const SCALE: usize = 12;
        const QUIET: usize = 4;
        let input = "HIDDEN UNDER INK";
        let mut buf = [false; 177 * 177];
        let r = QrCode::encode_into(input, &mut buf).unwrap();
        let Encoded::Matrix { width, .. } = r else {
            panic!()
        };
        let mut hidden = [false; 177 * 177];
        for y in 9..=15 {
            for x in 7..=17 {
                hidden[y * width + x] = buf[y * width + x];
                buf[y * width + x] = false;
            }
        }
        let mut out = [0u8; 256];
        assert_eq!(
            QrCode::decode_into(r, &buf, &mut out).unwrap_err(),
            DecodeError::TooManyErrors,
            "the hidden modules must be beyond what error correction repairs"
        );

        let mut px = [255u8; 700 * 700];
        let (iw, ih) =
            crate::common::scan::tests::render(&buf, width, width, SCALE as f32, QUIET, &mut px);
        for i in (0..width * width).filter(|&i| hidden[i]) {
            let (x0, y0) = ((i % width + QUIET) * SCALE, (i / width + QUIET) * SCALE);
            for y in y0..y0 + SCALE {
                px[y * iw + x0..y * iw + x0 + SCALE / 3].fill(0);
            }
        }
        let img = ImageView::new(&px[..iw * ih], iw, ih).unwrap();
        let d = QrCode::decode_image(&img, &mut out).unwrap();
        assert_eq!(&out[..d.len], input.as_bytes());
    }
}
