//! Pure-Rust binary→decimal path of JDK17 `jdk.internal.math.FloatingDecimal`.
//! Mirrors `getBinaryToASCIIConverter` → `BinaryToASCIIBuffer.dtoa` → `getChars`.
use crate::jdk_fdbig::FDBigInteger as Big;

const EXP_SHIFT: i32 = 52;
const EXP_BIAS: i32 = 1023;
const FRACT_MASK: u64 = (1u64 << 52) - 1;
const FRACT_HOB: u64 = 1u64 << 52;
const EXP_ONE: u64 = (EXP_BIAS as u64) << 52;
const EXP_MASK: u64 = 0x7ffu64 << 52;
const N5_BITS: [i32; 27] = [0,3,5,7,10,12,14,17,19,21,24,26,28,31,33,35,38,40,42,45,47,49,52,54,56,59,61];

fn n5_bits(n: i32) -> i32 { N5_BITS.get(n as usize).copied().unwrap_or(n * 3) }

fn insignificant_digits(mut v: u64) -> i32 {
    let mut i = 0;
    while v >= 10 { v /= 10; i += 1; }
    i
}

fn insignificant_digits_for_pow2(p2: i32) -> i32 {
    if p2 > 1 && p2 < 64 { insignificant_digits(1u64 << p2) } else { 0 }
}

fn estimate_dec_exp(fract_bits: u64, bin_exp: i32) -> i32 {
    let d2 = f64::from_bits(EXP_ONE | (fract_bits & FRACT_MASK));
    let d = (d2 - 1.5) * 0.289529654 + 0.176091259
        + f64::from(bin_exp) * 0.301029995663981;
    // Java uses floor for negative values, truncation for positive.
    d.floor() as i32
}

struct AsciiBuffer {
    negative: bool,
    dec_exp: i32,
    digits: Vec<u8>,
    exact: bool,
    rounded_up: bool,
}

impl AsciiBuffer {
    fn roundup(&mut self) {
        let mut i = self.digits.len() - 1;
        let mut q = self.digits[i];
        if q == b'9' {
            while q == b'9' && i > 0 {
                self.digits[i] = b'0';
                i -= 1;
                q = self.digits[i];
            }
            if q == b'9' {
                self.dec_exp += 1;
                self.digits[0] = b'1';
                return;
            }
        }
        self.digits[i] = q + 1;
        self.rounded_up = true;
    }

    fn develop_long_digits(&mut self, mut dec_exp: i32, mut lvalue: u64, insignificant: i32) {
        if insignificant != 0 {
            let pow10 = (5u64.pow(insignificant as u32)) << insignificant;
            let residue = lvalue % pow10;
            lvalue /= pow10;
            dec_exp += insignificant;
            if residue >= (pow10 >> 1) { lvalue += 1; }
        }
        let mut rev = Vec::new();
        while lvalue % 10 == 0 { dec_exp += 1; lvalue /= 10; }
        while lvalue != 0 { rev.push(b'0' + (lvalue % 10) as u8); lvalue /= 10; }
        rev.reverse();
        self.dec_exp = dec_exp + rev.len() as i32;
        self.digits = rev;
    }

    fn dtoa(&mut self, bin_exp: i32, mut fract_bits: u64, n_significant_bits: i32) {
        self.exact = false;
        self.rounded_up = false;
        let tail_zeros = fract_bits.trailing_zeros() as i32;
        let n_fract_bits = EXP_SHIFT + 1 - tail_zeros;
        let n_tiny_bits = 0.max(n_fract_bits - bin_exp - 1);
        if (-(63 / 3)..=62).contains(&bin_exp)
            && n_tiny_bits < 27
            && n_fract_bits + (n_tiny_bits * 3) < 64
            && n_tiny_bits == 0
        {
            let insignificant = if bin_exp > n_significant_bits {
                insignificant_digits_for_pow2(bin_exp - n_significant_bits - 1)
            } else { 0 };
            if bin_exp >= EXP_SHIFT { fract_bits <<= (bin_exp - EXP_SHIFT) as u32; }
            else { fract_bits >>= (EXP_SHIFT - bin_exp) as u32; }
            self.develop_long_digits(0, fract_bits, insignificant);
            return;
        }
        let mut dec_exp = estimate_dec_exp(fract_bits, bin_exp);
        let b5 = 0.max(-dec_exp);
        let mut b2 = b5 + n_tiny_bits + bin_exp;
        let s5 = 0.max(dec_exp);
        let mut s2 = s5 + n_tiny_bits;
        let m5 = b5;
        let mut m2 = b2 - n_significant_bits;
        fract_bits >>= tail_zeros;
        b2 -= n_fract_bits - 1;
        let common = b2.min(s2);
        b2 -= common; s2 -= common; m2 -= common;
        if n_fract_bits == 1 { m2 -= 1; }
        if m2 < 0 { b2 -= m2; s2 -= m2; m2 = 0; }
        let bbits = n_fract_bits + b2 + n5_bits(b5);
        let tens_bits = s2 + 1 + n5_bits(s5 + 1);
        if bbits < 64 && tens_bits < 64 && !(bbits < 32 && tens_bits < 32) {
            // Faithful JDK17 signed-long path, including its two's-complement overflow behavior.
            let pow_s5 = (5i64).checked_pow(s5 as u32).expect("tenSbits<64");
            let mut b = (fract_bits as i64).wrapping_mul((5i64).checked_pow(b5 as u32).expect("Bbits<64")).wrapping_shl(b2 as u32);
            let s = pow_s5.wrapping_shl(s2 as u32);
            let mut m = (5i64).checked_pow(m5 as u32).expect("Mbits").wrapping_shl(m2 as u32);
            let tens = s.wrapping_mul(10);
            let mut digits = Vec::with_capacity(20);
            let mut q = (b / s) as u32;
            b = 10i64.wrapping_mul(b % s);
            m = m.wrapping_mul(10);
            let mut low = b < m;
            let mut high = b.wrapping_add(m) > tens;
            if q == 0 && !high { dec_exp -= 1; } else { digits.push(b'0' + q as u8); }
            if dec_exp < -3 || dec_exp >= 8 { high = false; low = false; }
            while !low && !high {
                q = (b / s) as u32;
                b = 10i64.wrapping_mul(b % s);
                m = m.wrapping_mul(10);
                if m > 0 {
                    low = b < m;
                    high = b.wrapping_add(m) > tens;
                } else { low = true; high = true; }
                digits.push(b'0' + q as u8);
            }
            let low_diff = b.wrapping_shl(1).wrapping_sub(tens).cmp(&0);
            self.exact = b == 0;
            self.dec_exp = dec_exp + 1;
            self.digits = digits;
            if high {
                if low {
                    if low_diff == std::cmp::Ordering::Equal {
                        if (self.digits[self.digits.len() - 1] - b'0') & 1 != 0 { self.roundup(); }
                    } else if low_diff == std::cmp::Ordering::Greater { self.roundup(); }
                } else { self.roundup(); }
            }
            return;
        }
        let mut sval = Big::value_of_pow52(s5, s2);
        let bias = sval.get_normalization_bias() as i32;
        sval.shl_bits(bias as usize);
        let mut bval = Big::value_of_mul_pow52(fract_bits, b5, b2 + bias);
        let mut mval = Big::value_of_pow52(m5 + 1, m2 + bias + 1);
        let ten_sval = Big::value_of_pow52(s5 + 1, s2 + bias + 1);
        let mut digits = Vec::with_capacity(20);
        let mut q = bval.quo_rem_iteration(&sval);
        let mut low = bval.cmp_mag(&mval) == std::cmp::Ordering::Less;
        let mut high = ten_sval.add_and_cmp(&bval, &mval) != std::cmp::Ordering::Greater;
        if q == 0 && !high { dec_exp -= 1; } else { digits.push(b'0' + q as u8); }
        if dec_exp < -3 || dec_exp >= 8 { high = false; low = false; }
        while !low && !high {
            q = bval.quo_rem_iteration(&sval);
            mval.mult_by_10();
            low = bval.cmp_mag(&mval) == std::cmp::Ordering::Less;
            high = ten_sval.add_and_cmp(&bval, &mval) != std::cmp::Ordering::Greater;
            digits.push(b'0' + q as u8);
        }
        let low_diff = if high && low {
            let mut twice = bval.clone(); twice.shl_bits(1); twice.cmp_mag(&ten_sval)
        } else { std::cmp::Ordering::Equal };
        self.exact = bval.is_zero();
        self.dec_exp = dec_exp + 1;
        self.digits = digits;
        if high {
            if low {
                if low_diff == std::cmp::Ordering::Equal {
                    if (self.digits[self.digits.len() - 1] - b'0') & 1 != 0 { self.roundup(); }
                } else if low_diff == std::cmp::Ordering::Greater { self.roundup(); }
            } else { self.roundup(); }
        }
    }

    fn format(&self) -> String {
        let mut out = Vec::with_capacity(26);
        if self.negative { out.push(b'-'); }
        let n = self.digits.len() as i32;
        if self.dec_exp > 0 && self.dec_exp < 8 {
            let int_len = n.min(self.dec_exp);
            out.extend_from_slice(&self.digits[..int_len as usize]);
            if int_len < self.dec_exp {
                out.resize(out.len() + (self.dec_exp - int_len) as usize, b'0');
                out.extend_from_slice(b".0");
            } else {
                out.push(b'.');
                if int_len < n { out.extend_from_slice(&self.digits[int_len as usize..]); }
                else { out.push(b'0'); }
            }
        } else if self.dec_exp <= 0 && self.dec_exp > -3 {
            out.extend_from_slice(b"0.");
            for _ in 0..(-self.dec_exp) { out.push(b'0'); }
            out.extend_from_slice(&self.digits);
        } else {
            out.push(self.digits[0]); out.push(b'.');
            if n > 1 { out.extend_from_slice(&self.digits[1..]); } else { out.push(b'0'); }
            out.push(b'E');
            let e = if self.dec_exp <= 0 { out.push(b'-'); -self.dec_exp + 1 } else { self.dec_exp - 1 };
            out.extend_from_slice(e.to_string().as_bytes());
        }
        String::from_utf8(out).unwrap()
    }
}

/// Format `v` exactly like JDK17 `Double.toString(v)` (shortest round-tripping
/// decimal, Java exponent/capitalisation and always at least one fractional digit).
pub fn to_java_format(v: f64) -> String {
    let bits = v.to_bits();
    let negative = bits >> 63 != 0;
    let fraction = bits & FRACT_MASK;
    let mut bin_exp = ((bits & EXP_MASK) >> EXP_SHIFT) as i32;
    if bin_exp == 2047 {
        return if fraction == 0 { if negative { "-Infinity" } else { "Infinity" } } else { "NaN" }.to_string();
    }
    if bin_exp == 0 && fraction == 0 {
        return if negative { "-0.0".into() } else { "0.0".into() };
    }
    let raw_exp = bin_exp;
    let fract_bits = if raw_exp == 0 {
        let leading = fraction.leading_zeros() as i32;
        let shift = leading - (63 - EXP_SHIFT);
        bin_exp = 1 - shift;
        fraction << shift
    } else { fraction | FRACT_HOB };
    let n_significant = if raw_exp == 0 {
        64 - (bits & FRACT_MASK).leading_zeros() as i32
    } else { EXP_SHIFT + 1 };
    let bin_exp = bin_exp - EXP_BIAS;
    let mut buf = AsciiBuffer { negative, dec_exp: 0, digits: Vec::new(), exact: false, rounded_up: false };
    buf.dtoa(bin_exp, fract_bits, n_significant);
    buf.format()
}

#[cfg(test)]
pub(crate) fn oracle_pairs() -> Vec<(u64, String)> {
    include_str!("../tests/data/jdk17_double_oracle.txt").lines().filter_map(|l| {
        let (hex, text) = l.split_once('|')?;
        Some((u64::from_str_radix(hex, 16).ok()?, text.to_string()))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oracle_compatibility_progress() {
        let pairs = oracle_pairs();
        assert_eq!(pairs.len(), 429);
        let pass = pairs.iter().filter(|(bits, want)| to_java_format(f64::from_bits(*bits)) == *want).count();
        let mut bad = Vec::new();
        for (bits, want) in &pairs {
            let got = to_java_format(f64::from_bits(*bits));
            if got != *want && bad.len() < 12 { bad.push(format!("{bits:016x} want={want} got={got}")); }
        }
        eprintln!("JDK17 oracle: {pass}/{} pass; first diffs: {bad:?}", pairs.len());
        assert_eq!(pass, pairs.len());
    }
    #[test]
    fn special_values_native_text() {
        assert_eq!(to_java_format(-0.0), "-0.0");
        assert_eq!(to_java_format(f64::NAN), "NaN");
        assert_eq!(to_java_format(f64::INFINITY), "Infinity");
        assert_eq!(to_java_format(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn jdk17_shortest_boundary_cases() {
        assert_eq!(to_java_format(f64::MIN_POSITIVE), "2.2250738585072014E-308");
        assert_eq!(to_java_format(f64::from_bits(1)), "4.9E-324");
        assert_eq!(to_java_format(f64::MAX), "1.7976931348623157E308");
        assert_eq!(to_java_format(1e23), "9.999999999999999E22");
        assert_eq!(to_java_format(-1e23), "-9.999999999999999E22");
        assert_eq!(to_java_format(1e7), "1.0E7");
        assert_eq!(to_java_format(1e-3), "0.001");
        assert_eq!(to_java_format(f64::from_bits(0x7ff8_0000_0000_0001)), "NaN");
    }
}
