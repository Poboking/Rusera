//! UTF-16 代码元上的字符串操作（对齐 C# `string.Contains/StartsWith/EndsWith/
//! IndexOf/Split/Join` 的 ordinal 语义；`ErbStr` 是 UTF-16 序列且允许孤立代理项）。

use rusera_vm_types::ErbStr;

/// ASCII/UTF-8 字面量 → UTF-16 单元。
pub(crate) fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub(crate) fn eq_ascii(erb: &ErbStr, s: &str) -> bool {
    // 逐 UTF-16 单元直接比较，不构造临时 Vec；iter::eq 同时判长度，孤立代理项原样比较。
    erb.units().iter().copied().eq(s.encode_utf16())
}

/// `hay.Contains(needle)`（ordinal）。空 needle 恒 true（.NET 行为）。
pub(crate) fn contains(hay: &[u16], needle: &[u16]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}

pub(crate) fn starts_with(hay: &[u16], prefix: &[u16]) -> bool {
    hay.len() >= prefix.len() && &hay[..prefix.len()] == prefix
}

pub(crate) fn ends_with(hay: &[u16], suffix: &[u16]) -> bool {
    hay.len() >= suffix.len() && &hay[hay.len() - suffix.len()..] == suffix
}

/// 把若干片段用分隔符拼成 `ErbStr`。
pub(crate) fn join<'a, I>(parts: I, sep: &[u16]) -> ErbStr
where
    I: IntoIterator<Item = &'a [u16]>,
{
    let mut out: Vec<u16> = Vec::new();
    let mut first = true;
    for p in parts {
        if !first {
            out.extend_from_slice(sep);
        }
        first = false;
        out.extend_from_slice(p);
    }
    ErbStr::from_units(&out)
}
