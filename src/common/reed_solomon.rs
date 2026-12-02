//! Reed-Solomon error correction for decoding, over GF(2^m).
//!
//! Berlekamp-Massey finds the error locator, a Chien search its roots and
//! Forney's formula the error values. Codewords are in symbol order (the
//! first is the highest-degree coefficient), with the error correction
//! codewords at the end. Fixed-size arrays, no allocation.
#![forbid(unsafe_code)]

use super::decode::DecodeError;

/// Most error correction codewords in one block (32-layer Aztec has well
/// under this many).
const MAX_EC: usize = 2048;

/// GF(2^m) with exp/log tables and the first root of the generator
/// polynomial (`generator_base`: 0 for QR Code, 1 for Data Matrix and Aztec).
pub(crate) struct Field {
    exp: [u16; 8192],
    log: [u16; 4096],
    size: usize,
    base: usize,
}

impl Field {
    /// GF(`size`) with primitive polynomial `primitive`.
    pub(crate) fn new(primitive: u32, size: usize, base: usize) -> Field {
        let mut f = Field {
            exp: [0; 8192],
            log: [0; 4096],
            size,
            base,
        };
        let mut x = 1u32;
        for i in 0..size - 1 {
            f.exp[i] = x as u16;
            f.log[x as usize] = i as u16;
            x <<= 1;
            if x >= size as u32 {
                x ^= primitive;
            }
        }
        for i in 0..size - 1 {
            f.exp[size - 1 + i] = f.exp[i];
        }
        f
    }

    fn mul(&self, a: u16, b: u16) -> u16 {
        if a == 0 || b == 0 {
            0
        } else {
            self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize]
        }
    }

    fn inv(&self, a: u16) -> u16 {
        self.exp[self.size - 1 - self.log[a as usize] as usize]
    }

    /// α^e for any non-negative exponent.
    fn pow(&self, e: usize) -> u16 {
        self.exp[e % (self.size - 1)]
    }
}

/// Corrects `block` in place (data followed by `ec` error correction
/// codewords). Returns the number of corrected codewords.
pub(crate) fn correct(field: &Field, block: &mut [u16], ec: usize) -> Result<usize, DecodeError> {
    let n = block.len();
    if ec == 0 || ec > MAX_EC || n > field.size - 1 {
        return Err(DecodeError::Format("block size"));
    }
    // Syndromes S_j = r(α^(base + j)), r(x) = Σ block[i] x^(n-1-i).
    let mut syn = [0u16; MAX_EC];
    let mut clean = true;
    for (j, s) in syn.iter_mut().enumerate().take(ec) {
        let x = field.pow(field.base + j);
        let mut v = 0u16;
        for &c in block.iter() {
            v = field.mul(v, x) ^ c;
        }
        *s = v;
        clean &= v == 0;
    }
    if clean {
        return Ok(0);
    }

    // Berlekamp-Massey: error locator Λ(x) (low degree first).
    let mut lambda = [0u16; MAX_EC + 1];
    let mut prev = [0u16; MAX_EC + 1];
    lambda[0] = 1;
    prev[0] = 1;
    let (mut l, mut m, mut b) = (0usize, 1usize, 1u16);
    for k in 0..ec {
        let mut d = syn[k];
        for i in 1..=l {
            d ^= field.mul(lambda[i], syn[k - i]);
        }
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = field.mul(d, field.inv(b));
        let saved = lambda;
        for i in 0..=ec - m {
            lambda[i + m] ^= field.mul(coef, prev[i]);
        }
        if 2 * l <= k {
            l = k + 1 - l;
            prev = saved;
            b = d;
            m = 1;
        } else {
            m += 1;
        }
    }
    if 2 * l > ec {
        return Err(DecodeError::TooManyErrors);
    }

    // Ω(x) = S(x) Λ(x) mod x^ec.
    let mut omega = [0u16; MAX_EC];
    for i in 0..ec {
        let mut v = 0u16;
        for j in 0..=i.min(l) {
            v ^= field.mul(lambda[j], syn[i - j]);
        }
        omega[i] = v;
    }
    let eval = |poly: &[u16], x: u16| {
        poly.iter()
            .rev()
            .fold(0u16, |acc, &c| field.mul(acc, x) ^ c)
    };

    // Chien search over the block positions, then Forney for each root.
    let mut found = 0;
    for (p, c) in block.iter_mut().enumerate() {
        let power = n - 1 - p;
        let x_inv = field.inv(field.pow(power));
        if eval(&lambda[..=l], x_inv) != 0 {
            continue;
        }
        // Formal derivative in characteristic 2: odd terms only.
        let mut deriv = 0u16;
        let mut xp = 1u16;
        let x_inv_sq = field.mul(x_inv, x_inv);
        for i in (1..=l).step_by(2) {
            deriv ^= field.mul(lambda[i], xp);
            xp = field.mul(xp, x_inv_sq);
        }
        if deriv == 0 {
            return Err(DecodeError::TooManyErrors);
        }
        // e = X^(1 - base) Ω(X^-1) / Λ'(X^-1).
        let mut e = field.mul(eval(&omega[..ec], x_inv), field.inv(deriv));
        if field.base == 0 {
            e = field.mul(e, field.pow(power));
        }
        *c ^= e;
        found += 1;
    }
    if found != l {
        return Err(DecodeError::TooManyErrors);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Systematic encoding (remainder of data·x^ec by the generator), so the
    /// tests do not depend on any symbology's encoder.
    fn encode(field: &Field, data: &[u16], ec: usize, out: &mut [u16]) -> usize {
        let mut generator = [0u16; 64];
        generator[0] = 1;
        for i in 0..ec {
            let root = field.pow(field.base + i);
            for j in (1..=i + 1).rev() {
                generator[j] = generator[j - 1] ^ field.mul(generator[j], root);
            }
            generator[0] = field.mul(generator[0], root);
        }
        // generator[k] is the x^k coefficient; generator[ec] == 1.
        let n = data.len() + ec;
        out[..data.len()].copy_from_slice(data);
        out[data.len()..n].fill(0);
        let mut rem = [0u16; 64];
        for &d in data {
            let factor = d ^ rem[ec - 1];
            for k in (1..ec).rev() {
                rem[k] = rem[k - 1] ^ field.mul(factor, generator[k]);
            }
            rem[0] = field.mul(factor, generator[0]);
        }
        for k in 0..ec {
            out[data.len() + k] = rem[ec - 1 - k];
        }
        n
    }

    #[test]
    fn test_corrects_up_to_half_the_ec_codewords() {
        for (poly, size, base) in [
            (0x11D, 256, 0),
            (0x12D, 256, 1),
            (0x43, 64, 1),
            (0x13, 16, 1),
        ] {
            let field = Field::new(poly, size, base);
            let data: [u16; 9] = core::array::from_fn(|i| (i as u16 * 7 + 3) % size as u16);
            let ec = 6;
            let mut block = [0u16; 32];
            let n = encode(&field, &data, ec, &mut block);
            assert_eq!(correct(&field, &mut block[..n], ec), Ok(0));
            let original = block;
            // Three errors, including the first and last codewords.
            block[0] ^= 1;
            block[5] ^= (size - 1) as u16;
            block[n - 1] ^= 2;
            assert_eq!(correct(&field, &mut block[..n], ec), Ok(3));
            assert_eq!(block, original);
            // Four errors are too many for 6 EC codewords.
            block[1] ^= 1;
            block[2] ^= 1;
            block[3] ^= 1;
            block[4] ^= 1;
            assert!(correct(&field, &mut block[..n], ec).is_err() || block != original);
        }
    }
}
