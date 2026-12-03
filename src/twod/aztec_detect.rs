//! Aztec Code detection in images. The bull's-eye is found by its
//! concentric runs (cross-checked down, across and diagonally), rays from
//! its centre trace the inner edge of a dark ring (radius 4 in compact
//! symbols, 6 in full-range ones), straight lines fitted to the four sides
//! of that square give its corners, the orientation marks fix which corner
//! is which, and a perspective transform samples the whole symbol for the
//! module decoder. This finds rotated and moderately tilted symbols among
//! other content.
#![forbid(unsafe_code)]

use super::aztec_decode::decode_aztec;
use crate::common::decode::{DecodeError, Decoded};
use crate::common::scan::{
    Binary, MAX_RUNS, Perspective, all_runs, cross_check, pattern_module, sqrt,
};
use crate::common::types::Encoded;

const RING: [u16; 7] = [1; 7];
const MAX_CENTRES: usize = 16;
const RAYS: usize = 180;
/// Grid sampled around a full-range centre: 32 layers plus a margin.
const FULL_HALF: usize = 77;
/// Grid sampled around a compact centre: 4 layers plus a margin.
const COMPACT_HALF: usize = 15;

type Point = (f32, f32);

fn dist(a: Point, b: Point) -> f32 {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    sqrt(dx * dx + dy * dy)
}

/// Bull's-eye centres across the image with their module size along the
/// image axes, merged when they coincide.
fn find_centres(bin: &Binary, out: &mut [(Point, f32); MAX_CENTRES]) -> usize {
    let mut n = 0;
    let mut scores = [0f32; MAX_CENTRES];
    let mut runs = [0u16; MAX_RUNS];
    for y in (1..bin.height()).step_by(2) {
        let (count, first_dark) = all_runs(bin, y, &mut runs);
        let mut start = 0usize;
        for i in 0..count {
            let light = (i % 2 == 0) != first_dark;
            if light && i + 7 <= count && pattern_module(&runs[i..i + 7], &RING).is_some() {
                let cx = start
                    + runs[i..i + 3].iter().map(|&r| r as usize).sum::<usize>()
                    + runs[i + 3] as usize / 2;
                if let Some((p, m, score)) = confirm(bin, cx, y) {
                    // Of candidates close together keep the most even one.
                    match out[..n].iter().position(|c| dist(c.0, p) < 3.0 * c.1) {
                        Some(k) if score < scores[k] => {
                            out[k] = (p, m);
                            scores[k] = score;
                        }
                        Some(_) => {}
                        None if n < MAX_CENTRES => {
                            out[n] = (p, m);
                            scores[n] = score;
                            n += 1;
                        }
                        None => {}
                    }
                }
            }
            start += runs[i] as usize;
        }
    }
    n
}

/// Confirms a bull's-eye at (`x`, `y`) down, across and diagonally. The
/// centre is refined down and across a few times: off-centre lines cross a
/// rotated ring unevenly, so one pass can stop short.
fn confirm(bin: &Binary, x: usize, y: usize) -> Option<(Point, f32, f32)> {
    let max = u16::MAX;
    let (mut xc, mut yc) = (x as f32 + 0.5, y as f32 + 0.5);
    let (mut mv, mut mh) = (0.0, 0.0);
    for _ in 0..3 {
        let (v, dy) = cross_check::<7>(bin, xc as usize, yc as usize, 0, 1, max)?;
        mv = pattern_module(&v, &RING)?;
        yc = (yc as usize) as f32 + 0.5 + dy;
        let (h, dx) = cross_check::<7>(bin, xc as usize, yc as usize, 1, 0, max)?;
        mh = pattern_module(&h, &RING)?;
        xc = (xc as usize) as f32 + 0.5 + dx;
    }
    let (d1, _) = cross_check::<7>(bin, xc as usize, yc as usize, 1, 1, max)?;
    let (d2, _) = cross_check::<7>(bin, xc as usize, yc as usize, 1, -1, max)?;
    pattern_module(&d1, &RING)?;
    pattern_module(&d2, &RING)?;
    if (mv - mh).abs() > 0.5 * mv.max(mh) {
        return None;
    }
    // How unevenly the rings were crossed: near the true centre all four
    // lines see runs of equal width.
    let spread = |c: &[u16; 7]| {
        let mean = c.iter().map(|&x| x as f32).sum::<f32>() / 7.0;
        c.iter().map(|&x| (x as f32 - mean).abs()).sum::<f32>() / mean
    };
    let score = spread(&d1) + spread(&d2);
    Some(((xc, yc), (mv + mh) / 2.0, score))
}

/// Distances from `c` along direction (`ux`, `uy`) to the first colour
/// changes (up to 8), starting inside the dark centre module. Returns them
/// and how many were found before `limit`.
fn ray_changes(bin: &Binary, c: Point, ux: f32, uy: f32, limit: f32) -> ([f32; 8], usize) {
    let mut changes = [0f32; 8];
    let mut n = 0;
    let mut colour = true;
    let mut t = 0f32;
    while t < limit && n < 8 {
        if bin.dark_at(c.0 + ux * t, c.1 + uy * t) != colour {
            colour = !colour;
            changes[n] = t;
            n += 1;
        }
        t += 0.5;
    }
    (changes, n)
}

/// Fits a line through `pts` (total least squares). Returns a point on it
/// and its direction.
fn fit_line(pts: &[Point]) -> Option<(Point, Point)> {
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

fn intersect(a: (Point, Point), b: (Point, Point)) -> Option<Point> {
    let ((px, py), (dx, dy)) = a;
    let ((qx, qy), (ex, ey)) = b;
    let den = dx * ey - dy * ex;
    if den.abs() < 1e-6 {
        return None;
    }
    let t = ((qx - px) * ey - (qy - py) * ex) / den;
    Some((px + t * dx, py + t * dy))
}

/// The four corners, clockwise, of the square traced by `pts` around `c`:
/// rough corners from the farthest points, then the intersections of lines
/// fitted to the points along each side.
fn square_corners(c: Point, pts: &[Point]) -> Option<[Point; 4]> {
    let far = |from: Point| {
        pts.iter()
            .copied()
            .fold((from, 0f32), |b, p| {
                if dist(p, from) > b.1 {
                    (p, dist(p, from))
                } else {
                    b
                }
            })
            .0
    };
    let c1 = far(c);
    let c3 = far(c1);
    let side = |p: Point| (c3.0 - c1.0) * (p.1 - c1.1) - (c3.1 - c1.1) * (p.0 - c1.0);
    let pick = |sign: f32| {
        pts.iter()
            .copied()
            .fold((c1, 0f32), |b, p| {
                if side(p) * sign > b.1 {
                    (p, side(p) * sign)
                } else {
                    b
                }
            })
            .0
    };
    let (c2, c4) = (pick(1.0), pick(-1.0));
    // Clockwise in image coordinates (y down): c1, then the corner on the
    // right of the c1 -> c3 diagonal.
    let rough = [c1, c4, c3, c2];
    let mut lines = [((0f32, 0f32), (0f32, 0f32)); 4];
    let mut side_pts = [(0f32, 0f32); RAYS];
    for k in 0..4 {
        let (a, b) = (rough[k], rough[(k + 1) % 4]);
        let len = dist(a, b);
        let mut n = 0;
        for &p in pts {
            // Points close to the segment a-b, away from its ends.
            let (abx, aby) = ((b.0 - a.0) / len, (b.1 - a.1) / len);
            let t = (p.0 - a.0) * abx + (p.1 - a.1) * aby;
            let off = ((p.0 - a.0) * aby - (p.1 - a.1) * abx).abs();
            if t > 0.15 * len && t < 0.85 * len && off < 0.15 * len {
                side_pts[n] = p;
                n += 1;
            }
        }
        lines[k] = fit_line(&side_pts[..n])?;
    }
    let mut corners = [(0f32, 0f32); 4];
    for k in 0..4 {
        corners[k] = intersect(lines[(k + 3) % 4], lines[k])?;
    }
    Some(corners)
}

/// Orientation marks around the bull's-eye at `r` modules from the centre
/// module (relative module coordinates) and whether each is dark.
fn marks(r: i32) -> [((i32, i32), bool); 12] {
    [
        ((-r, -r), true),
        ((-r + 1, -r), true),
        ((-r, -r + 1), true),
        ((r, -r), true),
        ((r - 1, -r), false),
        ((r, -r + 1), true),
        ((r, r), false),
        ((r, r - 1), true),
        ((r - 1, r), false),
        ((-r, r), false),
        ((-r + 1, r), false),
        ((-r, r - 1), false),
    ]
}

/// Detects and decodes around one bull's-eye centre: the rings are traced
/// once, the centre moved to the middle of the corners found, and traced
/// again from there. Compact and full-range are both tried, the more likely
/// first.
fn decode_at(bin: &Binary, c: Point, m: f32, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let first = trace(bin, c, m);
    let corners = first.compact.ok_or(DecodeError::NotFound)?;
    let mid = (
        corners.iter().map(|p| p.0).sum::<f32>() / 4.0,
        corners.iter().map(|p| p.1).sum::<f32>() / 4.0,
    );
    let mut error = DecodeError::NotFound;
    // The re-centred trace first, then the first one.
    for t in [trace(bin, mid, m), first] {
        // (full-range, ring traced, corners). Ring 4 exists in both kinds,
        // so a full-range symbol whose ring 6 was not traced is still tried.
        let order = if t.full_share >= 0.4 {
            [
                (true, 6, t.full),
                (false, 4, t.compact),
                (true, 4, t.compact),
            ]
        } else {
            [
                (false, 4, t.compact),
                (true, 6, t.full),
                (true, 4, t.compact),
            ]
        };
        for (full, ring, corners) in order {
            let Some(corners) = corners else { continue };
            match sample_and_decode(bin, full, ring, corners, out) {
                Ok(d) => return Ok(d),
                Err(e @ DecodeError::BufferTooSmall) => return Err(e),
                Err(DecodeError::NotFound) => {}
                Err(e) => error = e,
            }
        }
    }
    Err(error)
}

/// The bull's-eye traced around a centre.
struct Traced {
    /// Corners (clockwise) of the middle line of dark ring 4.
    compact: Option<[Point; 4]>,
    /// Corners of the middle line of dark ring 6, when rings 4 to 6 continue
    /// evenly on enough rays.
    full: Option<[Point; 4]>,
    /// Share of the rays on which they do. Compact symbols have data at
    /// radius 5, so few of their rays do.
    full_share: f32,
}

fn trace(bin: &Binary, c: Point, m: f32) -> Traced {
    let limit = 12.0 * m * 1.5;
    let mut inner4 = [(0f32, 0f32); RAYS];
    let mut inner6 = [(0f32, 0f32); RAYS];
    let (mut n4, mut n6) = (0, 0);
    // Rotate a unit vector by 2π / RAYS each step.
    let step = 2.0 * core::f32::consts::PI / RAYS as f32;
    let s2 = step * step;
    let (cs, sn) = (
        1.0 - s2 / 2.0 + s2 * s2 / 24.0,
        step - step * s2 / 6.0 + step * s2 * s2 / 120.0,
    );
    let (mut ux, mut uy) = (1f32, 0f32);
    for _ in 0..RAYS {
        let (t, found) = ray_changes(bin, c, ux, uy, limit);
        if found >= 5 {
            // t[3]..t[4] is dark ring 4 and t[5]..t[6] ring 6. Their middle
            // lines are used: thresholding moves both edges of a dark ring
            // outwards by the same amount, but not its middle. A ring that
            // runs into dark modules beyond it is not evenly wide.
            let w = (t[3] - t[1]) / 2.0;
            let even = |a: f32, b: f32| ((b - a) - w).abs() < 0.5 * w;
            if even(t[3], t[4]) {
                let r = (t[3] + t[4]) / 2.0;
                inner4[n4] = (c.0 + ux * r, c.1 + uy * r);
                n4 += 1;
                if found >= 7 && even(t[4], t[5]) && even(t[5], t[6]) {
                    let r = (t[5] + t[6]) / 2.0;
                    inner6[n6] = (c.0 + ux * r, c.1 + uy * r);
                    n6 += 1;
                }
            }
        }
        (ux, uy) = (ux * cs - uy * sn, ux * sn + uy * cs);
    }
    Traced {
        compact: (n4 >= RAYS / 3)
            .then(|| square_corners(c, &inner4[..n4]))
            .flatten(),
        full: (n6 >= RAYS / 4)
            .then(|| square_corners(c, &inner6[..n6]))
            .flatten(),
        full_share: n6 as f32 / RAYS as f32,
    }
}

/// Refines `t` (module coordinates relative to the centre module's top-left
/// corner to pixels) for a full-range symbol with its reference grid: lines
/// every 16 modules from the centre, both ways, alternating dark and light
/// with a dark module where they cross. Each crossing is looked for within
/// 1.5 modules of where `t` puts it, the transform is fitted to the crossings
/// found, and the search moves 16 modules further out.
fn refine_with_grid(bin: &Binary, t: Perspective) -> Perspective {
    let mut from = [(0f32, 0f32); 84];
    let mut to = [(0f32, 0f32); 84];
    // Points on ring 6 hold for the first transform, which was fitted to
    // the bull's-eye.
    let mut n = 0;
    for (x, y) in [(-5.5, -5.5), (6.5, -5.5), (6.5, 6.5), (-5.5, 6.5)] {
        from[n] = (x, y);
        to[n] = t.map(x, y);
        n += 1;
    }
    let mut t = t;
    for reach in 1..=4i32 {
        let before = n;
        for k in -reach..=reach {
            for l in -reach..=reach {
                if k.abs().max(l.abs()) != reach {
                    continue;
                }
                let (mx, my) = ((16 * k) as f32, (16 * l) as f32);
                // Every offset within about half a module of the crossing
                // scores the same, so the middle of the best ones is taken.
                let mut scores = [[0u8; 13]; 13];
                for i in -6..=6 {
                    for j in -6..=6 {
                        let (du, dv) = (i as f32 * 0.25, j as f32 * 0.25);
                        let mut score = 0;
                        for s in -4i32..=4 {
                            let expect = s % 2 == 0;
                            let (ax, ay) = t.map(mx + s as f32 + 0.5 + du, my + 0.5 + dv);
                            score += (bin.dark_at(ax, ay) == expect) as usize;
                            if s != 0 {
                                let (bx, by) = t.map(mx + 0.5 + du, my + s as f32 + 0.5 + dv);
                                score += (bin.dark_at(bx, by) == expect) as usize;
                            }
                        }
                        scores[(i + 6) as usize][(j + 6) as usize] = score as u8;
                    }
                }
                let top = scores.iter().flatten().copied().max().unwrap_or(0);
                let (mut su, mut sv, mut cnt) = (0f32, 0f32, 0f32);
                for (i, row) in scores.iter().enumerate() {
                    for (j, &sc) in row.iter().enumerate() {
                        if sc == top {
                            su += (i as f32 - 6.0) * 0.25;
                            sv += (j as f32 - 6.0) * 0.25;
                            cnt += 1.0;
                        }
                    }
                }
                let best = (top as usize, su / cnt, sv / cnt);
                if best.0 >= 16 && n < from.len() {
                    from[n] = (mx + 0.5, my + 0.5);
                    to[n] = t.map(mx + 0.5 + best.1, my + 0.5 + best.2);
                    n += 1;
                }
            }
        }
        if n == before {
            break;
        }
        if let Some(f) = Perspective::fit(&from[..n], &to[..n]) {
            t = f;
        }
    }
    t
}

/// Finds the orientation from the marks and decodes the symbol whose dark
/// ring `ring` has `corners`.
fn sample_and_decode(
    bin: &Binary,
    full: bool,
    ring: i32,
    corners: [Point; 4],
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    // The middle line of dark ring `ring`, relative to the centre module's
    // top-left corner, and the radius of the orientation marks.
    let edge = ring as f32 - 0.5;
    let r = if full { 7 } else { 5 };
    // Module coordinates relative to the centre module's top-left corner.
    let sq = [
        (-edge, -edge),
        (edge + 1.0, -edge),
        (edge + 1.0, edge + 1.0),
        (-edge, edge + 1.0),
    ];
    let mut best: Option<(usize, Perspective)> = None;
    for shift in 0..4 {
        let to = [
            corners[shift],
            corners[(shift + 1) % 4],
            corners[(shift + 2) % 4],
            corners[(shift + 3) % 4],
        ];
        let Some(t) = Perspective::quad_to_quad(sq, to) else {
            continue;
        };
        let score = marks(r)
            .iter()
            .filter(|((x, y), dark)| {
                let (px, py) = t.map(*x as f32 + 0.5, *y as f32 + 0.5);
                bin.dark_at(px, py) == *dark
            })
            .count();
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, t));
        }
    }
    let (score, t) = best.ok_or(DecodeError::NotFound)?;
    if score < 10 {
        return Err(DecodeError::NotFound);
    }
    let t = if full { refine_with_grid(bin, t) } else { t };
    let half = if full { FULL_HALF } else { COMPACT_HALF };
    let size = 2 * half + 1;
    let mut grid = [false; (2 * FULL_HALF + 1) * (2 * FULL_HALF + 1)];
    // Compact symbols have no reference grid to refine against, but are
    // small: slightly scaled and shifted grids are tried too, the decoder
    // judging. The unchanged grid comes first.
    let tweaks: &[(f32, f32, f32)] = if full {
        &[(1.0, 0.0, 0.0)]
    } else {
        &[
            (1.0, 0.0, 0.0),
            (0.97, 0.0, 0.0),
            (1.03, 0.0, 0.0),
            (1.0, 0.25, 0.0),
            (1.0, -0.25, 0.0),
            (1.0, 0.0, 0.25),
            (1.0, 0.0, -0.25),
            (0.97, 0.25, 0.25),
            (0.97, -0.25, -0.25),
            (1.03, 0.25, -0.25),
            (1.03, -0.25, 0.25),
        ]
    };
    let mut error = DecodeError::NotFound;
    for &(scale, sx, sy) in tweaks {
        for row in 0..size {
            for col in 0..size {
                let x = (col as f32 - half as f32) * scale + 0.5 + sx;
                let y = (row as f32 - half as f32) * scale + 0.5 + sy;
                let (px, py) = t.map(x, y);
                grid[row * size + col] = bin.dark_at(px, py);
            }
        }
        // The bull's-eye was already found; write its rings as they must be
        // so a misread module there does not reject the symbol (ZXing does
        // not sample it either). Dark at even distances from the centre.
        let rings = if full { 6 } else { 4 };
        for row in half - rings..=half + rings {
            for col in half - rings..=half + rings {
                grid[row * size + col] = row.abs_diff(half).max(col.abs_diff(half)) % 2 == 0;
            }
        }
        let symbol = Encoded::Matrix {
            width: size,
            height: size,
        };
        match decode_aztec(symbol, &grid[..size * size], out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// Finds and decodes an Aztec Code anywhere in `bin`.
pub(super) fn detect_aztec(bin: &Binary, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut centres = [((0f32, 0f32), 0f32); MAX_CENTRES];
    let n = find_centres(bin, &mut centres);
    let mut error = DecodeError::NotFound;
    for &(c, m) in &centres[..n] {
        match decode_at(bin, c, m, out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(DecodeError::NotFound) => {}
            Err(e) => error = e,
        }
    }
    Err(error)
}
