//! `asset-index.v1.json` 单行规范 JSON 编解码（源 `core/asset/AssetIndexCodec.kt`）。
//!
//! 不引第三方 JSON 库：只实现本格式用到的子集（对象/数组/字符串/整数/true/false/null），
//! 浮点、指数、注释、尾随逗号、尾随内容一律判坏。fail-closed：任一处不合法即返回 `Err`，
//! 绝不返回「跳过坏条目」的部分集。

use std::collections::HashSet;
use std::fmt;

use crate::asset_claim::{is_sha256_hex, AssetClaim};
use crate::asset_index::AssetIndex;
use crate::asset_key::AssetKey;
use crate::asset_origin::{AssetOrigin, AssetOwner, AssetOwnerKind};

/// 单字段字符串上限（键另有 [`AssetKey`] 长度约束）。
const MAX_FIELD_CHARS: usize = 4096;
/// 索引文本上限（字符数）。
pub const MAX_TEXT_CHARS: usize = 16 * 1024 * 1024;
/// 条目上限（与 [`MAX_TEXT_CHARS`] 构成双闸）。
pub const MAX_ENTRIES: usize = 200_000;
/// 嵌套深度上限（本格式实际 3 层）。
const MAX_DEPTH: usize = 16;
/// 一个整数字面量的字符上限：符号位 + `Long.MIN_VALUE` 的 19 位数字。
const MAX_INTEGER_CHARS: usize = 20;

/// 坏档异常：带「第几个字符 + 原因」，便于玩家报告定位。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetIndexFormatError(pub String);

impl fmt::Display for AssetIndexFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AssetIndexFormatError {}

fn fail(offset: usize, reason: impl Into<String>) -> AssetIndexFormatError {
    AssetIndexFormatError(format!("@{offset} {}", reason.into()))
}

// ---------------------------------------------------------------- encode

/// 编码为规范单行 JSON（条目按 key 升序、同键降序；字段序固定、无空白）。
pub fn encode(index: &AssetIndex) -> Result<String, AssetIndexFormatError> {
    // 线格式 entries 是 claim 条目（同一 key 可有多个候选）；容量按条目数估算，
    // 不再与「不同 key 个数」混用。
    let mut sb = String::with_capacity(64 + index.claim_count().saturating_mul(128));
    sb.push_str("{\"format\":1,\"entries\":[");
    let mut first = true;
    for key in index.keys() {
        for claim in index.claims(&key) {
            if claim.origin == AssetOrigin::Mod {
                return Err(fail(0, format!("MOD claim 不得落盘：key={key}")));
            }
            if !first {
                sb.push(',');
            }
            first = false;
            append_claim(&mut sb, claim);
        }
    }
    sb.push_str("]}");
    Ok(sb)
}

fn append_claim(sb: &mut String, claim: &AssetClaim) {
    sb.push_str("{\"key\":");
    append_string(sb, claim.key.as_str());
    sb.push_str(",\"origin\":");
    append_string(sb, claim.origin.token());
    sb.push_str(",\"owner\":{\"kind\":");
    append_string(sb, claim.owner.kind.token());
    sb.push_str(",\"id\":");
    append_string(sb, &claim.owner.id);
    sb.push_str(",\"version\":");
    append_string(sb, &claim.owner.version);
    sb.push_str("},\"bytes\":");
    sb.push_str(&claim.bytes.to_string());
    sb.push_str(",\"sha256\":");
    append_string(sb, &claim.sha256);
    sb.push_str(",\"priority\":");
    sb.push_str(&claim.priority.to_string());
    sb.push_str(",\"seq\":");
    sb.push_str(&claim.seq.to_string());
    sb.push('}');
}

fn append_string(sb: &mut String, value: &str) {
    sb.push('"');
    for ch in value.chars() {
        match ch {
            '"' => sb.push_str("\\\""),
            '\\' => sb.push_str("\\\\"),
            '\n' => sb.push_str("\\n"),
            '\r' => sb.push_str("\\r"),
            '\t' => sb.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                sb.push_str("\\u");
                let code = c as u32;
                for shift in [12u32, 8, 4, 0] {
                    sb.push(HEX[((code >> shift) & 0xF) as usize]);
                }
            }
            c => sb.push(c),
        }
    }
    sb.push('"');
}

const HEX: [char; 16] = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f'];

// ---------------------------------------------------------------- decode

/// 解码；坏档返回 [`AssetIndexFormatError`]。
pub fn decode(text: &str) -> Result<AssetIndex, AssetIndexFormatError> {
    let text_units = crate::asset_key::utf16_len(text);
    if text_units > MAX_TEXT_CHARS {
        return Err(fail(0, format!("文本超长 {text_units} > {MAX_TEXT_CHARS}")));
    }
    let mut parser = JsonParser::new(text);
    let root = parser.parse_document()?;
    to_index(&root)
}

fn to_index(root: &JsonValue) -> Result<AssetIndex, AssetIndexFormatError> {
    let obj = match root {
        JsonValue::Object(o) => o,
        _ => return Err(fail(0, "根节点必须是对象")),
    };
    require_exact_keys(obj, &["format", "entries"], "根节点")?;
    let format = match obj_get(obj, "format") {
        Some(JsonValue::Integer(n)) => *n,
        _ => return Err(fail(0, "format 必须是整数")),
    };
    if format != AssetIndex::FORMAT as i64 {
        return Err(fail(0, format!("不认识的 format={format}（本端只认 {}）", AssetIndex::FORMAT)));
    }
    let entries = match obj_get(obj, "entries") {
        Some(JsonValue::Array(a)) => a,
        _ => return Err(fail(0, "entries 必须是数组")),
    };
    if entries.len() > MAX_ENTRIES {
        return Err(fail(0, format!("条目超限 {} > {MAX_ENTRIES}", entries.len())));
    }
    let mut claims = Vec::with_capacity(entries.len());
    for (i, raw) in entries.iter().enumerate() {
        claims.push(to_claim(raw, i)?);
    }
    AssetIndex::of(claims).map_err(|e| fail(0, format!("索引不合法：{e}")))
}

const ENTRY_KEYS: &[&str] = &["key", "origin", "owner", "bytes", "sha256", "priority", "seq"];

fn to_claim(raw: &JsonValue, index: usize) -> Result<AssetClaim, AssetIndexFormatError> {
    let obj = match raw {
        JsonValue::Object(o) => o,
        _ => return Err(fail(0, format!("entries[{index}] 必须是对象"))),
    };
    require_exact_keys(obj, ENTRY_KEYS, &format!("entries[{index}]"))?;

    let key_path = match obj_get(obj, "key") {
        Some(JsonValue::String(s)) => s,
        _ => return Err(fail(0, format!("entries[{index}].key 必须是字符串"))),
    };
    let key = AssetKey::of(key_path)
        .ok_or_else(|| fail(0, format!("entries[{index}].key 非法：'{}'", key_path.chars().take(80).collect::<String>())))?;

    let origin_token = match obj_get(obj, "origin") {
        Some(JsonValue::String(s)) => s,
        _ => return Err(fail(0, format!("entries[{index}].origin 必须是字符串"))),
    };
    let origin = AssetOrigin::parse(origin_token)
        .ok_or_else(|| fail(0, format!("entries[{index}].origin 未知：'{origin_token}'")))?;
    if origin == AssetOrigin::Mod {
        return Err(fail(0, format!("entries[{index}] 出现 MOD：MOD 不落盘")));
    }

    let owner = to_owner(obj_get(obj, "owner"), index)?;

    let bytes = match obj_get(obj, "bytes") {
        Some(JsonValue::Integer(n)) => *n,
        _ => return Err(fail(0, format!("entries[{index}].bytes 必须是整数"))),
    };
    if bytes < 0 {
        return Err(fail(0, format!("entries[{index}].bytes 为负：{bytes}")));
    }

    let sha = match obj_get(obj, "sha256") {
        Some(JsonValue::String(s)) => s,
        _ => return Err(fail(0, format!("entries[{index}].sha256 必须是字符串"))),
    };
    if !is_sha256_hex(sha) {
        return Err(fail(0, format!("entries[{index}].sha256 非 64 位小写十六进制")));
    }

    let priority = match obj_get(obj, "priority") {
        Some(JsonValue::Integer(n)) => *n,
        _ => return Err(fail(0, format!("entries[{index}].priority 必须是整数"))),
    };
    if priority < i32::MIN as i64 || priority > i32::MAX as i64 {
        return Err(fail(0, format!("entries[{index}].priority 越界：{priority}")));
    }

    let seq = match obj_get(obj, "seq") {
        Some(JsonValue::Integer(n)) => *n,
        _ => return Err(fail(0, format!("entries[{index}].seq 必须是整数"))),
    };

    AssetClaim::new(key, origin, owner, bytes, sha.clone(), priority as i32, seq)
        .map_err(|e| fail(0, format!("entries[{index}] {e}")))
}

fn to_owner(raw: Option<&JsonValue>, index: usize) -> Result<AssetOwner, AssetIndexFormatError> {
    let obj = match raw {
        Some(JsonValue::Object(o)) => o,
        _ => return Err(fail(0, format!("entries[{index}].owner 必须是对象"))),
    };
    require_exact_keys(obj, &["kind", "id", "version"], &format!("entries[{index}].owner"))?;
    let kind_token = match obj_get(obj, "kind") {
        Some(JsonValue::String(s)) => s,
        _ => return Err(fail(0, format!("entries[{index}].owner.kind 必须是字符串"))),
    };
    let kind = AssetOwnerKind::parse(kind_token)
        .ok_or_else(|| fail(0, format!("entries[{index}].owner.kind 未知：'{kind_token}'")))?;
    let id = match obj_get(obj, "id") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => return Err(fail(0, format!("entries[{index}].owner.id 必须是字符串"))),
    };
    let version = match obj_get(obj, "version") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => return Err(fail(0, format!("entries[{index}].owner.version 必须是字符串"))),
    };
    AssetOwner::new(kind, id, version)
        .map_err(|e| fail(0, format!("entries[{index}].owner 不合法：{e}")))
}

fn require_exact_keys(
    obj: &[(String, JsonValue)],
    expected: &[&str],
    where_: &str,
) -> Result<(), AssetIndexFormatError> {
    let actual: HashSet<&str> = obj.iter().map(|(k, _)| k.as_str()).collect();
    let expected_set: HashSet<&str> = expected.iter().copied().collect();
    if actual == expected_set {
        return Ok(());
    }
    // 诊断顺序固定：缺字段按声明序、多字段按输入原序（不泄漏 HashSet 随机迭代序）。
    let missing: Vec<&str> = expected.iter().copied().filter(|k| !actual.contains(k)).collect();
    let unknown: Vec<&str> = obj
        .iter()
        .map(|(k, _)| k.as_str())
        .filter(|k| !expected_set.contains(k))
        .collect();
    Err(fail(0, format!("{where_} 字段不符：缺 {missing:?}，多 {unknown:?}")))
}

fn obj_get<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

// ---------------------------------------------------------------- parser

// Bool/Null 由解析器子集支持（与 Kotlin JsonParser 对齐），但本格式 to_index 不消费，
// 故允许 dead_code；保留解析能力以免子集收窄。
#[allow(dead_code)]
#[derive(Debug, Clone)]
enum JsonValue {
    Object(Vec<(String, JsonValue)>),
    Array(Vec<JsonValue>),
    String(String),
    Integer(i64),
    Bool(bool),
    Null,
}

struct JsonParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        JsonParser { src, pos: 0 }
    }

    fn parse_document(&mut self) -> Result<JsonValue, AssetIndexFormatError> {
        self.skip_ws();
        let value = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.src.len() {
            return Err(self.fail("尾部有多余内容"));
        }
        Ok(value)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, AssetIndexFormatError> {
        if depth > MAX_DEPTH {
            return Err(self.fail(format!("嵌套过深 > {MAX_DEPTH}")));
        }
        self.skip_ws();
        if self.pos >= self.src.len() {
            return Err(self.fail("意外结束"));
        }
        let ch = self.peek_char();
        match ch {
            '{' => self.parse_object(depth),
            '[' => self.parse_array(depth),
            '"' => Ok(JsonValue::String(self.parse_string()?)),
            't' => self.parse_literal("true", JsonValue::Bool(true)),
            'f' => self.parse_literal("false", JsonValue::Bool(false)),
            'n' => self.parse_literal("null", JsonValue::Null),
            c if c.is_ascii_digit() || c == '-' => Ok(JsonValue::Integer(self.parse_long()?)),
            c => Err(self.fail(format!("非法字符 '{c}'"))),
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, AssetIndexFormatError> {
        self.expect('{')?;
        let mut out = Vec::new();
        self.skip_ws();
        if self.peek_char() == '}' {
            self.pos += 1;
            return Ok(JsonValue::Object(out));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if out.iter().any(|(k, _): &(String, JsonValue)| k == &key) {
                return Err(self.fail(format!("重复字段 '{key}'")));
            }
            self.skip_ws();
            self.expect(':')?;
            let value = self.parse_value(depth + 1)?;
            out.push((key, value));
            self.skip_ws();
            match self.peek_char() {
                ',' => {
                    self.pos += 1;
                }
                '}' => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(out));
                }
                other => return Err(self.fail(format!("对象里期望 ',' 或 '}}'， got '{other}'"))),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, AssetIndexFormatError> {
        self.expect('[')?;
        let mut out = Vec::new();
        self.skip_ws();
        if self.peek_char() == ']' {
            self.pos += 1;
            return Ok(JsonValue::Array(out));
        }
        loop {
            out.push(self.parse_value(depth + 1)?);
            self.skip_ws();
            match self.peek_char() {
                ',' => {
                    self.pos += 1;
                }
                ']' => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(out));
                }
                other => return Err(self.fail(format!("数组里期望 ',' 或 ']'， got '{other}'"))),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, AssetIndexFormatError> {
        self.expect('"')?;
        let mut out = String::new();
        let mut out_chars = 0usize;
        loop {
            if self.pos >= self.src.len() {
                return Err(self.fail("字符串未闭合"));
            }
            let ch = self.next_char();
            match ch {
                '"' => {
                    if out_chars > MAX_FIELD_CHARS {
                        return Err(self.fail(format!("字段超长 {out_chars}")));
                    }
                    return Ok(out);
                }
                '\\' => {
                    let decoded = if self.pos < self.src.len() && self.peek_char() == 'u' {
                        self.pos += 1;
                        let unit = self.parse_unicode_unit()?;
                        if (0xD800..=0xDBFF).contains(&unit) {
                            if !self.src[self.pos..].starts_with("\\u") {
                                return Err(self.fail("高位代理项后缺少低位代理项"));
                            }
                            self.pos += 2;
                            let low = self.parse_unicode_unit()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(self.fail("高位代理项后的 \\u 不是低位代理项"));
                            }
                            let scalar = 0x1_0000
                                + ((u32::from(unit) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            char::from_u32(scalar)
                                .ok_or_else(|| self.fail("代理对不是合法 Unicode 标量"))?
                        } else if (0xDC00..=0xDFFF).contains(&unit) {
                            return Err(self.fail("出现孤立低位 UTF-16 代理项"));
                        } else {
                            char::from_u32(u32::from(unit))
                                .ok_or_else(|| self.fail("非法 Unicode 标量"))?
                        }
                    } else {
                        self.parse_escape()?
                    };
                    out.push(decoded);
                    out_chars += decoded.len_utf16();
                }
                c if (c as u32) < 0x20 => {
                    return Err(self.fail(format!("字符串内出现裸控制字符 0x{:x}", c as u32)));
                }
                c => {
                    out.push(c);
                    out_chars += c.len_utf16();
                }
            }
            if out_chars > MAX_FIELD_CHARS {
                return Err(self.fail(format!("字段超长 {out_chars}")));
            }
        }
    }

    fn parse_escape(&mut self) -> Result<char, AssetIndexFormatError> {
        if self.pos >= self.src.len() {
            return Err(self.fail("转义未闭合"));
        }
        let esc = self.next_char();
        match esc {
            '"' => Ok('"'),
            '\\' => Ok('\\'),
            '/' => Ok('/'),
            'b' => Ok('\u{0008}'),
            'f' => Ok('\u{000C}'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            'u' => Err(self.fail("内部：\\u 须走代理对感知路径")),
            other => Err(self.fail(format!("未知转义 '\\{other}'"))),
        }
    }

    fn parse_unicode_unit(&mut self) -> Result<u16, AssetIndexFormatError> {
        if self.pos + 4 > self.src.len() {
            return Err(self.fail("\\u 转义不足 4 位"));
        }
        let mut value = 0u16;
        for _ in 0..4 {
            let ch = self.next_char();
            let digit = match ch {
                '0'..='9' => ch as u16 - '0' as u16,
                'a'..='f' => ch as u16 - 'a' as u16 + 10,
                'A'..='F' => ch as u16 - 'A' as u16 + 10,
                other => return Err(self.fail(format!("\\u 转义含非十六进制字符 '{other}'"))),
            };
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn parse_long(&mut self) -> Result<i64, AssetIndexFormatError> {
        let start = self.pos;
        if self.pos < self.src.len() && self.peek_char() == '-' {
            self.pos += 1;
        }
        let digits_at = self.pos;
        while self.pos < self.src.len() && self.peek_char().is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == digits_at {
            return Err(self.fail("整数缺数字"));
        }
        if self.pos < self.src.len() {
            let next = self.peek_char();
            if next == '.' || next == 'e' || next == 'E' {
                return Err(self.fail("只接受整数（不支持小数/指数）"));
            }
        }
        let text = &self.src[start..self.pos];
        if text.len() > MAX_INTEGER_CHARS {
            return Err(self.fail(format!("整数过长 '{text}'")));
        }
        text.parse::<i64>().map_err(|_| self.fail(format!("整数非法 '{text}'")))
    }

    fn parse_literal(&mut self, literal: &str, value: JsonValue) -> Result<JsonValue, AssetIndexFormatError> {
        if !self.src[self.pos..].starts_with(literal) {
            return Err(self.fail("非法字面量"));
        }
        self.pos += literal.len();
        Ok(value)
    }

    fn expect(&mut self, ch: char) -> Result<(), AssetIndexFormatError> {
        self.skip_ws();
        if self.pos >= self.src.len() || self.peek_char() != ch {
            return Err(self.fail(format!("期望 '{ch}'")));
        }
        self.pos += 1;
        Ok(())
    }

    fn peek_char(&self) -> char {
        self.src[self.pos..].chars().next().unwrap_or('\0')
    }

    fn next_char(&mut self) -> char {
        let ch = self.peek_char();
        self.pos += ch.len_utf8();
        ch
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len() {
            let ch = self.peek_char();
            if matches!(ch, ' ' | '\n' | '\r' | '\t') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn fail(&self, reason: impl Into<String>) -> AssetIndexFormatError {
        fail(self.pos, reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_origin::{AssetOwner, AssetOwnerKind};

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn sample_index() -> AssetIndex {
        let claim = AssetClaim::new(
            AssetKey::require("bg/教室.png"),
            AssetOrigin::Pack,
            AssetOwner::new(AssetOwnerKind::Pack, "pack.a", "1").unwrap(),
            12345,
            SHA,
            0,
            7,
        )
        .unwrap();
        AssetIndex::single(claim).unwrap()
    }

    #[test]
    fn encode_decode_roundtrip() {
        let idx = sample_index();
        let text = encode(&idx).unwrap();
        assert!(text.contains("\"format\":1"));
        assert!(text.contains("bg/教室.png"));
        let decoded = decode(&text).unwrap();
        assert_eq!(decoded.key_count(), 1);
        assert_eq!(decoded.claim_count(), 1);
        let winner = decoded.winner(&AssetKey::require("bg/教室.png")).unwrap();
        assert_eq!(winner.origin, AssetOrigin::Pack);
        assert_eq!(winner.bytes, 12345);
        assert_eq!(winner.seq, 7);
        assert_eq!(winner.owner.id, "pack.a");
    }

    #[test]
    fn mod_rejected_and_fail_closed() {
        // 编码期 MOD 直接拒。
        let mod_claim = AssetClaim::new(
            AssetKey::require("m.png"),
            AssetOrigin::Mod,
            AssetOwner::mod_("p", "").unwrap(),
            1,
            SHA,
            0,
            0,
        )
        .unwrap();
        assert!(encode(&AssetIndex::single(mod_claim).unwrap()).is_err());

        // 解码期坏 format / 未知字段 / 坏 sha / MOD 落盘均 Err。
        let bad = [
            "{\"format\":2,\"entries\":[]}",
            "{\"format\":1,\"entries\":[],\"x\":1}",
            "{\"format\":1,\"entries\":[{\"key\":\"a.png\",\"origin\":\"PACK\",\"owner\":{\"kind\":\"PACK\",\"id\":\"p\",\"version\":\"\"},\"bytes\":1,\"sha256\":\"bad\",\"priority\":0,\"seq\":0}]}",
            "{\"format\":1,\"entries\":[{\"key\":\"a.png\",\"origin\":\"MOD\",\"owner\":{\"kind\":\"MOD\",\"id\":\"p\",\"version\":\"\"},\"bytes\":1,\"sha256\":\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\"priority\":0,\"seq\":0}]}",
        ];
        for text in bad {
            assert!(decode(text).is_err(), "应判坏档：{text}");
        }
    }

    /// L23-P2-6：缺字段按声明序、多字段按输入原序，诊断字符串跨进程确定。
    #[test]
    fn missing_and_unknown_fields_are_reported_in_stable_order() {
        let text = "{\"zeta\":1,\"alpha\":2}";
        let err = decode(text).unwrap_err().to_string();
        assert!(err.contains("缺 [\"format\", \"entries\"]"), "{err}");
        assert!(err.contains("多 [\"zeta\", \"alpha\"]"), "{err}");
    }

    /// L23-P2-5：文本与字段长度闸按 UTF-16 code unit 计数（emoji 占 2）。
    #[test]
    fn length_limits_count_utf16_code_units() {
        // 300 个 emoji = 600 code units > MAX_LENGTH(512) ⇒ 键非法。
        let key = "😀".repeat(300);
        assert!(AssetKey::of(&key).is_none());
        // 256 个 emoji = 512 code units ⇒ 合法；257 个 = 514 ⇒ 非法。
        assert!(AssetKey::of(&"😀".repeat(256)).is_some());
        assert!(AssetKey::of(&"😀".repeat(257)).is_none());
        // owner.id：64 个 emoji = 128 ⇒ 合法；65 个 = 130 ⇒ 非法。
        assert!(AssetOwner::new(AssetOwnerKind::Pack, "😀".repeat(64), "").is_ok());
        assert!(AssetOwner::new(AssetOwnerKind::Pack, "😀".repeat(65), "").is_err());
        // 字段长度闸：4097 个 emoji（8194 units）的字段必须判超长。
        let long = "😀".repeat(4097);
        let text = format!("{{\"format\":1,\"entries\":[{{\"key\":\"{long}\",\"origin\":\"PACK\",\"owner\":{{\"kind\":\"PACK\",\"id\":\"p\",\"version\":\"\"}},\"bytes\":1,\"sha256\":\"{SHA}\",\"priority\":0,\"seq\":0}}]}}");
        let err = decode(&text).unwrap_err().to_string();
        assert!(err.contains("字段超长"), "{err}");
    }

    #[test]
    fn json_unicode_escape_preserves_valid_surrogate_pairs_and_rejects_lone_units() {
        let text = encode(&sample_index()).unwrap().replace(
            "pack.a",
            "pack.\\uD83D\\uDE00",
        );
        let decoded = decode(&text).expect("valid surrogate pair must decode");
        let winner = decoded.winner(&AssetKey::require("bg/教室.png")).unwrap();
        assert_eq!(winner.owner.id, "pack.😀");
        for lone in ["\\uD83D", "\\uDE00"] {
            let bad = encode(&sample_index())
                .unwrap()
                .replace("pack.a", &format!("pack.{lone}"));
            assert!(decode(&bad).is_err(), "lone surrogate {lone} must fail closed");
        }
    }
}
