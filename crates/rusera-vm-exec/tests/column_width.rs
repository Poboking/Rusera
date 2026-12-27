//! W22-L1 第二轮：列 UI 标签 `PRINTFORM %ABL_TR(LOCAL),12%:`（`PRINT_STATE.ERB:306`）
//! 右对齐补位的合流形状。
//!
//! 根因：游戏 `emuera.config:56` = `CHINESE_HANS`（界面码页 CP936）。C# `FormatPercent`
//! （`StrForm.cs:62-84`）用 `LangManager.GetStrlenLang`（码页字节数）算 `num = width -
//! (bytes - len)`；Rust `render_percent`（`form_render.rs:128-155`）公式同形，但生产调用点
//! `expr.rs:506` 走 `render_conv_i64` 硬编码 CP932。全角拉丁前缀（Ｃ/Ｖ/Ａ/Ｂ/Ｍ，U+FF21–FF5A）
//! 在 vendored CP932 表落替换字节（1 字节），实测 `Ｃ感觉` CP932=5 字节 → 补 7 空格，
//! 而 CP936=6 字节 → 补 6 空格（golden seq201 line23 首片段）。
//!
//! 正确口径是经 [`render_conv_i64_with_strlen`] 注入 `CodePage::Cp936.strlen_fn()`
//! （`CodePage::from_use_language("chinese_hans")`）。本测试钉住注入缝的 golden 形状；
//! expr.rs 生产调用点 + KernelExec codec 字段 + realturn driver 配置注入属跨 ownership 接线
//! （见 W22-L1 交付消息 hunk）。

use rusera_vm_exec::render_conv_i64_with_strlen;
use rusera_vm_text::codepage::CodePage;
use rusera_vm_types::{ErbStr, Value};

fn pad_percent(label: &str, width: i64, cp: CodePage) -> String {
    let mut out = Vec::new();
    render_conv_i64_with_strlen(
        &Value::Str(ErbStr::from_str(label)),
        Some(width),
        false,
        &mut out,
        cp.strlen_fn(),
    )
    .expect("percent render");
    String::from_utf16_lossy(&out)
}

#[test]
fn column_label_width_matches_cp936_golden_shape() {
    let cp = CodePage::from_use_language("chinese_hans").expect("CHINESE_HANS -> CP936");
    assert_eq!(cp, CodePage::Cp936);

    // CASE1 性素质 11 列（TEMP_CHARA_LIST_BY_DT_FUNC.ERB:716/720），width=12 右对齐。
    // 补位数 = 12 - 码页字节数（render_percent 的 pad 公式）。
    let cases: [(&str, &str); 11] = [
        ("Ｃ感觉", "      Ｃ感觉"), // 3 全角 = 6 字节 → 6
        ("Ｖ感觉", "      Ｖ感觉"),
        ("Ａ感觉", "      Ａ感觉"),
        ("Ｂ感觉", "      Ｂ感觉"),
        ("Ｍ感觉", "      Ｍ感觉"),
        ("亲密", "        亲密"), // 2 汉字 = 4 字节 → 8
        ("顺从", "        顺从"),
        ("欲望", "        欲望"),
        ("技巧", "        技巧"),
        ("侍奉精神", "    侍奉精神"), // 4 汉字 = 8 字节 → 4
        ("露出癖", "      露出癖"), // 3 汉字 = 6 字节 → 6
    ];
    for (label, expected) in cases {
        assert_eq!(pad_percent(label, 12, cp), expected, "label={label}");
    }

    // 拼上 ERB:306 的 ASCII 冒号即 golden seq201 line23 的首个标签 chunk。
    let chunk = format!("{}:", pad_percent("Ｃ感觉", 12, cp));
    assert_eq!(chunk, "      Ｃ感觉:");
}
