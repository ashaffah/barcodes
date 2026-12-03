//! PDF417 detection in images, after ZXing's PDF417 Detector: rows across
//! the image are searched for the start pattern (8, 1, 1, 1, 1, 1, 1, 3) and
//! the stop pattern (7, 1, 1, 3, 1, 1, 1, 2, 1); lines fitted to the left
//! edge of the start patterns and the right edge of the stop patterns give
//! the four corners. Rows are sampled through a perspective transform, each
//! sampled row is matched against the three codeword clusters, rows that
//! fall between two symbol rows are dropped, and each symbol row is passed
//! on once with clean start and stop patterns. Quarter turns are tried, so
//! rotated symbols are read as well as tilted ones.
#![forbid(unsafe_code)]

use super::pdf417_decode::decode_pdf417;
use super::pdf417_table::CODEWORD_TABLE;
use crate::common::decode::{DecodeError, Decoded};
use crate::common::scan::{
    Binary, MAX_RUNS, Perspective, Point, all_runs, dist, fit_line, pattern_module, round,
};
use crate::common::types::Encoded;

const START: [u16; 8] = [8, 1, 1, 1, 1, 1, 1, 3];
const STOP: [u16; 9] = [7, 1, 1, 3, 1, 1, 1, 2, 1];
const START_PATTERN: u32 = 0x1fea8;
const STOP_PATTERN: u32 = 0x3fa29;
const MAX_COLS: usize = 30;
const MAX_WIDTH: usize = 17 * (MAX_COLS + 3) + 18;
const MAX_ROWS: usize = 90;
const MAX_HITS: usize = 1024;

/// Where a row crosses a start or stop pattern: the outer edge and the
/// module size.
#[derive(Clone, Copy)]
struct Hit {
    edge: Point,
    module: f32,
}

/// Start and stop pattern crossings on every other row.
fn find_hits(
    bin: &Binary,
    starts: &mut [Hit; MAX_HITS],
    stops: &mut [Hit; MAX_HITS],
) -> (usize, usize) {
    let (mut ns, mut nt) = (0, 0);
    let mut runs = [0u16; MAX_RUNS];
    for y in (0..bin.height()).step_by(2) {
        let (n, first_dark) = all_runs(bin, y, &mut runs);
        let mut x = 0usize;
        for i in 0..n {
            let dark = (i % 2 == 0) == first_dark;
            if dark {
                if i + 8 <= n
                    && ns < MAX_HITS
                    && let Some(m) = pattern_module(&runs[i..i + 8], &START)
                {
                    // A quiet zone before it (the run before a dark run is light).
                    if i == 0 || runs[i - 1] as f32 >= 2.0 * m {
                        starts[ns] = Hit {
                            edge: (x as f32, y as f32 + 0.5),
                            module: m,
                        };
                        ns += 1;
                    }
                }
                if i + 9 <= n
                    && nt < MAX_HITS
                    && let Some(m) = pattern_module(&runs[i..i + 9], &STOP)
                {
                    let quiet_after = i + 9 == n || runs[i + 9] as f32 >= 2.0 * m;
                    if quiet_after {
                        let end = x + runs[i..i + 9].iter().map(|&r| r as usize).sum::<usize>();
                        stops[nt] = Hit {
                            edge: (end as f32, y as f32 + 0.5),
                            module: m,
                        };
                        nt += 1;
                    }
                }
            }
            x += runs[i] as usize;
        }
    }
    (ns, nt)
}

/// Fits a line to the hits, dropping those more than two modules off it,
/// and returns the end points of the inliers along it and their mean
/// module size.
fn edge_line(hits: &[Hit]) -> Option<(Point, Point, f32)> {
    let mut keep = [true; MAX_HITS];
    let mut pts = [(0f32, 0f32); MAX_HITS];
    let mut line = None;
    for _ in 0..3 {
        let mut n = 0;
        for (i, h) in hits.iter().enumerate() {
            if keep[i] {
                pts[n] = h.edge;
                n += 1;
            }
        }
        if n < 4 {
            return None;
        }
        let ((px, py), (dx, dy)) = fit_line(&pts[..n])?;
        let m = hits
            .iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(h, _)| h.module)
            .sum::<f32>()
            / n as f32;
        for (i, h) in hits.iter().enumerate() {
            let off = ((h.edge.0 - px) * dy - (h.edge.1 - py) * dx).abs();
            keep[i] = off <= 2.0 * m;
        }
        line = Some(((px, py), (dx, dy), m));
    }
    let ((px, py), (dx, dy), m) = line?;
    // Ends: the extreme inliers projected on the line.
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for (i, h) in hits.iter().enumerate() {
        if keep[i] {
            let t = (h.edge.0 - px) * dx + (h.edge.1 - py) * dy;
            lo = lo.min(t);
            hi = hi.max(t);
        }
    }
    let a = (px + dx * lo, py + dy * lo);
    let b = (px + dx * hi, py + dy * hi);
    // Top first.
    Some(if a.1 <= b.1 { (a, b, m) } else { (b, a, m) })
}

fn pattern_of(row: &[bool], x: usize, n: usize) -> u32 {
    row[x..x + n].iter().fold(0u32, |v, &b| (v << 1) | b as u32)
}

/// Builds clean symbol rows from sampled rows of `width` modules: each
/// sampled row takes the cluster most of its codewords belong to; rows
/// where under half do are dropped (they straddle two symbol rows);
/// neighbouring rows of the same cluster are merged. Returns the number of
/// symbol rows written to `rows`.
fn clean_rows(
    sampled: &[bool],
    count: usize,
    width: usize,
    rows: &mut [bool; MAX_WIDTH * MAX_ROWS],
) -> Option<usize> {
    let cols = (width - 69) / 17;
    let words = cols + 2;
    let mut n = 0;
    let mut last_cluster = None;
    let mut known = [false; MAX_COLS + 2];
    for k in 0..count {
        let row = &sampled[k * width..(k + 1) * width];
        let mut best = (0usize, 0usize);
        for (cluster, table) in CODEWORD_TABLE.iter().enumerate() {
            let found = (0..words)
                .filter(|&w| table.contains(&pattern_of(row, 17 * (w + 1), 17)))
                .count();
            if found > best.1 {
                best = (cluster, found);
            }
        }
        if best.1 * 2 < words {
            continue;
        }
        let cluster = best.0;
        if last_cluster != Some(cluster) {
            if n == MAX_ROWS {
                return None;
            }
            // A new symbol row: start and stop patterns, then the sampled
            // codewords.
            let out = &mut rows[n * width..(n + 1) * width];
            out.copy_from_slice(row);
            for (i, b) in out[..17].iter_mut().enumerate() {
                *b = START_PATTERN >> (16 - i) & 1 == 1;
            }
            for (i, b) in out[width - 18..].iter_mut().enumerate() {
                *b = STOP_PATTERN >> (17 - i) & 1 == 1;
            }
            for (w, k) in known.iter_mut().enumerate().take(words) {
                *k = CODEWORD_TABLE[cluster].contains(&pattern_of(row, 17 * (w + 1), 17));
            }
            n += 1;
            last_cluster = Some(cluster);
        } else {
            // The same symbol row again: fill in codewords not read yet.
            let out = &mut rows[(n - 1) * width..n * width];
            for (w, k) in known.iter_mut().enumerate().take(words) {
                let x = 17 * (w + 1);
                if !*k && CODEWORD_TABLE[cluster].contains(&pattern_of(row, x, 17)) {
                    out[x..x + 17].copy_from_slice(&row[x..x + 17]);
                    *k = true;
                }
            }
        }
    }
    Some(n)
}

/// Finds and decodes a PDF417 symbol in `bin` (as seen, not turned).
fn detect_upright(bin: &Binary, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut starts = [Hit {
        edge: (0.0, 0.0),
        module: 0.0,
    }; MAX_HITS];
    let mut stops = starts;
    let (ns, nt) = find_hits(bin, &mut starts, &mut stops);
    let (s_top, s_bottom, ms) = edge_line(&starts[..ns]).ok_or(DecodeError::NotFound)?;
    let (t_top, t_bottom, mt) = edge_line(&stops[..nt]).ok_or(DecodeError::NotFound)?;
    let m = (ms + mt) / 2.0;
    let span = (dist(s_top, t_top) + dist(s_bottom, t_bottom)) / 2.0;
    let c = round((span / m - 69.0) / 17.0);
    let height = (dist(s_top, s_bottom) + dist(t_top, t_bottom)) / 2.0;
    // Sampled rows: about two per module, so a 3-module symbol row is seen
    // at least once away from its edges.
    let count = (round(height / m * 2.0)).clamp(3, 2 * 3 * MAX_ROWS);
    let mut error = DecodeError::NotFound;
    let mut sampled = [false; MAX_WIDTH * 2 * 3 * MAX_ROWS / 4];
    let mut rows = [false; MAX_WIDTH * MAX_ROWS];
    for c in [c, c + 1, c.saturating_sub(1)] {
        if !(1..=MAX_COLS).contains(&c) {
            continue;
        }
        let width = 17 * c + 69;
        let count = count.min(sampled.len() / width);
        let t = Perspective::quad_to_quad(
            [
                (0.0, 0.0),
                (width as f32, 0.0),
                (width as f32, count as f32),
                (0.0, count as f32),
            ],
            [s_top, t_top, t_bottom, s_bottom],
        )
        .ok_or(DecodeError::NotFound)?;
        bin.sample_mapped(&t, width, count, &mut sampled)?;
        let Some(n) = clean_rows(&sampled, count, width, &mut rows) else {
            continue;
        };
        let symbol = Encoded::Matrix { width, height: n };
        match decode_pdf417(symbol, &rows[..n * width], out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// Finds and decodes a PDF417 symbol in `bin` in any quarter turn.
pub(super) fn detect_pdf417(bin: &Binary, out: &mut [u8]) -> Result<Decoded, DecodeError> {
    let mut error = DecodeError::NotFound;
    for turns in 0..4 {
        match detect_upright(&bin.turned(turns), out) {
            Ok(d) => return Ok(d),
            Err(e @ DecodeError::BufferTooSmall) => return Err(e),
            Err(DecodeError::NotFound) => {}
            Err(e) => error = e,
        }
    }
    Err(error)
}
