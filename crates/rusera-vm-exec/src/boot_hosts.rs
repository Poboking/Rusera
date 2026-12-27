//! W28-L4 `BootHosts` 纯件（Kotlin `BootHosts.kt:207-226,241-298,686-694`）。
//!
//! 落无依赖纯逻辑与端口 trait：
//! - BOM 嗅探（UTF-8 / UTF-32LE / UTF-16LE / UTF-32BE / UTF-16BE，`BootHosts.kt:277-298`）；
//! - `relativize_under_base` 路径相对化（`BootHosts.kt:690-694`）；
//! - （L35-P3-1 复核：原 FileReadAttempt/FileRootReadout 判读快照端口全仓零生产调用方，已删除；
//!   文件读失败留痕由 rusera-vm-diag 自己的 FileReadAttempt 承担。）
//! - `decode_with_detected_encoding` 编码回退（BOM → 严格 UTF-8 → 严格 CP932，
//!   `BootHosts.kt:263-275`，经 [`TextCodecPort`] 解码，不直接碰平台字符集）。
//!
//! 真正的 `FileOps`/`TextCodecPort` 实现住在 `rusera-vm-host`/`rusera-vm-ports`（本 lane 禁改），
//! 装配（`RootedBuiltinHost`/`loadConfigOverrides`/默认端口工厂）跨 crate，接线见交付清单。
#![forbid(unsafe_code)]

/// 嗅探到的 BOM 编码（`BootHosts.kt:255-261`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedBom {
    Utf8,
    Utf32Le,
    Utf16Le,
    Utf32Be,
    Utf16Be,
}

impl DetectedBom {
    /// BOM 字节长度（跳过偏移）。
    pub fn offset(self) -> usize {
        match self {
            DetectedBom::Utf8 => 3,
            DetectedBom::Utf32Le | DetectedBom::Utf32Be => 4,
            DetectedBom::Utf16Le | DetectedBom::Utf16Be => 2,
        }
    }

    /// `strict = true` 走严格解码（坏序列返 null）；否则宽松解码（替换字符）。
    pub fn strict(self) -> bool {
        matches!(self, DetectedBom::Utf8)
    }

    pub fn charset(self) -> TextCharset {
        match self {
            DetectedBom::Utf8 => TextCharset::Utf8,
            DetectedBom::Utf32Le => TextCharset::Utf32Le,
            DetectedBom::Utf16Le => TextCharset::Utf16Le,
            DetectedBom::Utf32Be => TextCharset::Utf32Be,
            DetectedBom::Utf16Be => TextCharset::Utf16Be,
        }
    }
}

/// 文本字符集（端口解码用；对应 Kotlin `TextCharset`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextCharset {
    Utf8,
    Utf32Le,
    Utf16Le,
    Utf32Be,
    Utf16Be,
    Cp932,
}

/// 字节数组是否以给定前缀开头（长度不足即 false；按无符号字节比较，`BootHosts.kt:296-298`）。
pub fn has_prefix(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.starts_with(prefix)
}

/// 按 .NET `StreamReader` 的标准 BOM 表嗅探：
/// UTF-8 / UTF-32LE / UTF-32BE / UTF-16LE / UTF-16BE。
///
/// 宽 BOM 必须先于其短前缀判定，尤其 `00 00 FE FF` 是 UTF-32BE，而 `FE FF` 是 UTF-16BE。
/// 语义锚：C# 4.981 `EncodingHandler.cs:27-35`（标准 BOM 字节序）；`BootHosts.kt:290-293`
/// 的 `FE FF 00 00` 同形笔误不作为字节语义依据。
pub fn detect_bom(bytes: &[u8]) -> Option<DetectedBom> {
    if has_prefix(bytes, &[0xEF, 0xBB, 0xBF]) {
        return Some(DetectedBom::Utf8);
    }
    if has_prefix(bytes, &[0xFF, 0xFE, 0x00, 0x00]) {
        return Some(DetectedBom::Utf32Le);
    }
    if has_prefix(bytes, &[0x00, 0x00, 0xFE, 0xFF]) {
        return Some(DetectedBom::Utf32Be);
    }
    if has_prefix(bytes, &[0xFF, 0xFE]) {
        return Some(DetectedBom::Utf16Le);
    }
    if has_prefix(bytes, &[0xFE, 0xFF]) {
        return Some(DetectedBom::Utf16Be);
    }
    None
}

/// 把端口返回的绝对路径转成相对 `base` 的 `/` 分隔路径（`BootHosts.kt:690-694`）。
/// 不在 base 下时原样返回（兜底；正常由文件系统越界闸保证不会发生）。
///
/// 注：忠实移植 Kotlin 字面 `startsWith(b)`（不要求路径分隔符边界）。
/// `BootHosts.kt:690-696` 官方实现即朴素前缀判定，未补分隔符；`C:/game2/x` 这类碰撞
/// 由上游 `FileSystemPort.resolve` 越界闸在入参侧拒掉，本函数只做展示口径，不自行加边界。
pub fn relativize_under_base(base: &str, abs: &str) -> String {
    let b = base.replace('\\', "/").trim_end_matches('/').to_string();
    let a = abs.replace('\\', "/");
    if a.starts_with(&b) {
        a.strip_prefix(&b).unwrap_or(&a).trim_start_matches('/').to_string()
    } else {
        a
    }
}

/// 文本解码端口（`BootHosts.kt:263-275` 经 `TextCodecPort`；平台实现住 host/ports crate）。
pub trait TextCodecPort {
    /// 严格解码：坏字节返回 `None`（.NET `DecoderFallback.ExceptionFallback` 同形）。
    fn decode_strict(&self, bytes: &[u8], charset: TextCharset) -> Option<String>;
    /// 宽松解码：坏字节按替换字符处理（UTF-16/32 BOM 支对应 `Encoding.Unicode` 一类）。
    fn decode_lenient(&self, bytes: &[u8], charset: TextCharset) -> String;
}

/// 编码探测回退（`BootHosts.kt:263-275`）：
/// 1. BOM 命中 → 跳过偏移，UTF-8 严格、UTF-16/32 宽松；
/// 2. 无 BOM 且整份合法 UTF-8 → 严格 UTF-8；
/// 3. UTF-8 严格失败 → 严格 CP932；任一失败落 `None`（LOADTEXT 的 "" 同形）。
pub fn decode_with_detected_encoding(
    bytes: &[u8],
    codec: &dyn TextCodecPort,
) -> Option<String> {
    if let Some(bom) = detect_bom(bytes) {
        let slice = &bytes[bom.offset()..];
        return if bom.strict() {
            codec.decode_strict(slice, bom.charset())
        } else {
            Some(codec.decode_lenient(slice, bom.charset()))
        };
    }
    if let Some(utf8) = codec.decode_strict(bytes, TextCharset::Utf8) {
        return Some(utf8);
    }
    codec.decode_strict(bytes, TextCharset::Cp932)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_bom_kinds() {
        assert_eq!(detect_bom(&[0xEF, 0xBB, 0xBF, 0x61]), Some(DetectedBom::Utf8));
        assert_eq!(detect_bom(&[0xFF, 0xFE, 0x00, 0x00, 0x61]), Some(DetectedBom::Utf32Le));
        assert_eq!(detect_bom(&[0xFF, 0xFE, 0x61, 0x00]), Some(DetectedBom::Utf16Le));
        assert_eq!(detect_bom(&[0x00, 0x00, 0xFE, 0xFF, 0x00, 0x00, 0x00, 0x61]), Some(DetectedBom::Utf32Be));
        assert_eq!(detect_bom(&[0xFE, 0xFF, 0x00, 0x00, 0x61, 0x00]), Some(DetectedBom::Utf16Be));
        assert_eq!(detect_bom(&[0xFE, 0xFF, 0x00, 0x61]), Some(DetectedBom::Utf16Be));
        assert_eq!(detect_bom(&[0x00, 0x00, 0xFE, 0xFF]), Some(DetectedBom::Utf32Be));
        assert_eq!(detect_bom(&[0x61, 0x62]), None);
    }

    #[test]
    fn relativize_normalizes_separators_and_keeps_outside() {
        assert_eq!(relativize_under_base("C:/game", "C:\\game\\ERB\\a.erb"), "ERB/a.erb");
        assert_eq!(relativize_under_base("C:/game/", "C:/game/ERB/a.erb"), "ERB/a.erb");
        assert_eq!(relativize_under_base("C:/game", "D:/other/x.erb"), "D:/other/x.erb");
    }


    use std::cell::RefCell;

    /// 记录每次解码调用的字符集/是否严格/实际载荷，用来断言回退顺序而不只断言最终非空。
    #[derive(Default)]
    struct RecordingCodec {
        calls: RefCell<Vec<(String, Vec<u8>)>>,
    }

    impl TextCodecPort for RecordingCodec {
        fn decode_strict(&self, bytes: &[u8], charset: TextCharset) -> Option<String> {
            self.calls
                .borrow_mut()
                .push((format!("strict:{charset:?}"), bytes.to_vec()));
            match charset {
                TextCharset::Utf8 => std::str::from_utf8(bytes).ok().map(str::to_string),
                // 桩：仅把 Shift_JIS「あ」(82 A0) 视为可解 CP932；UTF-8 非法字节仍失败。
                TextCharset::Cp932 if bytes == [0x82, 0xA0] => Some("あ".to_string()),
                _ => None,
            }
        }
        fn decode_lenient(&self, bytes: &[u8], charset: TextCharset) -> String {
            self.calls
                .borrow_mut()
                .push((format!("lenient:{charset:?}"), bytes.to_vec()));
            String::from_utf8_lossy(bytes).into_owned()
        }
    }

    #[test]
    fn utf8_bom_is_stripped_before_strict_decode() {
        let codec = RecordingCodec::default();
        let decoded = decode_with_detected_encoding(&[0xEF, 0xBB, 0xBF, b'a', b'b'], &codec);
        assert_eq!(decoded, Some("ab".to_string()));
        let calls = codec.calls.borrow();
        assert_eq!(calls.len(), 1, "BOM 命中后不再尝试其他编码: {calls:?}");
        assert_eq!(calls[0].0, "strict:Utf8");
        assert_eq!(calls[0].1, b"ab", "BOM 3 字节必须跳过");
    }

    #[test]
    fn wide_bom_uses_lenient_decode_with_bom_skipped_and_beats_little_endian_prefix() {
        let codec = RecordingCodec::default();
        // 00 00 FE FF 是 UTF-32BE（不是 UTF-16BE 反序的笔误形态）；BOM 后 4 字节载荷原样交宽松解码。
        let decoded = decode_with_detected_encoding(&[0x00, 0x00, 0xFE, 0xFF, 0, 0, 0, 0x41], &codec);
        assert_eq!(decoded, Some("\0\0\0A".to_string()));
        let calls = codec.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "lenient:Utf32Be");
        assert_eq!(calls[0].1, [0, 0, 0, 0x41], "BOM 4 字节必须跳过");
        drop(calls);

        let codec = RecordingCodec::default();
        // FF FE 00 00 优先判 UTF-32LE；不足 4 字节的 FF FE 才落 UTF-16LE 宽松。
        assert_eq!(
            decode_with_detected_encoding(&[0xFF, 0xFE, 0x00, 0x00, 0x61], &codec),
            Some("a".to_string())
        );
        let calls = codec.calls.borrow();
        assert_eq!(calls[0].0, "lenient:Utf32Le");
        assert_eq!(calls[0].1, [0x61], "UTF-32LE BOM 4 字节跳过，只剩载荷 1 字节");
        drop(calls);
        let codec = RecordingCodec::default();
        assert_eq!(
            decode_with_detected_encoding(&[0xFF, 0xFE, b'a', 0x00], &codec),
            Some("a\0".to_string())
        );
        let calls = codec.calls.borrow();
        assert_eq!(calls[0].0, "lenient:Utf16Le");
        assert_eq!(calls[0].1, [b'a', 0x00]);
    }

    #[test]
    fn no_bom_tries_strict_utf8_then_strict_cp932_and_returns_none_on_failure() {
        let codec = RecordingCodec::default();
        assert_eq!(
            decode_with_detected_encoding(&[0x82, 0xA0], &codec),
            Some("あ".to_string())
        );
        {
            let calls = codec.calls.borrow();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].0, "strict:Utf8");
            assert_eq!(calls[1].0, "strict:Cp932");
            assert_eq!(calls[0].1, calls[1].1, "两次尝试均用原始整份字节（无 BOM 不切片）");
        }

        let codec = RecordingCodec::default();
        assert_eq!(decode_with_detected_encoding(&[0xFF], &codec), None);
        let calls = codec.calls.borrow();
        assert_eq!(
            calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
            ["strict:Utf8", "strict:Cp932"],
            "两种严格解码都失败后落 None，不偷偷降级为宽松替换"
        );
    }

    #[test]
    fn valid_utf8_without_bom_stops_after_first_strict_attempt() {
        let codec = RecordingCodec::default();
        assert_eq!(decode_with_detected_encoding(b"abc", &codec), Some("abc".to_string()));
        let calls = codec.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "strict:Utf8");
    }}
