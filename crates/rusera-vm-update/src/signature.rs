//! 清单本体签名验签层（RSA-2048 + SHA256withRSA / PKCS#1 v1.5）。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/ManifestSignature.kt`。
//! 算法裁定（契约不许换）：RSA-2048 + SHA256withRSA（PKCS#1 v1.5），见该文件 :26-30。
//! 签名形状：清单最后一行 `manifest-signature <base64>`，配套 `sig-alg rsa-sha256`、
//! `sig-key-id k1`；被签字节 = 去掉签名行（含其行尾换行）后的全部 UTF-8 字节（:34-37）。
//!
//! 纯核心层：不碰网络/文件系统/Android API（铁律 4）。密码学用成熟库 `ring`（通用问题，
//! AGENTS 规则 13），公钥为 X.509 SubjectPublicKeyInfo DER（Kotlin `X509EncodedKeySpec`）。

use base64::Engine;
use ring::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};

/// 清单 `sig-alg` 的现役取值；其他取值一律判「不过」。锚 `ManifestSignature.kt:72`。
pub const ALG_RSA_SHA256: &str = "rsa-sha256";
/// 清单里签名行的键名（最后一行）。锚 `ManifestSignature.kt:81`。
pub const SIGNATURE_KEY: &str = "manifest-signature";
/// 现役键 id。锚 `ManifestSignature.kt:84`。
pub const KEY_ID_K1: &str = "k1";
/// 轮换预留键 id（空位）。锚 `ManifestSignature.kt:87`。
pub const KEY_ID_NEXT: &str = "next";

const SIG_ALG_KEY: &str = "sig-alg";
const SIG_KEY_ID_KEY: &str = "sig-key-id";

/// k1 的公钥（X.509 SPKI DER 的 Base64，单行无换行）。
/// 锚 `ManifestSignature.kt:98-99`（正式发布键，配对私钥不入库）。
const K1_BASE64: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA1kKfv/iqAGESU0Xorzf0E19r/4T++VaPEVGyyzlC9LU1hRmcopW7uVWFT7+0yd37s3Ah2xf6bL9QGmPUXmlk766Z8jGvKiVBsKzZLDMLa3bCGdhuzmP2FuYUpHpzPhjl/8Un67KvJrnfZJR2drMB8H3E1MOVc38LdJw2O5l8BOBcdlk6TCqEpR1mJCLZKz4bTtxu480GQKxAEywJxdRUj3iaCthihH2N5NkC3meWUTQ9Ogo2WszD/GmXhcWacB1YGZ0Peu3FXsiGi6Y1IjVI7ZNi8u3UdkheW2uKfKzkchxtGzIe78/qyV/lfrIfcvW2745Daun69vDsANN4tlyl9QIDAQAB";

/// 验签三态。锚 `ManifestSignature.kt:136`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// 带签名且验签通过。
    Verified,
    /// 其余一切（签名对不上/字节被改/签外夹带/缺签名行/算法不认/key id 不在表）。
    Invalid,
    /// 真正的历史未签名清单（无签名行也无签名声明）。
    Unsigned,
}

/// 切割结果：被签字节 + 签名值（Base64 原样）+ 签名行之后的原文。
/// 锚 `ManifestSignature.kt:232-239`。
#[derive(Clone, Debug)]
pub struct SignedSplit {
    pub signed_bytes: Vec<u8>,
    pub signature_base64: String,
    pub trailing_text: String,
}

impl SignedSplit {
    /// 签名行之后是否只有空白字节（契约要求签名行是最后一个非空行，P0-1）。
    /// 锚 `ManifestSignature.kt:238`。
    pub fn trailing_only_whitespace(&self) -> bool {
        self.trailing_text.chars().all(char::is_whitespace)
    }
}

/// 内置公钥表（有序：k1 现役在前）。解析失败（常量被改坏）就整条不进表。
/// 锚 `ManifestSignature.kt:111-114`。首次使用时 Base64 解码 + DER 校验一次，
/// 结果缓存于进程级 `OnceLock`；验签热路径不再每次重复解码公钥。
pub fn builtin_keys() -> &'static [(String, Vec<u8>)] {
    static KEYS: std::sync::OnceLock<Vec<(String, Vec<u8>)>> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| {
        let mut out = Vec::new();
        if let Some(der) = parse_public_key(K1_BASE64) {
            out.push((KEY_ID_K1.to_string(), der));
        }
        // NEXT_BASE64 为空串 = 轮换空位，跳过（「空位」不是一把钥匙）。
        out
    })
    .as_slice()
}

/// 单条 Base64 → 校验过的 RSA SPKI DER；不是合法 X.509 SubjectPublicKeyInfo 返回 None。
/// 锚 `ManifestSignature.kt:117-122`（Kotlin 侧按 X509EncodedKeySpec 真正解析 DER）。
pub fn parse_public_key(base64: &str) -> Option<Vec<u8>> {
    let der = decode_base64(base64)?;
    validate_rsa_spki(&der).then_some(der)
}

/// 极简 DER TLV 读取：返回 (tag, value, rest)。仅接受定长编码（短/长一字节长度）。
fn der_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&len_b, rest) = rest.split_first()?;
    let (len, rest) = if len_b & 0x80 == 0 {
        (len_b as usize, rest)
    } else {
        let n = (len_b & 0x7F) as usize;
        if n == 0 || n > 2 || rest.len() < n {
            return None;
        }
        let mut v = 0usize;
        for &b in &rest[..n] {
            v = (v << 8) | b as usize;
        }
        (v, &rest[n..])
    };
    if rest.len() < len {
        return None;
    }
    Some((tag, &rest[..len], &rest[len..]))
}

/// 从 X.509 SubjectPublicKeyInfo DER 取出 RSA 公钥的 `(n, e)`（去掉 DER 前导 0，符合 ring
/// `RsaPublicKeyComponents` 的大端无前导零编码）；仅接受 2048..=8192 位 RSA。
fn rsa_spki_components(der: &[u8]) -> Option<(&[u8], &[u8])> {
    let (0x30, spki, tail) = der_tlv(der)? else { return None };
    if !tail.is_empty() {
        return None;
    }
    let (0x30, alg, rest) = der_tlv(spki)? else { return None };
    // AlgorithmIdentifier = SEQUENCE { OID rsaEncryption(1.2.840.113549.1.1.1), NULL }
    let rsa_oid = [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];
    let (0x06, oid, alg_rest) = der_tlv(alg)? else { return None };
    let (0x05, null, alg_tail) = der_tlv(alg_rest)? else { return None };
    if oid != rsa_oid || !null.is_empty() || !alg_tail.is_empty() {
        return None;
    }
    let (0x03, bits, rest_tail) = der_tlv(rest)? else { return None };
    if !rest_tail.is_empty() || bits.first() != Some(&0) {
        return None;
    }
    let (0x30, rsa_pub, rsa_tail) = der_tlv(&bits[1..])? else { return None };
    if !rsa_tail.is_empty() {
        return None;
    }
    let (0x02, modulus, rest) = der_tlv(rsa_pub)? else { return None };
    let (0x02, exponent, rest2) = der_tlv(rest)? else { return None };
    if !rest2.is_empty() || exponent.is_empty() || exponent[0] & 0x80 != 0 {
        return None;
    }
    // 正数 INTEGER：高位为 1 时 DER 必须带前导 0；模数去符号后 256..=1024 字节（2048..8192 位）。
    let mod_bytes = if modulus.first() == Some(&0) {
        &modulus[1..]
    } else {
        modulus
    };
    let exp = exponent.strip_prefix(&[0u8][..]).filter(|e| !e.is_empty()).unwrap_or(exponent);
    if mod_bytes.first().is_some_and(|b| b & 0x80 != 0) && (256..=1024).contains(&mod_bytes.len()) {
        Some((mod_bytes, exp))
    } else {
        None
    }
}

fn validate_rsa_spki(der: &[u8]) -> bool {
    rsa_spki_components(der).is_some()
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let engine = base64::engine::general_purpose::STANDARD;
    engine.decode(trimmed).ok().or_else(|| {
        // 宽容无 padding 形态（签名值理论上带 padding，这里仅兜底）。
        base64::engine::general_purpose::STANDARD_NO_PAD.decode(trimmed).ok()
    })
}

/// 清单文本 → 验签结论。锚 `ManifestSignature.kt:151-171`。
pub fn verify(manifest_text: &str) -> Verdict {
    verify_with_keys(manifest_text, builtin_keys())
}

/// 与 [`verify`] 同流程，但密钥表可注入（轮换多键/正例回归用同一实现）。
fn verify_with_keys(manifest_text: &str, keys: &[(String, Vec<u8>)]) -> Verdict {
    let split = match split_signed_portion(manifest_text) {
        Some(s) => s,
        None => {
            // 删签名行不能退回「未签名放行」：sig-alg/sig-key-id 还在说明发布方本来签过（P0-2）。
            return if declares_signing(manifest_text) {
                Verdict::Invalid
            } else {
                Verdict::Unsigned
            };
        }
    };
    // 签名行之后只要还有非空白字节，后面那段就是没被签过的内容（P0-1）。
    if !split.trailing_only_whitespace() {
        return Verdict::Invalid;
    }
    let alg = first_value(manifest_text, SIG_ALG_KEY);
    if let Some(a) = alg.as_deref() {
        if a != ALG_RSA_SHA256 {
            return Verdict::Invalid;
        }
    }
    let key_id = first_value(manifest_text, SIG_KEY_ID_KEY).unwrap_or_else(|| KEY_ID_K1.to_string());
    let key = keys
        .iter()
        .find(|(id, _)| id == &key_id)
        .map(|(_, der)| der.clone());
    let Some(key) = key else {
        return Verdict::Invalid;
    };
    if verify_with(&split.signed_bytes, &split.signature_base64, &key) {
        Verdict::Verified
    } else {
        Verdict::Invalid
    }
}

/// 清单里有没有签名行（只看形状、不验签）。锚 `ManifestSignature.kt:174`。
pub fn has_signature_line(manifest_text: &str) -> bool {
    split_signed_portion(manifest_text).is_some()
}

/// 签名行是不是最后一个非空行（P0-1 形状判式）。锚 `ManifestSignature.kt:177-178`。
pub fn is_signature_line_last(manifest_text: &str) -> bool {
    split_signed_portion(manifest_text)
        .map(|s| s.trailing_only_whitespace())
        .unwrap_or(false)
}

/// 清单里有没有签名声明行（sig-alg / sig-key-id）——识别「签名行被删」的降级形状。
/// 锚 `ManifestSignature.kt:181-185`。
fn declares_signing(manifest_text: &str) -> bool {
    const SIG_ALG_SPACE: &str = "sig-alg ";
    const SIG_KEY_ID_SPACE: &str = "sig-key-id ";
    manifest_text.lines().any(|raw| {
        let line = raw.trim_end_matches('\r').trim();
        line.starts_with(SIG_ALG_SPACE)
            || line == SIG_ALG_KEY
            || line.starts_with(SIG_KEY_ID_SPACE)
            || line == SIG_KEY_ID_KEY
    })
}

/// 第一条 `键 值` 形的值（去行尾 CR、trim）；没有返回 None。锚 `ManifestSignature.kt:188-191`。
fn first_value(manifest_text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key} ");
    manifest_text
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .find(|l| l.starts_with(&prefix))
        .map(|l| l[prefix.len()..].trim().to_string())
}

/// 清单文本 → （被签字节, 签名 Base64, 签名行之后原文）；没有签名行返回 None。
/// 锚 `ManifestSignature.kt:202-224`。
pub fn split_signed_portion(manifest_text: &str) -> Option<SignedSplit> {
    let bytes = manifest_text.as_bytes();
    let n = bytes.len();
    let mut line_start = 0usize;
    let mut signature_line_start: Option<usize> = None;
    let mut signature_line_end = 0usize;
    let mut signature_value = String::new();
    while line_start < n {
        let mut line_end = line_start;
        while line_end < n && bytes[line_end] != b'\n' {
            line_end += 1;
        }
        // line_start/line_end 都在 ASCII 换行边界，切出的 &str 合法。
        let line = &manifest_text[line_start..line_end];
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix(SIGNATURE_KEY) {
            if let Some(val) = rest.strip_prefix(' ') {
                signature_line_start = Some(line_start);
                signature_line_end = line_end;
                signature_value = val.trim().to_string();
            }
        }
        line_start = line_end + 1;
    }
    let signature_line_start = signature_line_start?;
    if signature_value.is_empty() {
        return None;
    }
    let signed_bytes = if signature_line_start <= 0 {
        Vec::new()
    } else {
        bytes[..signature_line_start].to_vec()
    };
    let trailing_start = (signature_line_end + 1).min(n);
    let trailing_text = manifest_text[trailing_start..].to_string();
    Some(SignedSplit {
        signed_bytes,
        signature_base64: signature_value,
        trailing_text,
    })
}

/// 单把钥匙的验签本体；任何异常（坏 Base64、坏签名长度、密码学失败）都算「不过」，不外抛。
/// 锚 `ManifestSignature.kt:242-249`。
pub fn verify_with(signed_bytes: &[u8], signature_base64: &str, key_der: &[u8]) -> bool {
    let Some(sig) = decode_base64(signature_base64) else {
        return false;
    };
    // key_der 是 X.509 SPKI（Kotlin X509EncodedKeySpec 口径），而 ring 的低层
    // UnparsedPublicKey 要求 PKCS#1 RSAPublicKey；先用自校验过的 (n,e) 拆出再验签。
    let Some((n, e)) = rsa_spki_components(key_der) else {
        return false;
    };
    RsaPublicKeyComponents { n, e }
        .verify(&RSA_PKCS1_2048_8192_SHA256, signed_bytes, &sig)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_manifest_without_declaration() {
        assert_eq!(verify("update-format 1\nnote hi\n"), Verdict::Unsigned);
    }

    #[test]
    fn deleted_signature_line_with_declaration_is_invalid() {
        // 有 sig-alg 声明却没有签名行 = 删签名降级（P0-2）。
        let text = "update-format 1\nsig-alg rsa-sha256\nsig-key-id k1\n";
        assert_eq!(verify(text), Verdict::Invalid);
        assert!(!has_signature_line(text));
    }

    #[test]
    fn trailing_non_whitespace_after_signature_is_invalid() {
        // 签名行后夹带非空白字节 = 签外注入（P0-1）；签名值形状合法但验签必败，
        // 这里先验证形状闸在验签之前拦下（用一个假 base64 也应是 Invalid 而非 panic）。
        let text = "update-format 1\nmanifest-signature AAA=\nassets-full-file x\n";
        assert_eq!(verify(text), Verdict::Invalid);
        assert!(!is_signature_line_last(text));
    }

    #[test]
    fn split_preserves_utf8_signed_prefix() {
        // 中文 note 是多字节 UTF-8：被签字节必须是签名行前的原始字节，不能按 char 错位。
        let text = "note 中文\nmanifest-signature AAA=\n";
        let split = split_signed_portion(text).expect("has sig line");
        assert_eq!(split.signed_bytes, "note 中文\n".as_bytes());
        assert_eq!(split.signature_base64, "AAA=");
        assert!(split.trailing_only_whitespace());
    }
}

#[cfg(test)]
mod host_builtins_p3_tests {
    use super::*;

    #[test]
    fn parse_public_key_requires_real_rsa_spki_der() {
        let garbage = base64::engine::general_purpose::STANDARD.encode(b"not a DER key");
        assert!(parse_public_key(&garbage).is_none());
        let empty_seq = base64::engine::general_purpose::STANDARD.encode([0x30u8, 0x00]);
        assert!(parse_public_key(&empty_seq).is_none());
        // 内置 k1 钥匙必须是真正可解析的 SPKI（带 AlgorithmIdentifier 与 BIT STRING 公钥）。
        assert!(parse_public_key(K1_BASE64).is_some());
        let keys = builtin_keys();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].0, KEY_ID_K1);
    }
}

#[cfg(test)]
mod positive_verdict_tests {
    use super::*;

    // 离线生成的 RSA-2048 测试钥匙（PKCS#1 v1.5 + SHA-256），私钥未入库。
    const TEST_SPKI_B64: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA4hTM9MB4yYHUbxOwTa5ShACLO3g4s87+dFUabwQ83Ys6Eea/3FKHP2APqsMjSUXg9g/7ttnJlL8Qhqj5jy4B+2/eCn1v3cnBbCdDEnIso+XdeOieLYVaJEAekpyjj3uI3YZnR7CPO0UAg9x18Uq9Sr770Ce1xTXESCCOY2cuxJ9B/LM1aFqGAugzYy4nrJPBy6NkPMaN5a8BoF3sq7N+pl9VRyMWcuXrhBu/LuF0y/R6RirnM//b8sqea7kEKSH/jwpupBDWAuAhADJuMH8rf0Rc+QB9CVGjUdLhn1LbdFyQHBTcCkR7qaf+kflqXTS4JYKYphLz3l+KsCgyYLAXhQIDAQAB";
    const TEST_SIG_B64: &str = "LJTKFLM8sgz23PqFMzrqw/RpkD28jl/Qh9qFGH5IfSjZ3UuXBazgmztve+RAO9yzEM2pxH9wlRSoW3nPLfMtzsovcyNMLPEExYM3Pwuzn4RYgWh6h+oTTWHw/tjnI96tAB8lpj4jNXThkjFj8uwYk89peFQ6OkSE34pmhMB87xZq+5/WBg9atotdY+67yzYLPDbtPGKzoQjrHeZOl+Tlgt3cn1an0Q3EyHJ719V8kSXXFJAV5hNT6l+rogY/c/MV8ZUdBDNJlzidiUelkI6G+VKdFqzY6IrcphSiufI122Hr49JYhbQLGOD+3IWlaThClDi6sdwDjpBPuQ6ap6ClNQ==";

    #[test]
    fn verified_verdict_is_reachable_for_authentic_manifest_and_tamper_is_invalid() {
        let spki = parse_public_key(TEST_SPKI_B64).expect("generated SPKI passes validation");
        let keys = vec![("k1".to_string(), spki)];
        let signed = "update-format 1\nnote hi\n";
        let manifest = format!("{signed}{SIGNATURE_KEY} {TEST_SIG_B64}\n");
        // 被测公钥确实通过 DER 校验且 crypto 正例返回 Verified（走与生产同一 verify_with_keys 流程）。
        assert_eq!(verify_with_keys(&manifest, &keys), Verdict::Verified);
        assert!(verify_with(signed.as_bytes(), TEST_SIG_B64, &keys[0].1));
        assert!(!verify_with(b"update-format 1\nnote hiX\n", TEST_SIG_B64, &keys[0].1));
        let tampered = manifest.replace("note hi", "note hiX");
        assert_eq!(verify_with_keys(&tampered, &keys), Verdict::Invalid);
        // 生产入口用内置 k1：这把测试钥匙不能冒充发布键。
        assert_eq!(verify(&manifest), Verdict::Invalid);
    }
}

#[cfg(test)]
mod host_p4_signature_cache_tests {
    use super::*;

    #[test]
    fn builtin_keys_are_decoded_once_and_shared_across_calls() {
        let a = builtin_keys();
        let b = builtin_keys();
        assert!(std::ptr::eq(a, b), "OnceLock 应返回同一缓存切片");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].0, KEY_ID_K1);
        assert_eq!(Some(&a[0].1), parse_public_key(K1_BASE64).as_ref());
        // 行首空白的 sig-alg 声明仍按 trim 口径识别，声明判定与验签 helper 原有差异保持 oracle。
        assert!(declares_signing("  sig-alg rsa-sha256\n"));
        assert!(declares_signing("sig-key-id k1\n"));
        assert!(!declares_signing("sig-algx rsa-sha256\n"));
        let manifest = "sig-alg rsa-sha256\nsig-key-id k1\ntitle demo\n";
        assert_eq!(first_value(manifest, "title"), Some("demo".to_string()));
    }
}
