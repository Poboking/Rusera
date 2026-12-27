//! exec HTML 字符串族薄适配层（w25 历史入口）。
//!
//! **唯一实现**在 `rusera-vm-fn::html_entities` / `rusera-vm-fn::html_substring`
//! （全程 UTF-16 code unit；见各模块文档与 Kotlin `HtmlMethods.kt:102-159, 1129-1446`）。
//! 本模块只保留 exec 侧出口名与回归测试，不再持有第二套反转义/剥标签/度量代码：
//! - `HTML_ESCAPE` → [`html_escape`]（fn 单元级五字符表）；
//! - `HTML_TOPLAINTEXT` → [`html_to_plain_text`]（fn 贪婪 `<[^<]*>` 剥标签 + 严格反转义）；
//! - `HTML_STRINGLEN` / `HTML_SUBSTRING` / `HTML_STRINGLINES` 由 `expr.rs` 直接调用
//!   `rusera_vm_fn::{html_string_length, html_substring, html_string_lines}` + `StrictHtmlMeasure`
//!   （运行期字号/宿主字体端口，度量接缝在 fn `HtmlTextMeasure`）。

pub(crate) use rusera_vm_fn::html_entities::{html_escape, html_to_plain_text};

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn s(v: &[u16]) -> String {
        String::from_utf16(v).expect("valid UTF-16")
    }

    #[test]
    fn escape_table_matches_csharp() {
        assert_eq!(s(&html_escape(&u("<a>&\"'</a>"))), "&lt;a&gt;&amp;&quot;&apos;&lt;/a&gt;");
    }

    #[test]
    fn unescape_named_and_numeric() {
        use rusera_vm_fn::html_entities::{html_unescape_strict, html_unescape_lenient};
        assert_eq!(s(&html_unescape_strict(&u("&lt;a&gt;")).unwrap()), "<a>");
        assert_eq!(s(&html_unescape_strict(&u("&#65;")).unwrap()), "A");
        assert_eq!(s(&html_unescape_strict(&u("&#x41;")).unwrap()), "A");
        assert_eq!(s(&html_unescape_strict(&u("&nbsp;")).unwrap()), " ");
        assert!(html_unescape_strict(&u("&bad;")).is_err());
        assert!(html_unescape_strict(&u("&")).is_err());
        // 代理单元实体走同一解码核：成对/孤立都按 UTF-16 units 原样产出。
        assert_eq!(html_unescape_strict(&u("&#xD83D;&#xDE00;")).unwrap(), u("😀"));
        assert_eq!(html_unescape_lenient(&u("&#xD800;")), vec![0xD800]);
    }

    #[test]
    fn plain_text_strips_tags() {
        assert_eq!(s(&html_to_plain_text(&u("<i>AB</i>CD")).unwrap()), "ABCD");
        // 贪婪 `<[^<]*>`：`<a>b>c` 整段删除到最后一个 '>' → "c"；`<a<b>` 只删内层 `<b>`，留 `<a`。
        assert_eq!(s(&html_to_plain_text(&u("<a>b>c")).unwrap()), "c");
        assert_eq!(s(&html_to_plain_text(&u("<a<b>")).unwrap()), "<a");
        assert_eq!(s(&html_to_plain_text(&u("<>")).unwrap()), "");
    }

    #[test]
    fn substring_golden_preserves_style_tags() {
        // 基准 pc-golden-root.txt:53：预算 3*18/2=27px → A、B、C，标签原样保留。
        let m = rusera_vm_fn::StrictHtmlMeasure::default();
        let (head, tail) = rusera_vm_fn::html_substring(&u("<i>AB</i>CD"), 3, &m);
        assert_eq!(s(&head), "<i>AB</i>C");
        assert_eq!(s(&tail), "D");
    }

    #[test]
    fn string_lines_counts_wrapped_rows() {
        // ("AAAA", 2)：预算 18px，每行 2 个半角字符 → 2 行。
        let m = rusera_vm_fn::StrictHtmlMeasure::default();
        assert_eq!(rusera_vm_fn::html_string_lines(&u("AAAA"), 2, &m), 2);
        assert_eq!(rusera_vm_fn::html_string_lines(&u(""), 2, &m), 0);
    }

    #[test]
    fn surrogate_regression_through_exec_facade() {
        // 合法数值实体代理对：输出与 😀 的 UTF-16 编码逐 unit 相同。
        let pair = html_to_plain_text(&u("<b>&#xD83D;&#xDE00;</b>")).unwrap();
        assert_eq!(pair, u("😀"));
        // 孤立代理不替换为 U+FFFD；转义也不动代理 unit。
        assert_eq!(html_to_plain_text(&u("&#xD800;")), Ok(vec![0xD800]));
        assert_eq!(html_escape(&[0xD800, b'<' as u16, 0xDC00]), vec![0xD800, 0x26, 0x6C, 0x74, 0x3B, 0xDC00]);
    }

    #[test]
    fn approx_width_ascii_and_fullwidth() {
        use rusera_vm_fn::html_strict_defaults::approx_width_units;
        assert_eq!(approx_width_units(&u("ABCD"), 18), 36);
        assert_eq!(approx_width_units(&u("あ"), 18), 18);
        // 孤立代理按 1 unit 全角计宽（Kotlin approxTextWidth/codePointAt 同口径）。
        assert_eq!(approx_width_units(&[0xD800], 18), 18);
    }
}
