//! Shared steps for decoding from grayscale images: thresholding, run
//! lengths, module size estimation and grid sampling.
//!
//! The current readers expect a "pure" image, as zxing-cpp calls it: one
//! upright symbol, dark on a light background, such as a generated or
//! scanned label. Each symbology measures its module size from a pattern of
//! its own, samples the modules and hands them to its module decoder.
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

/// An image with a global threshold: a pixel darker than it is dark.
pub(crate) struct Binary<'a> {
    img: &'a ImageView<'a>,
    threshold: u8,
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
            threshold: threshold as u8,
        })
    }

    pub(crate) fn width(&self) -> usize {
        self.img.width()
    }

    pub(crate) fn height(&self) -> usize {
        self.img.height()
    }

    pub(crate) fn dark(&self, x: usize, y: usize) -> bool {
        self.img.get(x, y) < self.threshold
    }

    /// The pixel containing point (`x`, `y`); outside the image is light.
    pub(crate) fn dark_at(&self, x: f32, y: f32) -> bool {
        x >= 0.0
            && y >= 0.0
            && (x as usize) < self.width()
            && (y as usize) < self.height()
            && self.dark(x as usize, y as usize)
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

/// Decodes a linear symbol by reading rows across its bounding box. Each row
/// is tried whole and, split at light gaps wider than 7 narrow elements
/// (quiet zones inside an ITF-14 bearer box, for example), in parts; forwards
/// and reversed.
pub(crate) fn decode_linear(
    img: &ImageView,
    out: &mut [u8],
    decode: ModuleDecoder,
) -> Result<Decoded, DecodeError> {
    let bin = Binary::new(img)?;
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
            if runs[i] as u32 > 7 * narrow && count < parts.len() {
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
            let seg = &runs[a..b];
            if seg.len() < 3 {
                continue;
            }
            let Some(k) = module_count(seg) else { continue };
            let Some(len) = runs_to_modules(seg, k, &mut modules) else {
                continue;
            };
            let symbol = Encoded::Linear { len, height: 1 };
            for reversed in [false, true] {
                if reversed {
                    modules[..len].reverse();
                }
                match decode(symbol, &modules[..len], out) {
                    Ok(d) => return Ok(d),
                    Err(DecodeError::NotFound) => {}
                    Err(DecodeError::BufferTooSmall) => return Err(DecodeError::BufferTooSmall),
                    Err(e) => error = e,
                }
            }
        }
    }
    Err(error)
}

/// Implements [`ImageDecoder`](super::decode::ImageDecoder) for linear
/// symbologies with [`decode_linear`] and their module decoder.
macro_rules! linear_image_decoder {
    ($($t:ty),* $(,)?) => {
        $(
            impl $crate::common::decode::ImageDecoder for $t {
                fn decode_image(
                    image: &$crate::common::decode::ImageView<'_>,
                    out: &mut [u8],
                ) -> Result<$crate::common::decode::Decoded, $crate::common::decode::DecodeError> {
                    $crate::common::scan::decode_linear(
                        image,
                        out,
                        <$t as $crate::common::decode::BarcodeDecoder>::decode_into,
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
