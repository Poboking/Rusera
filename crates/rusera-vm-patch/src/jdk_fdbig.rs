//! Pure-Rust port of the integer core used by JDK17 `jdk.internal.math.FDBigInteger`.
//!
//! Representation is normalized little-endian `u32` limbs in a fixed array (no heap
//! allocation after construction). Arithmetic uses `u64` intermediates so carries never
//! wrap. Values are non-negative; Java's `smallValue` cache is an optimization only and
//! does not change results, so every value has one canonical limb representation here.
const MAX_WORDS: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FDBigInteger {
    limbs: [u32; MAX_WORDS],
    len: usize,
    /// Binary shift carried separately by Java; materialized eagerly in this port.
    offset: i32,
}

impl FDBigInteger {
    pub(crate) fn zero() -> Self {
        Self { limbs: [0; MAX_WORDS], len: 0, offset: 0 }
    }

    pub(crate) fn from_u64(mut v: u64) -> Self {
        let mut r = Self::zero();
        while v != 0 {
            r.limbs[r.len] = v as u32;
            r.len += 1;
            v >>= 32;
        }
        r
    }

    fn normalize(&mut self) {
        while self.len > 0 && self.limbs[self.len - 1] == 0 {
            self.len -= 1;
        }
        if self.len == 0 { self.offset = 0; }
    }

    pub(crate) fn is_zero(&self) -> bool { self.len == 0 }

    /// Java `valueOfPow52(p5, p2)`: `5^p5 * 2^p2`.
    pub(crate) fn value_of_pow52(p5: i32, p2: i32) -> Self {
        assert!(p5 >= 0 && p2 >= 0);
        let mut r = Self::from_u64(1);
        r.mult_by_pow52(p5, p2);
        r
    }

    pub(crate) fn value_of_mul_pow52(value: u64, p5: i32, p2: i32) -> Self {
        assert!(p5 >= 0 && p2 >= 0);
        let mut r = Self::from_u64(value);
        r.mult_by_pow52(p5, p2);
        r
    }

    pub(crate) fn mult_by_pow52(&mut self, p5: i32, p2: i32) {
        assert!(p5 >= 0 && p2 >= 0);
        for _ in 0..p5 { self.mult_by_u32(5); }
        self.shl_bits(p2 as usize);
    }

    pub(crate) fn mult_by_10(&mut self) { self.mult_by_u32(10); }

    pub(crate) fn mult_by_u32(&mut self, m: u32) {
        if self.is_zero() || m == 1 { return; }
        let mut carry = 0u64;
        let mul = u64::from(m);
        for x in &mut self.limbs[..self.len] {
            let p = u64::from(*x) * mul + carry;
            *x = p as u32;
            carry = p >> 32;
        }
        if carry != 0 {
            assert!(self.len < MAX_WORDS, "FDBigInteger limb capacity");
            self.limbs[self.len] = carry as u32;
            self.len += 1;
        }
        self.normalize();
    }

    pub(crate) fn mult_by_10_ret(&self) -> Self { let mut r = self.clone(); r.mult_by_10(); r }
    pub(crate) fn left_shift_ret(&self, shift: usize) -> Self { let mut r = self.clone(); r.shl_bits(shift); r }

    /// Java `getNormalizationBias`: shift so the top limb lies in `[2^27, 2^31)`.
    pub(crate) fn get_normalization_bias(&self) -> usize {
        assert!(!self.is_zero());
        let zeros = self.limbs[self.len - 1].leading_zeros() as usize;
        if zeros < 4 { 28 + zeros } else { zeros - 4 }
    }

    /// Java `quoRemIteration`: q = self / S, self ← 10 * (self % S).
    /// Our divisor is normalized like Java's; compare/subtract gives the exact corrected quotient.
    pub(crate) fn quo_rem_iteration(&mut self, s: &Self) -> u32 {
        assert!(!s.is_zero());
        if self.cmp_mag(s) == std::cmp::Ordering::Less {
            self.mult_by_10();
            return 0;
        }
        let top = u64::from(self.limbs[self.len - 1]) / u64::from(s.limbs[s.len - 1]);
        let mut q = top.min(9) as u32;
        let mut prod = s.clone();
        prod.mult_by_u32(q);
        while q > 0 && prod.cmp_mag(self) == std::cmp::Ordering::Greater {
            q -= 1;
            prod = s.clone();
            prod.mult_by_u32(q);
        }
        let mut rem = self.sub(&prod);
        rem.mult_by_10();
        *self = rem;
        q
    }

    /// Java `addAndCmp(x, y)`: compare `self` with `x + y`.
    pub(crate) fn add_and_cmp(&self, x: &Self, y: &Self) -> std::cmp::Ordering {
        self.cmp_mag(&x.add(y))
    }

    pub(crate) fn shl_bits(&mut self, shift: usize) {
        if self.is_zero() || shift == 0 { return; }
        let words = shift / 32;
        let bits = (shift % 32) as u32;
        let extra = usize::from(bits != 0);
        assert!(self.len + words + extra <= MAX_WORDS, "FDBigInteger limb capacity");
        let mut out = [0u32; MAX_WORDS];
        let mut carry = 0u32;
        for i in 0..self.len {
            let x = self.limbs[i];
            if bits == 0 { out[i + words] = x; }
            else {
                out[i + words] = (x << bits) | carry;
                carry = x >> (32 - bits);
            }
        }
        if carry != 0 { out[self.len + words] = carry; }
        self.len += words + extra;
        self.limbs = out;
        self.normalize();
    }

    pub(crate) fn cmp_mag(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match self.len.cmp(&other.len) {
            Ordering::Equal => {
                for i in (0..self.len).rev() {
                    match self.limbs[i].cmp(&other.limbs[i]) {
                        Ordering::Equal => continue,
                        ord => return ord,
                    }
                }
                Ordering::Equal
            }
            ord => ord,
        }
    }

    /// Non-negative sum, `u64` limb carry.
    pub(crate) fn add(&self, other: &Self) -> Self {
        let n = self.len.max(other.len);
        let mut r = Self::zero();
        let mut carry = 0u64;
        for i in 0..n {
            let a = u64::from(self.limbs.get(i).copied().unwrap_or(0));
            let b = u64::from(other.limbs.get(i).copied().unwrap_or(0));
            let s = a + b + carry;
            r.limbs[i] = s as u32;
            carry = s >> 32;
        }
        r.len = n;
        if carry != 0 { r.limbs[n] = carry as u32; r.len += 1; }
        r.normalize();
        r
    }

    /// Non-negative difference; caller guarantees `self >= other` (Java preconditions).
    pub(crate) fn sub(&self, other: &Self) -> Self {
        assert!(self.cmp_mag(other) != std::cmp::Ordering::Less, "FDBigInteger negative subtraction");
        let mut r = self.clone();
        let mut borrow = 0u64;
        for i in 0..self.len {
            let a = u64::from(self.limbs[i]);
            let b = u64::from(other.limbs.get(i).copied().unwrap_or(0)) + borrow;
            if a >= b { r.limbs[i] = (a - b) as u32; borrow = 0; }
            else { r.limbs[i] = ((1u64 << 32) + a - b) as u32; borrow = 1; }
        }
        assert_eq!(borrow, 0);
        r.normalize();
        r
    }

    /// Divide by one limb, returning quotient and remainder (Java `quoRemIteration` building block).
    pub(crate) fn div_rem_u32(&self, divisor: u32) -> (Self, u32) {
        assert!(divisor != 0);
        let mut q = Self::zero();
        let mut rem = 0u64;
        for i in (0..self.len).rev() {
            let cur = (rem << 32) | u64::from(self.limbs[i]);
            q.limbs[i] = (cur / u64::from(divisor)) as u32;
            rem = cur % u64::from(divisor);
        }
        q.len = self.len;
        q.normalize();
        (q, rem as u32)
    }

    /// Decimal digits of a non-negative value, big-endian (helper for dtoa long path tests).
    pub(crate) fn to_decimal_string(&self) -> String {
        if self.is_zero() { return "0".to_string(); }
        let mut v = self.clone();
        let mut out = Vec::new();
        while !v.is_zero() {
            let (q, rem) = v.div_rem_u32(1_000_000_000);
            v = q;
            if v.is_zero() {
                let mut tail = rem;
                while tail != 0 { out.push(b'0' + (tail % 10) as u8); tail /= 10; }
            } else {
                let mut tail = rem;
                for _ in 0..9 { out.push(b'0' + (tail % 10) as u8); tail /= 10; }
            }
        }
        out.reverse();
        String::from_utf8(out).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::FDBigInteger;
    use std::cmp::Ordering;

    #[test]
    fn canonical_zero_and_normalization() {
        assert_eq!(FDBigInteger::zero().to_decimal_string(), "0");
        assert_eq!(FDBigInteger::from_u64(0), FDBigInteger::zero());
        let a = FDBigInteger::from_u64(u32::MAX as u64);
        let b = a.add(&FDBigInteger::from_u64(1));
        assert_eq!(b.to_decimal_string(), "4294967296");
        assert_eq!(b.len, 2);
        assert_eq!(FDBigInteger::zero().cmp_mag(&b), Ordering::Less);
    }

    #[test]
    fn pow52_and_multiplication_roundtrip() {
        let x = FDBigInteger::value_of_pow52(10, 7);
        assert_eq!(x.to_decimal_string(), "1250000000");
        let y = FDBigInteger::value_of_mul_pow52(49, 5, 3);
        assert_eq!(y.to_decimal_string(), "1225000"); // 49*3125*8
        let mut z = FDBigInteger::from_u64(49);
        z.mult_by_pow52(5, 3);
        assert_eq!(z, y);
        let mut ten = FDBigInteger::from_u64(123456789);
        ten.mult_by_10();
        assert_eq!(ten.to_decimal_string(), "1234567890");
    }

    #[test]
    fn carry_borrow_shift_cross_limb_boundaries() {
        let m = FDBigInteger::from_u64(u64::MAX);
        let sum = m.add(&FDBigInteger::from_u64(1));
        assert_eq!(sum.to_decimal_string(), "18446744073709551616");
        assert_eq!(sum.sub(&FDBigInteger::from_u64(1)), m);
        let mut s = FDBigInteger::from_u64(1);
        s.shl_bits(65);
        assert_eq!(s.len, 3);
        assert_eq!(s.to_decimal_string(), "36893488147419103232");
        assert_eq!(s.sub(&m).add(&m), s);
        let mut wide = FDBigInteger::from_u64(0x8000_0001);
        wide.shl_bits(31);
        assert_eq!(wide.len, 2);
        assert_eq!(wide.limbs[1], 0x4000_0000);
        assert_eq!(wide.limbs[0], 0x8000_0000);
    }

    #[test]
    fn exact_division_and_large_power_shape() {
        let a = FDBigInteger::from_u64(1_000_000_007u64 * 123_456_789u64);
        let (q, r) = a.div_rem_u32(123_456_789);
        assert_eq!(r, 0);
        assert_eq!(q.to_decimal_string(), "1000000007");
        let (q2, r2) = FDBigInteger::from_u64(u64::MAX).div_rem_u32(10);
        assert_eq!(r2, 5);
        assert_eq!(q2.to_decimal_string(), "1844674407370955161");
        let p5 = FDBigInteger::value_of_pow52(340, 0);
        let s = p5.to_decimal_string();
        assert_eq!(s.len(), 238); // floor(340*log10(5))+1
        assert!(s.starts_with("44647944"));
    }
}
