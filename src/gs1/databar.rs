//! GS1 DataBar Omnidirectional (RSS-14) barcode encoder.
//!
//! Encodes a 13- or 14-digit GTIN into the 96-module GS1 DataBar
//! Omnidirectional linear pattern (ISO/IEC 24724).  The element-width
//! generation follows the standard combinatorial algorithm, so the symbol
//! decodes on conforming readers.
#![forbid(unsafe_code)]

use crate::common::{
    buffer::SliceWriter, errors::EncodeError, traits::BarcodeEncoder, types::Encoded,
};

// ---- Tables (ISO/IEC 24724, via zint) --------------------------------------

/// Combinations table `C(n, r)` for n = 0..17, r = 0..5.
const COMBINS: [[u16; 6]; 18] = [
    [1, 1, 1, 1, 1, 1],
    [1, 1, 1, 1, 1, 1],
    [1, 2, 1, 1, 1, 1],
    [1, 3, 3, 1, 1, 1],
    [1, 4, 6, 4, 1, 1],
    [1, 5, 10, 10, 5, 1],
    [1, 6, 15, 20, 15, 6],
    [1, 7, 21, 35, 35, 21],
    [1, 8, 28, 56, 70, 56],
    [1, 9, 36, 84, 126, 126],
    [1, 10, 45, 120, 210, 252],
    [1, 11, 55, 165, 330, 462],
    [1, 12, 66, 220, 495, 792],
    [1, 13, 78, 286, 715, 1287],
    [1, 14, 91, 364, 1001, 2002],
    [1, 15, 105, 455, 1365, 3003],
    [1, 16, 120, 560, 1820, 4368],
    [1, 17, 136, 680, 2380, 6188],
];

/// Group value sums: outside groups 0..4, inside groups 5..8.
pub(crate) const G_SUM: [i32; 9] = [0, 161, 961, 2015, 2715, 0, 336, 1036, 1516];
/// t-values (even for outside, odd for inside).
pub(crate) const T_EVEN_ODD: [i32; 9] = [1, 10, 34, 70, 126, 4, 20, 48, 81];
/// Module counts: outside odd, inside odd, outside even, inside even.
pub(crate) const MODULES: [i32; 18] = [12, 10, 8, 6, 4, 5, 7, 9, 11, 4, 6, 8, 10, 12, 10, 8, 6, 4];
/// Widest odd element per group.
pub(crate) const WIDEST: [i32; 9] = [8, 6, 4, 3, 1, 2, 4, 6, 8];
/// Checksum weights.
pub(crate) const CHECKSUM_WEIGHT: [[i32; 8]; 4] = [
    [1, 3, 9, 27, 2, 6, 18, 54],
    [4, 12, 36, 29, 8, 24, 72, 58],
    [16, 48, 65, 37, 32, 17, 51, 74],
    [64, 34, 23, 69, 49, 68, 46, 59],
];
/// Finder patterns (5 elements each, 9 patterns).
pub(crate) const FINDER: [[i32; 5]; 9] = [
    [3, 8, 2, 1, 1],
    [3, 5, 5, 1, 1],
    [3, 3, 7, 1, 1],
    [3, 1, 9, 1, 1],
    [2, 7, 4, 1, 1],
    [2, 5, 6, 1, 1],
    [2, 3, 8, 1, 1],
    [1, 5, 7, 1, 1],
    [1, 3, 9, 1, 1],
];

// DataBar Limited (ISO/IEC 24724 Table 6, Table 7 and Annex C, via zint).

/// Group start values for DataBar Limited characters.
pub(crate) const LTD_G_SUM: [i32; 7] = [
    0, 183_064, 820_064, 1_000_776, 1_491_021, 1_979_845, 1_996_939,
];
/// Divisor between odd and even subset values, per group.
pub(crate) const LTD_T_EVEN: [i32; 7] = [28, 728, 6454, 203, 2408, 1, 16632];

/// Modules in the odd subset (even is 26 - odd), per group.
pub(crate) const LTD_MODULES: [i32; 7] = [17, 13, 9, 15, 11, 19, 7];

/// Widest odd element (widest even is 9 - this), per group.
pub(crate) const LTD_WIDEST: [i32; 7] = [6, 5, 3, 5, 4, 8, 1];

/// Checksum weights for the left and right characters.
pub(crate) const LTD_CHECKSUM_WEIGHT: [[u8; 14]; 2] = [
    [1, 3, 9, 27, 81, 65, 17, 51, 64, 14, 42, 37, 22, 66],
    [20, 60, 2, 6, 18, 54, 73, 41, 34, 13, 39, 28, 84, 74],
];

/// Finder patterns, selected by the checksum (mod 89).
pub(crate) const LTD_FINDER: [[u8; 14]; 89] = [
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 3, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 1, 3, 3, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 2, 1, 1, 3, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 2, 1, 2, 3, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 3, 1, 1, 3, 1, 1, 1],
    [1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 3, 2, 1, 1],
    [1, 1, 1, 1, 1, 2, 1, 1, 1, 2, 3, 1, 1, 1],
    [1, 1, 1, 1, 1, 2, 1, 2, 1, 1, 3, 1, 1, 1],
    [1, 1, 1, 1, 1, 3, 1, 1, 1, 1, 3, 1, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 3, 2, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 1, 1, 2, 3, 1, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 2, 1, 1, 3, 1, 1, 1],
    [1, 1, 1, 2, 1, 2, 1, 1, 1, 1, 3, 1, 1, 1],
    [1, 1, 1, 3, 1, 1, 1, 1, 1, 1, 3, 1, 1, 1],
    [1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 3, 2, 1, 1],
    [1, 2, 1, 1, 1, 1, 1, 1, 1, 2, 3, 1, 1, 1],
    [1, 2, 1, 1, 1, 1, 1, 2, 1, 1, 3, 1, 1, 1],
    [1, 2, 1, 1, 1, 2, 1, 1, 1, 1, 3, 1, 1, 1],
    [1, 2, 1, 2, 1, 1, 1, 1, 1, 1, 3, 1, 1, 1],
    [1, 3, 1, 1, 1, 1, 1, 1, 1, 1, 3, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 2, 1, 2, 3, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 2, 3, 2, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 2, 2, 1, 2, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 3, 2, 1, 2, 1, 1, 1],
    [1, 1, 1, 1, 1, 2, 1, 1, 2, 1, 2, 2, 1, 1],
    [1, 1, 1, 1, 1, 2, 1, 1, 2, 2, 2, 1, 1, 1],
    [1, 1, 1, 1, 1, 2, 1, 2, 2, 1, 2, 1, 1, 1],
    [1, 1, 1, 1, 1, 3, 1, 1, 2, 1, 2, 1, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 1, 2, 1, 2, 2, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 2, 2, 1, 2, 1, 1, 1],
    [1, 1, 1, 2, 1, 2, 1, 1, 2, 1, 2, 1, 1, 1],
    [1, 1, 1, 3, 1, 1, 1, 1, 2, 1, 2, 1, 1, 1],
    [1, 2, 1, 1, 1, 1, 1, 1, 2, 1, 2, 2, 1, 1],
    [1, 2, 1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1],
    [1, 2, 1, 1, 1, 1, 1, 2, 2, 1, 2, 1, 1, 1],
    [1, 2, 1, 1, 1, 2, 1, 1, 2, 1, 2, 1, 1, 1],
    [1, 2, 1, 2, 1, 1, 1, 1, 2, 1, 2, 1, 1, 1],
    [1, 3, 1, 1, 1, 1, 1, 1, 2, 1, 2, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 3, 1, 1, 3, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1, 3, 2, 1, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 2, 3, 1, 1, 2, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 1, 3, 1, 1, 2, 1, 1],
    [1, 2, 1, 1, 1, 1, 1, 1, 3, 1, 1, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 2, 3, 1, 1],
    [1, 1, 1, 1, 1, 1, 2, 1, 1, 2, 2, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 2, 1, 1, 3, 2, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 2, 2, 1, 1, 2, 2, 1, 1],
    [1, 1, 1, 2, 1, 1, 2, 1, 1, 1, 2, 2, 1, 1],
    [1, 1, 1, 2, 1, 1, 2, 1, 1, 2, 2, 1, 1, 1],
    [1, 1, 1, 2, 1, 1, 2, 2, 1, 1, 2, 1, 1, 1],
    [1, 1, 1, 2, 1, 2, 2, 1, 1, 1, 2, 1, 1, 1],
    [1, 1, 1, 3, 1, 1, 2, 1, 1, 1, 2, 1, 1, 1],
    [1, 2, 1, 1, 1, 1, 2, 1, 1, 1, 2, 2, 1, 1],
    [1, 2, 1, 1, 1, 1, 2, 1, 1, 2, 2, 1, 1, 1],
    [1, 2, 1, 2, 1, 1, 2, 1, 1, 1, 2, 1, 1, 1],
    [1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 2, 3, 1, 1],
    [1, 1, 1, 1, 2, 1, 1, 1, 1, 2, 2, 2, 1, 1],
    [1, 1, 1, 1, 2, 1, 1, 1, 1, 3, 2, 1, 1, 1],
    [1, 1, 1, 1, 2, 1, 1, 2, 1, 1, 2, 2, 1, 1],
    [1, 1, 1, 1, 2, 1, 1, 2, 1, 2, 2, 1, 1, 1],
    [1, 1, 1, 1, 2, 2, 1, 1, 1, 1, 2, 2, 1, 1],
    [1, 2, 1, 1, 2, 1, 1, 1, 1, 1, 2, 2, 1, 1],
    [1, 2, 1, 1, 2, 1, 1, 1, 1, 2, 2, 1, 1, 1],
    [1, 2, 1, 1, 2, 1, 1, 2, 1, 1, 2, 1, 1, 1],
    [1, 2, 1, 1, 2, 2, 1, 1, 1, 1, 2, 1, 1, 1],
    [1, 2, 1, 2, 2, 1, 1, 1, 1, 1, 2, 1, 1, 1],
    [1, 3, 1, 1, 2, 1, 1, 1, 1, 1, 2, 1, 1, 1],
    [1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 2, 3, 1, 1],
    [1, 1, 2, 1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1],
    [1, 1, 2, 1, 1, 1, 1, 1, 1, 3, 2, 1, 1, 1],
    [1, 1, 2, 1, 1, 1, 1, 2, 1, 1, 2, 2, 1, 1],
    [1, 1, 2, 1, 1, 1, 1, 2, 1, 2, 2, 1, 1, 1],
    [1, 1, 2, 1, 1, 1, 1, 3, 1, 1, 2, 1, 1, 1],
    [1, 1, 2, 1, 1, 2, 1, 1, 1, 1, 2, 2, 1, 1],
    [1, 1, 2, 1, 1, 2, 1, 1, 1, 2, 2, 1, 1, 1],
    [1, 1, 2, 2, 1, 1, 1, 1, 1, 1, 2, 2, 1, 1],
    [2, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1],
    [2, 1, 1, 1, 1, 1, 1, 1, 1, 3, 2, 1, 1, 1],
    [2, 1, 1, 1, 1, 1, 1, 2, 1, 1, 2, 2, 1, 1],
    [2, 1, 1, 1, 1, 1, 1, 2, 1, 2, 2, 1, 1, 1],
    [2, 1, 1, 1, 1, 1, 1, 3, 1, 1, 2, 1, 1, 1],
    [2, 1, 1, 1, 1, 2, 1, 1, 1, 2, 2, 1, 1, 1],
    [2, 1, 1, 1, 1, 2, 1, 2, 1, 1, 2, 1, 1, 1],
    [2, 1, 1, 2, 1, 1, 1, 1, 1, 2, 2, 1, 1, 1],
    [2, 1, 1, 1, 1, 1, 1, 1, 2, 2, 1, 2, 1, 1],
];

// ---- Element-width generation ----------------------------------------------

#[inline]
pub(crate) fn combins(n: i32, r: i32) -> i32 {
    if !(0..18).contains(&n) || !(0..6).contains(&r) {
        return 0;
    }
    COMBINS[n as usize][r as usize] as i32
}

/// Generate `widths.len()` element widths for `val` (ISO/IEC 24724 Annex B
/// `getRSSwidths`): 4 elements for most DataBar characters, 7 for Limited.
fn get_widths(widths: &mut [i32], mut val: i32, mut n: i32, max_width: i32, no_narrow: bool) {
    let elements = widths.len() as i32;
    let mut narrow_mask = 0i32;
    let mut bar = 0;
    while bar < elements - 1 {
        let mut elm_width = 1;
        narrow_mask |= 1 << bar;
        let mut sub_val;
        loop {
            sub_val = combins(n - elm_width - 1, elements - bar - 2);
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
            val -= sub_val;
            if val < 0 {
                break;
            }
            elm_width += 1;
            narrow_mask &= !(1 << bar);
        }
        val += sub_val;
        n -= elm_width;
        widths[bar as usize] = elm_width;
        bar += 1;
    }
    widths[bar as usize] = n;
}

/// Interleave odd/even element widths into `ret` (8 or 14 elements).
pub(crate) fn interleave(
    ret: &mut [i32],
    v_odd: i32,
    v_even: i32,
    n_odd: i32,
    n_even: i32,
    max_width: i32,
    no_narrow: bool,
) {
    let elements = ret.len() / 2;
    let mut odd = [0i32; 7];
    let mut even = [0i32; 7];
    get_widths(&mut odd[..elements], v_odd, n_odd, max_width, no_narrow);
    get_widths(
        &mut even[..elements],
        v_even,
        n_even,
        9 - max_width,
        !no_narrow,
    );
    for i in 0..elements {
        ret[i << 1] = odd[i];
        ret[(i << 1) + 1] = even[i];
    }
}

/// Determine the group index for a data-character value.
fn group(val: i32, outside: bool) -> usize {
    let end = 8 >> (outside as i32);
    let mut i = if outside { 0 } else { 5 };
    while i < end {
        if val < G_SUM[(i + 1) as usize] {
            return i as usize;
        }
        i += 1;
    }
    i as usize
}

// ---- Public encoder --------------------------------------------------------

/// GS1 DataBar Omnidirectional (RSS-14) encoder.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::gs1::databar::DataBar;
///
/// let mut buf = [false; 128];
/// let Encoded::Linear { len, .. } = DataBar::encode_into("2001234567890", &mut buf).unwrap()
/// else { unreachable!() };
/// assert_eq!(len, 96);
/// ```
pub struct DataBar;

impl BarcodeEncoder for DataBar {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let (tw, _) = omni_widths(input)?;

        // Render: alternate light/dark starting with light (96 modules).
        let mut w = SliceWriter::new(buf);
        let mut dark = false;
        for &width in &tw {
            w.push_run(dark, width as usize)?;
            dark = !dark;
        }

        Ok(Encoded::Linear {
            len: w.len(),
            height: 33,
        })
    }

    fn symbology_name() -> &'static str {
        "GS1 DataBar"
    }
}

/// Element widths shared by DataBar Omnidirectional, Stacked and Stacked
/// Omnidirectional: 46 widths starting with a light element, and the right
/// check value (which selects the right finder pattern).
fn omni_widths(input: &str) -> Result<([i32; 46], usize), EncodeError> {
    let val = parse(input)?;

    // Left/right pair and four data characters.
    let left_pair = (val / 4_537_077) as i32;
    let right_pair = (val % 4_537_077) as i32;
    let data_char = [
        left_pair / 1597,
        left_pair % 1597,
        right_pair / 1597,
        right_pair % 1597,
    ];

    // Element widths for each data character.
    let mut data_widths = [[0i32; 8]; 4];
    for i in 0..4 {
        let outside = i % 2 == 0;
        let g = group(data_char[i], outside);
        let v = data_char[i] - G_SUM[g];
        let v_div = v / T_EVEN_ODD[g];
        let v_mod = v % T_EVEN_ODD[g];
        let (v_odd, v_even) = if outside {
            (v_div, v_mod)
        } else {
            (v_mod, v_div)
        };
        interleave(
            &mut data_widths[i],
            v_odd,
            v_even,
            MODULES[g],
            MODULES[g + 9],
            WIDEST[g],
            !outside,
        );
    }

    // Checksum → two check characters selecting the finder patterns.
    let mut checksum = 0;
    for i in 0..4 {
        for j in 0..8 {
            checksum += CHECKSUM_WEIGHT[i][j] * data_widths[i][j];
        }
    }
    checksum %= 79;
    if checksum >= 8 {
        checksum += 1;
    }
    if checksum >= 72 {
        checksum += 1;
    }
    let c_left = (checksum / 9) as usize;
    let c_right = (checksum % 9) as usize;

    // Assemble the 46 element widths (guards, data, finders).
    let mut tw = [0i32; 46];
    tw[0] = 1;
    tw[1] = 1;
    tw[44] = 1;
    tw[45] = 1;
    for i in 0..8 {
        tw[i + 2] = data_widths[0][i];
        tw[i + 15] = data_widths[1][7 - i];
        tw[i + 23] = data_widths[3][i];
        tw[i + 36] = data_widths[2][7 - i];
    }
    for i in 0..5 {
        tw[i + 10] = FINDER[c_left][i];
        tw[i + 31] = FINDER[c_right][4 - i];
    }

    Ok((tw, c_right))
}

// ---- Multi-row symbols -----------------------------------------------------

/// Most symbol rows a stacked DataBar symbol can have (Expanded Stacked with
/// one column per row: 11 rows and 3 separator rows between each pair).
pub(crate) const MAX_GRID_ROWS: usize = 41;

/// A multi-row symbol drawn straight into the caller's buffer. Each symbol row
/// has a height in modules; writing a module fills it over that height.
pub(crate) struct Grid<'a> {
    buf: &'a mut [bool],
    width: usize,
    top: [usize; MAX_GRID_ROWS + 1],
}

impl<'a> Grid<'a> {
    /// Clears a `width` × sum(`heights`) area of `buf`.
    pub(crate) fn new(
        buf: &'a mut [bool],
        width: usize,
        heights: &[usize],
    ) -> Result<Self, EncodeError> {
        let mut top = [0; MAX_GRID_ROWS + 1];
        for (i, h) in heights.iter().enumerate() {
            top[i + 1] = top[i] + h;
        }
        let cells = width * top[heights.len()];
        buf.get_mut(..cells)
            .ok_or(EncodeError::BufferTooSmall)?
            .fill(false);
        Ok(Grid { buf, width, top })
    }

    pub(crate) fn set(&mut self, row: usize, x: usize, dark: bool) {
        for y in self.top[row]..self.top[row + 1] {
            self.buf[y * self.width + x] = dark;
        }
    }

    pub(crate) fn get(&self, row: usize, x: usize) -> bool {
        self.buf[self.top[row] * self.width + x]
    }

    /// Draws `widths` from module `x` on, alternating colours and starting
    /// dark if `dark`. Returns the module after the last one drawn.
    pub(crate) fn expand(
        &mut self,
        row: usize,
        mut x: usize,
        mut dark: bool,
        widths: &[i32],
    ) -> usize {
        for &w in widths {
            for _ in 0..w {
                self.set(row, x, dark);
                x += 1;
            }
            dark = !dark;
        }
        x
    }
}

/// Moves the finder region of a DataBar Omnidirectional separator row so its
/// light/dark alternation follows the finder below or above it.
fn omni_finder_adjust(g: &mut Grid, sep: usize, module_row: usize, finder_start: usize) {
    let mut latch = true;
    for i in finder_start..finder_start + 13 {
        if !g.get(module_row, i) {
            g.set(sep, i, latch);
            latch = !latch;
        } else {
            g.set(sep, i, false);
            latch = true;
        }
    }
}

/// Separator row next to a DataBar Omnidirectional row (ISO/IEC 24724
/// 5.3.2.2): the complement of `module_row`, with finder adjustments.
fn omni_separator(
    g: &mut Grid,
    width: usize,
    sep: usize,
    module_row: usize,
    finder_start: usize,
    bottom_finder_value_3: bool,
) {
    for i in 4..width - 4 {
        if !g.get(module_row, i) {
            g.set(sep, i, true);
        }
    }
    if bottom_finder_value_3 {
        // The dark module over finder value 3 moves one module right, over
        // the start of the three-module finder bar.
        for i in finder_start..finder_start + 13 {
            g.set(sep, i, i == finder_start + 10);
        }
    } else {
        omni_finder_adjust(g, sep, module_row, finder_start);
    }
}

/// Draws the two halves of a stacked Omnidirectional symbol: the first 23
/// widths on `top`, the rest on `bottom`. Both rows are 50 modules wide.
fn draw_omni_halves(g: &mut Grid, tw: &[i32; 46], top: usize, bottom: usize) {
    let x = g.expand(top, 0, false, &tw[..23]);
    g.set(top, x, true);
    g.set(top, x + 1, false);
    g.set(bottom, 0, true);
    g.set(bottom, 1, false);
    g.expand(bottom, 2, true, &tw[23..]);
}

/// GS1 DataBar Stacked encoder: DataBar Omnidirectional in two rows (5X and
/// 7X high, with a 1X separator), for small items read by a scanner held
/// close.
///
/// Takes the same 13- or 14-digit input as [`DataBar`]. The result is an
/// [`Encoded::Matrix`] 50 modules wide and 13 high.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::gs1::databar::DataBarStacked;
///
/// let mut buf = [false; 50 * 13];
/// let r = DataBarStacked::encode_into("2001234567890", &mut buf).unwrap();
/// assert_eq!(r, Encoded::Matrix { width: 50, height: 13 });
/// ```
pub struct DataBarStacked;

impl BarcodeEncoder for DataBarStacked {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let (tw, _) = omni_widths(input)?;
        // ISO/IEC 24724 5.3.2.1: rows of 5X and 7X.
        let heights = [5, 1, 7];
        let mut g = Grid::new(buf, 50, &heights)?;
        draw_omni_halves(&mut g, &tw, 0, 2);

        // Separator: dark where both rows are light, and where they differ
        // unless the module to the left is already dark.
        for i in 1..46 {
            let dark = if g.get(0, i) == g.get(2, i) {
                !g.get(0, i)
            } else {
                !g.get(1, i - 1)
            };
            if dark {
                g.set(1, i, true);
            }
        }
        for i in 1..4 {
            g.set(1, i, false);
        }

        Ok(Encoded::Matrix {
            width: 50,
            height: heights.iter().sum(),
        })
    }

    fn symbology_name() -> &'static str {
        "GS1 DataBar Stacked"
    }
}

/// GS1 DataBar Stacked Omnidirectional encoder: DataBar Omnidirectional in
/// two 33X rows with a three-row separator, readable in any direction.
///
/// Takes the same 13- or 14-digit input as [`DataBar`]. The result is an
/// [`Encoded::Matrix`] 50 modules wide and 69 high.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::gs1::databar::DataBarStackedOmni;
///
/// let mut buf = [false; 50 * 69];
/// let r = DataBarStackedOmni::encode_into("2001234567890", &mut buf).unwrap();
/// assert_eq!(r, Encoded::Matrix { width: 50, height: 69 });
/// ```
pub struct DataBarStackedOmni;

impl BarcodeEncoder for DataBarStackedOmni {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let (tw, c_right) = omni_widths(input)?;
        // ISO/IEC 24724 5.3.2.2: at least 33X per row.
        let heights = [33, 1, 1, 1, 33];
        let mut g = Grid::new(buf, 50, &heights)?;
        draw_omni_halves(&mut g, &tw, 0, 4);

        for i in (5..46).step_by(2) {
            g.set(2, i, true);
        }
        omni_separator(&mut g, 50, 1, 0, 18, false);
        // 19 = 2 (guard) + 15 (inner character) + 2 (finder elements 4 and 5,
        // which read right to left on this row).
        omni_separator(&mut g, 50, 3, 4, 19, c_right == 3);

        Ok(Encoded::Matrix {
            width: 50,
            height: heights.iter().sum(),
        })
    }

    fn symbology_name() -> &'static str {
        "GS1 DataBar Stacked Omnidirectional"
    }
}

// ---- DataBar Limited -------------------------------------------------------

/// GS1 DataBar Limited encoder (79 modules, 10X high).
///
/// Encodes a GTIN-14 whose indicator digit is 0 or 1: 13 digits (check digit
/// computed) or 14 digits (check digit verified), first digit 0 or 1.
///
/// # Example
///
/// ```rust
/// use barcodes::common::traits::BarcodeEncoder;
/// use barcodes::common::types::Encoded;
/// use barcodes::gs1::databar::DataBarLimited;
///
/// let mut buf = [false; 79];
/// let Encoded::Linear { len, .. } = DataBarLimited::encode_into("1501234567890", &mut buf).unwrap()
/// else { unreachable!() };
/// assert_eq!(len, 79);
/// ```
pub struct DataBarLimited;

impl BarcodeEncoder for DataBarLimited {
    type Input = str;

    fn encode_into(input: &str, buf: &mut [bool]) -> Result<Encoded, EncodeError> {
        let val = parse(input)?;
        if val > 1_999_999_999_999 {
            return Err(EncodeError::InvalidInput(
                "GS1 DataBar Limited needs indicator digit 0 or 1",
            ));
        }

        let pair_vals = [(val / 2_013_571) as i32, (val % 2_013_571) as i32];
        let mut pair_widths = [[0i32; 14]; 2];
        for (widths, &pv) in pair_widths.iter_mut().zip(&pair_vals) {
            let g = (0..7).rev().find(|&g| pv >= LTD_G_SUM[g]).unwrap_or(0);
            let v = pv - LTD_G_SUM[g];
            interleave(
                widths,
                v / LTD_T_EVEN[g],
                v % LTD_T_EVEN[g],
                LTD_MODULES[g],
                26 - LTD_MODULES[g],
                LTD_WIDEST[g],
                false,
            );
        }

        let mut checksum = 0;
        for i in 0..14 {
            checksum += LTD_CHECKSUM_WEIGHT[0][i] as i32 * pair_widths[0][i];
            checksum += LTD_CHECKSUM_WEIGHT[1][i] as i32 * pair_widths[1][i];
        }
        let finder = &LTD_FINDER[(checksum % 89) as usize];

        let mut tw = [0i32; 47];
        tw[0] = 1;
        tw[1] = 1;
        tw[44] = 1;
        tw[45] = 1;
        tw[46] = 5;
        for i in 0..14 {
            tw[i + 2] = pair_widths[0][i];
            tw[i + 16] = finder[i] as i32;
            tw[i + 30] = pair_widths[1][i];
        }

        let mut w = SliceWriter::new(buf);
        let mut dark = false;
        for &width in &tw {
            w.push_run(dark, width as usize)?;
            dark = !dark;
        }

        // ISO/IEC 24724 6.2: 10X minimum height, also used as the default.
        Ok(Encoded::Linear {
            len: w.len(),
            height: 10,
        })
    }

    fn symbology_name() -> &'static str {
        "GS1 DataBar Limited"
    }
}

// ---- Helpers ---------------------------------------------------------------

/// GS1 mod-10 check digit over `digits` (weights 3,1,3,1,… from the right).
pub(crate) fn gs1_check_digit(digits: &[u8]) -> u8 {
    let mut sum = 0u32;
    for (i, &d) in digits.iter().rev().enumerate() {
        sum += d as u32 * if i % 2 == 0 { 3 } else { 1 };
    }
    ((10 - (sum % 10)) % 10) as u8
}

/// Parse the input into the 13-digit numeric value that RSS-14 encodes.
fn parse(input: &str) -> Result<u64, EncodeError> {
    let t = input.trim();
    if !t.chars().all(|c| c.is_ascii_digit()) {
        return Err(EncodeError::InvalidInput(
            "GS1 DataBar input must contain digits only",
        ));
    }
    let bytes = t.as_bytes();
    let digits13: &[u8] = match bytes.len() {
        13 => bytes,
        14 => {
            let d: [u8; 14] = core::array::from_fn(|i| bytes[i] - b'0');
            if gs1_check_digit(&d[..13]) != d[13] {
                return Err(EncodeError::InvalidInput(
                    "GS1 DataBar check digit mismatch",
                ));
            }
            &bytes[..13]
        }
        _ => {
            return Err(EncodeError::InvalidInput(
                "GS1 DataBar input must be 13 or 14 digits",
            ));
        }
    };
    let mut val = 0u64;
    for &b in digits13 {
        val = val * 10 + (b - b'0') as u64;
    }
    Ok(val)
}

// ---- Tests -----------------------------------------------------------------

/// Asserts that `row` matches one line of `zint --dump` output: one hex digit
/// per 4 modules (the last one zero-padded), spaces ignored.
#[cfg(test)]
pub(crate) fn assert_zint_row(row: &[bool], expected: &str) {
    let nibbles: usize = expected.chars().filter(|c| !c.is_whitespace()).count();
    assert_eq!(nibbles, row.len().div_ceil(4), "row length");
    for (i, c) in expected.chars().filter(|c| !c.is_whitespace()).enumerate() {
        let v = c.to_digit(16).expect("hex digit");
        for j in 0..4 {
            let x = i * 4 + j;
            let bit = v & (8 >> j) != 0;
            if x < row.len() {
                assert_eq!(row[x], bit, "module {x}");
            } else {
                assert!(!bit, "padding bit set");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_len(input: &str) -> usize {
        let mut buf = [false; 128];
        match DataBar::encode_into(input, &mut buf).unwrap() {
            Encoded::Linear { len, .. } => len,
            _ => panic!("expected linear"),
        }
    }

    #[test]
    fn test_encode_13_digits() {
        assert_eq!(encode_len("2001234567890"), 96);
    }

    #[test]
    fn test_invalid_chars() {
        let mut buf = [false; 128];
        assert!(DataBar::encode_into("200123456789X", &mut buf).is_err());
    }

    #[test]
    fn test_wrong_length() {
        let mut buf = [false; 128];
        assert!(DataBar::encode_into("12345", &mut buf).is_err());
    }

    #[test]
    fn test_symbology_name() {
        assert_eq!(DataBar::symbology_name(), "GS1 DataBar");
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn test_svg_output() {
        let svg = DataBar::encode("2001234567890").unwrap().to_svg_string();
        assert!(svg.starts_with("<svg "));
    }

    /// Checks a matrix result against `zint --dump` lines, one per symbol row
    /// of the given heights.
    fn assert_zint_rows(buf: &[bool], r: Encoded, heights: &[usize], expected: &[&str]) {
        let Encoded::Matrix { width, height } = r else {
            panic!("expected matrix")
        };
        assert_eq!(height, heights.iter().sum::<usize>());
        let mut y = 0;
        for (h, line) in heights.iter().zip(expected) {
            for yy in y..y + h {
                assert_zint_row(&buf[yy * width..(yy + 1) * width], line);
            }
            y += h;
        }
    }

    // Expected rows below are `zint --dump` output from Zint 2.16.0.

    #[test]
    fn test_stacked_matches_zint() {
        let mut buf = [false; 50 * 13];
        let r = DataBarStacked::encode_into("2001234567890", &mut buf).unwrap();
        let rows = [
            "51 D0 4F E1 4D BE 8",
            "0E AD A5 5A A4 94 0",
            "B0 4A 58 07 1B 63 4",
        ];
        assert_zint_rows(&buf, r, &[5, 1, 7], &rows);
    }

    #[test]
    fn test_stacked_omni_matches_zint() {
        let mut buf = [false; 50 * 69];
        let r = DataBarStackedOmni::encode_into("2001234567890", &mut buf).unwrap();
        let rows = [
            "51 D0 4F E1 4D BE 8",
            "0E 2F A0 14 B2 40 0",
            "05 55 55 55 55 54 0",
            "0F B5 A5 50 E4 9C 0",
            "B0 4A 58 07 1B 63 4",
        ];
        assert_zint_rows(&buf, r, &[33, 1, 1, 1, 33], &rows);
    }

    #[test]
    fn test_limited_matches_zint() {
        let mut buf = [false; 128];
        let Encoded::Linear { len, height } =
            DataBarLimited::encode_into("1501234567890", &mut buf).unwrap()
        else {
            panic!("expected linear")
        };
        assert_eq!((len, height), (79, 10));
        assert_zint_row(&buf[..len], "46 63 6A 74 AD 34 96 37 33 40");
    }

    #[test]
    fn test_limited_errors() {
        let mut buf = [false; 128];
        assert_eq!(
            DataBarLimited::encode_into("2001234567890", &mut buf),
            Err(EncodeError::InvalidInput(
                "GS1 DataBar Limited needs indicator digit 0 or 1"
            ))
        );
        assert!(DataBarLimited::encode_into("15012345678901", &mut buf).is_err());
        assert_eq!(
            DataBarLimited::encode_into("1501234567890", &mut buf[..40]),
            Err(EncodeError::BufferTooSmall)
        );
    }

    #[test]
    fn test_stacked_buffer_and_names() {
        let mut buf = [false; 50 * 12];
        assert_eq!(
            DataBarStacked::encode_into("2001234567890", &mut buf),
            Err(EncodeError::BufferTooSmall)
        );
        assert_eq!(DataBarStacked::symbology_name(), "GS1 DataBar Stacked");
        assert_eq!(
            DataBarStackedOmni::symbology_name(),
            "GS1 DataBar Stacked Omnidirectional"
        );
        assert_eq!(DataBarLimited::symbology_name(), "GS1 DataBar Limited");
    }
}
