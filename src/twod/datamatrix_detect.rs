//! Data Matrix detection in images. Two ways find the corners: the solid L
//! of the finder pattern, traced as two straight edges meeting at about a
//! right angle (after zxing-cpp's edge tracer), and, after ZXing's
//! WhiteRectangleDetector, a rectangle grown from a few seed points until
//! its borders are light, whose dark outline gives the corners. The L has
//! few colour changes along it and fixes the orientation, the timing
//! patterns on the other two sides give the number of columns and rows, and
//! the transform is refined against the timing modules before sampling.
//! This finds rotated and tilted symbols among other content; strong
//! perspective is read less often than by zxing-cpp.
#![forbid(unsafe_code)]

use super::datamatrix::{RECTANGLE, SQUARE};
use super::datamatrix_decode::decode_dm;
use crate::common::decode::{DecodeError, Decoded};
use crate::common::scan::{Binary, Perspective, Point, dist, fit_line, intersect, round};
use crate::common::types::Encoded;

/// Most outline points collected (row and column extremes).
const MAX_POINTS: usize = 4096;

/// Grows a rectangle from (`x`, `y`) until none of its borders has a dark
/// pixel. Returns (left, top, right, bottom), or `None` if it reaches the
/// image edge or never meets a dark pixel.
fn white_rect(bin: &Binary, x: usize, y: usize) -> Option<(usize, usize, usize, usize)> {
    let (w, h) = (bin.width(), bin.height());
    let r0 = 5;
    let (mut l, mut t) = (x.checked_sub(r0)?, y.checked_sub(r0)?);
    let (mut r, mut b) = (x + r0, y + r0);
    if r >= w || b >= h {
        return None;
    }
    let col_dark = |x: usize, t: usize, b: usize| (t..=b).any(|y| bin.dark(x, y));
    let row_dark = |y: usize, l: usize, r: usize| (l..=r).any(|x| bin.dark(x, y));
    let mut seen = false;
    loop {
        let mut grew = false;
        while col_dark(r, t, b) {
            r += 1;
            grew = true;
            if r >= w {
                return None;
            }
        }
        while row_dark(b, l, r) {
            b += 1;
            grew = true;
            if b >= h {
                return None;
            }
        }
        while col_dark(l, t, b) {
            l = l.checked_sub(1)?;
            grew = true;
        }
        while row_dark(t, l, r) {
            t = t.checked_sub(1)?;
            grew = true;
        }
        seen |= grew;
        if !grew {
            break;
        }
    }
    seen.then_some((l, t, r, b))
}

/// Cross product of (b - a) and (c - a).
fn cross(a: Point, b: Point, c: Point) -> f32 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

/// Convex hull (Andrew's monotone chain) of `pts`, sorted in place, written
/// to `hull`. Returns the hull size.
fn convex_hull(pts: &mut [Point], hull: &mut [Point; MAX_POINTS]) -> usize {
    pts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut k = 0;
    for &p in pts.iter() {
        while k >= 2 && cross(hull[k - 2], hull[k - 1], p) <= 0.0 {
            k -= 1;
        }
        hull[k] = p;
        k += 1;
    }
    let lower = k + 1;
    for &p in pts.iter().rev().skip(1) {
        while k >= lower && cross(hull[k - 2], hull[k - 1], p) <= 0.0 {
            k -= 1;
        }
        hull[k] = p;
        k += 1;
    }
    k.saturating_sub(1)
}

/// The four corners (clockwise in image coordinates) of the quadrilateral
/// outlined by `hull`: rough corners from the farthest points, then the
/// intersections of lines fitted to the outline points along each side.
fn corners(centre: Point, hull: &[Point], outline: &[Point]) -> Option<[Point; 4]> {
    let far = |from: Point, pts: &[Point]| {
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
    let c1 = far(centre, hull);
    let c3 = far(c1, hull);
    let pick = |sign: f32| {
        hull.iter()
            .copied()
            .fold((c1, 0f32), |b, p| {
                let s = cross(c1, c3, p) * sign;
                if s > b.1 { (p, s) } else { b }
            })
            .0
    };
    let rough = [c1, pick(-1.0), c3, pick(1.0)];
    let mut lines = [((0f32, 0f32), (0f32, 0f32)); 4];
    let mut side = [(0f32, 0f32); MAX_POINTS];
    for k in 0..4 {
        let (a, b) = (rough[k], rough[(k + 1) % 4]);
        let len = dist(a, b);
        if len < 4.0 {
            return None;
        }
        let mut line = (a, ((b.0 - a.0) / len, (b.1 - a.1) / len));
        // Outline points on the outer edge of this side, away from its ends
        // (a corner of the outline can be cut off by one module). The rough
        // corners can be off, so the band starts wide and the line is
        // refitted to the points near the previous fit.
        for band in [4.0, 2.0, 1.2] {
            let ((px, py), (ux, uy)) = line;
            let mut n = 0;
            for &p in outline {
                let along = (p.0 - a.0) * ux + (p.1 - a.1) * uy;
                let off = (p.0 - px) * uy - (p.1 - py) * ux;
                if along > 0.1 * len && along < 0.9 * len && off.abs() < band {
                    side[n] = p;
                    n += 1;
                }
            }
            if n < 3 {
                break;
            }
            line = fit_line(&side[..n])?;
        }
        lines[k] = line;
    }
    let mut out = [(0f32, 0f32); 4];
    for k in 0..4 {
        out[k] = intersect(lines[(k + 3) % 4], lines[k])?;
    }
    Some(out)
}

/// Colour changes along the side from `a` to `b`, sampled `inset` pixels
/// towards `centre`; the number of modules the side spans if those runs are
/// a timing pattern (its length over the median run); and the share of runs
/// within 40% of the median, which is high on a timing pattern.
fn changes_along(
    bin: &Binary,
    a: Point,
    b: Point,
    centre: Point,
    inset: f32,
) -> (usize, usize, f32) {
    let len = dist(a, b);
    let (ux, uy) = ((b.0 - a.0) / len, (b.1 - a.1) / len);
    // Normal pointing to the centre.
    let (mut nx, mut ny) = (-uy, ux);
    let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    if (centre.0 - mid.0) * nx + (centre.1 - mid.1) * ny < 0.0 {
        (nx, ny) = (-nx, -ny);
    }
    let steps = (len * 2.0) as usize;
    let mut last = None;
    let mut runs = [0u16; 512];
    let mut n = 0;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let p = (
            a.0 + (b.0 - a.0) * t + nx * inset,
            a.1 + (b.1 - a.1) * t + ny * inset,
        );
        let d = bin.dark_at(p.0, p.1);
        if last.is_some_and(|l| l != d) && n + 1 < runs.len() {
            n += 1;
        }
        runs[n] += 1;
        last = Some(d);
    }
    let changes = n;
    // The first and last runs are cut by the corners.
    let inner = &mut runs[1..n.max(1)];
    if inner.len() < 3 {
        return (changes, changes + 1, 0.0);
    }
    inner.sort_unstable();
    let median = inner[inner.len() / 2].max(1) as f32;
    let even = inner
        .iter()
        .filter(|&&r| (r as f32 - median).abs() <= 0.4 * median)
        .count();
    (
        changes,
        round(len * 2.0 / median),
        even as f32 / inner.len() as f32,
    )
}

/// The centroid of the dark pixels within `r` pixels of `p`, if most of
/// that neighbourhood's centre is dark.
fn dark_centroid(bin: &Binary, p: Point, r: f32) -> Option<Point> {
    let (mut sx, mut sy, mut n) = (0f32, 0f32, 0f32);
    let ri = r as i32 + 1;
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            let (x, y) = (p.0 + dx as f32, p.1 + dy as f32);
            if (dx * dx + dy * dy) as f32 <= r * r && bin.dark_at(x, y) {
                sx += (x as usize) as f32 + 0.5;
                sy += (y as usize) as f32 + 0.5;
                n += 1.0;
            }
        }
    }
    (n > 0.0 && bin.dark_at(p.0, p.1)).then(|| (sx / n, sy / n))
}

/// Refines `t` (module coordinates to pixels) with the timing patterns: the
/// dark modules along the top row (even columns) and right column (odd
/// rows from the bottom) are located by their centroids near where `t` puts
/// them, and the transform is fitted to them and the three corners of the
/// L. The modules near the L come first and the fit moves towards the
/// fourth corner, which may start well off under perspective.
fn refine_with_timing(bin: &Binary, t: Perspective, cols: usize, rows: usize) -> Perspective {
    let mut t = t;
    let (c, r) = (cols as f32, rows as f32);
    for reach in [0.3f32, 0.55, 0.8, 1.0, 1.0] {
        let module =
            dist(t.map(0.0, 0.0), t.map(1.0, 0.0)).min(dist(t.map(0.0, 0.0), t.map(0.0, 1.0)));
        let mut from = [(0f32, 0f32); 160];
        let mut to = [(0f32, 0f32); 160];
        let mut n = 0;
        for p in [(0.0, 0.0), (0.0, r), (c, r)] {
            from[n] = p;
            to[n] = t.map(p.0, p.1);
            n += 1;
        }
        let top = (0..cols)
            .step_by(2)
            .map(|x| (x as f32 + 0.5, 0.5))
            .filter(|m| m.0 <= reach * c);
        let right = (0..rows)
            .rev()
            .step_by(2)
            .map(|y| (c - 0.5, y as f32 + 0.5))
            .filter(|m| m.1 >= (1.0 - reach) * r);
        for m in top.chain(right) {
            if n == from.len() {
                break;
            }
            let p = t.map(m.0, m.1);
            if let Some(q) = dark_centroid(bin, p, module * 0.45) {
                from[n] = m;
                to[n] = q;
                n += 1;
            }
        }
        if let Some(f) = Perspective::fit(&from[..n], &to[..n]) {
            t = f;
        }
    }
    t
}

/// Detects and decodes the symbol inside the light-bordered rectangle.
fn decode_in(
    bin: &Binary,
    (l, t, r, b): (usize, usize, usize, usize),
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    // Outline points: the outer pixel corners of the first and last dark
    // pixel of each row and column (rows and columns thinned out for large
    // rectangles).
    let mut pts = [(0f32, 0f32); MAX_POINTS];
    let mut n = 0;
    let step = ((r - l + b - t) / (MAX_POINTS / 4)).max(1);
    for y in (t..=b).step_by(step) {
        if let (Some(x0), Some(x1)) = (
            (l..=r).find(|&x| bin.dark(x, y)),
            (l..=r).rfind(|&x| bin.dark(x, y)),
        ) {
            if n + 4 > MAX_POINTS {
                break;
            }
            let yf = y as f32;
            pts[n] = (x0 as f32, yf + 0.5);
            pts[n + 1] = (x1 as f32 + 1.0, yf + 0.5);
            n += 2;
        }
    }
    for x in (l..=r).step_by(step) {
        if let (Some(y0), Some(y1)) = (
            (t..=b).find(|&y| bin.dark(x, y)),
            (t..=b).rfind(|&y| bin.dark(x, y)),
        ) {
            if n + 2 > MAX_POINTS {
                break;
            }
            let xf = x as f32;
            pts[n] = (xf + 0.5, y0 as f32);
            pts[n + 1] = (xf + 0.5, y1 as f32 + 1.0);
            n += 2;
        }
    }
    if n < 8 {
        return Err(DecodeError::NotFound);
    }
    let mut outline = [(0f32, 0f32); MAX_POINTS];
    outline[..n].copy_from_slice(&pts[..n]);
    let mut hull = [(0f32, 0f32); MAX_POINTS];
    let k = convex_hull(&mut pts[..n], &mut hull);
    let centre = (
        hull[..k].iter().map(|p| p.0).sum::<f32>() / k as f32,
        hull[..k].iter().map(|p| p.1).sum::<f32>() / k as f32,
    );
    let q = corners(centre, &hull[..k], &outline[..n]).ok_or(DecodeError::NotFound)?;
    decode_quad(bin, q, out)
}

/// Decodes the symbol whose corners are `q` (clockwise in image
/// coordinates, any one first): the L is found from the colour changes
/// along the sides, the timing patterns give the size.
fn decode_quad(bin: &Binary, q: [Point; 4], out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let centre = (
        q.iter().map(|p| p.0).sum::<f32>() / 4.0,
        q.iter().map(|p| p.1).sum::<f32>() / 4.0,
    );
    // Each side is read at a few depths. The solid sides of the L have a
    // line with (almost) no changes; on a timing side the line inside the
    // outer row of modules gives the most even runs, and that reading
    // counts its modules.
    let mut fewest = [usize::MAX; 4];
    let mut ch = [(0usize, 0usize, 0f32); 4];
    for k in 0..4 {
        let len = dist(q[k], q[(k + 1) % 4]);
        for inset in [0.6f32, 1.0, 1.5, 2.5, 4.0, len / 40.0, len / 20.0] {
            let r = changes_along(bin, q[k], q[(k + 1) % 4], centre, inset);
            fewest[k] = fewest[k].min(r.0);
            if r.2 > ch[k].2 || (r.2 == ch[k].2 && r.0 > ch[k].0) {
                ch[k] = r;
            }
        }
    }
    // The L corner joins the two sides with the fewest changes; it is the
    // bottom left of the symbol, and clockwise from it come top left, top
    // right and bottom right.
    let corner = (0..4)
        .min_by_key(|&k| fewest[(k + 3) % 4] + fewest[k])
        .ok_or(DecodeError::NotFound)?;
    let bl = q[corner];
    let tl = q[(corner + 1) % 4];
    let tr = q[(corner + 2) % 4];
    let br = q[(corner + 3) % 4];
    // Timing patterns: the top side (from tl to tr) and the right side (from
    // tr to br).
    let cols = ch[(corner + 1) % 4].1;
    let rows = ch[(corner + 2) % 4].1;
    // Sizes near the counts, closest first. A count spoilt by data can be
    // far off, so square sizes near the other count are tried as well.
    let mut sizes = [(0usize, 0usize); 32];
    let mut ns = 0;
    for (i, sz) in SQUARE.iter().chain(RECTANGLE.iter()).enumerate() {
        let near = |v: usize| sz.cols.abs_diff(v) <= 4 && sz.rows.abs_diff(v) <= 4;
        let d = (sz.cols.abs_diff(cols) + sz.rows.abs_diff(rows))
            .min(2 * sz.cols.abs_diff(cols) + 1)
            .min(2 * sz.rows.abs_diff(rows) + 1);
        let fits = (sz.cols.abs_diff(cols) <= 4 && sz.rows.abs_diff(rows) <= 4)
            || (sz.rows == sz.cols && (near(cols) || near(rows)));
        if fits && ns < sizes.len() {
            sizes[ns] = (d, i);
            ns += 1;
        }
    }
    sizes[..ns].sort_unstable();
    let mut grid = [false; 144 * 144];
    let mut error = DecodeError::NotFound;
    for &(_, i) in &sizes[..ns] {
        let sz = SQUARE
            .iter()
            .chain(RECTANGLE.iter())
            .nth(i)
            .ok_or(DecodeError::NotFound)?;
        let (c, r) = (sz.cols as f32, sz.rows as f32);
        let t =
            Perspective::quad_to_quad([(0.0, 0.0), (c, 0.0), (c, r), (0.0, r)], [tl, tr, br, bl])
                .ok_or(DecodeError::NotFound)?;
        let t = refine_with_timing(bin, t, sz.cols, sz.rows);
        bin.sample_mapped(&t, sz.cols, sz.rows, &mut grid)?;
        let symbol = Encoded::Matrix {
            width: sz.cols,
            height: sz.rows,
        };
        match decode_dm(symbol, &grid, out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// A straight edge with dark pixels on one side, on the right when walking
/// from `a` to `b` in image coordinates (y down).
#[derive(Clone, Copy, Debug)]
struct Edge {
    a: Point,
    b: Point,
}

/// Follows the boundary between light and dark through `p` in both
/// directions while it stays straight and the dark side stays solid for
/// `depth` pixels, as along the L of a Data Matrix. Returns the traced edge,
/// oriented so that the dark side is on its right (in image coordinates).
fn trace_edge(bin: &Binary, p: Point, depth: f32) -> Option<Edge> {
    // Local normal from the dark pixels around p, pointing into the dark.
    let (mut gx, mut gy) = (0f32, 0f32);
    for dy in -3i32..=3 {
        for dx in -3i32..=3 {
            if bin.dark_at(p.0 + dx as f32, p.1 + dy as f32) {
                gx += dx as f32;
                gy += dy as f32;
            }
        }
    }
    let len = crate::common::scan::sqrt(gx * gx + gy * gy);
    if len < 1.0 {
        return None;
    }
    let mut n = (gx / len, gy / len);
    let mut ends = [p; 2];
    let mut pts = [(0f32, 0f32); 2048];
    let mut count = 0;
    for (side, sign) in [1f32, -1.0].into_iter().enumerate() {
        let mut c = p;
        let mut e = (-n.1 * sign, n.0 * sign);
        let mut steps = 0;
        // Steps taken past points that did not look like the edge; a few in
        // a row are allowed for noise along it.
        let mut misses = 0;
        loop {
            let q = (
                c.0 + e.0 * (misses + 1) as f32,
                c.1 + e.1 * (misses + 1) as f32,
            );
            // The light-to-dark change along the normal nearest to q.
            let mut found = None;
            for k in 0..=6 {
                for t in [k as f32 * 0.5, -(k as f32) * 0.5] {
                    let at = (q.0 + n.0 * t, q.1 + n.1 * t);
                    if !bin.dark_at(at.0 - n.0 * 0.5, at.1 - n.1 * 0.5)
                        && bin.dark_at(at.0 + n.0 * 0.5, at.1 + n.1 * 0.5)
                    {
                        found = Some(at);
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            // The dark side must stay solid, the light side light.
            let solid = found.is_some_and(|at: Point| {
                (1..=depth as i32).all(|d| {
                    bin.dark_at(at.0 + n.0 * (d as f32 + 0.5), at.1 + n.1 * (d as f32 + 0.5))
                }) && !bin.dark_at(at.0 - n.0 * 1.5, at.1 - n.1 * 1.5)
            });
            let Some(at) = found.filter(|_| solid) else {
                misses += 1;
                if misses > 2 {
                    break;
                }
                continue;
            };
            misses = 0;
            if count == pts.len() {
                break;
            }
            pts[count] = at;
            count += 1;
            c = at;
            steps += 1;
            // Re-estimate the direction from the recent points.
            if steps % 8 == 0
                && count >= 8
                && let Some((_, d)) = fit_line(&pts[count - 8..count])
            {
                let d = if d.0 * e.0 + d.1 * e.1 < 0.0 {
                    (-d.0, -d.1)
                } else {
                    d
                };
                e = d;
                n = (d.1 * sign, -d.0 * sign);
                if n.0 * gx + n.1 * gy < 0.0 {
                    n = (-n.0, -n.1);
                }
            }
        }
        ends[side] = c;
    }
    if count < 12 {
        return None;
    }
    // Straight: every point near the line through the two ends.
    let (a, b) = (ends[0], ends[1]);
    let l = dist(a, b);
    if l < 12.0 {
        return None;
    }
    let (ux, uy) = ((b.0 - a.0) / l, (b.1 - a.1) / l);
    if pts[..count]
        .iter()
        .any(|q| ((q.0 - a.0) * uy - (q.1 - a.1) * ux).abs() > 2.0)
    {
        return None;
    }
    // Dark on the right going from a to b: the right of (ux, uy) is
    // (-uy, ux) with y down.
    if (-uy) * gx + ux * gy >= 0.0 {
        Some(Edge { a, b })
    } else {
        Some(Edge { a: b, b: a })
    }
}

/// Walks from `from` along `dir` while the pixel just inside (along `n`) is
/// dark and the one just outside light, allowing short gaps. Returns the
/// last point where both held.
fn extend(bin: &Binary, from: Point, dir: Point, n: Point) -> Point {
    let mut last = from;
    let mut misses = 0;
    let mut k = 1.0;
    loop {
        let p = (from.0 + dir.0 * k, from.1 + dir.1 * k);
        if p.0 < 0.0 || p.1 < 0.0 || p.0 >= bin.width() as f32 || p.1 >= bin.height() as f32 {
            break;
        }
        let edge =
            bin.dark_at(p.0 + n.0, p.1 + n.1) && !bin.dark_at(p.0 - n.0 * 1.5, p.1 - n.1 * 1.5);
        if edge {
            last = p;
            misses = 0;
        } else {
            misses += 1;
            if misses > 3 {
                break;
            }
        }
        k += 1.0;
    }
    last
}

/// Finds L patterns: two long straight solid edges whose ends meet at about
/// a right angle with the dark side inside. Returns them as (corner, end of
/// the edge leading in, end of the edge leading out) clockwise.
fn find_ls(bin: &Binary, found: &mut [(Point, Point, Point); 8]) -> usize {
    let (w, h) = (bin.width(), bin.height());
    let mut edges = [Edge {
        a: (0.0, 0.0),
        b: (0.0, 0.0),
    }; 64];
    let mut ne = 0;
    let lines = 24;
    for k in 1..lines {
        for horizontal in [true, false] {
            let (len, fixed) = if horizontal {
                (w, h * k / lines)
            } else {
                (h, w * k / lines)
            };
            let at = |i: usize| {
                if horizontal {
                    bin.dark(i, fixed)
                } else {
                    bin.dark(fixed, i)
                }
            };
            let mut i = 1;
            while i < len {
                if at(i) != at(i - 1) {
                    let p = if horizontal {
                        (i as f32, fixed as f32 + 0.5)
                    } else {
                        (fixed as f32 + 0.5, i as f32)
                    };
                    let known = edges[..ne].iter().any(|e| {
                        let l = dist(e.a, e.b);
                        let (ux, uy) = ((e.b.0 - e.a.0) / l, (e.b.1 - e.a.1) / l);
                        let along = (p.0 - e.a.0) * ux + (p.1 - e.a.1) * uy;
                        let off = (p.0 - e.a.0) * uy - (p.1 - e.a.1) * ux;
                        off.abs() < 3.0 && along > -3.0 && along < l + 3.0
                    });
                    if !known
                        && ne < edges.len()
                        && let Some(e) = trace_edge(bin, p, 1.0)
                        && dist(e.a, e.b) >= 20.0
                    {
                        edges[ne] = e;
                        ne += 1;
                    }
                }
                i += 1;
            }
        }
    }
    // Pairs: edge e1 ends where e2 starts (walking clockwise around the
    // dark symbol, the dark side on the right), turning by about 90°.
    let mut n = 0;
    for i in 0..ne {
        for j in 0..ne {
            if i == j || n == found.len() {
                continue;
            }
            let (e1, e2) = (edges[i], edges[j]);
            let (l1, l2) = (dist(e1.a, e1.b), dist(e2.a, e2.b));
            let gap = dist(e1.b, e2.a);
            if gap > 1.5 * l1.min(l2) + 3.0 {
                continue;
            }
            let (u1, u2) = (
                ((e1.b.0 - e1.a.0) / l1, (e1.b.1 - e1.a.1) / l1),
                ((e2.b.0 - e2.a.0) / l2, (e2.b.1 - e2.a.1) / l2),
            );
            let cos = u1.0 * u2.0 + u1.1 * u2.1;
            // A clockwise turn in image coordinates, between 50° and 130°.
            let turn = u1.0 * u2.1 - u1.1 * u2.0;
            if cos.abs() > 0.65 || turn <= 0.0 {
                continue;
            }
            // Traces can stop short of the corner and of the far ends, so
            // each side is followed further along its line both ways.
            let n1 = (-u1.1, u1.0);
            let n2 = (-u2.1, u2.0);
            let c1 = extend(bin, e1.b, u1, n1);
            let c2 = extend(bin, e2.a, (-u2.0, -u2.1), n2);
            if dist(c1, c2) > 0.25 * l1.min(l2) + 4.0 {
                continue;
            }
            let corner = intersect((e1.a, u1), (e2.a, u2))
                .filter(|p| dist(*p, c1) + dist(*p, c2) < 0.3 * l1.min(l2) + 6.0)
                .unwrap_or(((c1.0 + c2.0) / 2.0, (c1.1 + c2.1) / 2.0));
            let end1 = extend(bin, e1.a, (-u1.0, -u1.1), n1);
            let end2 = extend(bin, e2.b, u2, n2);
            found[n] = (corner, end1, end2);
            n += 1;
        }
    }
    n
}

/// Decodes a symbol from an L: corner, the far end of the edge before it
/// and of the edge after it (clockwise). The fourth corner starts as the
/// parallelogram's and is corrected by the timing refinement.
fn decode_l(
    bin: &Binary,
    (corner, before, after): (Point, Point, Point),
    out: &mut [u8],
) -> Result<Decoded, DecodeError> {
    let fourth = (before.0 + after.0 - corner.0, before.1 + after.1 - corner.1);
    decode_quad(bin, [corner, after, fourth, before], out)
}

/// Finds and decodes a Data Matrix in `bin`, growing light-bordered
/// rectangles from the image centre and eight points around it.
pub(super) fn detect_dm(bin: &Binary, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let (w, h) = (bin.width(), bin.height());
    let mut error = DecodeError::NotFound;
    let mut ls = [((0f32, 0f32), (0f32, 0f32), (0f32, 0f32)); 8];
    let nl = find_ls(bin, &mut ls);
    for &l in &ls[..nl] {
        match decode_l(bin, l, out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(DecodeError::NotFound) => {}
            Err(e) => error = e,
        }
    }
    let mut tried = [(0usize, 0usize, 0usize, 0usize); 9];
    let mut n = 0;
    for (i, j) in [
        (2, 2),
        (1, 1),
        (3, 1),
        (1, 3),
        (3, 3),
        (2, 1),
        (1, 2),
        (3, 2),
        (2, 3),
    ] {
        let Some(rect) = white_rect(bin, w * i / 4, h * j / 4) else {
            continue;
        };
        if tried[..n].contains(&rect) {
            continue;
        }
        tried[n] = rect;
        n += 1;
        match decode_in(bin, rect, out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(DecodeError::NotFound) => {}
            Err(e) => error = e,
        }
    }
    Err(error)
}
