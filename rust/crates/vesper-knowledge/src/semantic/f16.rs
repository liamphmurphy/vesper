//! Port of `server/internal/semantic/f16.go`: IEEE 754 binary16 packing for
//! the private vector index.

use std::sync::LazyLock;

/// Maps every 16-bit IEEE 754 binary16 bit pattern to its `f32` value so
/// vector scans avoid bit-twiddling inside the inner dot-product loop.
static F16_TABLE: LazyLock<Vec<f32>> =
    LazyLock::new(|| (0..=u16::MAX).map(decode_float16).collect());

#[inline]
fn table(h: u16) -> f32 {
    // The table has exactly 65536 entries, so every `u16` is in range.
    F16_TABLE.get(usize::from(h)).copied().unwrap_or(0.0)
}

/// Converts an `f32` to IEEE 754 binary16 (Go `Float32ToFloat16`, including
/// its saturation to the largest finite value instead of infinity).
pub fn float32_to_float16(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let frac = bits & 0x7f_ffff;

    if exp == 0xff {
        // Inf or NaN.
        if frac != 0 {
            return sign | 0x7e00;
        }
        return sign | 0x7c00;
    }

    let mut exp16 = exp - 127 + 15;
    if exp16 >= 0x1f {
        // Overflow: saturate to the max finite float16 (65504) for unit vectors.
        return sign | 0x7bff;
    }
    if exp16 <= 0 {
        if exp16 < -10 {
            return sign;
        }
        // Subnormal.
        let mut mant = (frac | 0x80_0000) >> (1 - exp16) as u32;
        if (mant & 0x1000) != 0 && (mant & 0x2fff) != 0 {
            mant += 0x2000;
        }
        return sign | (mant >> 13) as u16;
    }

    let mut mant = frac;
    if (mant & 0x1000) != 0 && (mant & 0x2fff) != 0 {
        mant += 0x2000;
        if (mant & 0x80_0000) != 0 {
            mant = 0;
            exp16 += 1;
            if exp16 >= 0x1f {
                return sign | 0x7bff;
            }
        }
    }
    sign | ((exp16 as u16) << 10) | (mant >> 13) as u16
}

/// Converts an IEEE 754 binary16 pattern to `f32` via the lookup table.
pub fn float16_to_float32(h: u16) -> f32 {
    table(h)
}

fn decode_float16(h: u16) -> f32 {
    let sign = u32::from(h >> 15) << 31;
    let exp = u32::from((h >> 10) & 0x1f);
    let mut frac = u32::from(h & 0x3ff);
    match exp {
        0 => {
            if frac == 0 {
                return f32::from_bits(sign);
            }
            // Subnormal float16 -> normalize to float32.
            let mut e: i32 = -14;
            while (frac & 0x400) == 0 {
                frac <<= 1;
                e -= 1;
            }
            frac &= 0x3ff;
            f32::from_bits(sign | (((e + 127) as u32) << 23) | (frac << 13))
        }
        0x1f => {
            if frac == 0 {
                return f32::from_bits(sign | 0x7f80_0000);
            }
            f32::from_bits(sign | 0x7fc0_0000 | (frac << 13))
        }
        _ => f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13)),
    }
}

/// Returns an L2-normalized copy of `v` (or a zero vector if the norm is 0).
pub fn normalize(v: &[f32]) -> Vec<f32> {
    let sum: f64 = v.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    if sum <= 0.0 {
        return vec![0.0; v.len()];
    }
    let inv = (1.0 / sum.sqrt()) as f32;
    v.iter().map(|&x| x * inv).collect()
}

/// L2-normalizes `v` and packs it as little-endian float16 bytes (2 bytes per
/// dimension).
pub fn encode_vector(v: &[f32]) -> Vec<u8> {
    let norm = normalize(v);
    let mut buf = Vec::with_capacity(norm.len() * 2);
    for x in norm {
        buf.extend_from_slice(&float32_to_float16(x).to_le_bytes());
    }
    buf
}

/// Unpacks a little-endian float16 byte slice back into `f32` values.
#[allow(clippy::chunks_exact_to_as_chunks)]
pub fn decode_vector(buf: &[u8]) -> Vec<f32> {
    buf.chunks_exact(2)
        .map(|c| table(u16::from_le_bytes([c[0], c[1]])))
        .collect()
}

/// Dot product (cosine similarity for normalized vectors) between a
/// normalized `f32` query vector and a packed float16 vector. Returns 0 when
/// the lengths disagree or the query is empty.
pub fn dot_f16(query: &[f32], vec_f16: &[u8]) -> f32 {
    let n = query.len();
    if vec_f16.len() != n * 2 || n == 0 {
        return 0.0;
    }
    let at = |i: usize| table(u16::from_le_bytes([vec_f16[i * 2], vec_f16[i * 2 + 1]]));
    let mut sum = 0.0_f32;
    let mut i = 0;
    while i + 3 < n {
        sum += query[i] * at(i)
            + query[i + 1] * at(i + 1)
            + query[i + 2] * at(i + 2)
            + query[i + 3] * at(i + 3);
        i += 4;
    }
    while i < n {
        sum += query[i] * at(i);
        i += 1;
    }
    sum
}

/// Dot product of two `f32` vectors of the same length (Go `dotSlice`).
pub(crate) fn dot_slice(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of `TestFloat16RoundTripAndDotProduct`.
    #[test]
    fn float16_round_trip_and_dot_product() {
        let a = [0.5, -0.25, 0.75, 0.125, -0.6, 0.33, 0.0, 0.91];
        let b = [0.4, -0.30, 0.80, 0.100, -0.5, 0.25, 0.1, 0.88];
        let norm_a = normalize(&a);
        let norm_b = normalize(&b);
        let expected: f64 = norm_a
            .iter()
            .zip(&norm_b)
            .map(|(x, y)| f64::from(*x) * f64::from(*y))
            .sum();
        let got = f64::from(dot_f16(&norm_a, &encode_vector(&b)));
        assert!(
            (got - expected).abs() <= 0.003,
            "DotF16 drift too high: got {got:.6}, expected {expected:.6}"
        );
        let own = f64::from(dot_f16(&norm_a, &encode_vector(&a)));
        assert!((own - 1.0).abs() <= 0.003, "self-dot {own:.6}");
    }

    #[test]
    fn float16_edge_values() {
        assert_eq!(float32_to_float16(0.0), 0);
        assert_eq!(float32_to_float16(1.0), 0x3c00);
        assert_eq!(float32_to_float16(-2.0), 0xc000);
        assert_eq!(float32_to_float16(1.0e9), 0x7bff);
        assert_eq!(float32_to_float16(f32::INFINITY), 0x7c00);
        assert_eq!(float32_to_float16(f32::NAN), 0x7e00);
        assert_eq!(float16_to_float32(0x3c00), 1.0);
        assert_eq!(float16_to_float32(0xc000), -2.0);
        assert_eq!(float16_to_float32(0x7c00), f32::INFINITY);
        assert!(float16_to_float32(0x7e00).is_nan());
        // Smallest subnormal half: 2^-24.
        assert_eq!(float16_to_float32(0x0001), 2.0_f32.powi(-24));
        assert_eq!(dot_f16(&[1.0], &[0, 0, 0]), 0.0);
        assert_eq!(normalize(&[0.0, 0.0]), vec![0.0, 0.0]);
        assert_eq!(decode_vector(&encode_vector(&[3.0, 4.0])).len(), 2);
    }
}
