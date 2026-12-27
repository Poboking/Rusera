//! 界面语言码页（`LangCodec` 口径）+ CP936/CP949/CP950 映射表。
//!
//! 语义权威（Kotlin/JVM 活代码）：
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/expr/FormStringTerm.kt`：
//!   `LangCodec` 常量 / `fromConfig` `:481-536`、`strlen` `:405-413`、`charWidth` `:419`、
//!   `canEncode` `:434-435`、`langCodecOf` `:569-572`；`%…%宽度` 折算 `:127-135`。
//! - `core-platform/src/jvmMain/kotlin/com/rusera/port/spi/jvm/JvmTextCodecPort.kt:154-193`：
//!   字符集主名 CP936=`GBK`、CP949=`x-windows-949`、CP950=`Big5`（CP932=`windows-31j`）。
//! - 上游 C#：`LangManager.cs:9-13`（`setEncode = Encoding.GetEncoding(codepage)`）、
//!   `Config.cs:412-430`（`UseLanguage` → 码页）、`ConfigData.cs:103`（出厂默认 JAPANESE）。
//!
//! 表来源（不手抄）：`data/codepage_encode.tsv` 由 `data/gen/CodePageProbe.java` 以 JDK 17
//! 逐码元（0x0000..=0xFFFF，含孤立代理）导出 `Charset.encode(String)`（lenient REPLACE，
//! 默认替换字节 `0x3F`）的结果：65,536 行 × 3 列（cp936/cp949/cp950）。构建期由
//! `tools/gen_codepage_bin.py` 转成 `data/codepage_encode.bin`（按 UTF-16 单元 O(1) 直查；
//! 0 表示不可映射），运行期不再解析 65,536 行文本。生成期自检已证：
//! 三码页 ASCII 0x00..=0x7F 都直通 1 字节；非 ASCII 非代理码元只出 2 字节或 `3f`；增补码位
//! 0x10000..=0x10FFFF 全部出单个 `3f`（无增补映射）。因此加载时只保留 `u >= 0x80` 的
//! 2 字节映射，不可映射与代理元运行时落 `0x3F`。
//!
//! `strlen` 是「界面语言码页下的字节数」，不是显示宽度（`width.rs` 的单元格数是另一套）：
//! 全 ASCII → 码元数；无代理码元 → 整串 lenient 编码长度；含代理码元 → 逐码元 `charWidth`
//! 累加（代理对两半各计 1 字节，与 .NET `GetByteCount` 逐码元口径同形）。整串 JDK 编码器
//! 会把合法代理对折成 1 个 `?`，所以含代理串不能走整串路径（Kotlin `:394-413`）。

use crate::case::{lower_units, upper_units};

/// `LangCodec` 的四个码页（Kotlin `FormStringTerm.kt:483-486`）。
///
/// 注意：码页号（932/936/949/950）不是枚举值下标；`from_config_value` 的整数形态是
/// `UseLanguage` 枚举值（JAPANESE=0 / KOREAN=1 / CHINESE_HANS=2 / CHINESE_HANT=3，
/// C# `Config.cs:412-430` switch 与 `VALUES` 顺序一致），见 `VALUES`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodePage {
    /// JAPANESE / CP932（`windows-31j`，`LangCodec.DEFAULT`，`ConfigData.cs:103` 出厂默认）。
    Cp932,
    /// CHINESE_HANS / CP936（`GBK`）。
    Cp936,
    /// KOREAN / CP949（`x-windows-949`）。
    Cp949,
    /// CHINESE_HANT / CP950（`Big5`）。
    Cp950,
}

/// 配置未指定 / 无法解析时的回落（Kotlin `LangCodec.DEFAULT` :489；`ConfigData.cs:103`）。
pub const DEFAULT_CODEPAGE: CodePage = CodePage::Cp932;

/// `UseLanguage` 枚举值 0..=3 → 码页（Kotlin `VALUES` :491，顺序 = C# 枚举值）。
const VALUES: [CodePage; 4] = [
    CodePage::Cp932,
    CodePage::Cp949,
    CodePage::Cp936,
    CodePage::Cp950,
];

/// JDK REPLACE 编码的替换字节（`CharsetEncoder` 默认 replacement `?`）。
const REPLACEMENT_BYTE: u8 = 0x3F;

impl CodePage {
    /// `LangCodec.DEFAULT` = JAPANESE / CP932（Kotlin :489）。
    pub const DEFAULT: CodePage = DEFAULT_CODEPAGE;

    /// 上游 `LangManager.setEncode` 收到的码页号（932 / 949 / 936 / 950；Kotlin :388）。
    pub fn codepage(self) -> i32 {
        match self {
            CodePage::Cp932 => 932,
            CodePage::Cp936 => 936,
            CodePage::Cp949 => 949,
            CodePage::Cp950 => 950,
        }
    }

    /// 码页号 → 码页（Kotlin `byCodepage` :504）。只认四个码页号。
    pub fn from_codepage(cp: i32) -> Option<CodePage> {
        match cp {
            932 => Some(CodePage::Cp932),
            936 => Some(CodePage::Cp936),
            949 => Some(CodePage::Cp949),
            950 => Some(CodePage::Cp950),
            _ => None,
        }
    }

    /// `UseLanguage` 的 enum 名 → 码页（Kotlin `byUseLanguage` :500-501：
    /// `equals(raw.trim(), ignoreCase = true)`，JVM 语义见 [`eq_ignore_case_jdk`]）。
    pub fn from_use_language(raw: &str) -> Option<CodePage> {
        let t = raw.trim();
        for cp in VALUES {
            let name = cp.use_language();
            if eq_ignore_case_jdk(t, name) {
                return Some(cp);
            }
        }
        None
    }

    /// `UseLanguage` 的 enum 名（JAPANESE / KOREAN / CHINESE_HANS / CHINESE_HANT；Kotlin :483-486）。
    pub fn use_language(self) -> &'static str {
        match self {
            CodePage::Cp932 => "JAPANESE",
            CodePage::Cp936 => "CHINESE_HANS",
            CodePage::Cp949 => "KOREAN",
            CodePage::Cp950 => "CHINESE_HANT",
        }
    }

    /// 配置值 → 码页（Kotlin `fromConfig` :522-536 的值解析段，`:527` 取到值之后）：
    /// 空串 → DEFAULT；enum 名（忽略大小写）→ 对应码页；纯 ASCII 十进制（可带一个前导
    /// `+`/`-`）→ 按 `VALUES[idx]`；其余 → DEFAULT。全角/Unicode 数字不算十进制
    /// （`isAsciiDecimal` :545-555）。
    ///
    /// 注意 `raw` 是 `useLanguage` 键匹配之后的值；「哪个键算 `useLanguage`」由配置层
    /// 负责（Kotlin `USE_LANGUAGE_KEYS` :497：`USELANGUAGE` / `内部で使用する東アジア言語` /
    /// `DEFAULT ANSI ENCODING`，键先 `trim().uppercase()` 再精确比对；`Name` 形态
    /// `"useLanguage"` 永远命中不了 —— 原版 `ConfigData.GetItem` 缺陷，`FormStringTerm.kt:342-346`
    /// 照抄不修）。
    pub fn from_config_value(raw: &str) -> CodePage {
        let raw = raw.trim();
        if raw.is_empty() {
            return CodePage::DEFAULT;
        }
        if let Some(cp) = CodePage::from_use_language(raw) {
            return cp;
        }
        if is_ascii_decimal(raw) {
            if let Ok(idx) = raw.parse::<i32>() {
                if let Some(cp) = usize::try_from(idx)
                    .ok()
                    .and_then(|i| VALUES.get(i).copied())
                {
                    return cp;
                }
            }
        }
        CodePage::DEFAULT
    }

    /// 整串码页字节数（Kotlin `LangCodec.strlen` :405-413）。
    ///
    /// 这就是 `PRINTFORM` 的 `%expr,width%` 补齐折算用的「长度」：Kotlin
    /// `FormStringTerm.kt:132` `num -= langCodecOf(ctx).strlen(strValue) - strValue.length`；
    /// C# `StrForm.cs:72-73` `LangManager.GetStrlenLang`。
    pub fn strlen(self, units: &[u16]) -> usize {
        if units.iter().all(|&u| u < 0x80) {
            // `str.all { it.code < 0x80 }` → str.length（含 U+007F，见 :406）。
            return units.len();
        }
        // 无代理码元：各 BMP 码元独立映射，总长 = 各码元宽度之和（不分配临时 Vec）。
        // 含代理码元：不走 JDK 整串折叠，按 Kotlin charWidth 逐码元累加（:410-412）。
        units.iter().map(|&u| self.char_width(u)).sum()
    }

    /// 单码元字节数（Kotlin `charWidth` :419 = 单码元串的 lenient 编码长度）。
    ///
    /// 孤立代理 / 不可映射码元 = 1（替换字节 `0x3F`）。
    pub fn char_width(self, unit: u16) -> usize {
        if unit < 0x80 {
            return 1;
        }
        if self == CodePage::Cp932 {
            return crate::cp932::encoded_unit_width(unit);
        }
        if self.mapped_pair(unit).is_some() { 2 } else { 1 }
    }

    /// 单码元能否严格编码（Kotlin `canEncode` :434-435 = `encodeOrThrow(c.toString())` 成功；
    /// 供 TOFULL/TOHALF 的「装不下 ⇒ 回退 0x3F」判定）。孤立代理恒 false。
    pub fn can_encode_unit(self, unit: u16) -> bool {
        if unit < 0x80 {
            return true;
        }
        match self {
            CodePage::Cp932 => crate::cp932::encode_strict(&[unit]).is_ok(),
            _ => self.mapped_pair(unit).is_some(),
        }
    }

    /// 宽松编码（JDK `CodingErrorAction.REPLACE`，替换字节 `0x3F`）：
    /// 对应 Kotlin `TextCodecPort.encode`（`JvmTextCodecPort.kt:105` `charset.encode(text)`）。
    ///
    /// - ASCII（`< 0x80`）直通 1 字节；
    /// - 合法代理对（增补码位）→ 1 个 `0x3F`（JDK 三码页都无增补映射，生成器已全量验证）；
    /// - 孤立代理或不收的 BMP 码元 → 1 个 `0x3F`；
    /// - 其余直查内嵌 `data/codepage_encode.bin` 的 2 字节映射。
    pub fn encode_replace(self, units: &[u16]) -> Vec<u8> {
        if self == CodePage::Cp932 {
            return crate::cp932::encode_replace(units);
        }
        let mut out = Vec::with_capacity(units.len());
        let mut i = 0;
        while i < units.len() {
            let u = units[i];
            if u < 0x80 {
                out.push(u as u8);
                i += 1;
                continue;
            }
            if (0xD800..=0xDBFF).contains(&u) && i + 1 < units.len() {
                let low = units[i + 1];
                if (0xDC00..=0xDFFF).contains(&low) {
                    out.push(REPLACEMENT_BYTE);
                    i += 2;
                    continue;
                }
            }
            match self.mapped_pair(u) {
                Some(packed) => out.extend_from_slice(&packed.to_be_bytes()),
                None => out.push(REPLACEMENT_BYTE),
            }
            i += 1;
        }
        out
    }

    /// 注入 `render_conv_i64_with_strlen` 用的 `StrlenFn`（`fn(&[u16]) -> usize`）。
    pub fn strlen_fn(self) -> fn(&[u16]) -> usize {
        match self {
            CodePage::Cp932 => strlen_cp932,
            CodePage::Cp936 => strlen_cp936,
            CodePage::Cp949 => strlen_cp949,
            CodePage::Cp950 => strlen_cp950,
        }
    }

    /// 非 CP932 码页直查：UTF-16 单元索引 → 两字节码（大端整数），0 表示不可映射。
    #[inline]
    fn mapped_pair(self, unit: u16) -> Option<u16> {
        let base = match self {
            CodePage::Cp932 => return None,
            CodePage::Cp936 => CODEPAGE_HEADER_LEN,
            CodePage::Cp949 => CODEPAGE_HEADER_LEN + CODEPAGE_TABLE_BYTES,
            CodePage::Cp950 => CODEPAGE_HEADER_LEN + 2 * CODEPAGE_TABLE_BYTES,
        };
        let offset = base + (unit as usize) * 2;
        let packed = u16::from_le_bytes([
            CODEPAGE_BINARY[offset],
            CODEPAGE_BINARY[offset + 1],
        ]);
        if packed == 0 {
            None
        } else {
            Some(packed)
        }
    }
}

/// `LangCodec.strlen`（CP932 / `LangCodec.DEFAULT`）的函数指针形态。
pub fn strlen_cp932(units: &[u16]) -> usize {
    CodePage::Cp932.strlen(units)
}

/// `LangCodec.strlen`（CP936 / GBK）的函数指针形态。
pub fn strlen_cp936(units: &[u16]) -> usize {
    CodePage::Cp936.strlen(units)
}

/// `LangCodec.strlen`（CP949 / `x-windows-949`）的函数指针形态。
pub fn strlen_cp949(units: &[u16]) -> usize {
    CodePage::Cp949.strlen(units)
}

/// `LangCodec.strlen`（CP950 / `Big5`）的函数指针形态。
pub fn strlen_cp950(units: &[u16]) -> usize {
    CodePage::Cp950.strlen(units)
}

/// 与 `render_conv_i64_with_strlen`（`rusera-vm-exec::form_render`）的 `StrlenFn` 同形：
/// 宿主按 `useLanguage` 选码页后传 `codec.strlen_fn()` 即可（默认口径保持 `strlen_cp932`）。
const _: fn(&[u16]) -> usize = strlen_cp932;

const CODEPAGE_HEADER_LEN: usize = 8;
const CODEPAGE_UNIT_COUNT: usize = 0x1_0000;
const CODEPAGE_TABLE_BYTES: usize = CODEPAGE_UNIT_COUNT * 2;
const CODEPAGE_BINARY: &[u8] = include_bytes!("../data/codepage_encode.bin");
const _: () = assert!(
    CODEPAGE_BINARY.len() == CODEPAGE_HEADER_LEN + 3 * CODEPAGE_TABLE_BYTES,
    "codepage_encode.bin must contain three dense 65536-entry u16 tables"
);
const _: () = assert!(
    CODEPAGE_BINARY[0] == b'E'
        && CODEPAGE_BINARY[1] == b'C'
        && CODEPAGE_BINARY[2] == b'P'
        && CODEPAGE_BINARY[3] == b'1',
    "codepage_encode.bin magic must be ECP1"
);

/// Kotlin `isAsciiDecimal`（`FormStringTerm.kt:545-555`）：可选一个前导 `+`/`-`，其后
/// 至少一位 ASCII 数字。全角数字 / Unicode 数字被挡掉（Kotlin `toIntOrNull()` 会经
/// `Character.digit` 收下它们，.NET `Int32.Parse` 不会；:511-516、:541-543）。
fn is_ascii_decimal(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.is_empty() {
        return false;
    }
    let mut i = if b[0] == b'+' || b[0] == b'-' { 1 } else { 0 };
    if i >= b.len() {
        return false;
    }
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            return false;
        }
        i += 1;
    }
    true
}

/// JVM `String.equalsIgnoreCase` 的逐 UTF-16 码元比较（Kotlin `equals(ignoreCase = true)`
/// 在 jvmMain 编译到 JVM 上即此语义）：
/// 先比码元；不等则比 `Character.toUpperCase`（单码元映射）；再不等则比
/// `Character.toLowerCase`。
///
/// 这里用本 crate 的 JDK17 大小写表（`case.rs`）取单码元映射，覆盖 ASCII 折叠之外的
/// 同名折叠（如 U+017F `ſ` 的 upper = `S`、U+212A KELVIN SIGN 的 lower = `k`）。
/// 名称字面量本身是纯 ASCII；映射必须是 `Character.toUpperCase/lowerCase(char)` 的
/// **单码元**结果：全量大小写表的展开映射（`İ` lower→`i`+U+0307、`ß` upper→`SS`）
/// 在 JVM 该 API 中不展开，按原码元返回。
fn eq_ignore_case_jdk(a: &str, b: &str) -> bool {
    let au: Vec<u16> = a.encode_utf16().collect();
    let bu: Vec<u16> = b.encode_utf16().collect();
    if au.len() != bu.len() {
        return false;
    }
    au.iter().zip(&bu).all(|(&x, &y)| {
        if x == y {
            return true;
        }
        if jdk_char_upper(x) == jdk_char_upper(y) {
            return true;
        }
        jdk_char_lower(x) == jdk_char_lower(y)
    })
}

/// `Character.toUpperCase(char)` 的单码元语义：全量映射仅一个单元时采用，否则原样返回。
fn jdk_char_upper(unit: u16) -> u16 {
    let mapped = upper_units(&[unit]);
    if mapped.len() == 1 { mapped[0] } else { unit }
}

/// `Character.toLowerCase(char)` 的单码元语义：U+0130 在 JVM 单字符 API 为 `i`，
/// 全量 lower 表的 `i`+U+0307 只用于字符串级小写，不能用于 equalsIgnoreCase。
fn jdk_char_lower(unit: u16) -> u16 {
    if unit == 0x0130 {
        return 0x0069;
    }
    let mapped = lower_units(&[unit]);
    if mapped.len() == 1 { mapped[0] } else { unit }
}

#[cfg(test)]
mod host_p4_jdk_case_tests {
    use super::*;

    #[test]
    fn dotted_capital_i_matches_under_jvm_single_char_case_folding() {
        assert_eq!(CodePage::from_use_language("CH\u{0130}NESE_HANS"), Some(CodePage::Cp936));
        assert_eq!(CodePage::from_use_language("ch\u{0130}nese_hans"), Some(CodePage::Cp936));
        assert!(eq_ignore_case_jdk("CH\u{0130}NESE_HANS", "CHINESE_HANS"));
        assert!(eq_ignore_case_jdk("CHINESE_HANS", "CH\u{0130}NESE_HANS"));
        // 原有单码元折叠保持：长 s U+017F upper=S；KELVIN lower=k。
        assert!(eq_ignore_case_jdk("\u{017F}", "S"));
        assert!(eq_ignore_case_jdk("\u{212A}", "k"));
        // 展开映射不改变长度：ß 仍是单码元，不会与 "SS" 判等。
        assert!(!eq_ignore_case_jdk("ß", "SS"));
        assert_eq!(CodePage::from_use_language("CHINESE_HANS"), Some(CodePage::Cp936));
        assert_eq!(CodePage::from_use_language("unknown"), None);
    }

    #[test]
    fn embedded_codepage_binary_has_expected_layout_and_direct_lookup() {
        assert_eq!(&CODEPAGE_BINARY[..4], b"ECP1");
        assert_eq!(
            u32::from_le_bytes([
                CODEPAGE_BINARY[4],
                CODEPAGE_BINARY[5],
                CODEPAGE_BINARY[6],
                CODEPAGE_BINARY[7],
            ]),
            CODEPAGE_UNIT_COUNT as u32
        );
        assert_eq!(
            CODEPAGE_BINARY.len(),
            CODEPAGE_HEADER_LEN + 3 * CODEPAGE_TABLE_BYTES
        );
        assert_eq!(CodePage::Cp932.mapped_pair(0x4E2D), None);
        assert_eq!(CodePage::Cp936.mapped_pair(0x4E2D), Some(0xD6D0));
        assert_eq!(CodePage::Cp936.mapped_pair(0xFF71), None);
        assert_eq!(CodePage::Cp936.mapped_pair(0x0041), None);
        assert_eq!(CodePage::Cp936.char_width(0xFF71), 1);
        assert_eq!(CodePage::Cp936.char_width(0x4E2D), 2);
    }
}
