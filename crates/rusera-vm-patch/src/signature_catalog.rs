//! Kotlin→Rust 移植：`patch/BaseSignatureCatalog.kt:45`（base 侧完整签名指纹目录，RT2 M2-5 读侧）。
//!
//! 把 erbcc 随 `program.meta` 导出的尾部签名段（`signatures <N>` 段头 + 连续 `signature <KEY> <canonical>`
//! 记录）读成 `(String) -> String` 查询函数，供宿主注入 `ModuleLinker.link(baseSignatureOf)` 接缝。
//! fail-closed：缺段/坏档/签名不完整/未知键一律空串，由核心既有签名闸拒绝覆盖（不重造闸、不加白名单）。
//!
//! Rust 适配：Kotlin `HashingPort`（默认 SHA-256）在本边界模块以注入闭包 `hasher` 承载；
//! URL-safe Base64 解码在本模块内最小实现（签名默认值原文）。`parse`/`decode`/`strip` 纯 std。
//!
//! 锚：`BaseSignatureCatalog.kt:45`（对象）、`:82`（parse）、`:118`（decode）、
//! `:158`（fingerprint）、`:171`（signatureHashOf）、`:183`（stripSignatureSection）。

use std::collections::HashMap;

/// 段头关键字（`BaseSignatureCatalog.kt:57`，与 erbcc `SignatureExport.SECTION` 同源）。
pub const SECTION: &str = "signatures";
/// 段记录行关键字（`BaseSignatureCatalog.kt:60`）。
pub const RECORD: &str = "signature";
const VERSION: &str = "SIG1";

/// 一位形参的默认值：kind '-'（无）/ 'L'（字面量）/ 'N'（非字面量原文）（`:64`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigDefault {
    pub kind: char,
    pub text: String,
}

/// 一位形参四要素：类型码 I/S/F/U、默认值、REF 位、维度（`:67`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigParam {
    pub type_code: char,
    pub default: SigDefault,
    pub is_ref: bool,
    pub dims: i32,
}

/// 一个函数的五要素签名（形参声明序 + 返回通道码 I/S/F/U）（`:70`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub params: Vec<SigParam>,
    pub return_channel: char,
}

/// 解析 `program.meta` 文本里的尾部签名段 → 大写键 → 规范串（`BaseSignatureCatalog.kt:82`）。
///
/// 无段头/计数非法/重复键 ⇒ 空表；单条记录 token 不全、键空、规范串 decode 不认 ⇒ 该条跳过。
pub fn parse(meta_text: &str) -> HashMap<String, String> {
    let lines: Vec<&str> = meta_text.split('\n').collect();
    let header_prefix = format!("{SECTION} ");
    let header_idx = match lines.iter().position(|l| l.starts_with(&header_prefix)) {
        Some(i) => i,
        None => return HashMap::new(),
    };
    let declared = match lines[header_idx].strip_prefix(&header_prefix).unwrap().trim().parse::<i64>() {
        Ok(n) if n >= 0 => n as usize,
        _ => return HashMap::new(),
    };

    let mut out: HashMap<String, String> = HashMap::new();
    let mut i = header_idx + 1;
    let mut seen = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let record_prefix = format!("{RECORD} ");
        if !line.starts_with(&record_prefix) {
            break;
        }
        let body = line.strip_prefix(&record_prefix).unwrap();
        if let Some(sp) = body.find(' ') {
            let key = &body[..sp];
            let canonical = &body[sp + 1..];
            if key.is_empty() || canonical.is_empty() || decode(canonical).is_none() {
                // 单条畸形 ⇒ 整段空表，不返回部分目录造成静默错配。
                return HashMap::new();
            }
            let norm = rusera_vm_ir::java_unicode_upper::uppercase_str(&key);
            if out.insert(norm, canonical.to_string()).is_some() {
                // 重复键 ⇒ 整段空表（fail-closed）。
                return HashMap::new();
            }
        } else {
            return HashMap::new();
        }
        seen += 1;
        i += 1;
    }
    if seen != declared {
        // 声明数与实际记录数不符（少行/多行）⇒ 整段空表。
        return HashMap::new();
    }
    out
}

/// 规范串 → 五要素（`BaseSignatureCatalog.kt:118`）；任一要素缺失/非法 ⇒ None。
pub fn decode(canonical: &str) -> Option<Signature> {
    let parts: Vec<&str> = canonical.split('|').collect();
    if parts.len() < 2 || parts[0] != VERSION {
        return None;
    }
    let ret_part = parts.last().unwrap();
    if ret_part.len() != 5 || !ret_part.starts_with("ret:") {
        return None;
    }
    let ret = ret_part.chars().nth(4)?;
    if !matches!(ret, 'I' | 'S' | 'F' | 'U') {
        return None;
    }

    let mut params = Vec::with_capacity(parts.len().saturating_sub(2));
    for seg in &parts[1..parts.len() - 1] {
        let fields: Vec<&str> = seg.split(',').collect();
        if fields.len() != 4 {
            return None;
        }
        let type_code = fields[0].chars().next()?;
        if !matches!(type_code, 'I' | 'S' | 'F' | 'U') {
            return None;
        }
        let def_token = fields[1];
        let default = if def_token == "-" {
            SigDefault { kind: '-', text: String::new() }
        } else if let Some(rest) = def_token.strip_prefix('L') {
            SigDefault { kind: 'L', text: decode_b64_url(rest)? }
        } else if let Some(rest) = def_token.strip_prefix('N') {
            SigDefault { kind: 'N', text: decode_b64_url(rest)? }
        } else {
            return None;
        };
        let is_ref = match fields[2] {
            "R" => true,
            "r" => false,
            _ => return None,
        };
        let dims = fields[3].parse::<i32>().ok().filter(|d| *d >= 0)?;
        params.push(SigParam { type_code, default, is_ref, dims });
    }

    Some(Signature { params, return_channel: ret })
}

/// 签名指纹 = 规范串经注入哈希器的十六进制小写（`BaseSignatureCatalog.kt:158`）。
pub fn fingerprint(canonical: &str, hasher: &dyn Fn(&[u8]) -> String) -> String {
    hasher(canonical.as_bytes())
}

/// 生产查询函数：键大写归一；命中且 decode 完整 ⇒ 非空指纹，否则空串（`BaseSignatureCatalog.kt:171`）。
pub fn signature_hash_of<'a>(
    table: &'a HashMap<String, String>,
    hasher: &'a dyn Fn(&[u8]) -> String,
) -> impl Fn(&str) -> String + 'a {
    move |key: &str| {
        let canonical = table.get(&rusera_vm_ir::java_unicode_upper::uppercase_str(&key));
        match canonical {
            Some(c) if !c.is_empty() && decode(c).is_some() => fingerprint(c, hasher),
            _ => String::new(),
        }
    }
}

/// 剥掉尾部签名段，还原纯 BootMetaCodec 文本（`BaseSignatureCatalog.kt:183`）。
/// 无段时原样返回；有段时返回 `signatures ` 段头之前的全部文本（含 `end` 行）。
pub fn strip_signature_section(text: &str) -> String {
    let mut pos = 0usize;
    for line in text.split_inclusive('\n') {
        if line
            .strip_prefix(SECTION)
            .is_some_and(|rest| rest.starts_with(' '))
        {
            return text[..pos].to_string();
        }
        pos += line.len();
    }
    text.to_string()
}

/// URL-safe Base64 解码（`Base64.UrlSafe`，`BaseSignatureCatalog.kt:151`）；坏字符/非法 UTF-8 ⇒ None。
fn decode_b64_url(s: &str) -> Option<String> {
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    let mut out: Vec<u8> = Vec::with_capacity(s.len() * 3 / 4);
    for b in s.bytes() {
        if b == b'=' {
            break;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1u32 << bits) - 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_hasher(bytes: &[u8]) -> String {
        format!("h{}", bytes.len())
    }

    #[test]
    fn parse_and_decode_roundtrip() {
        // "hi" 的 URL-safe base64 = "aGk"。
        let meta = "end\nsignatures 1\nsignature FOO SIG1|I,LaGk,R,2|ret:I\n";
        let table = parse(meta);
        assert_eq!(table.get("FOO").map(String::as_str), Some("SIG1|I,LaGk,R,2|ret:I"));
        let sig = decode(table["FOO"].as_str()).unwrap();
        assert_eq!(sig.return_channel, 'I');
        assert_eq!(sig.params.len(), 1);
        let p = &sig.params[0];
        assert_eq!(p.type_code, 'I');
        assert_eq!(p.default.kind, 'L');
        assert_eq!(p.default.text, "hi");
        assert!(p.is_ref);
        assert_eq!(p.dims, 2);
    }

    #[test]
    fn fail_closed_on_bad_section_and_duplicate() {
        assert!(parse("no section here\n").is_empty());
        assert!(parse("signatures abc\nsignature A SIG1|ret:I\n").is_empty());
        // 重复键 ⇒ 整段空表。
        let dup = "signatures 2\nsignature A SIG1|ret:I\nsignature a SIG1|ret:I\n";
        assert!(parse(dup).is_empty());
        // 声明少/多与实际记录数不符、或夹一条坏记录，都整段拒绝而非返回部分目录。
        assert!(parse("signatures 2\nsignature A SIG1|ret:I\n").is_empty());
        assert!(parse("signatures 1\nsignature A SIG1|ret:I\nsignature B SIG1|ret:I\n").is_empty());
        assert!(parse("signatures 2\nsignature A SIG1|ret:I\nsignature B BAD\n").is_empty());
        // decode 坏形态。
        assert!(decode("BAD|ret:I").is_none());
        assert!(decode("SIG1|ret:X").is_none());
        assert!(decode("SIG1|I,-,R,-1|ret:I").is_none());
        assert!(decode("SIG1|I,-,X,0|ret:I").is_none());
        assert!(decode("SIG1|I,L!!!,r,0|ret:I").is_none());
    }

    #[test]
    fn strip_and_signature_hash_of() {
        let text = "line1\nend\nsignatures 1\nsignature A SIG1|ret:I\n";
        let stripped = strip_signature_section(text);
        assert!(stripped.ends_with("end\n"));
        assert!(!stripped.contains("signatures"));
        assert_eq!(strip_signature_section("no section"), "no section");

        let table = parse(text);
        let hash = signature_hash_of(&table, &mock_hasher);
        assert_eq!(hash("a"), "h10"); // canonical "SIG1|ret:I" 长度 10
        assert_eq!(hash("UNKNOWN"), "");
    }
}
