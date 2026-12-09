//! Shared steps for decoding from grayscale images: global and local
//! thresholds, quarter-turned views, run lengths, module size estimation,
//! perspective transforms and grid sampling, and the row scanner for linear
//! symbols.
//!
//! Each symbology first tries a "pure" image, as zxing-cpp calls it (one
//! upright symbol, measured from its bounding box), then looks for its own
//! patterns across the whole image; the detectors of the 2D symbologies are
//! in their `*_detect` modules. Either way the sampled modules go to the
//! symbology's module decoder.
#![forbid(unsafe_code)]

use super::decode::{DecodeError, Decoded, ImageView};
use super::types::Encoded;

/// Most runs read from one image row or column.
pub(crate) const MAX_RUNS: usize = 4096;
/// Most modules in a linear row handed to a decoder.
const MAX_LINEAR_MODULES: usize = 8192;
/// Smallest difference between the darkest and lightest pixel accepted.
const MIN_CONTRAST: u8 = 24;

/// A module decoder, as [`BarcodeDecoder::decode_into`](super::decode::BarcodeDecoder::decode_into).
pub(crate) type ModuleDecoder = fn(Encoded, &[bool], &mut [u8]) -> Result<Decoded, DecodeError>;

/// Inclusive pixel rectangle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rect {
    pub(crate) left: usize,
    pub(crate) top: usize,
    pub(crate) right: usize,
    pub(crate) bottom: usize,
}

impl Rect {
    pub(crate) fn width(&self) -> usize {
        self.right + 1 - self.left
    }

    pub(crate) fn height(&self) -> usize {
        self.bottom + 1 - self.top
    }
}

/// Most threshold blocks in a [`LocalThreshold`] (128 × 128).
const MAX_BLOCKS: usize = 128 * 128;

/// Per-block thresholds, after zxing's HybridBinarizer: each block's
/// threshold is the mean of the average luminance of the 5 × 5 blocks around
/// it, so uneven lighting does not shift dark and light. Blocks are 8 pixels
/// square, larger for images over 1024 pixels so the table stays 128 × 128.
pub(crate) struct LocalThreshold {
    thresholds: [u8; MAX_BLOCKS],
    block: usize,
    cols: usize,
    /// Thresholds of the negated image, for light-on-dark symbols. Negating
    /// before thresholding, rather than swapping the result, keeps flat
    /// background blocks light.
    negated: bool,
}

impl LocalThreshold {
    pub(crate) fn new(img: &ImageView, negated: bool) -> Self {
        let (w, h) = (img.width(), img.height());
        let block = w.max(h).div_ceil(128).max(8);
        let (cols, rows) = (w.div_ceil(block), h.div_ceil(block));
        let mut avg = [0u8; MAX_BLOCKS];
        for by in 0..rows {
            for bx in 0..cols {
                let (mut lo, mut hi, mut sum, mut n) = (255u8, 0u8, 0u32, 0u32);
                for y in by * block..((by + 1) * block).min(h) {
                    for x in bx * block..((bx + 1) * block).min(w) {
                        let v = img.get(x, y) ^ if negated { 0xFF } else { 0 };
                        lo = lo.min(v);
                        hi = hi.max(v);
                        sum += v as u32;
                        n += 1;
                    }
                }
                let mut a = (sum / n.max(1)) as u8;
                if hi - lo <= MIN_CONTRAST {
                    // A flat block: light unless its neighbours say it lies
                    // inside a dark area.
                    a = lo / 2;
                    if bx > 0 && by > 0 {
                        let i = by * cols + bx;
                        let around = (avg[i - cols] as u32
                            + 2 * avg[i - 1] as u32
                            + avg[i - cols - 1] as u32)
                            / 4;
                        if (lo as u32) < around {
                            a = around as u8;
                        }
                    }
                }
                avg[by * cols + bx] = a;
            }
        }
        let mut thresholds = [0u8; MAX_BLOCKS];
        for by in 0..rows {
            for bx in 0..cols {
                let (mut sum, mut n) = (0u32, 0u32);
                for y in by.saturating_sub(2)..(by + 3).min(rows) {
                    for x in bx.saturating_sub(2)..(bx + 3).min(cols) {
                        sum += avg[y * cols + x] as u32;
                        n += 1;
                    }
                }
                thresholds[by * cols + bx] = (sum / n) as u8;
            }
        }
        LocalThreshold {
            thresholds,
            block,
            cols,
            negated,
        }
    }

    fn get(&self, x: usize, y: usize) -> u8 {
        self.thresholds[y / self.block * self.cols + x / self.block]
    }
}

#[derive(Clone, Copy)]
enum Threshold<'a> {
    /// Dark below this value.
    Global(u8),
    /// Dark at or below the block's value.
    Local(&'a LocalThreshold),
}

/// A thresholded view of an image, optionally turned by quarter turns and
/// with dark and light swapped.
#[derive(Clone, Copy)]
pub(crate) struct Binary<'a> {
    img: &'a ImageView<'a>,
    threshold: Threshold<'a>,
    /// Quarter turns clockwise.
    turns: u8,
    inverted: bool,
}

impl<'a> Binary<'a> {
    /// Thresholds `img` with Otsu's method over its histogram.
    pub(crate) fn new(img: &'a ImageView<'a>) -> Result<Self, DecodeError> {
        let mut hist = [0u32; 256];
        // Every pixel up to about a million, then a regular subsample.
        let step = (img.width() * img.height() / 1_000_000).max(1);
        let mut i = 0;
        let total = img.width() * img.height();
        while i < total {
            hist[img.get(i % img.width(), i / img.width()) as usize] += 1;
            i += step;
        }
        let lo = hist.iter().position(|&c| c > 0).unwrap_or(0);
        let hi = hist.iter().rposition(|&c| c > 0).unwrap_or(0);
        if hi - lo < MIN_CONTRAST as usize {
            return Err(DecodeError::NotFound);
        }
        let n: f64 = hist.iter().map(|&c| c as f64).sum();
        let sum: f64 = hist
            .iter()
            .enumerate()
            .map(|(v, &c)| v as f64 * c as f64)
            .sum();
        let (mut w0, mut sum0, mut best, mut threshold) = (0f64, 0f64, -1f64, lo + 1);
        for (t, &c) in hist.iter().enumerate().take(hi) {
            w0 += c as f64;
            sum0 += t as f64 * c as f64;
            let w1 = n - w0;
            if w0 == 0.0 || w1 == 0.0 {
                continue;
            }
            let d = sum0 / w0 - (sum - sum0) / w1;
            let between = w0 * w1 * d * d;
            if between > best {
                best = between;
                threshold = t + 1;
            }
        }
        Ok(Binary {
            img,
            threshold: Threshold::Global(threshold as u8),
            turns: 0,
            inverted: false,
        })
    }

    /// Thresholds `img` with per-block thresholds.
    pub(crate) fn local(img: &'a ImageView<'a>, t: &'a LocalThreshold) -> Self {
        Binary {
            img,
            threshold: Threshold::Local(t),
            turns: 0,
            inverted: false,
        }
    }

    /// The same image turned `turns` quarter turns clockwise.
    pub(crate) fn turned(self, turns: u8) -> Self {
        Binary {
            turns: turns % 4,
            ..self
        }
    }

    pub(crate) fn width(&self) -> usize {
        if self.turns.is_multiple_of(2) {
            self.img.width()
        } else {
            self.img.height()
        }
    }

    pub(crate) fn height(&self) -> usize {
        if self.turns.is_multiple_of(2) {
            self.img.height()
        } else {
            self.img.width()
        }
    }

    pub(crate) fn dark(&self, x: usize, y: usize) -> bool {
        let (w, h) = (self.img.width(), self.img.height());
        let (ix, iy) = match self.turns {
            0 => (x, y),
            1 => (y, h - 1 - x),
            2 => (w - 1 - x, h - 1 - y),
            _ => (w - 1 - y, x),
        };
        let v = self.img.get(ix, iy);
        let dark = match self.threshold {
            Threshold::Global(t) => v < t,
            Threshold::Local(t) => (v ^ if t.negated { 0xFF } else { 0 }) <= t.get(ix, iy),
        };
        dark != self.inverted
    }

    /// The pixel containing point (`x`, `y`); outside the image is light.
    pub(crate) fn dark_at(&self, x: f32, y: f32) -> bool {
        x >= 0.0
            && y >= 0.0
            && (x as usize) < self.width()
            && (y as usize) < self.height()
            && self.dark(x as usize, y as usize)
    }

    /// The bounding box of the dark pixels inside `r`.
    pub(crate) fn bounding_box_within(&self, r: Rect) -> Option<Rect> {
        let dark_row = |y: usize| (r.left..=r.right).any(|x| self.dark(x, y));
        let top = (r.top..=r.bottom).find(|&y| dark_row(y))?;
        let bottom = (r.top..=r.bottom).rev().find(|&y| dark_row(y))?;
        let dark_col = |x: usize| (top..=bottom).any(|y| self.dark(x, y));
        let left = (r.left..=r.right).find(|&x| dark_col(x))?;
        let right = (r.left..=r.right).rev().find(|&x| dark_col(x))?;
        Some(Rect {
            left,
            top,
            right,
            bottom,
        })
    }

    /// The bounding box of the dark pixels.
    pub(crate) fn bounding_box(&self) -> Option<Rect> {
        let (w, h) = (self.width(), self.height());
        let top = (0..h).find(|&y| (0..w).any(|x| self.dark(x, y)))?;
        let bottom = (0..h).rev().find(|&y| (0..w).any(|x| self.dark(x, y)))?;
        let left = (0..w).find(|&x| (top..=bottom).any(|y| self.dark(x, y)))?;
        let right = (0..w)
            .rev()
            .find(|&x| (top..=bottom).any(|y| self.dark(x, y)))?;
        Some(Rect {
            left,
            top,
            right,
            bottom,
        })
    }

    /// Runs along row `y` from `x0` to `x1` (inclusive), from the first dark
    /// pixel to the last. Returns the count and the x of the first dark pixel.
    pub(crate) fn row_runs(
        &self,
        y: usize,
        x0: usize,
        x1: usize,
        runs: &mut [u16; MAX_RUNS],
    ) -> (usize, usize) {
        runs_along(|i| self.dark(x0 + i, y), x1 + 1 - x0, runs, x0)
    }

    /// Runs along column `x` from `y0` to `y1` (inclusive), like `row_runs`.
    pub(crate) fn col_runs(
        &self,
        x: usize,
        y0: usize,
        y1: usize,
        runs: &mut [u16; MAX_RUNS],
    ) -> (usize, usize) {
        runs_along(|i| self.dark(x, y0 + i), y1 + 1 - y0, runs, y0)
    }

    /// Samples a `cols` × `rows` grid of modules of size `mx` × `my` whose
    /// top left corner is (`x0`, `y0`), at the module centres.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sample(
        &self,
        x0: f32,
        y0: f32,
        mx: f32,
        my: f32,
        cols: usize,
        rows: usize,
        grid: &mut [bool],
    ) -> Result<(), DecodeError> {
        let cells = grid.get_mut(..cols * rows).ok_or(DecodeError::NotFound)?;
        for (i, cell) in cells.iter_mut().enumerate() {
            let (c, r) = (i % cols, i / cols);
            *cell = self.dark_at(x0 + (c as f32 + 0.5) * mx, y0 + (r as f32 + 0.5) * my);
        }
        Ok(())
    }
}

impl Binary<'_> {
    /// Like `sample`, but keeps a sampled row only when it differs from the
    /// row kept before it, for symbols whose rows span several modules
    /// (PDF417, stacked DataBar). Returns the number of rows kept.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sample_distinct_rows(
        &self,
        x0: f32,
        y0: f32,
        mx: f32,
        my: f32,
        cols: usize,
        rows: usize,
        grid: &mut [bool],
    ) -> Result<usize, DecodeError> {
        let mut kept = 0;
        for r in 0..rows {
            let start = kept * cols;
            let row = grid
                .get_mut(start..start + cols)
                .ok_or(DecodeError::NotFound)?;
            let y = y0 + (r as f32 + 0.5) * my;
            for (c, cell) in row.iter_mut().enumerate() {
                *cell = self.dark_at(x0 + (c as f32 + 0.5) * mx, y);
            }
            if kept == 0 || grid[start - cols..start] != grid[start..start + cols] {
                kept += 1;
            }
        }
        Ok(kept)
    }
}

/// A projective map between two quadrilaterals (after ZXing's
/// PerspectiveTransform), used to sample a module grid from a symbol seen at
/// an angle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Perspective {
    a: [f64; 9],
}

impl Perspective {
    fn square_to_quad(q: [(f32, f32); 4]) -> Option<Self> {
        let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = q.map(|(x, y)| (x as f64, y as f64));
        let dx3 = x0 - x1 + x2 - x3;
        let dy3 = y0 - y1 + y2 - y3;
        if dx3 == 0.0 && dy3 == 0.0 {
            return Some(Perspective {
                a: [x1 - x0, y1 - y0, 0.0, x2 - x1, y2 - y1, 0.0, x0, y0, 1.0],
            });
        }
        let (dx1, dx2, dy1, dy2) = (x1 - x2, x3 - x2, y1 - y2, y3 - y2);
        let den = dx1 * dy2 - dx2 * dy1;
        if den == 0.0 {
            return None;
        }
        let a13 = (dx3 * dy2 - dx2 * dy3) / den;
        let a23 = (dx1 * dy3 - dx3 * dy1) / den;
        Some(Perspective {
            a: [
                x1 - x0 + a13 * x1,
                y1 - y0 + a13 * y1,
                a13,
                x3 - x0 + a23 * x3,
                y3 - y0 + a23 * y3,
                a23,
                x0,
                y0,
                1.0,
            ],
        })
    }

    fn adjoint(&self) -> Self {
        let [a11, a12, a13, a21, a22, a23, a31, a32, a33] = self.a;
        Perspective {
            a: [
                a22 * a33 - a23 * a32,
                a23 * a31 - a21 * a33,
                a21 * a32 - a22 * a31,
                a13 * a32 - a12 * a33,
                a11 * a33 - a13 * a31,
                a12 * a31 - a11 * a32,
                a12 * a23 - a13 * a22,
                a13 * a21 - a11 * a23,
                a11 * a22 - a12 * a21,
            ],
        }
        .transposed()
    }

    fn transposed(&self) -> Self {
        let a = self.a;
        Perspective {
            a: [a[0], a[3], a[6], a[1], a[4], a[7], a[2], a[5], a[8]],
        }
    }

    fn times(&self, o: &Self) -> Self {
        let (a, b) = (self.a, o.a);
        let mut c = [0f64; 9];
        for r in 0..3 {
            for col in 0..3 {
                c[r * 3 + col] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + col]).sum();
            }
        }
        Perspective { a: c }
    }

    /// The map taking corners `from` to `to`, both in order top left, top
    /// right, bottom right, bottom left.
    pub(crate) fn quad_to_quad(from: [(f32, f32); 4], to: [(f32, f32); 4]) -> Option<Self> {
        let q2s = Self::square_to_quad(from)?.adjoint();
        let s2q = Self::square_to_quad(to)?;
        Some(q2s.times(&s2q))
    }

    /// The map that best takes each of `from` to the same index of `to`
    /// (least squares over the projective equations, with both point sets
    /// shifted and scaled to unit size first so the system is well
    /// conditioned). Needs at least 4 pairs.
    pub(crate) fn fit(from: &[(f32, f32)], to: &[(f32, f32)]) -> Option<Self> {
        let n = from.len().min(to.len());
        if n < 4 {
            return None;
        }
        let norm = |pts: &[(f32, f32)]| {
            let (mut mx, mut my) = (0f64, 0f64);
            for p in &pts[..n] {
                mx += p.0 as f64;
                my += p.1 as f64;
            }
            let (mx, my) = (mx / n as f64, my / n as f64);
            let mut d = 0f64;
            for p in &pts[..n] {
                d += (p.0 as f64 - mx).abs() + (p.1 as f64 - my).abs();
            }
            let s = if d > 0.0 { 2.0 * n as f64 / d } else { 1.0 };
            (mx, my, s)
        };
        let (fx, fy, fs) = norm(from);
        let (tx, ty, ts) = norm(to);
        // Normal equations A^T A h = A^T b for h = (h11 h12 h13 h21 h22 h23 h31 h32).
        let mut m = [[0f64; 9]; 8];
        for i in 0..n {
            let (x, y) = ((from[i].0 as f64 - fx) * fs, (from[i].1 as f64 - fy) * fs);
            let (u, v) = ((to[i].0 as f64 - tx) * ts, (to[i].1 as f64 - ty) * ts);
            for (row, rhs) in [
                ([x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y], u),
                ([0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y], v),
            ] {
                for r in 0..8 {
                    for c in 0..8 {
                        m[r][c] += row[r] * row[c];
                    }
                    m[r][8] += row[r] * rhs;
                }
            }
        }
        // Gaussian elimination with partial pivoting.
        for col in 0..8 {
            let piv = (col..8).max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))?;
            if m[piv][col].abs() < 1e-12 {
                return None;
            }
            m.swap(col, piv);
            for r in 0..8 {
                if r != col {
                    let f = m[r][col] / m[col][col];
                    for c in col..9 {
                        m[r][c] -= f * m[col][c];
                    }
                }
            }
        }
        let h: [f64; 8] = core::array::from_fn(|i| m[i][8] / m[i][i]);
        // Undo the normalisation: T = N_to^-1 · H · N_from, written for row
        // vectors as below.
        let nf = Perspective {
            a: [fs, 0.0, 0.0, 0.0, fs, 0.0, -fx * fs, -fy * fs, 1.0],
        };
        let hm = Perspective {
            a: [h[0], h[3], h[6], h[1], h[4], h[7], h[2], h[5], 1.0],
        };
        let nt_inv = Perspective {
            a: [1.0 / ts, 0.0, 0.0, 0.0, 1.0 / ts, 0.0, tx, ty, 1.0],
        };
        Some(nf.times(&hm).times(&nt_inv))
    }

    /// Maps point (`x`, `y`).
    pub(crate) fn map(&self, x: f32, y: f32) -> (f32, f32) {
        let [a11, a12, a13, a21, a22, a23, a31, a32, a33] = self.a;
        let (x, y) = (x as f64, y as f64);
        let den = a13 * x + a23 * y + a33;
        (
            ((a11 * x + a21 * y + a31) / den) as f32,
            ((a12 * x + a22 * y + a32) / den) as f32,
        )
    }
}

impl Binary<'_> {
    /// Samples a `cols` × `rows` module grid through `t`, which maps module
    /// coordinates (the grid's top left corner at (0, 0)) to pixels.
    pub(crate) fn sample_mapped(
        &self,
        t: &Perspective,
        cols: usize,
        rows: usize,
        grid: &mut [bool],
    ) -> Result<(), DecodeError> {
        self.sample_mapped_at(t, cols, rows, (0.0, 0.0), grid)
    }

    /// Like `sample_mapped`, at `offset` (in modules) from the module centres.
    pub(crate) fn sample_mapped_at(
        &self,
        t: &Perspective,
        cols: usize,
        rows: usize,
        offset: (f32, f32),
        grid: &mut [bool],
    ) -> Result<(), DecodeError> {
        let cells = grid.get_mut(..cols * rows).ok_or(DecodeError::NotFound)?;
        let (ox, oy) = (offset.0 + 0.5, offset.1 + 0.5);
        for (i, cell) in cells.iter_mut().enumerate() {
            let (x, y) = t.map((i % cols) as f32 + ox, (i / cols) as f32 + oy);
            *cell = self.dark_at(x, y);
        }
        Ok(())
    }
}

/// Runs of a concentric pattern through (`x`, `y`) along direction
/// (`dx`, `dy`): the dark run containing the point is run `N / 2`, and the
/// runs on either side alternate light and dark outwards. A run longer than
/// `max` pixels fails. Returns the run lengths and how far the middle of the
/// centre run lies from the point, in steps along the direction.
pub(crate) fn cross_check<const N: usize>(
    bin: &Binary,
    x: usize,
    y: usize,
    dx: isize,
    dy: isize,
    max: u16,
) -> Option<([u16; N], f32)> {
    if !bin.dark(x, y) {
        return None;
    }
    let c = N / 2;
    let mut counts = [0u16; N];
    counts[c] = 1;
    let mut centre = [0u16; 2];
    for (k, side) in [-1isize, 1].into_iter().enumerate() {
        let (mut px, mut py) = (x as isize, y as isize);
        let mut idx = c;
        let mut colour = true;
        loop {
            px += side * dx;
            py += side * dy;
            if px < 0 || py < 0 || px as usize >= bin.width() || py as usize >= bin.height() {
                // The outermost run may end at the image edge.
                if idx == if side < 0 { 0 } else { N - 1 } {
                    break;
                }
                return None;
            }
            if bin.dark(px as usize, py as usize) == colour {
                counts[idx] += 1;
                if idx == c {
                    centre[k] += 1;
                }
                if counts[idx] > max {
                    return None;
                }
            } else {
                if idx == if side < 0 { 0 } else { N - 1 } {
                    break;
                }
                idx = if side < 0 { idx - 1 } else { idx + 1 };
                colour = !colour;
                counts[idx] = 1;
            }
        }
    }
    Some((counts, (centre[1] as f32 - centre[0] as f32) / 2.0))
}

/// The module size if `counts` match `pattern` (widths in modules): every
/// run within half a module per module of its expected width.
pub(crate) fn pattern_module(counts: &[u16], pattern: &[u16]) -> Option<f32> {
    let total: u32 = counts.iter().map(|&c| c as u32).sum();
    let modules: u32 = pattern.iter().map(|&p| p as u32).sum();
    let m = total as f32 / modules as f32;
    if m < 0.75 {
        return None;
    }
    let ok = counts
        .iter()
        .zip(pattern)
        .all(|(&c, &p)| (c as f32 - p as f32 * m).abs() <= 0.5 * m * p as f32 + 0.5);
    ok.then_some(m)
}

fn runs_along(
    dark: impl Fn(usize) -> bool,
    len: usize,
    runs: &mut [u16; MAX_RUNS],
    origin: usize,
) -> (usize, usize) {
    let Some(start) = (0..len).find(|&i| dark(i)) else {
        return (0, origin);
    };
    let end = (0..len).rev().find(|&i| dark(i)).unwrap_or(start) + 1;
    let mut n = 0;
    let mut i = start;
    while i < end {
        let d = dark(i);
        let s = i;
        while i < end && dark(i) == d {
            i += 1;
        }
        if n == MAX_RUNS {
            return (0, origin);
        }
        runs[n] = (i - s).min(u16::MAX as usize) as u16;
        n += 1;
    }
    (n, origin + start)
}

/// Square root (`f32::sqrt` needs `std`): a bit-level first guess refined by
/// Newton's method.
pub(crate) fn sqrt(v: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    let mut x = f32::from_bits((v.to_bits() >> 1) + 0x1FC0_0000);
    for _ in 0..4 {
        x = 0.5 * (x + v / x);
    }
    x
}

/// A point in pixels or modules.
pub(crate) type Point = (f32, f32);

pub(crate) fn dist(a: Point, b: Point) -> f32 {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    sqrt(dx * dx + dy * dy)
}

/// Fits a line through `pts` (total least squares). Returns a point on it
/// and its direction.
pub(crate) fn fit_line(pts: &[Point]) -> Option<(Point, Point)> {
    if pts.len() < 3 {
        return None;
    }
    let n = pts.len() as f32;
    let mx = pts.iter().map(|p| p.0).sum::<f32>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f32>() / n;
    let (mut sxx, mut sxy, mut syy) = (0f32, 0f32, 0f32);
    for p in pts {
        let (dx, dy) = (p.0 - mx, p.1 - my);
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    // Principal direction of the 2 × 2 covariance.
    let tr = sxx + syy;
    let det = sxx * syy - sxy * sxy;
    let l = tr / 2.0 + sqrt((tr * tr / 4.0 - det).max(0.0));
    let (dx, dy) = if sxy.abs() > 1e-6 {
        (l - syy, sxy)
    } else if sxx >= syy {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    };
    let len = sqrt(dx * dx + dy * dy);
    Some(((mx, my), (dx / len, dy / len)))
}

pub(crate) fn intersect(a: (Point, Point), b: (Point, Point)) -> Option<Point> {
    let ((px, py), (dx, dy)) = a;
    let ((qx, qy), (ex, ey)) = b;
    let den = dx * ey - dy * ex;
    if den.abs() < 1e-6 {
        return None;
    }
    let t = ((qx - px) * ey - (qy - py) * ex) / den;
    Some((px + t * dx, py + t * dy))
}

/// Rounds a non-negative value to the nearest integer.
pub(crate) fn round(v: f32) -> usize {
    (v + 0.5) as usize
}

/// The number of modules `runs` most likely spans. The narrowest elements
/// give a first module size (the runs up to 1.6 times the narrowest, which
/// absorbs a pixel of edge error), then the count near it whose module size
/// fits best is chosen. The fit uses the sums of neighbouring runs (edge to
/// similar edge, as zxing-cpp does), which cancel the bars coming out wider
/// or narrower than the spaces after thresholding.
pub(crate) fn module_count(runs: &[u16]) -> Option<usize> {
    let total: u32 = runs.iter().map(|&r| r as u32).sum();
    let n = runs.len();
    let min = *runs.iter().min()? as f32;
    let (mut sum, mut cnt) = (0f32, 0f32);
    for &r in runs {
        if (r as f32) <= 1.6 * min {
            sum += r as f32;
            cnt += 1.0;
        }
    }
    let estimate = total as f32 / (sum / cnt);
    let lo = ((0.6 * estimate) as usize).max(n);
    let hi = ((1.5 * estimate) as usize + 1).min(total as usize);
    let pairs = (n - 1).max(1) as f32;
    let err = |k: usize| {
        let scale = k as f32 / total as f32;
        let mut err = 0f32;
        for pair in runs.windows(2) {
            let m = (pair[0] + pair[1]) as f32 * scale;
            let d = if m < 1.5 {
                2.0 - m
            } else {
                m - round(m) as f32
            };
            err += d * d;
        }
        err / pairs
    };
    let argmin = |a: usize, b: usize| {
        (a.max(lo)..=b.min(hi))
            .map(|k| (err(k), k))
            .fold((f32::MAX, 0), |m, e| if e.0 < m.0 { e } else { m })
    };
    let (mut best, mut k) = argmin(lo, hi);
    if best >= 0.08 {
        return None;
    }
    // A multiple of the module size (one module read as 1.5 or 2) can fit
    // nearly as well; the count it divides then wins.
    for div in [2.0, 1.5] {
        let c = k as f32 / div;
        let (e, k2) = argmin((c - 2.0).max(0.0) as usize, (c + 2.0) as usize);
        if k2 > 0 && e <= best * 1.3 + 0.005 {
            (best, k) = (e, k2);
        }
    }
    Some(k)
}

/// The mean amount by which the bars of `runs` (every other run, starting
/// with the first) exceed whole modules of size `m`.
pub(crate) fn bar_bias(runs: &[u16], m: f32) -> f32 {
    let (mut excess, mut bars) = (0f32, 0f32);
    for &r in runs.iter().step_by(2) {
        excess += r as f32 - round(r as f32 / m).max(1) as f32 * m;
        bars += 1.0;
    }
    excess / bars.max(1.0)
}

/// Fits a module grid to `runs` (starting and ending with a bar, the first
/// at pixel `origin`) spanning `k` modules. The module size comes from the
/// sums of neighbouring runs and the grid position from the bar centres,
/// neither of which moves when thresholding makes bars wider or narrower.
/// Returns the module size and the x of the first bar's left edge.
pub(crate) fn fit_modules(runs: &[u16], origin: usize, k: usize) -> Option<(f32, f32)> {
    let mut modules = [0u8; MAX_RUNS];
    let mut cells = [false; MAX_LINEAR_MODULES];
    runs_to_modules(runs, k, &mut cells)?;
    // Module count of each run, read back from the converted cells.
    let mut at = 0;
    for (i, slot) in modules.iter_mut().enumerate().take(runs.len()) {
        let start = at;
        while at < k && cells[at] == (i % 2 == 0) {
            at += 1;
        }
        *slot = (at - start).min(255) as u8;
    }
    let (mut px, mut mods) = (0f32, 0f32);
    for i in 0..runs.len().saturating_sub(1) {
        px += (runs[i] + runs[i + 1]) as f32;
        mods += (modules[i] + modules[i + 1]) as f32;
    }
    if mods == 0.0 {
        return None;
    }
    let m = px / mods;
    let (mut sum, mut bars, mut pos, mut p) = (0f32, 0f32, origin as f32, 0f32);
    for (i, &r) in runs.iter().enumerate() {
        if i % 2 == 0 {
            sum += pos + r as f32 / 2.0 - (p + modules[i] as f32 / 2.0) * m;
            bars += 1.0;
        }
        pos += r as f32;
        p += modules[i] as f32;
    }
    Some((m, sum / bars))
}

/// Converts `runs` (starting with a dark one) spanning `k` modules into
/// modules. The mean amount by which bars exceed whole modules is taken off
/// the bars and given to the spaces, then the run edges are rounded. Returns
/// the module count.
pub(crate) fn runs_to_modules(runs: &[u16], k: usize, modules: &mut [bool]) -> Option<usize> {
    let total: u32 = runs.iter().map(|&r| r as u32).sum();
    let m = total as f32 / k as f32;
    let bias = bar_bias(runs, m);
    let mut pos = 0f32;
    let mut at = 0usize;
    for (i, &r) in runs.iter().enumerate() {
        let bar = i % 2 == 0;
        pos += r as f32 + if bar { -bias } else { bias };
        let edge = round(pos.max(0.0) / m).max(at + 1);
        modules.get_mut(at..edge)?.fill(bar);
        at = edge;
    }
    Some(at)
}

/// The area of the most barcode-like row segment and the rows above and
/// below it that keep at least a third of its colour changes: where a
/// stacked or 4-state symbol is, apart from the rest of the image.
/// Segments are runs between separators (runs over 5 times wider than the
/// ones around them).
// The loop runs one past the last run to close the final segment.
#[allow(clippy::needless_range_loop)]
pub(crate) fn barcode_region(bin: &Binary) -> Option<Rect> {
    let h = bin.height();
    let mut runs = [0u16; MAX_RUNS];
    // (runs, y, x start, x end)
    let mut best = (0usize, 0usize, 0usize, 0usize);
    for y in (0..h).step_by((h / 64).max(1)) {
        let (n, first_dark) = all_runs(bin, y, &mut runs);
        let dark = |i: usize| i.is_multiple_of(2) == first_dark;
        let gap = |i: usize| {
            if i == 0 || i + 1 == n {
                return !dark(i);
            }
            let near = runs[i.saturating_sub(4)..i]
                .iter()
                .chain(&runs[i + 1..(i + 5).min(n)]);
            let (sum, cnt) = near.fold((0u32, 0u32), |(s, c), &r| (s + r as u32, c + 1));
            runs[i] as u32 * cnt > 5 * sum
        };
        let (mut start, mut x, mut seg_x) = (None, 0usize, 0usize);
        for i in 0..=n {
            if i == n || gap(i) {
                if let Some(a) = start.take() {
                    let count = i - a;
                    if count > best.0 {
                        best = (count, y, seg_x, x);
                    }
                }
            } else if start.is_none() && dark(i) {
                start = Some(i);
                seg_x = x;
            }
            if i < n {
                x += runs[i] as usize;
            }
        }
    }
    let (count, y, x0, x1) = best;
    if count < 20 || x1 <= x0 {
        return None;
    }
    let changes = |y: usize| {
        (x0 + 1..x1)
            .filter(|&x| bin.dark(x, y) != bin.dark(x - 1, y))
            .count()
    };
    let keep = |y: usize| changes(y) * 3 >= count;
    let (mut top, mut bottom) = (y, y);
    while top > 0 && keep(top - 1) {
        top -= 1;
    }
    while bottom + 1 < h && keep(bottom + 1) {
        bottom += 1;
    }
    bin.bounding_box_within(Rect {
        left: x0,
        top,
        right: x1 - 1,
        bottom,
    })
}

/// Runs `read` on `img` thresholded globally, locally, and locally after
/// negation (light-on-dark symbols), each in the four quarter turns, until
/// one decodes. Other errors than [`DecodeError::NotFound`] are kept and
/// reported if nothing decodes.
pub(crate) fn each_view(
    img: &ImageView,
    mut read: impl FnMut(&Binary) -> Result<Decoded, DecodeError>,
) -> Result<Decoded, DecodeError> {
    let mut error = DecodeError::NotFound;
    let keep = |r: Result<Decoded, DecodeError>, error: &mut DecodeError| match r {
        Ok(d) => Some(Ok(d)),
        Err(e @ DecodeError::BufferTooSmall) => Some(Err(e)),
        Err(DecodeError::NotFound) => None,
        Err(e) => {
            *error = e;
            None
        }
    };
    let global = Binary::new(img)?;
    for turns in 0..4 {
        if let Some(r) = keep(read(&global.turned(turns)), &mut error) {
            return r;
        }
    }
    for negated in [false, true] {
        let t = LocalThreshold::new(img, negated);
        let local = Binary::local(img, &t);
        for turns in 0..4 {
            if let Some(r) = keep(read(&local.turned(turns)), &mut error) {
                return r;
            }
        }
    }
    Err(error)
}

/// A linear symbology for the image readers: its module decoder and the
/// number of runs (bars and spaces, from the first bar to the last) a symbol
/// can have, so row segments of other lengths are skipped.
pub(crate) struct Linear {
    pub(crate) decode: ModuleDecoder,
    pub(crate) runs: (usize, usize),
}

/// Decodes a linear symbol: first as a pure image (rows across the bounding
/// box of the dark pixels), then by scanning rows across the whole image
/// with a global and a local threshold, dark on light and light on dark,
/// horizontally and vertically.
pub(crate) fn decode_linear(
    img: &ImageView,
    out: &mut [u8],
    sym: &Linear,
) -> Result<Decoded, DecodeError> {
    let global = Binary::new(img)?;
    let mut error = DecodeError::NotFound;
    let note = |r: Result<Decoded, DecodeError>, error: &mut DecodeError| match r {
        Ok(d) => Some(Ok(d)),
        Err(DecodeError::BufferTooSmall) => Some(Err(DecodeError::BufferTooSmall)),
        Err(DecodeError::NotFound) => None,
        Err(e) => {
            *error = e;
            None
        }
    };
    if let Some(r) = note(pure_linear(&global, out, sym), &mut error) {
        return r;
    }
    let local = LocalThreshold::new(img, false);
    for bin in [Binary::local(img, &local), global] {
        for turns in [0, 1] {
            if let Some(r) = note(scan_linear(&bin.turned(turns), out, sym), &mut error) {
                return r;
            }
        }
    }
    let negated = LocalThreshold::new(img, true);
    for turns in [0, 1] {
        let bin = Binary::local(img, &negated).turned(turns);
        if let Some(r) = note(scan_linear(&bin, out, sym), &mut error) {
            return r;
        }
    }
    Err(error)
}

/// Tries `decode` on `modules` forwards and reversed.
fn try_both_ways(
    modules: &mut [bool],
    out: &mut [u8],
    sym: &Linear,
) -> Result<Decoded, DecodeError> {
    let symbol = Encoded::Linear {
        len: modules.len(),
        height: 1,
    };
    let mut error = DecodeError::NotFound;
    for reversed in [false, true] {
        if reversed {
            modules.reverse();
        }
        match (sym.decode)(symbol, modules, out) {
            Ok(d) => return Ok(d),
            Err(DecodeError::NotFound) => {}
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// Converts `seg` (runs starting and ending with a bar) to modules and tries
/// `decode` both ways.
fn decode_runs(
    seg: &[u16],
    modules: &mut [bool; MAX_LINEAR_MODULES],
    out: &mut [u8],
    sym: &Linear,
) -> Result<Decoded, DecodeError> {
    let k = module_count(seg).ok_or(DecodeError::NotFound)?;
    let len = runs_to_modules(seg, k, modules).ok_or(DecodeError::NotFound)?;
    try_both_ways(&mut modules[..len], out, sym)
}

/// Rows across the bounding box of the dark pixels. Each row is tried whole
/// and, split at light gaps wider than 7 narrow elements (quiet zones inside
/// an ITF-14 bearer box, for example), in parts.
fn pure_linear(bin: &Binary, out: &mut [u8], sym: &Linear) -> Result<Decoded, DecodeError> {
    let bbox = bin.bounding_box().ok_or(DecodeError::NotFound)?;
    let mut runs = [0u16; MAX_RUNS];
    let mut modules = [false; MAX_LINEAR_MODULES];
    let mut error = DecodeError::NotFound;
    for frac in [5, 4, 6, 3, 7, 2, 8, 1, 9] {
        let y = bbox.top + bbox.height() * frac / 10;
        let (n, _) = bin.row_runs(y, bbox.left, bbox.right, &mut runs);
        if n < 3 {
            continue;
        }
        let narrow = *runs[..n].iter().min().unwrap_or(&1) as u32;
        // The whole row first, then the parts between wide light gaps.
        let mut parts = [(0usize, n); 64];
        let mut count = 1;
        let mut start = 0;
        for i in (1..n).step_by(2) {
            if runs[i] as u32 > 7 * narrow && count < parts.len() - 1 {
                parts[count] = (start, i);
                count += 1;
                start = i + 1;
            }
        }
        if count > 1 {
            parts[count] = (start, n);
            count += 1;
        }
        for &(a, b) in &parts[..count] {
            if b - a < 3 {
                continue;
            }
            match decode_runs(&runs[a..b], &mut modules, out, sym) {
                Ok(d) => return Ok(d),
                Err(DecodeError::NotFound) => {}
                Err(e @ DecodeError::BufferTooSmall) => return Err(e),
                Err(e) => error = e,
            }
        }
    }
    Err(error)
}

/// All runs of row `y`, whatever colour the row starts with. Returns the
/// count and whether the first run is dark.
pub(crate) fn all_runs(bin: &Binary, y: usize, runs: &mut [u16; MAX_RUNS]) -> (usize, bool) {
    let w = bin.width();
    let first = bin.dark(0, y);
    let (mut n, mut x) = (0, 0);
    while x < w && n < MAX_RUNS {
        let d = bin.dark(x, y);
        let s = x;
        while x < w && bin.dark(x, y) == d {
            x += 1;
        }
        runs[n] = (x - s).min(u16::MAX as usize) as u16;
        n += 1;
    }
    (n, first)
}

/// Tries `seg` (runs starting and ending with a bar) whole, then in parts
/// split at light runs wider than 7 of its narrowest elements (the quiet
/// zones inside an ITF-14 bearer box).
fn decode_segment(
    seg: &[u16],
    modules: &mut [bool; MAX_LINEAR_MODULES],
    out: &mut [u8],
    sym: &Linear,
    error: &mut DecodeError,
) -> Option<Result<Decoded, DecodeError>> {
    let mut attempt = |part: &[u16], error: &mut DecodeError| {
        if !(sym.runs.0..=sym.runs.1).contains(&part.len()) {
            return None;
        }
        match decode_runs(part, modules, out, sym) {
            Ok(d) => Some(Ok(d)),
            Err(DecodeError::NotFound) => None,
            Err(e @ DecodeError::BufferTooSmall) => Some(Err(e)),
            Err(e) => {
                *error = e;
                None
            }
        }
    };
    if let Some(r) = attempt(seg, error) {
        return Some(r);
    }
    let narrow = *seg.iter().min()? as u32;
    let mut start = 0;
    let mut split = false;
    for i in (1..seg.len()).step_by(2) {
        if seg[i] as u32 > 7 * narrow {
            if let Some(r) = attempt(&seg[start..i], error) {
                return Some(r);
            }
            start = i + 1;
            split = true;
        }
    }
    if split {
        return attempt(&seg[start..], error);
    }
    None
}

/// Decodes the candidate symbols on row `y`: runs between separators,
/// trimmed to start and end with a bar. A separator is a run more than
/// `ratio` times wider than the runs around it: a quiet zone, or a dark area
/// beside the margin of a light-on-dark symbol. Ratios 5 and 10 are tried,
/// since DataBar has light elements 8 modules wide.
fn decode_row(
    bin: &Binary,
    y: usize,
    runs: &mut [u16; MAX_RUNS],
    modules: &mut [bool; MAX_LINEAR_MODULES],
    out: &mut [u8],
    sym: &Linear,
    error: &mut DecodeError,
) -> Option<Result<Decoded, DecodeError>> {
    let (n, first_dark) = all_runs(bin, y, runs);
    let dark = |i: usize| i.is_multiple_of(2) == first_dark;
    for ratio in [5, 10] {
        let is_gap = |i: usize| {
            if i == 0 || i + 1 == n {
                return !dark(i);
            }
            let near = runs[i.saturating_sub(4)..i]
                .iter()
                .chain(&runs[i + 1..(i + 5).min(n)]);
            let (sum, cnt) = near.fold((0u32, 0u32), |(s, c), &r| (s + r as u32, c + 1));
            runs[i] as u32 * cnt > ratio * sum
        };
        let mut start = None;
        for i in 0..=n {
            if i == n || is_gap(i) {
                if let Some(a) = start.take() {
                    // Runs a..e, trimmed to end with a bar.
                    let e = if dark(i - 1) { i } else { i - 1 };
                    if e > a
                        && let Some(r) = decode_segment(&runs[a..e], modules, out, sym, error)
                    {
                        return Some(r);
                    }
                }
            } else if start.is_none() && dark(i) {
                start = Some(i);
            }
        }
    }
    None
}

/// Scans rows from the middle of `bin` outwards. A result counts once two
/// rows give the same data, as zxing requires, so noise that happens to
/// decode on one row is not reported.
fn scan_linear(bin: &Binary, out: &mut [u8], sym: &Linear) -> Result<Decoded, DecodeError> {
    let h = bin.height();
    // zxing's spacing when trying harder: a long symbol tilted by some
    // degrees is crossed whole only by a narrow band of rows.
    let step = (h / 256).max(1);
    let mut runs = [0u16; MAX_RUNS];
    let mut modules = [false; MAX_LINEAR_MODULES];
    let mut tmp = [0u8; 1024];
    let mut error = DecodeError::NotFound;
    let mut found: Option<Decoded> = None;
    let rows = h / step;
    let mut i = 0;
    let mut checks = [0usize; 4];
    let mut pending = 0;
    while i < rows || pending > 0 {
        let y = if pending > 0 {
            pending -= 1;
            checks[pending]
        } else {
            let k = i.div_ceil(2) * step;
            i += 1;
            if i % 2 == 0 {
                h / 2 + k
            } else {
                (h / 2).wrapping_sub(k)
            }
        };
        if y >= h {
            continue;
        }
        let dst: &mut [u8] = if found.is_some() { &mut tmp } else { out };
        match decode_row(bin, y, &mut runs, &mut modules, dst, sym, &mut error) {
            Some(Ok(d)) => match found {
                None => {
                    found = Some(d);
                    // Check the rows just around this one first.
                    checks = [y + 1, y.wrapping_sub(1), y + 2, y.wrapping_sub(2)];
                    pending = 4;
                }
                Some(f) => {
                    if f.identifier == d.identifier
                        && out[..f.len] == tmp[..d.len.min(tmp.len())]
                        && f.len == d.len
                    {
                        return Ok(f);
                    }
                    if d.len <= tmp.len() {
                        out[..d.len].copy_from_slice(&tmp[..d.len]);
                        found = Some(d);
                    }
                }
            },
            Some(Err(e)) => return Err(e),
            None => {}
        }
    }
    Err(error)
}

/// Implements [`ImageDecoder`](super::decode::ImageDecoder) for linear
/// symbologies with [`decode_linear`] and their module decoder.
macro_rules! linear_image_decoder {
    ($($t:ty => $runs:expr),* $(,)?) => {
        $(
            impl $crate::common::decode::ImageDecoder for $t {
                fn decode_image(
                    image: &$crate::common::decode::ImageView<'_>,
                    out: &mut [u8],
                ) -> Result<$crate::common::decode::Decoded, $crate::common::decode::DecodeError> {
                    $crate::common::scan::decode_linear(
                        image,
                        out,
                        &$crate::common::scan::Linear {
                            decode: <$t as $crate::common::decode::BarcodeDecoder>::decode_into,
                            runs: $runs,
                        },
                    )
                }
            }
        )*
    };
}
pub(crate) use linear_image_decoder;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn test_perspective_maps_corners() {
        let from = [(3.5, 3.5), (30.5, 3.5), (27.5, 27.5), (3.5, 30.5)];
        let to = [(100.0, 50.0), (180.0, 70.0), (160.0, 140.0), (85.0, 130.0)];
        let t = Perspective::quad_to_quad(from, to).unwrap();
        for (f, e) in from.iter().zip(to) {
            let (x, y) = t.map(f.0, f.1);
            assert!(
                (x - e.0).abs() < 1e-3 && (y - e.1).abs() < 1e-3,
                "{f:?} -> {x},{y}, want {e:?}"
            );
        }
    }

    #[test]
    fn test_perspective_fit_recovers_map() {
        let from = [(3.5, 3.5), (30.5, 3.5), (27.5, 27.5), (3.5, 30.5)];
        let to = [(100.0, 50.0), (180.0, 70.0), (160.0, 140.0), (85.0, 130.0)];
        let t = Perspective::quad_to_quad(from, to).unwrap();
        let src: [(f32, f32); 9] =
            core::array::from_fn(|i| ((i % 3) as f32 * 13.0, (i / 3) as f32 * 11.0 + 2.0));
        let dst = src.map(|(x, y)| t.map(x, y));
        let f = Perspective::fit(&src, &dst).unwrap();
        for (x, y) in [(0.0, 0.0), (17.0, 9.0), (40.0, 40.0)] {
            let (a, b) = (t.map(x, y), f.map(x, y));
            assert!(
                (a.0 - b.0).abs() < 1e-2 && (a.1 - b.1).abs() < 1e-2,
                "{a:?} {b:?}"
            );
        }
    }

    #[test]
    fn test_sqrt() {
        for v in [0.25f32, 1.0, 2.0, 9.0, 1234.5, 1e6] {
            let r = sqrt(v);
            assert!((r * r - v).abs() <= v * 1e-5, "{v}");
        }
    }

    /// Renders `modules` (`width` × `height`) as a grayscale image with
    /// `scale` pixels per module (fractional scales blend edge pixels) and a
    /// light border of `quiet` modules.
    pub(crate) fn render(
        modules: &[bool],
        width: usize,
        height: usize,
        scale: f32,
        quiet: usize,
        px: &mut [u8],
    ) -> (usize, usize) {
        let w = ((width + 2 * quiet) as f32 * scale) as usize;
        let h = ((height + 2 * quiet) as f32 * scale) as usize;
        for y in 0..h {
            for x in 0..w {
                // Coverage of the pixel by dark modules, sampled 4 × 4.
                let mut dark = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let mx = (x as f32 + (sx as f32 + 0.5) / 4.0) / scale;
                        let my = (y as f32 + (sy as f32 + 0.5) / 4.0) / scale;
                        let (mx, my) = (mx as usize, my as usize);
                        if mx >= quiet
                            && my >= quiet
                            && mx - quiet < width
                            && my - quiet < height
                            && modules[(my - quiet) * width + mx - quiet]
                        {
                            dark += 1;
                        }
                    }
                }
                px[y * w + x] = (255 - dark * 255 / 16) as u8;
            }
        }
        (w, h)
    }

    /// Encodes `input`, renders it at `scale` and checks that the image
    /// decodes to the same result as the modules.
    pub(crate) fn check_image<T>(input: &str, scale: f32)
    where
        T: crate::common::traits::BarcodeEncoder<Input = str>
            + crate::common::decode::BarcodeDecoder
            + crate::common::decode::ImageDecoder,
    {
        static_check::<T>(input, scale, 10);
    }

    fn static_check<T>(input: &str, scale: f32, quiet: usize)
    where
        T: crate::common::traits::BarcodeEncoder<Input = str>
            + crate::common::decode::BarcodeDecoder
            + crate::common::decode::ImageDecoder,
    {
        let mut buf = [false; 160 * 160];
        let mut grid = [false; 160 * 160];
        let r = T::encode_into(input, &mut buf).unwrap();
        let (w, h) = match r {
            Encoded::Linear { len, .. } => {
                for y in 0..15 {
                    grid[y * len..(y + 1) * len].copy_from_slice(&buf[..len]);
                }
                (len, 15)
            }
            Encoded::Matrix { width, height } => {
                grid[..width * height].copy_from_slice(&buf[..width * height]);
                (width, height)
            }
        };
        let mut expected = [0u8; 256];
        let e = T::decode_into(r, &buf, &mut expected).unwrap();
        let mut px = [255u8; 700 * 700];
        let (iw, ih) = render(&grid, w, h, scale, quiet, &mut px);
        let img = ImageView::new(&px, iw, ih).unwrap();
        let mut out = [0u8; 256];
        let d = T::decode_image(&img, &mut out).unwrap_or_else(|e| {
            panic!(
                "{} {input} at scale {scale}: {e:?}",
                core::any::type_name::<T>()
            )
        });
        assert_eq!(
            &out[..d.len],
            &expected[..e.len],
            "{input} at scale {scale}"
        );
        assert_eq!(d.identifier, e.identifier);
    }

    #[test]
    fn test_linear_images() {
        use crate::ean_upc::{addon::*, ean8::Ean8, ean13::Ean13, upca::UpcA, upce::UpcE};
        use crate::gs1::databar::{DataBar, DataBarLimited};
        use crate::gs1::databar_expanded::DataBarExpanded;
        use crate::gs1::gs1_128::Gs1_128;
        use crate::linear::{
            codabar::Codabar, code39::Code39, code93::Code93, code128::Code128, itf::*,
        };
        for scale in [1.0, 2.0, 2.5, 3.0, 4.3] {
            check_image::<Ean13>("5901234123457", scale);
            check_image::<UpcA>("036000291452", scale);
            check_image::<Ean8>("96385074", scale);
            check_image::<UpcE>("01234565", scale);
            check_image::<Ean2>("53", scale);
            check_image::<Ean5>("52495", scale);
            check_image::<Code128>("Code 128 0123456789", scale);
            check_image::<Gs1_128>("(01)12345678901231(10)ABC123", scale);
            check_image::<Code39>("CODE 39", scale);
            check_image::<Code93>("CODE 93", scale);
            check_image::<Codabar>("40156", scale);
            check_image::<Itf>("12345678", scale);
            check_image::<Itf14>("1234567890123", scale);
            check_image::<DataBar>("0123456789012", scale);
            check_image::<DataBarLimited>("0123456789012", scale);
            check_image::<DataBarExpanded>("(01)98898765432106(3202)012345(15)991231", scale);
        }
    }

    #[test]
    fn test_matrix_images() {
        use crate::gs1::databar::{DataBarStacked, DataBarStackedOmni};
        use crate::gs1::databar_expanded::DataBarExpandedStacked;
        use crate::postal::{imb::Imb, rm4scc::Rm4scc};
        use crate::twod::aztec::{Aztec, Gs1Aztec};
        use crate::twod::datamatrix::{DataMatrix, Gs1DataMatrix};
        use crate::twod::pdf417::Pdf417;
        use crate::twod::qrcode::{Gs1QrCode, QrCode};
        for scale in [1.0, 2.0, 2.5, 3.0] {
            check_image::<QrCode>("HELLO WORLD", scale);
            check_image::<QrCode>(
                "https://example.com/a/longer/path?with=query&and=more 0123456789",
                scale,
            );
            check_image::<Gs1QrCode>("(01)12345678901231(10)ABC", scale);
            check_image::<DataMatrix>("Hello DM", scale);
            check_image::<DataMatrix>(
                "A longer Data Matrix text with several regions 0123456789",
                scale,
            );
            check_image::<Gs1DataMatrix>("(01)12345678901231(10)ABC", scale);
            check_image::<Aztec>("Aztec", scale);
            check_image::<Aztec>(
                "A full-range Aztec Code with enough text for five layers or so, 0123456789",
                scale,
            );
            check_image::<Gs1Aztec>("(01)12345678901231(10)ABC", scale);
            check_image::<Pdf417>("PDF417 image test", scale);
            check_image::<DataBarStacked>("0123456789012", scale);
            check_image::<DataBarStackedOmni>("0123456789012", scale);
            check_image::<DataBarExpandedStacked>(
                "(01)98898765432106(3202)012345(15)991231",
                scale,
            );
            check_image::<Imb>("01234567094987654321-01234", scale);
            check_image::<Rm4scc>("SN34RD1A", scale);
        }
    }

    #[test]
    fn test_module_count_and_conversion() {
        // EAN-like widths at 3 px per module, with one pixel of edge error.
        let runs = [3u16, 4, 2, 9, 6, 3, 12, 3, 3];
        let k = module_count(&runs).unwrap();
        assert_eq!(k, 15);
        let mut m = [false; 32];
        let n = runs_to_modules(&runs, k, &mut m).unwrap();
        assert_eq!(n, 15);
        assert_eq!(
            &m[..n],
            &[
                true, false, true, false, false, false, true, true, false, true, true, true, true,
                false, true
            ]
        );
    }
}
