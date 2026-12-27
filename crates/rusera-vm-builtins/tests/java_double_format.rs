//! L17-P4-6 shared JDK17 Double.toString port: independent 429-row JDK oracle
//! plus the boundary cases where Rust's shortest formatting differs.

use rusera_vm_patch::to_java_format;

#[test]
fn jdk17_oracle_429_rows_all_match() {
    let oracle = include_str!("../../rusera-vm-patch/tests/data/jdk17_double_oracle.txt");
    let mut checked = 0usize;
    for line in oracle.lines() {
        let (hex, want) = line.split_once('|').expect("oracle row");
        let bits = u64::from_str_radix(hex, 16).expect("hex bits");
        assert_eq!(to_java_format(f64::from_bits(bits)), want, "{hex}");
        checked += 1;
    }
    assert_eq!(checked, 429);
}

#[test]
fn boundary_specials_and_java_forms() {
    assert_eq!(to_java_format(f64::from_bits(1)), "4.9E-324");
    assert_ne!(to_java_format(f64::from_bits(1)), format!("{:e}", f64::from_bits(1)));
    assert_eq!(to_java_format(f64::MIN_POSITIVE), "2.2250738585072014E-308");
    assert_eq!(to_java_format(f64::MAX), "1.7976931348623157E308");
    assert_eq!(to_java_format(1e23), "9.999999999999999E22");
    assert_eq!(to_java_format(-1e23), "-9.999999999999999E22");
    assert_eq!(to_java_format(f64::NAN), "NaN");
    assert_eq!(to_java_format(-f64::NAN), "NaN");
    assert_eq!(to_java_format(f64::INFINITY), "Infinity");
    assert_eq!(to_java_format(f64::NEG_INFINITY), "-Infinity");
    assert_eq!(to_java_format(0.0), "0.0");
    assert_eq!(to_java_format(-0.0), "-0.0");
    assert_eq!(to_java_format(999.0), "999.0");
    assert_eq!(to_java_format(9999.0), "9999.0");
    assert_eq!(to_java_format(0.001), "0.001");
    assert_eq!(to_java_format(0.000999), "9.99E-4");
    assert_eq!(to_java_format(1e7), "1.0E7");
}

#[test]
fn deterministic_boundary_walk_round_trips_exactly() {
    // Guard low subnormals, exponent boundaries, and max-adjacent values; every
    // formatted decimal must parse back to the exact same IEEE-754 bit pattern.
    let mut cases = vec![0u64, 1, 2, 0x000f_ffff_ffff_ffff, 0x0010_0000_0000_0000,
        0x3ff0_0000_0000_0000, 0x405f_ffff_ffff_ffff, 0x4060_0000_0000_0000,
        0x7fef_ffff_ffff_ffff];
    for exp in 1..=2046u64 {
        cases.push(exp << 52);
        cases.push((exp << 52) | 0x000f_ffff_ffff_ffff);
    }
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..2048 {
        x ^= x << 7;
        x ^= x >> 9;
        x ^= x << 8;
        let bits = x & 0x7fff_ffff_ffff_ffff;
        if (bits & 0x7ff0_0000_0000_0000) != 0x7ff0_0000_0000_0000 {
            cases.push(bits);
            cases.push(bits | (1 << 63));
        }
    }
    for bits in cases {
        let value = f64::from_bits(bits);
        let text = to_java_format(value);
        let parsed: f64 = text.parse().expect("Java format parses as decimal");
        assert_eq!(parsed.to_bits(), bits, "{bits:016x}: {text}");
    }
}
