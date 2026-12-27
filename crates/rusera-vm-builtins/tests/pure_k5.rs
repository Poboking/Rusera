//! Directed unit tests for the K5 pure builtin batch.
//!
//! Every expected value / message is anchored to Kotlin `core-vm` (JVM) and,
//! transitively, to the C# reference cited in the per-test comments. All pure
//! helpers run with factory-default host configuration (JAPANESE / CP932,
//! money label "$" prefix, bar characters `*` `.`).

use rusera_vm_builtins::invoke_named;
use rusera_vm_types::{ErbError, ErbStr, Value};

fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn s(v: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(v)))
}

fn err_msg(e: ErbError) -> String {
    match e {
        ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
        other => format!("{other:?}"),
    }
}

fn expect_str(name: &str, args: &[Option<Value>]) -> String {
    match invoke_named(name, args).unwrap_or_else(|e| panic!("{name}: {}", err_msg(e))) {
        Value::Str(x) => String::from_utf16_lossy(x.units()),
        other => panic!("{name}: expected string, got {other:?}"),
    }
}

fn expect_int(name: &str, args: &[Option<Value>]) -> i64 {
    match invoke_named(name, args).unwrap_or_else(|e| panic!("{name}: {}", err_msg(e))) {
        Value::Int(v) => v,
        other => panic!("{name}: expected int, got {other:?}"),
    }
}

fn expect_err(name: &str, args: &[Option<Value>]) -> String {
    match invoke_named(name, args) {
        Err(e) => err_msg(e),
        Ok(v) => panic!("{name}: expected error, got {v:?}"),
    }
}

#[test]
fn allsames_value_path() {
    // spec: FunctionMethodCreator.cs:4606-4652 AllsamesMethod;
    // Kotlin PureMethods.kt:1293-1302 (value path).
    assert_eq!(expect_int("ALLSAMES", &[i(3), i(3), i(3)]), 1);
    assert_eq!(expect_int("ALLSAMES", &[i(3), i(4), i(3)]), 0);
    assert_eq!(expect_int("ALLSAMES", &[s("a"), s("a")]), 1);
    assert_eq!(expect_int("ALLSAMES", &[s("a"), s("b")]), 0);
    // First arg non-Int is compared as string -> the 2nd int is not a string.
    let m = expect_err("ALLSAMES", &[i(1), s("x")]);
    assert_eq!(m, "ALLSAMES函数: 第2个参数不是整数");
    let m = expect_err("ALLSAMES", &[s("x"), i(1)]);
    assert_eq!(m, "ALLSAMES函数: 第2个参数不是字符串");
    let m = expect_err("ALLSAMES", &[i(1)]);
    assert!(m.contains("至少需要2个参数"), "{m}");
}

#[test]
fn barstr_default_chars_and_clamp() {
    // spec: FunctionMethodCreator.cs:3747-3769; ExpressionMediator.cs:130-157;
    // Kotlin PureMethods.kt:1518-1528; defaults ConfigData.cs:164-165.
    assert_eq!(expect_str("BARSTR", &[i(50), i(100), i(10)]), "[*****.....]");
    assert_eq!(expect_str("BARSTR", &[i(200), i(100), i(10)]), "[**********]");
    assert_eq!(expect_str("BARSTR", &[i(-5), i(100), i(10)]), "[..........]");
    assert_eq!(expect_str("BARSTR", &[i(0), i(1), i(1)]), "[.]");
    // i64 wrapping multiply before divide (Kotlin `value * length / max` on Long).
    assert_eq!(expect_str("BARSTR", &[i(i64::MAX), i(10), i(10)]), "[..........]");
    // `.toInt()` after divide truncates mod 2^32 before clamping: 2^32 -> 0.
    assert_eq!(
        expect_str("BARSTR", &[i(4_294_967_296), i(1), i(10)]),
        "[..........]"
    );
    assert_eq!(expect_err("BARSTR", &[i(1), i(0), i(5)]), "BAR的最大值不为正值");
    assert_eq!(expect_err("BARSTR", &[i(1), i(5), i(0)]), "BAR的长度不为正值");
    assert_eq!(expect_err("BARSTR", &[i(1), i(5), i(100)]), "BAR过长");
}

#[test]
fn color_fromname_gdi_table() {
    // spec: FunctionMethodCreator.cs:3808-3836; Kotlin PureMethods.kt:1532-1539
    // + ColorNames.kt BY_NAME (140 entries, lowercased).
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("red")]), 0xFF0000);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("White")]), 0xFFFFFF);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("LIGHTGOLDENRODYELLOW")]), 0xFAFAD2);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("cyan")]), 0x00FFFF);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("aqua")]), 0x00FFFF);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("yellowgreen")]), 0x9ACD32);
    // Unknown / grey aliases / trailing space return -1 (framework FromName).
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("grey")]), -1);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("darkgrey")]), -1);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("red ")]), -1);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("")]), -1);
    assert_eq!(expect_int("COLOR_FROMNAME", &[s("れっど")]), -1);
    for name in ["transparent", "TRANSPARENT", "Transparent"] {
        assert_eq!(
            expect_err("COLOR_FROMNAME", &[s(name)]),
            "不能将透明(Transparent)指定为颜色"
        );
    }
    assert_eq!(
        expect_err("COLOR_FROMNAME", &[i(1)]),
        "函数参数类型错误：需要字符串"
    );
}

#[test]
fn html_escape_and_plaintext() {
    // HtmlManager.cs:719-742 (escape table :372-378), :714-717 + :744-834
    // (plain text + unescape); Kotlin HtmlMethods.kt:1352-1446.
    assert_eq!(
        expect_str("HTML_ESCAPE", &[s("<a href=\"x\">'&'")]),
        "&lt;a href=&quot;x&quot;&gt;&apos;&amp;&apos;"
    );
    assert_eq!(expect_str("HTML_ESCAPE", &[s("plain あ")]), "plain あ");
    assert_eq!(expect_str("HTML_TOPLAINTEXT", &[s("<b>hi</b>")]), "hi");
    assert_eq!(
        expect_str("HTML_TOPLAINTEXT", &[s("<a href=\"x\">link</a>")]),
        "link"
    );
    // Tags gone first, then entities decoded: "&lt;b&gt;" keeps literal <b>.
    assert_eq!(expect_str("HTML_TOPLAINTEXT", &[s("&lt;b&gt;")]), "<b>");
    assert_eq!(
        expect_str("HTML_TOPLAINTEXT", &[s("x&#65;&#x42;&#X43;&nbsp;y")]),
        "xABC y"
    );
    // Greedy `<[^<]*>`: match stops at '<', takes the last '>' before it.
    assert_eq!(expect_str("HTML_TOPLAINTEXT", &[s("<a>b>c")]), "c");
    assert_eq!(expect_str("HTML_TOPLAINTEXT", &[s("<a<b>")]), "<a");
    assert_eq!(expect_str("HTML_TOPLAINTEXT", &[s("<>x")]), "x");
    // .NET Convert.ToInt32(str, 16) accepts 0x and 32-bit wrap; decimal does not.
    assert_eq!(expect_str("HTML_TOPLAINTEXT", &[s("&#x0x41;")]), "A");
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&#0x41;")]),
        "&#0x41;不是有效的转义字符"
    );
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&bogus;")]),
        "&bogus;不是有效的转义字符"
    );
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("a&b")]),
        "没有找到与'&'对应的';'"
    );
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&;")]),
        "连续出现'&'与';'"
    );
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&#xFFFFFFFF;")]),
        "&#xFFFFFFFF;超过Unicode的范围(不支持代理对)"
    );
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&#x10000;")]),
        "&#x10000;超过Unicode的范围(不支持代理对)"
    );
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&#-1;")]),
        "&#-1;超过Unicode的范围(不支持代理对)"
    );
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&#2147483648;")]),
        "&#2147483648;不是有效的转义字符"
    );
    // Trailing text after a malformed entity is never reached.
    assert_eq!(
        expect_err("HTML_TOPLAINTEXT", &[s("&#;")]),
        "&#;不是有效的转义字符"
    );
}

#[test]
fn strlens_default_cp932_byte_width() {
    // spec: FunctionMethodCreator.cs:5260-5274; Kotlin FormStringTerm.kt:405-413.
    assert_eq!(expect_int("STRLENS", &[s("")]), 0);
    assert_eq!(expect_int("STRLENS", &[s("abc")]), 3);
    assert_eq!(expect_int("STRLENS", &[s("あ")]), 2);
    assert_eq!(expect_int("STRLENS", &[s("ｱ")]), 1);
    assert_eq!(expect_int("STRLENS", &[s("あaｱ")]), 4);
    // Surrogate pair: per-code-unit widths, each surrogate half = 1 byte.
    assert_eq!(expect_int("STRLENS", &[s("😀")]), 2);
    assert_eq!(
        expect_err("STRLENS", &[i(1)]),
        "函数参数类型错误：需要字符串"
    );
}

#[test]
fn substring_and_strfind_byte_indices() {
    // spec: FunctionMethodCreator.cs:5290-5327 / 5386-5431;
    // Kotlin FormStringTerm.kt:438-477, PureMethods.kt:1557-1562, 1584-1597.
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef")]), "abcdef");
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef"), i(1)]), "bcdef");
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef"), i(2), i(3)]), "cde");
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef"), i(0), i(0)]), "");
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef"), i(6), i(1)]), "");
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef"), i(9), i(-1)]), "");
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef"), i(0), i(99)]), "abcdef");
    assert_eq!(expect_str("SUBSTRING", &[s("abcdef"), i(-3), i(2)]), "ab");
    // CP932: "あいう" = 6 bytes; start is a byte index converted to a char boundary.
    assert_eq!(expect_str("SUBSTRING", &[s("あいう"), i(0), i(2)]), "あ");
    assert_eq!(expect_str("SUBSTRING", &[s("あいう"), i(1), i(2)]), "い");
    assert_eq!(expect_str("SUBSTRING", &[s("あいう"), i(2), i(2)]), "い");
    assert_eq!(expect_str("SUBSTRING", &[s("あいう"), i(3), i(2)]), "う");
    assert_eq!(expect_str("SUBSTRING", &[s("あいう"), i(4), i(2)]), "う");
    assert_eq!(expect_str("SUBSTRING", &[s("あいう"), i(1), i(-1)]), "いう");

    assert_eq!(expect_int("STRFIND", &[s("abcabc"), s("bc")]), 1);
    assert_eq!(expect_int("STRFIND", &[s("abcabc"), s("bc"), i(2)]), 4);
    assert_eq!(expect_int("STRFIND", &[s("abcabc"), s("")]), 0);
    assert_eq!(expect_int("STRFIND", &[s("abcabc"), s("bc"), None]), 1);
    assert_eq!(expect_int("STRFIND", &[s("abcabc"), s("zz")]), -1);
    assert_eq!(expect_int("STRFIND", &[s("abc"), s("a"), i(9)]), -1);
    // CP932: hit at UTF-16 index 1 -> prefix "あ" strlen 2 -> byte index 2.
    assert_eq!(expect_int("STRFIND", &[s("あいう"), s("い")]), 2);
    assert_eq!(expect_int("STRFIND", &[s("あいう"), s("あ")]), 0);
    assert_eq!(expect_int("STRFIND", &[s("あいう"), s("あ"), i(1)]), -1);
    let m = expect_err("STRFIND", &[s("abc")]);
    assert!(m.contains("至少需要2个参数"), "{m}");
}

#[test]
fn tofull_tohalf_default_language() {
    // spec: FunctionMethodCreator.cs:5578-5593 (Strings.StrConv);
    // Kotlin PureMethods.kt:832-868, 1694-1701. Default CP932: only ASCII rules.
    assert_eq!(expect_str("TOFULL", &[s("abc 123!")]), "ａｂｃ　１２３！");
    assert_eq!(expect_str("TOFULL", &[s("\\")]), "\\");
    assert_eq!(expect_str("TOFULL", &[s("あ")]), "あ");
    assert_eq!(expect_str("TOFULL", &[s("")]), "");
    assert_eq!(expect_str("TOHALF", &[s("ＡＢＣ　１２３！")]), "ABC 123!");
    assert_eq!(expect_str("TOHALF", &[s("ａｂｃ　１２３！")]), "abc 123!");
    assert_eq!(expect_str("TOHALF", &[s("＼")]), "＼");
    assert_eq!(expect_str("TOHALF", &[s("あ")]), "あ");
    assert_eq!(expect_str("TOHALF", &[s("")]), "");
}

// MONEYSTR 已在 W20-L5 P1-2 迁到 stateful Config 域（需 ConfigPort 读
// MoneyLabel/MoneyFirst）；定向用例见 tests/moneystr.rs。

#[test]
fn color_fromname_queries_single_fn_authoritative_140_color_table() {
    let table = rusera_vm_fn::HTML_STRICT_COLOR_NAMES;
    assert_eq!(table.len(), 140, "single authoritative 140-color table");
    for &(name, rgb) in table {
        assert_eq!(
            expect_int("COLOR_FROMNAME", &[s(name)]),
            rgb as i64,
            "COLOR_FROMNAME must resolve {name} from the fn table"
        );
    }
}
