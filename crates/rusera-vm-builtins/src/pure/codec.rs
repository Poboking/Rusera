//! Default-code-page (JAPANESE / CP932) byte-width helpers.
//!
//! Faithful port of Kotlin `LangCodec` (`core-vm/.../expr/FormStringTerm.kt:384-477`)
//! for the factory-default configuration. 复刻目标 eraTW 4.981 出厂语言为 JAPANESE
//! （`reference/emuera-cs/.../ConfigData.cs:103`），故纯核固定 CP932，与 Kotlin
//! `JvmTextCodecPort` 在默认 Config 下解析的码页一致。
//!
//! 多码页（KOREAN 949 / CHINESE_HANS 936 / CHINESE_HANT 950）的选择属 host Config
//! （`ConfigData.Lang`）装配面，且 `rusera-vm-text` 尚未携带 cp949/936/950 字符表；
//! 纯核不内置运行期码页切换。host 侧接入时经 `LangCodec` 构造参数（useLanguage/codepage/
//! textCharset，`FormStringTerm.kt:384-391`）注入对应编码器，本文件的 strlen/uftIndex/
//! subString 算法保持码页无关、仅替换底层 encode 函数。
//!
//! Lenient encoding is JDK `REPLACE` semantics via `rusera_vm_text::cp932::encode_replace`
//! (unmappable unit -> one 0x3F byte), matching `JdkTextCodecPort.encode`.

use rusera_vm_text::cp932::encode_replace;

fn is_surrogate(u: u16) -> bool {
    (0xD800..=0xDFFF).contains(&u)
}

/// Byte width of one UTF-16 code unit under the default code page, lenient encode.
fn char_width(u: u16) -> i64 {
    encode_replace(&[u]).len() as i64
}

/// `LangCodec.strlen` (`FormStringTerm.kt:405-413`):
/// ASCII fast path; no-surrogate strings use whole-string lenient encode length;
/// strings containing surrogate units sum per-unit byte widths (each surrogate
/// half replaces with one byte, like .NET `GetByteCount`).
pub(super) fn strlen(units: &[u16]) -> i64 {
    if units.iter().all(|&u| u < 0x80) {
        return units.len() as i64;
    }
    if units.iter().all(|&u| !is_surrogate(u)) {
        return encode_replace(units).len() as i64;
    }
    units.iter().map(|&u| char_width(u)).sum()
}

/// `LangCodec.uftIndex` (`FormStringTerm.kt:438-449`): byte index -> UTF-16 index.
pub(super) fn uft_index(units: &[u16], lang_index: i32) -> i32 {
    if lang_index <= 0 {
        return 0;
    }
    if lang_index as i64 >= strlen(units) {
        return units.len() as i32;
    }
    let mut bytes: i64 = 0;
    let mut chars: i32 = 0;
    for &u in units {
        bytes += char_width(u);
        chars += 1;
        if bytes >= lang_index as i64 {
            break;
        }
    }
    chars
}

/// `LangCodec.subString` (`FormStringTerm.kt:452-477`).
pub(super) fn sub_string(units: &[u16], startindex: i32, length: i32) -> Vec<u16> {
    let strlen_lang = strlen(units);
    if startindex as i64 >= strlen_lang || length == 0 {
        return Vec::new();
    }
    let mut len = length as i64;
    if len < 0 || len > strlen_lang {
        len = strlen_lang;
    }
    let mut out: Vec<u16> = Vec::new();
    let mut pos: usize = 0;
    let mut width: i64 = 0;
    if startindex <= 0 {
        if len == strlen_lang {
            return units.to_vec();
        }
    } else {
        for _ in 0..units.len() {
            // Kotlin indexes `str[pos]`; pos always stays < units.len() on this loop.
            width += char_width(units[pos]);
            pos += 1;
            if width >= startindex as i64 {
                break;
            }
        }
        if pos >= units.len() {
            return Vec::new();
        }
    }
    width = 0;
    loop {
        let u = units[pos];
        out.push(u);
        width += char_width(u);
        pos += 1;
        if !(width < len && pos < units.len()) {
            break;
        }
    }
    out
}
