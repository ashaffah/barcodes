//! Decoders for the 4-state postal symbols: USPS Intelligent Mail (IMb) and
//! Royal Mail RM4SCC.
//!
//! Both read the 3-row matrix the encoders write (ascender, tracker and
//! descender rows). ISO/IEC 15424 defines no symbology identifier for these
//! symbols, so they report `]X0` (other barcode), as zxing-cpp's "other"
//! category does.
#![forbid(unsafe_code)]

use super::imb::{Imb, crc11};
use super::imb_table::{APPX_D_I, APPX_D_II, APPX_D_IV};
use super::rm4scc::{CHECK_TOP_BOTTOM, RM4KIX, Rm4scc};
use crate::common::decode::{
    BarcodeDecoder, ByteOut, DecodeError, Decoded, Identifier, ImageDecoder, ImageView,
};
use crate::common::scan::{Binary, MAX_RUNS, ModuleDecoder};
use crate::common::types::Encoded;

const ID: Identifier = Identifier::new(b'X', b'0');
/// Most bars a postal symbol here can have (RM4SCC with 50 characters).
const MAX_BARS: usize = 210;

/// Bar states left to right: 0 = full, 1 = ascender, 2 = descender,
/// 3 = tracker. A bar is a run of dark modules in the tracker row.
fn read_states(
    symbol: Encoded,
    modules: &[bool],
    out: &mut [u8; MAX_BARS],
) -> Result<usize, DecodeError> {
    let Encoded::Matrix { width, height: 3 } = symbol else {
        return Err(DecodeError::NotFound);
    };
    let rows = modules.get(..3 * width).ok_or(DecodeError::NotFound)?;
    let (top, tracker, bottom) = (&rows[..width], &rows[width..2 * width], &rows[2 * width..]);
    let mut n = 0;
    let mut x = 0;
    while x < width {
        if !tracker[x] {
            if top[x] || bottom[x] {
                return Err(DecodeError::Format("bar without tracker"));
            }
            x += 1;
            continue;
        }
        let state = match (top[x], bottom[x]) {
            (true, true) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (false, false) => 3,
        };
        *out.get_mut(n).ok_or(DecodeError::NotFound)? = state;
        n += 1;
        while x < width && tracker[x] {
            x += 1;
        }
    }
    Ok(n)
}

impl BarcodeDecoder for Imb {
    /// Decodes the 20-digit tracking code and, when present, the routing
    /// code as `tracking-routing`, the form [`Imb`]'s encoder takes. The CRC
    /// is verified.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut states = [0u8; MAX_BARS];
        if read_states(symbol, modules, &mut states)? != 65 {
            return Err(DecodeError::NotFound);
        }
        // Bit i is the descender of bar i, bit i + 65 the ascender.
        let mut bar_map = [0u8; 130];
        for (i, &s) in states[..65].iter().enumerate() {
            bar_map[i] = (s == 0 || s == 2) as u8;
            bar_map[i + 65] = (s == 0 || s == 1) as u8;
        }
        // Bars to 13-bit characters, then characters to codewords. A character
        // found only when inverted carries a CRC bit.
        let mut cw = [0u32; 10];
        let mut crc = 0u16;
        for (i, slot) in cw.iter_mut().enumerate() {
            let mut c = 0u16;
            for j in 0..13 {
                c |= (bar_map[(APPX_D_IV[13 * i + j] - 1) as usize] as u16) << j;
            }
            let lookup = |c: u16| {
                APPX_D_I
                    .iter()
                    .position(|&x| x == c)
                    .or_else(|| APPX_D_II.iter().position(|&x| x == c).map(|p| p + 1287))
            };
            *slot = match lookup(c) {
                Some(v) => v as u32,
                None => {
                    crc |= 1 << i;
                    lookup(0x1FFF - c).ok_or(DecodeError::Format("character"))? as u32
                }
            };
        }
        if cw[9] % 2 != 0 {
            return Err(DecodeError::Format("codeword J"));
        }
        cw[9] /= 2;
        if cw[0] >= 659 {
            cw[0] -= 659;
            crc |= 1 << 10;
        }
        let mut accum: u128 = cw[0] as u128;
        for &c in &cw[1..9] {
            accum = accum * 1365 + c as u128;
        }
        accum = accum * 636 + cw[9] as u128;

        let mut bytes = [0u8; 13];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (accum >> (8 * (12 - i))) as u8;
        }
        if crc11(&bytes) != crc {
            return Err(DecodeError::Checksum);
        }

        let mut tracking = [0u8; 20];
        for d in tracking[2..].iter_mut().rev() {
            *d = (accum % 10) as u8;
            accum /= 10;
        }
        tracking[1] = (accum % 5) as u8;
        accum /= 5;
        tracking[0] = (accum % 10) as u8;
        accum /= 10;

        let mut o = ByteOut::new(out);
        for d in tracking {
            o.push(b'0' + d)?;
        }
        let (zip, digits) = match accum {
            0 => (0, 0),
            1..=100_000 => (accum - 1, 5),
            100_001..=1_000_100_000 => (accum - 100_001, 9),
            _ => (accum - 1_000_100_001, 11),
        };
        if digits > 0 {
            if zip >= 10u128.pow(digits) {
                return Err(DecodeError::Format("routing code"));
            }
            o.push(b'-')?;
            for k in (0..digits).rev() {
                o.push(b'0' + (zip / 10u128.pow(k) % 10) as u8)?;
            }
        }
        Ok(o.finish(ID))
    }
}

impl BarcodeDecoder for Rm4scc {
    /// Decodes the characters (0-9, A-Z), verifying the check character.
    fn decode_into(
        symbol: Encoded,
        modules: &[bool],
        out: &mut [u8],
    ) -> Result<Decoded, DecodeError> {
        let mut states = [0u8; MAX_BARS];
        let n = read_states(symbol, modules, &mut states)?;
        // Start (ascender), 4 bars per character and the check, stop (full).
        if n < 10 || (n - 2) % 4 != 0 || states[0] != 1 || states[n - 1] != 0 {
            return Err(DecodeError::NotFound);
        }
        let count = (n - 2) / 4;
        let mut values = [0usize; MAX_BARS / 4];
        for (k, v) in values.iter_mut().enumerate().take(count) {
            let group = &states[1 + 4 * k..5 + 4 * k];
            *v = RM4KIX
                .iter()
                .position(|p| p == group)
                .ok_or(DecodeError::Format("character"))?;
        }
        let (data, check) = (&values[..count - 1], values[count - 1]);
        let (mut top, mut bottom) = (0u32, 0u32);
        for &v in data {
            top += CHECK_TOP_BOTTOM[v][0];
            bottom += CHECK_TOP_BOTTOM[v][1];
        }
        let row = (top % 6).checked_sub(1).unwrap_or(5) as usize;
        let column = (bottom % 6).checked_sub(1).unwrap_or(5) as usize;
        if 6 * row + column != check {
            return Err(DecodeError::Checksum);
        }
        let mut o = ByteOut::new(out);
        for &v in data {
            o.push(if v < 10 {
                b'0' + v as u8
            } else {
                b'A' + v as u8 - 10
            })?;
        }
        Ok(o.finish(ID))
    }
}

/// Reads a 4-state symbol from an image: every bar crosses the middle of the
/// bounding box (the tracker), and a bar is an ascender or descender when it
/// reaches the top or bottom fifth of the box.
fn decode_postal_image(
    img: &ImageView,
    out: &mut [u8],
    decode: ModuleDecoder,
) -> Result<Decoded, DecodeError> {
    let bin = Binary::new(img)?;
    let bb = bin.bounding_box().ok_or(DecodeError::NotFound)?;
    let h = bb.height();
    let y = bb.top + h / 2;
    let mut runs = [0u16; MAX_RUNS];
    let (n, x0) = bin.row_runs(y, bb.left, bb.right, &mut runs);
    let bars = n.div_ceil(2);
    if !(2..=MAX_BARS).contains(&bars) {
        return Err(DecodeError::NotFound);
    }
    let width = 2 * bars - 1;
    let mut grid = [false; 3 * (2 * MAX_BARS - 1)];
    let mut x = x0;
    for (i, &r) in runs[..n].iter().enumerate() {
        if i % 2 == 0 {
            let col = x + r as usize / 2;
            let (mut top, mut bottom) = (y, y);
            while top > bb.top && bin.dark(col, top - 1) {
                top -= 1;
            }
            while bottom < bb.bottom && bin.dark(col, bottom + 1) {
                bottom += 1;
            }
            // Bars sit at even columns, gaps at odd ones, like the encoder's.
            grid[i] = top <= bb.top + h / 5;
            grid[width + i] = true;
            grid[2 * width + i] = bottom + h / 5 >= bb.bottom;
        }
        x += r as usize;
    }
    let symbol = Encoded::Matrix { width, height: 3 };
    decode(symbol, &grid[..3 * width], out)
}

impl ImageDecoder for Imb {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        decode_postal_image(image, out, Imb::decode_into)
    }
}

impl ImageDecoder for Rm4scc {
    fn decode_image(image: &ImageView<'_>, out: &mut [u8]) -> Result<Decoded, DecodeError> {
        decode_postal_image(image, out, Rm4scc::decode_into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::traits::BarcodeEncoder;

    fn round_trip<T: BarcodeEncoder<Input = str> + BarcodeDecoder>(
        input: &str,
    ) -> ([u8; 64], usize) {
        let mut buf = [false; 3 * 600];
        let r = T::encode_into(input, &mut buf).unwrap();
        let mut out = [0u8; 64];
        let d = T::decode_into(r, &buf, &mut out).unwrap();
        assert_eq!(d.identifier.as_str(), "]X0");
        (out, d.len)
    }

    #[test]
    fn test_imb_round_trips() {
        for input in [
            "01234567094987654321",
            "01234567094987654321-01234",
            "01234567094987654321-012345678",
            "01234567094987654321-01234567891",
            "00000000000000000000-00000",
        ] {
            let (o, n) = round_trip::<Imb>(input);
            assert_eq!(&o[..n], input.as_bytes());
        }
    }

    #[test]
    fn test_rm4scc_round_trip_and_errors() {
        let (o, n) = round_trip::<Rm4scc>("SN34RD1A");
        assert_eq!(&o[..n], b"SN34RD1A");
        let mut buf = [false; 3 * 600];
        let r = Rm4scc::encode_into("SN34RD1A", &mut buf).unwrap();
        let Encoded::Matrix { width, .. } = r else {
            panic!()
        };
        // Turn the second data bar from tracker into ascender: the character or
        // check no longer matches.
        let mut damaged = buf;
        let col = 2 * 2;
        damaged[col] = !damaged[col];
        let mut out = [0u8; 64];
        assert!(Rm4scc::decode_into(r, &damaged, &mut out).is_err());
        assert_eq!(
            Imb::decode_into(r, &buf, &mut out),
            Err(DecodeError::NotFound)
        );
        let _ = width;
    }
}
