//! 归档核对：「3,068 vs 2,878」那 190 项差异。
//!
//! `data/rust_std_vs_jdk17_case_diff.tsv` 是 rustc 1.99.0 std（Unicode 16）
//! `char::to_lowercase()/to_uppercase()` 与 JDK17 `case_table.tsv` 的全码点差集：
//! 190 行 = 95 L + 95 U，164 astral + 26 BMP，JDK17 列全部为恒等（JDK17 没有映射，
//! Rust std 因较新 Unicode 版本有映射）。生成器 `data/gen/RustStdCaseDiffProbe.rs`。
//!
//! 断言：crate 输出跟 JDK17 恒等（不跟 rustc std 走）；同时确保每一行都不空转
//! （rust 列 != jdk 列，且 jdk 列 == 恒等）。

use rusera_vm_text::case::{lower_units, upper_units};

fn hex_units(hex: &str) -> Vec<u16> {
    assert!(hex.len() % 4 == 0, "unit hex length: {hex}");
    (0..hex.len())
        .step_by(4)
        .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).unwrap())
        .collect()
}

fn cp_units(cp: u32) -> Vec<u16> {
    if cp < 0x10000 {
        vec![cp as u16]
    } else {
        let v = cp - 0x10000;
        vec![0xD800 + (v >> 10) as u16, 0xDC00 + (v & 0x3FF) as u16]
    }
}

#[test]
fn crate_follows_jdk17_not_rustc_std_on_190_extra_rows() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/rust_std_vs_jdk17_case_diff.tsv"
    );
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let mut total = 0usize;
    let mut lower_rows = 0usize;
    let mut upper_rows = 0usize;
    let mut astral_rows = 0usize;
    for (lineno, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4, "line {}: {:?}", lineno + 1, line);
        let cp = u32::from_str_radix(cols[1], 16).unwrap();
        let rust_units = hex_units(cols[2]);
        let jdk_units = hex_units(cols[3]);
        let identity = cp_units(cp);
        assert_eq!(
            jdk_units, identity,
            "line {} U+{cp:04X}: JDK17 side must be identity",
            lineno + 1
        );
        assert_ne!(
            rust_units, jdk_units,
            "line {} U+{cp:04X}: row must record a real Rust-std vs JDK17 divergence",
            lineno + 1
        );
        let got = match cols[0] {
            "L" => {
                lower_rows += 1;
                lower_units(&identity)
            }
            "U" => {
                upper_rows += 1;
                upper_units(&identity)
            }
            other => panic!("line {}: bad kind {other}", lineno + 1),
        };
        assert_eq!(
            got, jdk_units,
            "line {} U+{cp:04X} {}: crate must follow JDK17 identity, not rustc std {:?}",
            lineno + 1,
            cols[0],
            rust_units
        );
        if cp > 0xFFFF {
            astral_rows += 1;
        }
        total += 1;
    }
    assert_eq!(total, 190, "archived diff row count");
    assert_eq!(lower_rows, 95, "lowercase diff rows");
    assert_eq!(upper_rows, 95, "uppercase diff rows");
    assert_eq!(astral_rows, 164, "astral diff rows");
}
