//! 码页（CP936/CP949/CP950）与 `LangCodec` 口径对拍（JDK 17）。
//!
//! 证据来源：
//! - `data/codepage_encode.tsv`：`data/gen/CodePageProbe.java` 导出的全量 65,536 码元 ×
//!   3 码页 `Charset.encode`（lenient REPLACE）输出。逐码元比较 `encode_replace`、
//!   `strlen`（单码元串）、`char_width`。
//! - `data/codepage_vectors.tsv`：同生成器导出的 74 条代表串向量（ASCII / 汉字 / 假名 /
//!   半角片假名 / 韩文谚文 / 合法代理对 / 孤立代理 / 全角 / 标点 / 混合），比较整串
//!   `encode_replace` 与 `LangCodec.strlen`（Kotlin `FormStringTerm.kt:405-413`）。
//! - 手工断言：`strlen` 三分支规则（全 ASCII 快路径 :406、无代理整串 :409、含代理逐码元
//!   :410-412），以及真实语料 `DLC/MOVINGHOME_WISH/搬家愿望.ERB:22` 的 `%"搬家状态",15%`
//!   在 CP936（真配置）与 CP932（缺省回落）下的补齐差。

use rusera_vm_text::codepage::{
    strlen_cp932, strlen_cp936, strlen_cp949, strlen_cp950, CodePage, DEFAULT_CODEPAGE,
};

fn read_data(name: &str) -> String {
    let path = format!("{}/data/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

fn hex_units(hex: &str) -> Vec<u16> {
    assert!(hex.len() % 4 == 0, "unit hex length: {hex}");
    (0..hex.len())
        .step_by(4)
        .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).unwrap())
        .collect()
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    assert!(hex.len() % 2 == 0, "byte hex length: {hex}");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn codepage_encode_strlen_char_width_match_jdk17_for_all_65536_units() {
    let text = read_data("codepage_encode.tsv");
    let codecs = [CodePage::Cp936, CodePage::Cp949, CodePage::Cp950];
    let mut rows = 0usize;
    for (lineno, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4, "tsv line {}: {line:?}", lineno + 1);
        let unit = u16::from_str_radix(cols[0], 16).unwrap();
        assert_eq!(unit as usize, rows, "unit order at line {}", lineno + 1);
        for (k, cp) in codecs.iter().enumerate() {
            let want = hex_bytes(cols[k + 1]);
            let got = cp.encode_replace(&[unit]);
            assert_eq!(
                got,
                want,
                "{} encode_replace unit {unit:04x}",
                cp.use_language()
            );
            assert_eq!(
                cp.strlen(&[unit]),
                want.len(),
                "{} strlen unit {unit:04x}",
                cp.use_language()
            );
            assert_eq!(
                cp.char_width(unit),
                want.len(),
                "{} char_width unit {unit:04x}",
                cp.use_language()
            );
        }
        rows += 1;
    }
    assert_eq!(rows, 0x1_0000, "table must cover every UTF-16 unit");
}

#[test]
fn codepage_vectors_encode_replace_and_strlen_match_jdk17() {
    let text = read_data("codepage_vectors.tsv");
    let mut count = 0usize;
    let mut seen: Vec<(CodePage, String)> = Vec::new();
    for (lineno, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 5, "vector line {}: {line:?}", lineno + 1);
        let cp = match cols[0] {
            "cp936" => CodePage::Cp936,
            "cp949" => CodePage::Cp949,
            "cp950" => CodePage::Cp950,
            other => panic!("unknown charset label {other:?} at line {}", lineno + 1),
        };
        let name = cols[1];
        let input = hex_units(cols[2]);
        let want_enc = hex_bytes(cols[3]);
        let want_len: usize = cols[4].parse().unwrap();

        assert_eq!(
            cp.encode_replace(&input),
            want_enc,
            "{} {name} encode_replace",
            cols[0]
        );
        assert_eq!(cp.strlen(&input), want_len, "{} {name} strlen", cols[0]);

        // Kotlin 三分支一致性：无代理码元的串 `strlen == encode` 字节长（整串快路径）。
        let has_surrogate = input.iter().any(|&u| (0xD800..=0xDFFF).contains(&u));
        if !has_surrogate {
            assert_eq!(
                want_len,
                want_enc.len(),
                "{} {name}: non-surrogate strlen must equal encoded length",
                cols[0]
            );
        }
        // 合法代理对：整串 JDK 编码器折成 1 个 `?`，逐码元 `charWidth` 累加 = 2。
        if name == "emoji_pair" {
            assert_eq!(want_enc, vec![0x3F], "{} emoji_pair encode", cols[0]);
            assert_eq!(want_len, 2, "{} emoji_pair strlen", cols[0]);
        }
        seen.push((cp, name.to_string()));
        count += 1;
    }
    assert_eq!(count, 74, "vector count");

    // 需求点名的字符类在三个码页的向量里都至少有一条（数据驱动，不在测试里手造期望值）。
    let required: &[(&str, &[&str])] = &[
        (
            "cp936",
            &[
                "ascii_letters",
                "hans_common",
                "japanese_kana",
                "halfwidth_kana",
                "lone_high",
                "emoji_pair",
                "hangul",
            ],
        ),
        (
            "cp949",
            &[
                "ascii_letters",
                "hangul_common",
                "hanja",
                "japanese_kana",
                "halfwidth_kana",
                "lone_low",
                "lone_high",
            ],
        ),
        (
            "cp950",
            &[
                "ascii_letters",
                "hant_common",
                "hanzi",
                "japanese_kana",
                "halfwidth_kana",
                "hangul",
                "lone_high",
            ],
        ),
    ];
    for (cp_label, cases) in required {
        let cp = match *cp_label {
            "cp936" => CodePage::Cp936,
            "cp949" => CodePage::Cp949,
            _ => CodePage::Cp950,
        };
        for case in *cases {
            assert!(
                seen.iter().any(|(c, n)| *c == cp && n == case),
                "{cp_label} vectors missing required case {case}"
            );
        }
    }
}

#[test]
fn strlen_matches_langcodec_three_branch_rule() {
    // 全 ASCII 快路径（`code < 0x80`，U+007F 计入 ASCII）→ 码元数。
    assert_eq!(CodePage::Cp936.strlen(&units("A\u{7F}~")), 3);
    // 无代理：整串 lenient 编码长度（JDK 向量 cp936/hans_common = 12）。
    assert_eq!(CodePage::Cp936.strlen(&units("简体中文测试")), 12);
    // CP932（`windows-31j`）：`中` 2 字节、`①` 8740 共 2 字节（`Shift_JIS` 只有 1 字节，
    // 码页主名裁定见 JvmTextCodecPort.kt:177-180）。
    assert_eq!(CodePage::Cp932.strlen(&units("中①")), 4);
    // CP936 半角假名不可映射：每个码元 1 个替换字节（FormStringTerm.kt:364 的 1:3F 行）。
    assert_eq!(
        CodePage::Cp936.encode_replace(&units("ｱｲ")),
        vec![0x3F, 0x3F]
    );
    assert_eq!(CodePage::Cp936.strlen(&units("ｱｲ")), 2);
    // 合法代理对：整串编码只出 1 个 `0x3F`；`strlen` 走逐码元分支 = 2（:396-412）。
    let emoji = [0xD83D, 0xDE00];
    for cp in [
        CodePage::Cp932,
        CodePage::Cp936,
        CodePage::Cp949,
        CodePage::Cp950,
    ] {
        assert_eq!(cp.encode_replace(&emoji), vec![0x3F]);
        assert_eq!(cp.strlen(&emoji), 2, "{}", cp.use_language());
    }
    assert_eq!(CodePage::Cp936.strlen(&units("A😀B")), 4);
    // 孤立代理：`charWidth` = 1，且不吞掉后一码元。
    assert_eq!(CodePage::Cp936.strlen(&[0xD83D]), 1);
    assert_eq!(
        CodePage::Cp936.encode_replace(&[0xD83D, 0x0041, 0xDE00]),
        vec![0x3F, 0x41, 0x3F]
    );

    // 真实语料：`DLC/MOVINGHOME_WISH/搬家愿望.ERB:22` 的 `%"搬家状态",15%`
    // （全量扫描 141 处 `%expr,width%`，其中 49 处的 expr 含汉字/中文左右）。
    // CP936（`emuera.config:56` = CHINESE_HANS → 936）: 搬/家/状/态 全 2 字节 = 8；
    // CP932（`LangCodec.DEFAULT`）: 态 U+6001 不可映射 → `3F` 1 字节，其余 2 字节 = 7。
    // Kotlin `FormStringTerm.kt:132` `num = width - (strlen - strValue.length)`：
    // 936 → 15-(8-4)=11 码元；932 → 15-(7-4)=12 码元（多补 1 个空格）。
    let word = units("搬家状态");
    let cp936_len = CodePage::Cp936.strlen(&word);
    let cp932_len = CodePage::Cp932.strlen(&word);
    assert_eq!((cp936_len, cp932_len), (8, 7));
    let pad = |len: usize| 15usize - (len - word.len());
    assert_eq!((pad(cp936_len), pad(cp932_len)), (11, 12));
    // 第二个真实例子：`DLC/实用设置补丁/实用设置.ERB:357` 的 `%"状态",10%`。
    let word2 = units("状态");
    assert_eq!(CodePage::Cp936.strlen(&word2), 4);
    assert_eq!(CodePage::Cp932.strlen(&word2), 3);
}

#[test]
fn can_encode_unit_matches_strict_jdk_path() {
    assert!(CodePage::Cp936.can_encode_unit('中' as u16));
    assert!(!CodePage::Cp936.can_encode_unit(0xFF71)); // ｱ 半角假名：GBK 不可映射
    assert!(CodePage::Cp932.can_encode_unit(0xFF71)); // CP932 可编码
    assert!(CodePage::Cp949.can_encode_unit('한' as u16));
    assert!(!CodePage::Cp950.can_encode_unit('한' as u16));
    assert!(CodePage::Cp950.can_encode_unit('繁' as u16));
    for cp in [
        CodePage::Cp932,
        CodePage::Cp936,
        CodePage::Cp949,
        CodePage::Cp950,
    ] {
        assert!(cp.can_encode_unit(0x0041), "{}", cp.use_language());
        assert!(!cp.can_encode_unit(0xD83D), "{}", cp.use_language());
        assert!(!cp.can_encode_unit(0xDE00), "{}", cp.use_language());
    }
}

#[test]
fn langcodec_value_parse_matches_kotlin_from_config() {
    assert_eq!(
        CodePage::from_use_language("JAPANESE"),
        Some(CodePage::Cp932)
    );
    assert_eq!(
        CodePage::from_use_language(" korean "),
        Some(CodePage::Cp949)
    );
    assert_eq!(
        CodePage::from_use_language("chinese_hans"),
        Some(CodePage::Cp936)
    );
    assert_eq!(
        CodePage::from_use_language("Chinese_Hant"),
        Some(CodePage::Cp950)
    );
    assert_eq!(CodePage::from_use_language("CHINESE-HANS"), None);
    // JVM `equalsIgnoreCase` 单码元折叠：U+017F（ſ）.upper = S、U+212A（KELVIN）.lower = k。
    assert_eq!(
        CodePage::from_use_language("JAPANE\u{017F}E"),
        Some(CodePage::Cp932)
    );
    assert_eq!(
        CodePage::from_use_language("\u{212A}OREAN"),
        Some(CodePage::Cp949)
    );

    // `from_config_value`：空/空白/无法识别 → DEFAULT（Kotlin :527、:528、:535）。
    // 整数形态是 `UseLanguage` 枚举值 0..=3（JAPANESE/KOREAN/CHINESE_HANS/CHINESE_HANT），
    // 不是码页号：`"932"` 越界 → DEFAULT（Kotlin :530-533 + :491）。
    // 全角 `２`、阿拉伯-印度 `٢` 被 `isAsciiDecimal` 挡掉（:545-555）。
    for raw in [
        "",
        "   ",
        "bogus",
        "CHINESE-HANS",
        "4",
        "-1",
        "932",
        "99999999999",
        "２",
        "٢",
        "+",
        "-",
    ] {
        assert_eq!(
            CodePage::from_config_value(raw),
            CodePage::DEFAULT,
            "raw={raw:?}"
        );
    }
    assert_eq!(CodePage::from_config_value("JAPANESE"), CodePage::Cp932);
    assert_eq!(
        CodePage::from_config_value("  CHINESE_HANS  "),
        CodePage::Cp936
    );
    assert_eq!(CodePage::from_config_value("0"), CodePage::Cp932);
    assert_eq!(CodePage::from_config_value("1"), CodePage::Cp949);
    assert_eq!(CodePage::from_config_value("2"), CodePage::Cp936);
    assert_eq!(CodePage::from_config_value("+3"), CodePage::Cp950);
    assert_eq!(CodePage::from_config_value("-0"), CodePage::Cp932);

    for (cp, codec) in [
        (932, CodePage::Cp932),
        (936, CodePage::Cp936),
        (949, CodePage::Cp949),
        (950, CodePage::Cp950),
    ] {
        assert_eq!(codec.codepage(), cp);
        assert_eq!(CodePage::from_codepage(cp), Some(codec));
    }
    assert_eq!(CodePage::from_codepage(0), None);
    assert_eq!(CodePage::DEFAULT.codepage(), 932);
    assert_eq!(DEFAULT_CODEPAGE, CodePage::Cp932);
}

#[test]
fn strlen_fn_dispatches_per_codepage_for_form_render_injection() {
    let sample = units("A简体中😀한ｱ");
    for cp in [
        CodePage::Cp932,
        CodePage::Cp936,
        CodePage::Cp949,
        CodePage::Cp950,
    ] {
        assert_eq!((cp.strlen_fn())(&sample), cp.strlen(&sample));
    }
    let dump = |f: fn(&[u16]) -> usize| f as usize;
    assert_eq!(dump(CodePage::Cp932.strlen_fn()), dump(strlen_cp932));
    assert_eq!(dump(CodePage::Cp936.strlen_fn()), dump(strlen_cp936));
    assert_eq!(dump(CodePage::Cp949.strlen_fn()), dump(strlen_cp949));
    assert_eq!(dump(CodePage::Cp950.strlen_fn()), dump(strlen_cp950));
    // 默认口径（`LangCodec.DEFAULT` = CP932）与 form_render 缺省一致。
    assert_eq!(dump(CodePage::DEFAULT.strlen_fn()), dump(strlen_cp932));
}
