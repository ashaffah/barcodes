//! QR Code detection in images, after ZXing's FinderPatternFinder and
//! Detector: finder patterns (1:1:3:1:1 across, cross-checked down and
//! across again) are collected over the whole image, the three that form the
//! symbol's corner give its size, the bottom-right alignment pattern is
//! located when the version has one, and a perspective transform samples the
//! modules. This finds rotated, tilted and moderately perspective-distorted
//! symbols among other content.
#![forbid(unsafe_code)]

use super::qrcode_decode::decode_qr;
use crate::common::decode::{DecodeError, Decoded};
use crate::common::scan::{
    Binary, MAX_RUNS, Perspective, all_runs, cross_check, pattern_module, round, sqrt,
};

const FINDER: [u16; 5] = [1, 1, 3, 1, 1];
const MAX_FINDERS: usize = 32;
/// Sample positions, in modules from the centre, tried when the data of a
/// symbol has too many errors at the centres.
const DAMAGED_SAMPLE_OFFSETS: [(f32, f32); 8] = [
    (-0.25, 0.0),
    (0.25, 0.0),
    (0.0, -0.25),
    (0.0, 0.25),
    (-0.25, -0.25),
    (0.25, -0.25),
    (-0.25, 0.25),
    (0.25, 0.25),
];

#[derive(Clone, Copy, Debug)]
struct Finder {
    x: f32,
    y: f32,
    module: f32,
    count: u32,
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    sqrt(dx * dx + dy * dy)
}

/// Confirms a finder centred near (`x`, `y`) by its runs down and across.
/// Returns the refined centre and module size.
fn confirm(bin: &Binary, x: f32, y: f32, module: f32) -> Option<(f32, f32, f32)> {
    let max = (module * 4.0 * 1.5 + 2.0) as u16;
    let (xi, yi) = (x as usize, y as usize);
    let (v, dy) = cross_check::<5>(bin, xi, yi, 0, 1, max)?;
    let mv = pattern_module(&v, &FINDER)?;
    let y = yi as f32 + 0.5 + dy;
    let (h, dx) = cross_check::<5>(bin, xi, y as usize, 1, 0, max)?;
    let mh = pattern_module(&h, &FINDER)?;
    let x = xi as f32 + 0.5 + dx;
    // The diagonal rules out patterns that only look right across and down.
    let (d, _) = cross_check::<5>(bin, x as usize, y as usize, 1, 1, max)?;
    pattern_module(&d, &FINDER)?;
    if (mv - mh).abs() > 0.5 * mv.max(mh) {
        return None;
    }
    Some((x, y, (mv + mh) / 2.0))
}

/// Finder pattern candidates across the image, merged when they coincide.
fn find_finders(bin: &Binary, out: &mut [Finder; MAX_FINDERS]) -> usize {
    let mut n = 0;
    let mut runs = [0u16; MAX_RUNS];
    let h = bin.height();
    for y in (1..h).step_by(2) {
        let (count, first_dark) = all_runs(bin, y, &mut runs);
        let mut start = 0usize;
        for i in 0..count {
            let dark = (i % 2 == 0) == first_dark;
            if dark && i + 5 <= count {
                let w = &runs[i..i + 5];
                if let Some(m) = pattern_module(w, &FINDER) {
                    let cx = start as f32 + (w[0] + w[1]) as f32 + w[2] as f32 / 2.0;
                    if let Some((x, y, m)) = confirm(bin, cx, y as f32 + 0.5, m) {
                        let near = out[..n].iter_mut().find(|f| {
                            (f.x - x).abs() <= f.module * 2.0 && (f.y - y).abs() <= f.module * 2.0
                        });
                        match near {
                            Some(f) => {
                                let c = f.count as f32;
                                f.x = (f.x * c + x) / (c + 1.0);
                                f.y = (f.y * c + y) / (c + 1.0);
                                f.module = (f.module * c + m) / (c + 1.0);
                                f.count += 1;
                            }
                            None if n < MAX_FINDERS => {
                                out[n] = Finder {
                                    x,
                                    y,
                                    module: m,
                                    count: 1,
                                };
                                n += 1;
                            }
                            None => {}
                        }
                    }
                }
            }
            start += runs[i] as usize;
        }
    }
    n
}

/// Alignment pattern candidates (a dark module in a light ring in a dark
/// ring) within `radius` pixels of `est`, nearest first. Data modules can
/// look the same, so the caller tries each.
fn find_alignments(
    bin: &Binary,
    est: (f32, f32),
    module: f32,
    radius: f32,
    found: &mut [(f32, f32); 8],
) -> usize {
    let max = (module * 2.0 + 2.0) as u16;
    let x0 = (est.0 - radius).max(0.0) as usize;
    let x1 = ((est.0 + radius).max(0.0) as usize).min(bin.width() - 1);
    let y0 = (est.1 - radius).max(0.0) as usize;
    let y1 = ((est.1 + radius).max(0.0) as usize).min(bin.height() - 1);
    // Only the light ring and the centre are measured: the outer dark ring
    // merges with any dark modules next to it.
    let fits = |c: &[u16; 3]| {
        pattern_module(c, &[1, 1, 1]).is_some_and(|m| (m - module).abs() <= 0.6 * module)
    };
    let mut n = 0;
    let mut dists = [f32::MAX; 8];
    for y in y0..=y1 {
        for x in x0..=x1 {
            // The first pixel of each dark run only.
            if !bin.dark(x, y) || (x > 0 && bin.dark(x - 1, y)) {
                continue;
            }
            let Some((hc, dx)) = cross_check::<3>(bin, x, y, 1, 0, max) else {
                continue;
            };
            if !fits(&hc) {
                continue;
            }
            let cx = x as f32 + 0.5 + dx;
            let Some((vc, dy)) = cross_check::<3>(bin, cx as usize, y, 0, 1, max) else {
                continue;
            };
            if !fits(&vc) {
                continue;
            }
            let p = (cx, y as f32 + 0.5 + dy);
            if found[..n].iter().any(|q| dist(*q, p) < module) {
                continue;
            }
            let d = dist(p, est);
            // Keep the 8 nearest, sorted.
            let mut i = n.min(7);
            if n == 8 && d >= dists[7] {
                continue;
            }
            while i > 0 && dists[i - 1] > d {
                found[i] = found[i - 1];
                dists[i] = dists[i - 1];
                i -= 1;
            }
            found[i] = p;
            dists[i] = d;
            n = (n + 1).min(8);
        }
    }
    n
}

/// Distance in pixels from `from` (inside a finder's dark centre) to the
/// third colour change walking towards `to`: the outer edge of the finder,
/// 3.5 modules from its centre along that line.
fn edge_distance(bin: &Binary, from: (f32, f32), to: (f32, f32)) -> Option<f32> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let steps = dx.abs().max(dy.abs());
    if steps < 1.0 {
        return None;
    }
    let (sx, sy) = (dx / steps, dy / steps);
    let mut colour = true;
    let mut changes = 0;
    let mut k = 0f32;
    while k < steps {
        let (x, y) = (from.0 + sx * k, from.1 + sy * k);
        if bin.dark_at(x, y) != colour {
            colour = !colour;
            changes += 1;
            if changes == 3 {
                return Some(dist(from, (x, y)));
            }
        }
        k += 1.0;
    }
    None
}

/// Module size along the line between finder centres `a` and `b` (ZXing's
/// calculateModuleSize): each finder spans 7 modules along any line through
/// its centre, measured both ways from both finders.
fn module_between(bin: &Binary, a: (f32, f32), b: (f32, f32)) -> Option<f32> {
    let away = |p: (f32, f32), q: (f32, f32)| (2.0 * p.0 - q.0, 2.0 * p.1 - q.1);
    let sa = edge_distance(bin, a, b)? + edge_distance(bin, a, away(a, b))?;
    let sb = edge_distance(bin, b, a)? + edge_distance(bin, b, away(b, a))?;
    Some((sa + sb) / 14.0)
}

/// Samples and decodes the symbol whose finder centres are `tl`, `tr` and
/// `bl` with `dim` modules per side. The fourth corner is the bottom-right
/// alignment pattern: each candidate near its expected place is tried,
/// nearest first, then the corner of the parallelogram (exact for a symbol
/// seen head-on). With `retry_damaged`, data with too many errors is sampled
/// again off-centre.
#[allow(clippy::too_many_arguments)]
fn sample_and_decode(
    bin: &Binary,
    tl: (f32, f32),
    tr: (f32, f32),
    bl: (f32, f32),
    module: f32,
    dim: usize,
    retry_damaged: bool,
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    let d = dim as f32;
    let br_guess = (tr.0 - tl.0 + bl.0, tr.1 - tl.1 + bl.1);
    let mut corners = [(br_guess, d - 3.5); 9];
    let mut count = 0;
    if dim >= 25 {
        // The bottom-right alignment pattern's centre is 6.5 modules from
        // the bottom and right edges.
        let k = 1.0 - 3.0 / (d - 7.0);
        let est = (
            tl.0 + k * (br_guess.0 - tl.0),
            tl.1 + k * (br_guess.1 - tl.1),
        );
        let mut found = [(0f32, 0f32); 8];
        let n = find_alignments(bin, est, module, 12.0 * module, &mut found);
        for &p in &found[..n] {
            corners[count] = (p, d - 6.5);
            count += 1;
        }
    }
    corners[count] = (br_guess, d - 3.5);
    count += 1;
    // Without a usable alignment pattern the parallelogram corner can be off
    // under perspective; for small symbols, nearby corners are tried too.
    let mut nearby = [(br_guess, d - 3.5); 49];
    let extra = if dim <= 45 {
        let (ux, uy) = ((tr.0 - tl.0) / (d - 7.0), (tr.1 - tl.1) / (d - 7.0));
        let (vx, vy) = ((bl.0 - tl.0) / (d - 7.0), (bl.1 - tl.1) / (d - 7.0));
        let mut k = 0;
        for i in -3i32..=3 {
            for j in -3i32..=3 {
                if i != 0 || j != 0 {
                    let (fi, fj) = (i as f32, j as f32);
                    nearby[k] = (
                        (
                            br_guess.0 + fi * ux + fj * vx,
                            br_guess.1 + fi * uy + fj * vy,
                        ),
                        d - 3.5,
                    );
                    k += 1;
                }
            }
        }
        k
    } else {
        0
    };
    let mut grid = [false; 177 * 177];
    let mut error = DecodeError::NotFound;
    // The first mapping whose format information read but whose data did not correct.
    let mut damaged = None;
    for &(br, br_mod) in corners[..count].iter().chain(&nearby[..extra]) {
        let t = Perspective::quad_to_quad(
            [(3.5, 3.5), (d - 3.5, 3.5), (br_mod, br_mod), (3.5, d - 3.5)],
            [tl, tr, br, bl],
        )
        .ok_or(DecodeError::NotFound)?;
        bin.sample_mapped(&t, dim, dim, &mut grid)?;
        match decode_qr(&grid[..dim * dim], dim, out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(e) => {
                if retry_damaged && e == DecodeError::TooManyErrors && damaged.is_none() {
                    damaged = Some(t);
                }
                error = e;
            }
        }
    }
    // Dark modules hidden under a logo read light at their centre, but the logo's own ink
    // can cover part of them. Off-centre samples then read some of them dark, which can
    // bring the errors back within what Reed-Solomon corrects; it still checks the result.
    if let Some(t) = damaged {
        for offset in DAMAGED_SAMPLE_OFFSETS {
            bin.sample_mapped_at(&t, dim, dim, offset, &mut grid)?;
            match decode_qr(&grid[..dim * dim], dim, out) {
                Ok(d) => return Ok(d),
                Err(e @ DecodeError::BufferTooSmall) => return Err(e),
                Err(_) => {}
            }
        }
    }
    Err(error)
}

/// Finds and decodes a QR Code anywhere in `bin`.
pub(super) fn detect_qr(bin: &Binary, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut finders = [Finder {
        x: 0.0,
        y: 0.0,
        module: 0.0,
        count: 0,
    }; MAX_FINDERS];
    let n = find_finders(bin, &mut finders);
    if n < 3 {
        return Err(DecodeError::NotFound);
    }
    // Most confirmed first.
    let f = &mut finders[..n];
    f.sort_unstable_by_key(|x| core::cmp::Reverse(x.count));
    let k = n.min(12);
    let mut error = DecodeError::NotFound;
    // Triples of similar module size forming a right isosceles triangle,
    // best fitting first.
    let mut triples = [(0f32, 0usize, 0usize, 0usize); 220];
    let mut t = 0;
    for a in 0..k {
        for b in a + 1..k {
            for c in b + 1..k {
                let (fa, fb, fc) = (f[a], f[b], f[c]);
                let ms = [fa.module, fb.module, fc.module];
                let (lo, hi) = (
                    ms.iter().cloned().fold(f32::MAX, f32::min),
                    ms.iter().cloned().fold(0.0, f32::max),
                );
                if hi > 1.5 * lo {
                    continue;
                }
                let mut d = [
                    dist((fa.x, fa.y), (fb.x, fb.y)),
                    dist((fb.x, fb.y), (fc.x, fc.y)),
                    dist((fa.x, fa.y), (fc.x, fc.y)),
                ];
                d.sort_unstable_by(|x, y| x.total_cmp(y));
                let (s1, s2, long) = (d[0], d[1], d[2]);
                // At least the 21-module symbol: 14 modules between centres.
                if s1 < 10.0 * lo {
                    continue;
                }
                let shape =
                    (s2 - s1).abs() / s2 + (long * long - s1 * s1 - s2 * s2).abs() / (long * long);
                if shape < 0.5 && t < triples.len() {
                    triples[t] = (shape, a, b, c);
                    t += 1;
                }
            }
        }
    }
    let triples = &mut triples[..t];
    triples.sort_unstable_by(|x, y| x.0.total_cmp(&y.0));
    for (i, &(_, a, b, c)) in triples.iter().take(6).enumerate() {
        let p = [f[a], f[b], f[c]];
        let pt = |i: usize| (p[i].x, p[i].y);
        // The top-left finder is opposite the longest side.
        let d01 = dist(pt(0), pt(1));
        let d12 = dist(pt(1), pt(2));
        let d02 = dist(pt(0), pt(2));
        let (mut a, b, mut c) = if d12 >= d01 && d12 >= d02 {
            (pt(1), pt(0), pt(2))
        } else if d02 >= d01 && d02 >= d12 {
            (pt(0), pt(1), pt(2))
        } else {
            (pt(0), pt(2), pt(1))
        };
        // Order so that a is bottom left and c top right (image y is down).
        if (c.0 - b.0) * (a.1 - b.1) - (c.1 - b.1) * (a.0 - b.0) < 0.0 {
            core::mem::swap(&mut a, &mut c);
        }
        let (bl, tl, tr) = (a, b, c);
        // Module size along the symbol's sides; the finders' own runs were
        // measured across the image axes, too wide for a rotated symbol.
        let module = match (module_between(bin, tl, tr), module_between(bin, tl, bl)) {
            (Some(x), Some(y)) => (x + y) / 2.0,
            _ => (p[0].module + p[1].module + p[2].module) / 3.0,
        };
        let modules = (dist(tl, tr) + dist(tl, bl)) / 2.0 / module;
        let est = round(modules) + 7;
        // Dimensions are 4v + 17; try the nearest ones.
        let v = round((est as f32 - 17.0) / 4.0);
        for (j, v) in [v, v + 1, v.saturating_sub(1)].into_iter().enumerate() {
            if !(1..=40).contains(&v) {
                continue;
            }
            // Off-centre sampling only for the best fitting triple at its estimated size:
            // the other candidates are mostly wrong, and retrying each of them doubled the
            // time spent on unreadable images.
            let retry_damaged = i == 0 && j == 0;
            match sample_and_decode(bin, tl, tr, bl, module, 4 * v + 17, retry_damaged, out) {
                Ok(d) => return Ok(d),
                Err(e @ DecodeError::BufferTooSmall) => return Err(e),
                Err(DecodeError::NotFound) => {}
                Err(e) => error = e,
            }
        }
    }
    Err(error)
}
