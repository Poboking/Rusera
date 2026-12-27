//! 大小写（Kotlin `String.uppercase()/lowercase()`，即 JDK `Locale.ROOT` 全映射）。
//!
//! 逐码点映射表来自 `data/fixtures/text-rng/case_table.tsv`（由
//! `gen/TextOracle.java` 从 JDK17 `toUpperCase(Locale.ROOT)` / `toLowerCase(Locale.ROOT)`
//! 扫描 0..=0x10FFFF 导出，只收"结果 != 输入"的行，支持一对多，例如 ß→SS、İ→i+0307）。
//! 表里没有的码点恒等输出（孤立代理项原样保留）。
//!
//! `lowercase()` 的 `Final_Sigma` 上下文规则：JDK `ConditionalSpecialCasing.java:193-222`
//! 用 `BreakIterator.getWordInstance(Locale.ROOT)` 判词边界（`isBoundary` = `following(i-1)==i`），
//! 同一词段内前有 cased 且后无 cased 才落成 'ς'。`case_ctx.rs` 逐行移植 JDK 17
//! `sun.text.RuleBasedBreakIterator` 的正/反向状态表（反射导出的 20×22 / 15×22 表）与
//! `handleNext`/`handlePrevious`/`following`/`isBoundary` 的游标副作用，以及
//! `ConditionalSpecialCasing.isCased` 的 cased 区间表，不再用 Unicode 规则近似。

use crate::units::{char_count, code_point_at};
use std::sync::OnceLock;

const CASE_TSV: &str = include_str!("../data/fixtures/text-rng/case_table.tsv");

pub const GREEK_CAPITAL_SIGMA: i32 = 0x03A3;
pub const GREEK_SMALL_SIGMA: u16 = 0x03C3;
pub const GREEK_SMALL_FINAL_SIGMA: u16 = 0x03C2;

struct CaseData {
    lower: Vec<(u32, Box<[u16]>)>,
    upper: Vec<(u32, Box<[u16]>)>,
}

fn table() -> &'static CaseData {
    static T: OnceLock<CaseData> = OnceLock::new();
    T.get_or_init(load)
}

fn load() -> CaseData {
    let mut lower = Vec::new();
    let mut upper = Vec::new();
    for line in CASE_TSV.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let kind = cols.next().expect("case row kind");
        let cp = u32::from_str_radix(cols.next().expect("case row cp"), 16).expect("case cp hex");
        let units = parse_units_hex(cols.next().expect("case row units"));
        let row = (cp, units);
        match kind {
            "L" => lower.push(row),
            "U" => upper.push(row),
            other => panic!("unknown case row kind {other}"),
        }
    }
    lower.sort_by_key(|r| r.0);
    upper.sort_by_key(|r| r.0);
    for w in lower.windows(2) {
        assert_ne!(w[0].0, w[1].0, "duplicate lower row for U+{:04X}", w[0].0);
    }
    for w in upper.windows(2) {
        assert_ne!(w[0].0, w[1].0, "duplicate upper row for U+{:04X}", w[0].0);
    }
    CaseData { lower, upper }
}

fn parse_units_hex(hex: &str) -> Box<[u16]> {
    assert!(hex.len() % 4 == 0, "unit hex length must be multiple of 4: {hex}");
    (0..hex.len())
        .step_by(4)
        .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).expect("unit hex"))
        .collect()
}

fn lookup(map: &[(u32, Box<[u16]>)], cp: u32) -> Option<&[u16]> {
    map.binary_search_by_key(&cp, |r| r.0).ok().map(|i| &*map[i].1)
}

/// Kotlin `String.uppercase()`（Locale.ROOT）。
pub fn upper_units(units: &[u16]) -> Vec<u16> {
    let t = table();
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let cp = code_point_at(units, i);
        let n = char_count(cp);
        match lookup(&t.upper, cp as u32) {
            Some(mapped) => out.extend_from_slice(mapped),
            None => out.extend_from_slice(&units[i..i + n]),
        }
        i += n;
    }
    out
}

/// Kotlin `String.lowercase()`（Locale.ROOT），含 Final_Sigma 上下文规则。
pub fn lower_units(units: &[u16]) -> Vec<u16> {
    let t = table();
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let cp = code_point_at(units, i);
        let n = char_count(cp);
        if cp == GREEK_CAPITAL_SIGMA {
            // 每个 Σ 新建一个 JdkWordIterator（与 JDK isFinalCased 一致）。
            let sigma = if crate::case_ctx::final_sigma_in(units, i) {
                GREEK_SMALL_FINAL_SIGMA
            } else {
                GREEK_SMALL_SIGMA
            };
            out.push(sigma);
        } else {
            match lookup(&t.lower, cp as u32) {
                Some(mapped) => out.extend_from_slice(mapped),
                None => out.extend_from_slice(&units[i..i + n]),
            }
        }
        i += n;
    }
    out
}

/// 表内行数（测试用）。
pub fn case_rows() -> (usize, usize) {
    let t = table();
    (t.lower.len(), t.upper.len())
}
