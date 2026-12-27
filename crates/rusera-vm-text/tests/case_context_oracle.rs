//! Final_Sigma 词边界上下文与 JDK 17 `String.toLowerCase(Locale.ROOT)` 对拍。
//!
//! 数据 `data/lower_string_vectors.tsv` 由 `data/gen/LowerStringsProbe.java`
//! （JDK 17，seed 20261219，5000 行）导出：每行 `<input units hex>\t<expected units hex>`。
//! 覆盖字母/数字/词内标点、组合记号、Cf 格式字符、CJK/假名/谚文、代理项与松散代理。

use rusera_vm_text::lower_units;

const VECTORS: &str = include_str!("../data/lower_string_vectors.tsv");

fn parse_units(hex: &str) -> Vec<u16> {
    if hex.trim().is_empty() {
        return Vec::new();
    }
    hex.split(' ')
        .map(|t| u16::from_str_radix(t, 16).expect("unit hex"))
        .collect()
}

#[test]
fn lowercase_string_vectors_match_jdk17_oracle() {
    let mut rows = 0usize;
    for (i, line) in VECTORS.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let mut cols = line.split('\t');
        let input = parse_units(cols.next().unwrap_or_else(|| panic!("line {} input", i + 1)));
        let expected = parse_units(cols.next().unwrap_or_else(|| panic!("line {} expected", i + 1)));
        assert!(cols.next().is_none(), "line {} extra columns", i + 1);
        let actual = lower_units(&input);
        assert_eq!(actual, expected, "line {} input {:04X?}", i + 1, input);
        rows += 1;
    }
    assert_eq!(rows, 5000, "vector row count");
}

#[test]
fn final_sigma_context_matches_jdk_word_break_rules() {
    // 期望 ς：Σ 前有 cased 且同词段内后无 cased（数字、内部标点、组合记号/格式字符不切词）。
    for input in [
        "A\u{03A3}",
        "A1\u{03A3}",
        "A1B\u{03A3}",
        "A\u{0301}\u{03A3}",
        "A'\u{03A3}",
        "A-B\u{03A3}",
        "A.B\u{03A3}",
        "1.5A\u{03A3}",
        "^1A\u{03A3}",
        "A\u{200B}\u{03A3}",
        "A\u{00AD}\u{03A3}",
        "A\u{3099}\u{03A3}",
        "\u{2160}\u{03A3}",
        "A_\u{03A3}",
        "A-\u{03A3}",
        "A.\u{03A3}",
        "A\u{203F}\u{03A3}",
        "$.5A\u{03A3}",
    ] {
        let out = lower_units(&input.encode_utf16().collect::<Vec<_>>());
        let s = String::from_utf16(&out).unwrap();
        assert!(s.ends_with('\u{03C2}') || s.contains('\u{03C2}'), "expect final sigma for {:04X?}: got {:04X?}", input.encode_utf16().collect::<Vec<_>>(), out);
    }
    // 期望 σ：词段在 Σ 前被切开，或词段在 Σ 后有 cased。
    for input in [
        "A \u{03A3}",
        "\u{03A3}\u{0041}",
        "A\u{03A3}B",
        "1\u{03A3}",
        "A\u{2019}\u{03A3}",
        "A\u{3041}\u{03A3}",
        "A\u{4E00}\u{03A3}",
        "A\u{3099}\u{03A3}B",
        "\u{0345}\u{03A3}",
        "A\u{3005}\u{03A3}",
        "\u{24B6}\u{03A3}",
        "A$\u{03A3}",
        "A1%\u{03A3}",
        "\u{00A2}\u{03A3}",
        "A\u{0301}\u{03A3}B",
        "\u{3005}\u{03A3}",
        "\u{4E00}\u{03A3}",
        "\u{3041}\u{03A3}",
        "\u{30A1}\u{03A3}",
    ] {
        let out = lower_units(&input.encode_utf16().collect::<Vec<_>>());
        let s = String::from_utf16(&out).unwrap();
        assert!(!s.contains('\u{03C2}'), "expect non-final sigma for {:04X?}: got {:04X?}", input.encode_utf16().collect::<Vec<_>>(), out);
    }
}
