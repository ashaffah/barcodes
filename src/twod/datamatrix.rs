//! Data Matrix ECC 200 barcode encoder.
//!
//! Data Matrix is a 2D matrix barcode widely used in manufacturing, healthcare,
//! and logistics.  This implementation supports ECC 200 (Reed-Solomon error
//! correction) in all standard sizes of ISO/IEC 16022: square symbols from
//! 10×10 to 144×144 (up to 1558 data codewords, with interleaved Reed-Solomon
//! blocks from 52×52 up) and the six rectangular sizes from 8×18 to 16×48.
//! Square symbols are chosen by default; see [`Shape`]. The DMRE sizes of
//! ISO/IEC 21471 are not supported.
//!
//! # Structure
//!
//! - L-shaped finder pattern on the bottom and left of each data region
//! - Alternating timing pattern on the top and right of each data region
//! - Data placed with the standard ISO/IEC 16022 symbol-character algorithm
//! - Reed-Solomon error correction codewords
#![forbid(unsafe_code)]

use crate::common::{errors::EncodeError, traits::BarcodeEncoder, types::Encoded};
use crate::gs1::element_string::{self, AiSegment, GS, MAX_SEGMENTS, parse_parenthesized};

// ---- Symbol sizes (ISO/IEC 16022, via zint) -------------------------------

/// One ECC 200 symbol size.
#[derive(Clone, Copy)]
pub(crate) struct Size {
    pub(crate) rows: usize,
    pub(crate) cols: usize,
    /// Rows and columns of one region, finder and timing pattern included.
    pub(crate) region_rows: usize,
    pub(crate) region_cols: usize,
    /// Data codewords in the whole symbol.
    pub(crate) data: usize,
    /// Data codewords per interleaved block (in 144×144 the last two blocks
    /// hold one fewer).
    pub(crate) block_data: usize,
    /// Error correction codewords per block.
    pub(crate) block_ec: usize,
}

const fn size(
    rows: usize,
    cols: usize,
    region_rows: usize,
    region_cols: usize,
    data: usize,
    block_data: usize,
    block_ec: usize,
) -> Size {
    Size {
        rows,
        cols,
        region_rows,
        region_cols,
        data,
        block_data,
        block_ec,
    }
}

/// Square sizes, smallest first.
pub(crate) const SQUARE: [Size; 24] = [
    size(10, 10, 10, 10, 3, 3, 5),
    size(12, 12, 12, 12, 5, 5, 7),
    size(14, 14, 14, 14, 8, 8, 10),
    size(16, 16, 16, 16, 12, 12, 12),
    size(18, 18, 18, 18, 18, 18, 14),
    size(20, 20, 20, 20, 22, 22, 18),
    size(22, 22, 22, 22, 30, 30, 20),
    size(24, 24, 24, 24, 36, 36, 24),
    size(26, 26, 26, 26, 44, 44, 28),
    size(32, 32, 16, 16, 62, 62, 36),
    size(36, 36, 18, 18, 86, 86, 42),
    size(40, 40, 20, 20, 114, 114, 48),
    size(44, 44, 22, 22, 144, 144, 56),
    size(48, 48, 24, 24, 174, 174, 68),
    size(52, 52, 26, 26, 204, 102, 42),
    size(64, 64, 16, 16, 280, 140, 56),
    size(72, 72, 18, 18, 368, 92, 36),
    size(80, 80, 20, 20, 456, 114, 48),
    size(88, 88, 22, 22, 576, 144, 56),
    size(96, 96, 24, 24, 696, 174, 68),
    size(104, 104, 26, 26, 816, 136, 56),
    size(120, 120, 20, 20, 1050, 175, 68),
    size(132, 132, 22, 22, 1304, 163, 62),
    size(144, 144, 24, 24, 1558, 156, 62),
];

/// Rectangular sizes, smallest first.
pub(crate) const RECTANGLE: [Size; 6] = [
    size(8, 18, 8, 18, 5, 5, 7),
    size(8, 32, 8, 16, 10, 10, 11),
    size(12, 26, 12, 26, 16, 16, 14),
    size(12, 36, 12, 18, 22, 22, 18),
    size(16, 36, 16, 18, 32, 32, 24),
    size(16, 48, 16, 24, 49, 49, 28),
];

/// Largest data codeword count (144×144).
pub(crate) const MAX_DATA_CW: usize = 1558;
/// Largest error correction codeword count per block.
pub(crate) const MAX_EC: usize = 68;
/// Largest error correction codeword count per symbol (144×144: 10 × 62).
pub(crate) const MAX_EC_TOTAL: usize = 620;
/// Largest data codeword count per block (120×120).
pub(crate) const MAX_BLOCK_DATA: usize = 175;
/// Largest mapping matrix (144×144: 6 regions of 22 data modules per side).
const MAX_MAP_CELLS: usize = 132 * 132;
/// Largest symbol module count (used to size test buffers).
#[cfg(test)]
const MAX_CELLS: usize = 144 * 144;

/// Symbol shapes [`DataMatrix`] and [`Gs1DataMatrix`] may choose from. The
/// smallest symbol of the allowed shapes that holds the data is used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shape {
    /// Square symbols only, 10×10 to 144×144 (the default).
    #[default]
    Square,
    /// Rectangular symbols only, 8×18 to 16×48.
    Rectangle,
    /// Square or rectangular, whichever holds the data in fewer codewords
    /// (square on a tie). Zint and ZXing choose this way by default.
    Any,
}

/// The smallest symbol of `shape` with room for `n` data codewords.
fn pick_size(n: usize, shape: Shape) -> Option<Size> {
    let square = SQUARE.iter().find(|s| s.data >= n);
    let rect = RECTANGLE.iter().find(|s| s.data >= n);
    match shape {
        Shape::Square => square,
        Shape::Rectangle => rect,
        Shape::Any => match (square, rect) {
            (Some(s), Some(r)) => Some(if r.data < s.data { r } else { s }),
            (s, r) => s.or(r),
        },
    }
    .copied()
}

// ---- GF(256) for Data Matrix Reed-Solomon ----------------------------------

/// GF(256) primitive polynomial x^8 + x^5 + x^3 + x^2 + 1 = 0x12D
const PRIM_POLY: u32 = 0x12D;

fn gf256_mul(a: u8, b: u8) -> u8 {
    let mut result = 0u32;
    let mut aa = a as u32;
    let mut bb = b as u32;
    while bb > 0 {
        if bb & 1 != 0 {
            result ^= aa;
        }
        aa <<= 1;
        if aa & 0x100 != 0 {
            aa ^= PRIM_POLY;
        }
        bb >>= 1;
    }
    result as u8
}

fn gf256_pow(base: u8, exp: usize) -> u8 {
    let mut result = 1u8;
    for _ in 0..exp {
        result = gf256_mul(result, base);
    }
    result
}

/// Compute Reed-Solomon check bytes for Data Matrix into `out[..ec_count]`.
fn rs_encode_dm(data: &[u8], ec_count: usize, out: &mut [u8]) {
    // Generator polynomial coefficients (length ec_count + 1).
    let mut poly = [0u8; MAX_EC + 1];
    poly[0] = 1;
    for i in 0..ec_count {
        let root = gf256_pow(2, i + 1);
        let cur = i + 1; // current polynomial length before this multiply
        let mut new_poly = [0u8; MAX_EC + 1];
        for j in 0..cur {
            new_poly[j] ^= poly[j];
            new_poly[j + 1] ^= gf256_mul(poly[j], root);
        }
        poly[..cur + 1].copy_from_slice(&new_poly[..cur + 1]);
    }

    // Polynomial division.
    let mut rem_buf = [0u8; MAX_EC];
    let rem = &mut rem_buf[..ec_count];
    for &d in data {
        let lead = d ^ rem[0];
        rem.copy_within(1.., 0);
        rem[ec_count - 1] = 0;
        if lead != 0 {
            for i in 0..ec_count {
                rem[i] ^= gf256_mul(lead, poly[i + 1]);
            }
        }
    }
    out[..ec_count].copy_from_slice(rem);
}

// ---- ASCII encoding --------------------------------------------------------

/// Upper Shift: the next ASCII-mode codeword encodes a byte value + 128.
pub(crate) const UPPER_SHIFT: u8 = 235;

/// Encode input bytes in Data Matrix ASCII mode into `out`, returning the count.
///
/// Bytes 0-127 are encoded as value + 1, digit pairs 00-99 as 130 + value.
/// Bytes 128-255 take an Upper Shift codeword (235) followed by value - 127,
/// as in Zint and ZXing. No ECI is written, so a UTF-8 string is stored as its
/// raw bytes, the same as the QR Code, Aztec and PDF417 encoders here.
fn ascii_encode(input: &[u8], out: &mut [u8]) -> Result<usize, EncodeError> {
    let mut n = 0;
    let mut push = |v: u8| -> Result<(), EncodeError> {
        *out.get_mut(n).ok_or(EncodeError::DataTooLong)? = v;
        n += 1;
        Ok(())
    };
    let mut i = 0;
    while i < input.len() {
        if i + 1 < input.len() && input[i].is_ascii_digit() && input[i + 1].is_ascii_digit() {
            // Encode digit pair
            let val = (input[i] - b'0') * 10 + (input[i + 1] - b'0');
            push(130 + val)?;
            i += 2;
        } else if input[i] < 128 {
            push(input[i] + 1)?;
            i += 1;
        } else {
            push(UPPER_SHIFT)?;
            push(input[i] - 127)?;
            i += 1;
        }
    }
    Ok(n)
}

// ---- ISO/IEC 16022 ECC 200 symbol-character placement ----------------------
//
// These functions reproduce the standard placement algorithm (ISO/IEC 16022
// Annex F). Each mapping-matrix cell is tagged with which codeword bit it
// carries so the symbol decodes on a conforming reader.

/// Mapping-matrix cells filled so far, and where each tag goes.
///
/// A tag is `(codeword_1based << 3) | bit` (bit 7 = MSB), or `1` for a fixed
/// dark module.
struct Mapper<'a> {
    nc: usize,
    visited: [u64; MAX_MAP_CELLS.div_ceil(64)],
    sink: &'a mut dyn FnMut(usize, usize, u16),
}

impl Mapper<'_> {
    fn is_visited(&self, idx: usize) -> bool {
        self.visited[idx / 64] & (1 << (idx % 64)) != 0
    }

    fn put(&mut self, idx: usize, tag: u16) {
        self.visited[idx / 64] |= 1 << (idx % 64);
        (self.sink)(idx / self.nc, idx % self.nc, tag);
    }
}

/// Tag mapping cell (r, c) with bit `b` (7 = MSB) of 1-based codeword `p`,
/// wrapping negative coordinates per the spec.
fn place_bit(a: &mut Mapper, nr: isize, nc: isize, mut r: isize, mut c: isize, p: usize, b: u16) {
    if r < 0 {
        r += nr;
        c += 4 - ((nr + 4) % 8);
    }
    if c < 0 {
        c += nc;
        r += 4 - ((nc + 4) % 8);
    }
    a.put((r * nc + c) as usize, ((p as u16) << 3) | b);
}

/// Place the 8 modules of the standard "utah" shape for codeword `p`.
fn place_block(a: &mut Mapper, nr: isize, nc: isize, r: isize, c: isize, p: usize) {
    place_bit(a, nr, nc, r - 2, c - 2, p, 7);
    place_bit(a, nr, nc, r - 2, c - 1, p, 6);
    place_bit(a, nr, nc, r - 1, c - 2, p, 5);
    place_bit(a, nr, nc, r - 1, c - 1, p, 4);
    place_bit(a, nr, nc, r - 1, c, p, 3);
    place_bit(a, nr, nc, r, c - 2, p, 2);
    place_bit(a, nr, nc, r, c - 1, p, 1);
    place_bit(a, nr, nc, r, c, p, 0);
}

fn corner_a(a: &mut Mapper, nr: isize, nc: isize, p: usize) {
    place_bit(a, nr, nc, nr - 1, 0, p, 7);
    place_bit(a, nr, nc, nr - 1, 1, p, 6);
    place_bit(a, nr, nc, nr - 1, 2, p, 5);
    place_bit(a, nr, nc, 0, nc - 2, p, 4);
    place_bit(a, nr, nc, 0, nc - 1, p, 3);
    place_bit(a, nr, nc, 1, nc - 1, p, 2);
    place_bit(a, nr, nc, 2, nc - 1, p, 1);
    place_bit(a, nr, nc, 3, nc - 1, p, 0);
}

fn corner_b(a: &mut Mapper, nr: isize, nc: isize, p: usize) {
    place_bit(a, nr, nc, nr - 3, 0, p, 7);
    place_bit(a, nr, nc, nr - 2, 0, p, 6);
    place_bit(a, nr, nc, nr - 1, 0, p, 5);
    place_bit(a, nr, nc, 0, nc - 4, p, 4);
    place_bit(a, nr, nc, 0, nc - 3, p, 3);
    place_bit(a, nr, nc, 0, nc - 2, p, 2);
    place_bit(a, nr, nc, 0, nc - 1, p, 1);
    place_bit(a, nr, nc, 1, nc - 1, p, 0);
}

fn corner_c(a: &mut Mapper, nr: isize, nc: isize, p: usize) {
    place_bit(a, nr, nc, nr - 3, 0, p, 7);
    place_bit(a, nr, nc, nr - 2, 0, p, 6);
    place_bit(a, nr, nc, nr - 1, 0, p, 5);
    place_bit(a, nr, nc, 0, nc - 2, p, 4);
    place_bit(a, nr, nc, 0, nc - 1, p, 3);
    place_bit(a, nr, nc, 1, nc - 1, p, 2);
    place_bit(a, nr, nc, 2, nc - 1, p, 1);
    place_bit(a, nr, nc, 3, nc - 1, p, 0);
}

fn corner_d(a: &mut Mapper, nr: isize, nc: isize, p: usize) {
    place_bit(a, nr, nc, nr - 1, 0, p, 7);
    place_bit(a, nr, nc, nr - 1, nc - 1, p, 6);
    place_bit(a, nr, nc, 0, nc - 3, p, 5);
    place_bit(a, nr, nc, 0, nc - 2, p, 4);
    place_bit(a, nr, nc, 0, nc - 1, p, 3);
    place_bit(a, nr, nc, 1, nc - 3, p, 2);
    place_bit(a, nr, nc, 1, nc - 2, p, 1);
    place_bit(a, nr, nc, 1, nc - 1, p, 0);
}

/// Run the ECC 200 placement over an `nr` × `nc` mapping matrix, calling
/// `sink(row, col, tag)` for every cell that carries a codeword bit or a fixed
/// dark module. Cells never passed to `sink` are light.
pub(crate) fn ecc200_placement(nr: usize, nc: usize, sink: &mut dyn FnMut(usize, usize, u16)) {
    let mut mapper = Mapper {
        nc,
        visited: [0; MAX_MAP_CELLS.div_ceil(64)],
        sink,
    };
    let a = &mut mapper;
    let (nri, nci) = (nr as isize, nc as isize);
    let idx = |r: isize, c: isize| (r * nci + c) as usize;

    let mut p = 1usize;
    let mut r: isize = 4;
    let mut c: isize = 0;

    loop {
        // Corner conditions.
        if r == nri && c == 0 {
            corner_a(a, nri, nci, p);
            p += 1;
        }
        if r == nri - 2 && c == 0 && (nci % 4) != 0 {
            corner_b(a, nri, nci, p);
            p += 1;
        }
        if r == nri - 2 && c == 0 && (nci % 8) == 4 {
            corner_c(a, nri, nci, p);
            p += 1;
        }
        if r == nri + 4 && c == 2 && (nci % 8) == 0 {
            corner_d(a, nri, nci, p);
            p += 1;
        }

        // Sweep diagonally up and to the right.
        loop {
            if r < nri && c >= 0 && !a.is_visited(idx(r, c)) {
                place_block(a, nri, nci, r, c, p);
                p += 1;
            }
            r -= 2;
            c += 2;
            if !(r >= 0 && c < nci) {
                break;
            }
        }
        r += 1;
        c += 3;

        // Sweep diagonally down and to the left.
        loop {
            if r >= 0 && c < nci && !a.is_visited(idx(r, c)) {
                place_block(a, nri, nci, r, c, p);
                p += 1;
            }
            r += 2;
            c -= 2;
            if !(r < nri && c >= 0) {
                break;
            }
        }
        r += 3;
        c += 1;

        if !(r < nri || c < nci) {
            break;
        }
    }

    // Fixed pattern for the unfilled bottom-right corner (some sizes).
    let last = nr * nc - 1;
    if !a.is_visited(last) {
        a.put(last, 1);
        a.put(nr * nc - nc - 2, 1);
    }
}

// ---- Main encoder ----------------------------------------------------------

/// Draw symbol `sz` into `buf`: the finder and timing pattern of every region,
/// then `codewords` (data followed by interleaved error correction) placed
/// with the ECC 200 algorithm.
fn build_grid(sz: &Size, codewords: &[u8], buf: &mut [bool]) -> Result<(), EncodeError> {
    let (rows, cols) = (sz.rows, sz.cols);
    let (rr, rc) = (sz.region_rows, sz.region_cols);
    buf.get_mut(..rows * cols)
        .ok_or(EncodeError::BufferTooSmall)?
        .fill(false);

    for r0 in (0..rows).step_by(rr) {
        for c0 in (0..cols).step_by(rc) {
            for i in 0..rc {
                buf[(r0 + rr - 1) * cols + c0 + i] = true; // bottom solid
            }
            for i in 0..rr {
                buf[(r0 + i) * cols + c0] = true; // left solid
            }
            for i in (0..rc).step_by(2) {
                buf[r0 * cols + c0 + i] = true; // top timing: even columns
            }
            for i in (1..rr).step_by(2) {
                buf[(r0 + i) * cols + c0 + rc - 1] = true; // right timing: odd rows
            }
        }
    }

    // Each mapping cell goes to its region's interior, past the border.
    let (dr, dc) = (rr - 2, rc - 2);
    let mut sink = |mr: usize, mc: usize, tag: u16| {
        let dark = tag == 1 || {
            let cw = codewords[(tag >> 3) as usize - 1];
            (cw >> (tag & 7)) & 1 == 1
        };
        let pr = mr / dr * rr + 1 + mr % dr;
        let pc = mc / dc * rc + 1 + mc % dc;
        buf[pr * cols + pc] = dark;
    };
    ecc200_placement(rows / rr * dr, cols / rc * dc, &mut sink);
    Ok(())
}

// ---- Public encoder --------------------------------------------------------

/// Data Matrix ECC 200 encoder.
///
/// Encodes text in ASCII mode (digit pairs packed, bytes above 127 with Upper
/// Shift) into the smallest square symbol that fits, 10×10 to 144×144.
/// [`DataMatrix::encode_into_with_shape`] also allows rectangular symbols.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::twod::datamatrix::DataMatrix;
///
/// let mut buf = [false; 48 * 48];
/// let Encoded::Matrix { width, height } = DataMatrix::encode_into("Hello DM", &mut buf).unwrap()
/// else { unreachable!() };
/// assert_eq!(width, height);
/// ```
pub struct DataMatrix;

impl DataMatrix {
    /// Encodes `input` into the smallest symbol of `shape` that fits.
    ///
    /// ```rust
    /// use barcodes::common::types::Encoded;
    /// use barcodes::twod::datamatrix::{DataMatrix, Shape};
    ///
    /// let mut buf = [false; 16 * 48];
    /// let r = DataMatrix::encode_into_with_shape("Hello DM", Shape::Rectangle, &mut buf).unwrap();
    /// assert_eq!(r, Encoded::Matrix { width: 32, height: 8 });
    /// ```
    ///
    /// # Errors
    ///
    /// [`EncodeError::InvalidInput`] for empty input,
    /// [`EncodeError::DataTooLong`] if no symbol of `shape` holds the data, and
    /// [`EncodeError::BufferTooSmall`] if `buf` is smaller than the symbol.
    pub fn encode_into_with_shape(
        input: &str,
        shape: Shape,
        buf: &mut [bool],
    ) -> Result<Encoded, EncodeError> {
        if input.is_empty() {
            return Err(EncodeError::InvalidInput(
                "Data Matrix input must not be empty",
            ));
        }
        let mut data_cw = [0u8; MAX_DATA_CW + 1];
        let n = ascii_encode(input.as_bytes(), &mut data_cw)?;
        encode_codewords(&data_cw[..n], shape, buf)
    }
}

impl BarcodeEncoder for DataMatrix {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        Self::encode_into_with_shape(input, Shape::Square, buf)
    }

    fn symbology_name() -> &'static str {
        "Data Matrix"
    }
}

/// Position in the codeword sequence of error correction codeword `j` of
/// block `b`. With `skewed`, the error correction blocks of a 144×144 symbol
/// are rotated: block b takes the codewords of block b + 2 (the last two take
/// those of blocks 0 and 1). Zint, BWIPP and ZXing write 144×144 symbols this
/// way and libdmtx does not (see zxing-cpp issue 259); this encoder follows
/// Zint.
pub(crate) fn ec_position(sz: &Size, blocks: usize, b: usize, j: usize, skewed: bool) -> usize {
    let n = sz.data + b + j * blocks;
    match (skewed, b < 8) {
        (false, _) => n,
        (true, true) => n + 2,
        (true, false) => n - 8,
    }
}

/// Builds the smallest symbol of `shape` that holds the data codewords
/// `data_cw` into `buf`: padding, Reed-Solomon error correction and module
/// placement.
fn encode_codewords(
    data_cw: &[u8],
    shape: Shape,
    buf: &mut [bool],
) -> Result<Encoded, EncodeError> {
    let n = data_cw.len();
    let sz = pick_size(n, shape).ok_or(EncodeError::DataTooLong)?;
    let blocks = sz.data.div_ceil(sz.block_data);

    // Data codewords, then the interleaved error correction codewords.
    let mut cw = [0u8; MAX_DATA_CW + MAX_EC_TOTAL];
    cw[..n].copy_from_slice(data_cw);

    // Pad to the data capacity. ECC 200 uses codeword 129 for the first
    // pad, then the "253-state" pseudo-random algorithm for the rest.
    if n < sz.data {
        cw[n] = 129;
        for (i, c) in cw.iter_mut().enumerate().take(sz.data).skip(n + 1) {
            let pos = i + 1; // 1-based codeword position
            let r = ((149 * pos) % 253) + 1;
            let v = 129 + r;
            *c = if v > 254 { (v - 254) as u8 } else { v as u8 };
        }
    }

    // Block b holds data codewords b, b + blocks, b + 2 × blocks, ...; its
    // error correction codewords are interleaved the same way, rotated in
    // 144×144 symbols.
    for b in 0..blocks {
        let mut block = [0u8; MAX_BLOCK_DATA];
        let mut k = 0;
        for i in (b..sz.data).step_by(blocks) {
            block[k] = cw[i];
            k += 1;
        }
        let mut ec = [0u8; MAX_EC];
        rs_encode_dm(&block[..k], sz.block_ec, &mut ec);
        for (j, &e) in ec[..sz.block_ec].iter().enumerate() {
            cw[ec_position(&sz, blocks, b, j, sz.rows == 144)] = e;
        }
    }

    build_grid(&sz, &cw[..sz.data + blocks * sz.block_ec], buf)?;
    Ok(Encoded::Matrix {
        width: sz.cols,
        height: sz.rows,
    })
}

// ---- GS1 DataMatrix --------------------------------------------------------

/// FNC1 codeword: in first position it marks the symbol as GS1 DataMatrix,
/// elsewhere it separates element strings.
pub(crate) const FNC1: u8 = 232;

/// GS1 DataMatrix encoder (Data Matrix ECC 200 carrying GS1 element strings).
///
/// The symbol starts with the FNC1 codeword, and an FNC1 codeword follows
/// every variable-length AI except the last, as Zint and ZXing do. A reader
/// reports such a symbol with the symbology identifier `]d2` and transmits
/// each separator as GS (`0x1D`), so the scanned text can be read back with
/// [`parse_element_string`](crate::gs1::parse_element_string).
///
/// [`BarcodeEncoder::encode_into`] accepts parenthesized input such as
/// `"(01)12345678901231(10)ABC123"`; [`Gs1DataMatrix::encode_segments_into`]
/// takes segments directly, for example from
/// [`parse_element_string`](crate::gs1::parse_element_string).
///
/// Each AI must be known, predefined-length AIs must have exactly their data
/// length, and data must be printable ASCII.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::twod::datamatrix::Gs1DataMatrix;
///
/// let mut buf = [false; 48 * 48];
/// let Encoded::Matrix { width, .. } =
///     Gs1DataMatrix::encode_into("(01)12345678901231(17)291031(10)ABC123", &mut buf).unwrap()
/// else { unreachable!() };
/// assert!(width >= 10);
/// ```
pub struct Gs1DataMatrix;

impl Gs1DataMatrix {
    /// Encodes `segments` into a square GS1 DataMatrix symbol written to `buf`.
    ///
    /// # Errors
    ///
    /// - [`EncodeError::InvalidInput`] for an unknown AI, empty data, or
    ///   predefined-length data of the wrong length.
    /// - [`EncodeError::InvalidCharacter`] for data outside printable ASCII.
    /// - [`EncodeError::DataTooLong`] if the data does not fit a 144×144 symbol.
    /// - [`EncodeError::BufferTooSmall`] if `buf` is smaller than the symbol.
    pub fn encode_segments_into(
        segments: &[AiSegment<'_>],
        buf: &mut [bool],
    ) -> Result<Encoded, EncodeError> {
        Self::encode_segments_into_with_shape(segments, Shape::Square, buf)
    }

    /// Like [`encode_segments_into`](Self::encode_segments_into), choosing the
    /// smallest symbol of `shape`.
    pub fn encode_segments_into_with_shape(
        segments: &[AiSegment<'_>],
        shape: Shape,
        buf: &mut [bool],
    ) -> Result<Encoded, EncodeError> {
        // ASCII mode packs at most two digits per codeword, so a longer
        // element string cannot fit the largest symbol anyway.
        let mut text = [0u8; 2 * MAX_DATA_CW];
        let text = element_string::encode_element_string(segments, &mut text)?;

        let mut data_cw = [0u8; MAX_DATA_CW + 1];
        data_cw[0] = FNC1;
        let mut n = 1;
        for (i, part) in text.split(|&b| b == GS).enumerate() {
            if i > 0 {
                *data_cw.get_mut(n).ok_or(EncodeError::DataTooLong)? = FNC1;
                n += 1;
            }
            n += ascii_encode(part, data_cw.get_mut(n..).ok_or(EncodeError::DataTooLong)?)?;
        }

        encode_codewords(&data_cw[..n], shape, buf)
    }
}

impl BarcodeEncoder for Gs1DataMatrix {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let mut segments = [AiSegment::default(); MAX_SEGMENTS];
        let count = parse_parenthesized(input.trim(), &mut segments)?;
        Self::encode_segments_into(&segments[..count], buf)
    }

    fn symbology_name() -> &'static str {
        "GS1 DataMatrix"
    }
}

// ---- Tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(input: &str, buf: &mut [bool]) -> (usize, usize) {
        match DataMatrix::encode_into(input, buf).unwrap() {
            Encoded::Matrix { width, height } => (width, height),
            _ => panic!("expected matrix"),
        }
    }

    /// The size entry for a `rows` × `cols` symbol.
    fn size_of(rows: usize, cols: usize) -> Size {
        *SQUARE
            .iter()
            .chain(RECTANGLE.iter())
            .find(|s| s.rows == rows && s.cols == cols)
            .unwrap()
    }

    /// Recover the codeword stream from a rendered symbol by inverting the
    /// standard placement. Returns the number of codewords.
    fn recover(buf: &[bool], sz: &Size, out: &mut [u8]) -> usize {
        let (rr, rc) = (sz.region_rows, sz.region_cols);
        let (dr, dc) = (rr - 2, rc - 2);
        let blocks = sz.data.div_ceil(sz.block_data);
        let total = sz.data + blocks * sz.block_ec;
        out[..total].fill(0);
        let mut sink = |mr: usize, mc: usize, tag: u16| {
            if tag > 1 {
                let pr = mr / dr * rr + 1 + mr % dr;
                let pc = mc / dc * rc + 1 + mc % dc;
                if buf[pr * sz.cols + pc] {
                    out[(tag >> 3) as usize - 1] |= 1 << (tag & 7);
                }
            }
        };
        ecc200_placement(sz.rows / rr * dr, sz.cols / rc * dc, &mut sink);
        total
    }

    /// Checks every Reed-Solomon block of the recovered codewords `cw`.
    fn assert_rs_blocks(sz: &Size, cw: &[u8]) {
        let blocks = sz.data.div_ceil(sz.block_data);
        for b in 0..blocks {
            let mut block = [0u8; MAX_BLOCK_DATA];
            let mut k = 0;
            for i in (b..sz.data).step_by(blocks) {
                block[k] = cw[i];
                k += 1;
            }
            let mut ec = [0u8; MAX_EC];
            rs_encode_dm(&block[..k], sz.block_ec, &mut ec);
            for j in 0..sz.block_ec {
                assert_eq!(
                    cw[sz.data + b + j * blocks],
                    ec[j],
                    "RS block {b} ({}x{})",
                    sz.rows,
                    sz.cols
                );
            }
        }
    }

    /// Decodes ASCII-mode data codewords until the first pad.
    fn decode_ascii(data: &[u8], out: &mut [u8]) -> usize {
        let (mut n, mut upper) = (0, false);
        for &c in data {
            match c {
                129 => break,
                UPPER_SHIFT => upper = true,
                1..=128 => {
                    out[n] = if upper { c + 127 } else { c - 1 };
                    n += 1;
                    upper = false;
                }
                130..=229 => {
                    out[n] = b'0' + (c - 130) / 10;
                    out[n + 1] = b'0' + (c - 130) % 10;
                    n += 2;
                }
                _ => panic!("unexpected codeword {c}"),
            }
        }
        n
    }

    #[test]
    fn test_encode_basic() {
        let mut buf = [false; MAX_CELLS];
        let (w, h) = encode("Hello", &mut buf);
        assert!(w >= 10);
        assert_eq!(w, h);
    }

    #[test]
    fn test_encode_digits() {
        let mut buf = [false; MAX_CELLS];
        let (w, _) = encode("12345", &mut buf);
        assert!(w >= 10);
    }

    #[test]
    fn test_finder_timing() {
        let mut buf = [false; MAX_CELLS];
        let (size, _) = encode("Hi", &mut buf);
        let n = size - 1;
        assert!(buf[(size - 1) * size], "bottom-left dark");
        assert!(buf[n * size + n], "bottom-right dark");
        // Bottom row all dark, left column all dark (finder).
        assert!(buf[(size - 1) * size..size * size].iter().all(|&b| b));
        for r in 0..size {
            assert!(buf[r * size], "left column dark");
        }
        // Timing: top even col dark / odd light; right odd row dark / even light.
        assert!(buf[2], "top timing even col dark");
        assert!(!buf[1], "top timing odd col light");
        assert!(buf[size + n], "right timing odd row dark");
        assert!(!buf[n], "right timing even row light");
    }

    #[test]
    fn test_symbol_size_10x10_for_small_input() {
        let mut buf = [false; MAX_CELLS];
        assert_eq!(encode("Hi", &mut buf), (10, 10));
    }

    #[test]
    fn test_empty_input() {
        let mut buf = [false; MAX_CELLS];
        assert!(DataMatrix::encode_into("", &mut buf).is_err());
    }

    #[test]
    fn test_buffer_too_small() {
        let mut buf = [false; 16];
        assert_eq!(
            DataMatrix::encode_into("Hi", &mut buf),
            Err(EncodeError::BufferTooSmall)
        );
    }

    #[test]
    fn test_symbology_name() {
        assert_eq!(DataMatrix::symbology_name(), "Data Matrix");
    }

    #[test]
    fn test_gf256_mul() {
        assert_eq!(gf256_mul(0, 1), 0);
        assert_eq!(gf256_mul(1, 1), 1);
        assert_eq!(gf256_mul(2, 2), 4);
    }

    /// Canonical ISO/IEC 16022 vector: "123456" → [142,164,186] + [114,25,5,88,102].
    #[test]
    fn test_rs_iso_reference_vector() {
        let mut data = [0u8; MAX_DATA_CW + 1];
        let n = ascii_encode(b"123456", &mut data).unwrap();
        assert_eq!(&data[..n], &[142, 164, 186]);
        let mut ec = [0u8; MAX_EC];
        rs_encode_dm(&data[..n], 5, &mut ec);
        assert_eq!(&ec[..5], &[114, 25, 5, 88, 102]);
    }

    /// Round trip for every size: encode, invert the placement, check each
    /// Reed-Solomon block and decode the ASCII data.
    #[test]
    fn test_round_trip_all_sizes() {
        let mut input = [0u8; 2 * MAX_DATA_CW];
        for (k, b) in input.iter_mut().enumerate() {
            *b = b"Data Matrix 0123456789 \xc3\xa9"[k % 25];
        }
        for (sizes, shape) in [
            (&SQUARE[..], Shape::Square),
            (&RECTANGLE[..], Shape::Rectangle),
        ] {
            for sz in sizes {
                // Fill most of the symbol: ASCII mode needs about one codeword
                // per byte for this text.
                let mut len = sz.data - sz.data / 8;
                let text = loop {
                    if let Ok(t) = core::str::from_utf8(&input[..len]) {
                        break t;
                    }
                    len -= 1;
                };
                let mut buf = [false; MAX_CELLS];
                let r = DataMatrix::encode_into_with_shape(text, shape, &mut buf).unwrap();
                let Encoded::Matrix { width, height } = r else {
                    panic!("expected matrix")
                };
                let got = size_of(height, width);
                let mut cw = [0u8; MAX_DATA_CW + MAX_EC_TOTAL];
                recover(&buf, &got, &mut cw);
                assert_rs_blocks(&got, &cw);
                let mut dec = [0u8; 2 * MAX_DATA_CW];
                let n = decode_ascii(&cw[..got.data], &mut dec);
                assert_eq!(&dec[..n], text.as_bytes(), "{height}x{width}");
            }
        }
    }

    /// ECC 200 padding: first codeword 129, then the 253-state sequence — pinned
    /// to the values produced by libdmtx's `dmtxwrite`.
    #[test]
    fn test_padding_253_state() {
        let a50 = [b'A'; 50];
        let mut buf = [false; MAX_CELLS];
        let (size, _) = encode(core::str::from_utf8(&a50).unwrap(), &mut buf);
        assert_eq!(size, 32);
        let mut cw = [0u8; MAX_DATA_CW + MAX_EC_TOTAL];
        recover(&buf, &size_of(32, 32), &mut cw);
        assert_eq!(
            &cw[50..62],
            &[129, 34, 184, 79, 229, 124, 20, 170, 65, 215, 110, 6]
        );
    }

    #[test]
    fn test_capacity_limits() {
        let a = [b'A'; MAX_DATA_CW + 1];
        let text = |n: usize| core::str::from_utf8(&a[..n]).unwrap();
        let mut buf = [false; MAX_CELLS];
        assert_eq!(encode(text(175), &mut buf), (52, 52));
        assert_eq!(encode(text(MAX_DATA_CW), &mut buf), (144, 144));
        assert_eq!(
            DataMatrix::encode_into(text(MAX_DATA_CW + 1), &mut buf),
            Err(EncodeError::DataTooLong)
        );
        assert_eq!(
            DataMatrix::encode_into_with_shape(text(50), Shape::Rectangle, &mut buf),
            Err(EncodeError::DataTooLong)
        );
    }

    #[test]
    fn test_shape_selection() {
        let mut buf = [false; MAX_CELLS];
        let dims =
            |input: &str, shape: Shape, buf: &mut [bool]| match DataMatrix::encode_into_with_shape(
                input, shape, buf,
            )
            .unwrap()
            {
                Encoded::Matrix { width, height } => (height, width),
                _ => panic!("expected matrix"),
            };
        // 6 codewords: 14×14 square (8) or 8×32 rectangle (10).
        assert_eq!(dims("ABCDEF", Shape::Square, &mut buf), (14, 14));
        assert_eq!(dims("ABCDEF", Shape::Rectangle, &mut buf), (8, 32));
        // Any picks the smaller capacity, square on a tie (12×12 vs 8×18).
        assert_eq!(dims("ABCDEF", Shape::Any, &mut buf), (14, 14));
        assert_eq!(dims("ABCD", Shape::Any, &mut buf), (12, 12));
        let a40 = [b'A'; 40];
        // 40 codewords: 26×26 (44) square, 16×48 (49) rectangle.
        assert_eq!(
            dims(core::str::from_utf8(&a40).unwrap(), Shape::Any, &mut buf),
            (26, 26)
        );
        let a20 = [b'A'; 20];
        // 20 codewords: 20×20 (22) square, 12×36 (22) rectangle: tie, square.
        assert_eq!(
            dims(core::str::from_utf8(&a20).unwrap(), Shape::Any, &mut buf),
            (20, 20)
        );
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn test_svg_output() {
        let svg = DataMatrix::encode("Test").unwrap().to_svg_string();
        assert!(svg.starts_with("<svg "));
    }

    /// Reads the data codewords back from a GS1 DataMatrix symbol and decodes
    /// them as a reader would: leading FNC1 dropped, later FNC1 as GS.
    fn decode_gs1(buf: &[bool], size: usize, out: &mut [u8]) -> usize {
        let sz = size_of(size, size);
        let mut cw = [0u8; MAX_DATA_CW + MAX_EC_TOTAL];
        recover(buf, &sz, &mut cw);
        assert_eq!(cw[0], FNC1, "first codeword must be FNC1");
        let mut n = 0;
        for &c in &cw[1..sz.data] {
            match c {
                129 => break,
                1..=128 => {
                    out[n] = c - 1;
                    n += 1;
                }
                130..=229 => {
                    out[n] = b'0' + (c - 130) / 10;
                    out[n + 1] = b'0' + (c - 130) % 10;
                    n += 2;
                }
                FNC1 => {
                    out[n] = GS;
                    n += 1;
                }
                _ => panic!("unexpected codeword {c}"),
            }
        }
        n
    }

    #[test]
    fn test_gs1_kopler_element_string() {
        let raw = "90NIE-CONTOH\x1d10B-CONTOH\x1d1729103121CONTOH-I-0111";
        let mut segs = [AiSegment::default(); MAX_SEGMENTS];
        let count = crate::gs1::parse_element_string(raw, &mut segs).unwrap();

        let mut buf = [false; MAX_CELLS];
        let Encoded::Matrix { width, .. } =
            Gs1DataMatrix::encode_segments_into(&segs[..count], &mut buf).unwrap()
        else {
            panic!("expected matrix")
        };
        let mut dec = [0u8; 2 * MAX_DATA_CW];
        let n = decode_gs1(&buf, width, &mut dec);
        assert_eq!(&dec[..n], raw.as_bytes());
    }

    #[test]
    fn test_gs1_parenthesized_matches_segments() {
        let mut a = [false; MAX_CELLS];
        let mut b = [false; MAX_CELLS];
        let ra = Gs1DataMatrix::encode_into("(01)12345678901231(10)ABC(17)291031", &mut a).unwrap();
        let segs = [
            AiSegment {
                ai: "01",
                data: "12345678901231",
            },
            AiSegment {
                ai: "10",
                data: "ABC",
            },
            AiSegment {
                ai: "17",
                data: "291031",
            },
        ];
        let rb = Gs1DataMatrix::encode_segments_into(&segs, &mut b).unwrap();
        assert_eq!(ra, rb);
        assert_eq!(a, b);

        let Encoded::Matrix { width, .. } = ra else {
            panic!("expected matrix")
        };
        let mut dec = [0u8; 2 * MAX_DATA_CW];
        let n = decode_gs1(&a, width, &mut dec);
        assert_eq!(&dec[..n], b"011234567890123110ABC\x1d17291031");
    }

    #[test]
    fn test_gs1_errors() {
        let mut buf = [false; MAX_CELLS];
        assert!(Gs1DataMatrix::encode_into("", &mut buf).is_err());
        assert_eq!(
            Gs1DataMatrix::encode_into("(05)123", &mut buf),
            Err(EncodeError::InvalidInput("unknown AI"))
        );
        assert_eq!(
            Gs1DataMatrix::encode_into("(17)2910", &mut buf),
            Err(EncodeError::InvalidInput(
                "AI data does not match its fixed length"
            ))
        );
        let long = [b'1'; 3200];
        let segs = [AiSegment {
            ai: "91",
            data: core::str::from_utf8(&long).unwrap(),
        }];
        assert_eq!(
            Gs1DataMatrix::encode_segments_into(&segs, &mut buf),
            Err(EncodeError::DataTooLong)
        );
    }

    #[test]
    fn test_gs1_symbology_name() {
        assert_eq!(Gs1DataMatrix::symbology_name(), "GS1 DataMatrix");
    }
}
