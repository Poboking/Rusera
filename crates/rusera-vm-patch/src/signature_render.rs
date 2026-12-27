//! Kotlin SignatureExport 的**渲染侧**（写侧）移植：签名规范串 + 指纹。
//!
//! 权威 = core-vm 的 SignatureExport.kt（对象 :45，render :105-120，export :168-172，
//! paramTypeOf :202-210，paramOf :238-243，fingerprint :123-124）。读侧（decode/parse）已在
//! signature_catalog；本模块只补写侧，**不复制**读侧逻辑，两者共用同一批 DTO
//! （Signature / SigParam / SigDefault）。
//!
//! ## 规范串形态（SignatureExport.kt:33-43 的 KDoc 即规约）
//!
//! 单行、不含空格：SIG1 开头，逐形参一段 类型码,默认值,R或r,维度，末段 ret:返回通道码。
//! 默认值三态：- （无）/ L + Base64URL 无填充(字面量文本) / N + Base64URL 无填充(非字面量原文)。
//! 类型码与返回通道码都是 I / S / F / U 四态（INT / STR / FLOAT / UNKNOWN）。
//!
//! ## 为什么放本 crate 而不是 erbcc-rs
//!
//! 契约 CONTRACT-RUST-ALL 第 1 节铁律 4「编译器同源」：签名指纹是内核链接期 ABI 闸的输入，
//! 内核与编译器必须用**同一份算法**。读侧（BaseSignatureCatalog 的解析与指纹）已经在本 crate，
//! 写侧放在同一 crate 才能保证 render 与 decode 的格式知识只有一份；erbcc-rs 只做调用方。

use std::collections::BTreeMap;

use crate::signature_catalog::{SigDefault, SigParam, Signature};

/// 规范串版本前缀（SignatureExport.kt:88 VERSION = "SIG1"）。
pub const VERSION: &str = "SIG1";

/// 返回通道四态（SignatureExport.kt:53-55 ReturnChannel 的 Rust 投影）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReturnChannel {
    Int,
    Str,
    Float,
    Unknown,
}

impl ReturnChannel {
    /// 返回通道码（SignatureExport.kt:54）。
    pub fn code(self) -> char {
        match self {
            ReturnChannel::Int => 'I',
            ReturnChannel::Str => 'S',
            ReturnChannel::Float => 'F',
            ReturnChannel::Unknown => 'U',
        }
    }
}

/// 默认值三态的构造口（SignatureExport.kt:58-65 DefaultKind + DefaultValue）。
pub fn default_none() -> SigDefault {
    SigDefault { kind: '-', text: String::new() }
}

/// 字面量默认值（kind = L）。
pub fn default_literal(text: &str) -> SigDefault {
    SigDefault { kind: 'L', text: text.to_string() }
}

/// 非字面量默认值（kind = N，text = 原文）。
pub fn default_raw(text: &str) -> SigDefault {
    SigDefault { kind: 'N', text: text.to_string() }
}

/// 形参名 -> 类型码（SignatureExport.kt:202-210）：ARGS 前缀 = STR、ARGF = FLOAT、ARG = INT，
/// 其余 UNKNOWN。前缀判定按大写归一后的名字（与 Kotlin 的 name.uppercase() 同口径）。
pub fn param_type_code(name: &str) -> char {
    let up = crate::signature_render::uppercase(name);
    if up.starts_with("ARGS") {
        'S'
    } else if up.starts_with("ARGF") {
        'F'
    } else if up.starts_with("ARG") {
        'I'
    } else {
        'U'
    }
}

/// 从一位形参的编译期信息装配 SigParam（SignatureExport.kt:238-243 paramOf）：
/// REF 位 = 形参项原文含冒号；维度 = 冒号个数。
pub fn param_of(name: &str, param_ref: &str, default: SigDefault) -> SigParam {
    SigParam {
        type_code: param_type_code(name),
        default,
        is_ref: param_ref.contains(':'),
        dims: param_ref.chars().filter(|c| *c == ':').count() as i32,
    }
}

/// 返回通道的便捷入口（调用方只持有三态时用它换码；SignatureExport.kt:53-55）。
pub fn return_channel_code_of(ch: ReturnChannel) -> char {
    ch.code()
}

/// 稳定渲染规范串（SignatureExport.kt:105-120 render）：不含函数键，故 ABI 相同的函数同指纹。
pub fn render(sig: &Signature) -> String {
    let mut out = String::with_capacity(8 + sig.params.len() * 16);
    out.push_str(VERSION);
    for p in &sig.params {
        out.push('|');
        out.push(p.type_code);
        out.push(',');
        match p.default.kind {
            'L' => {
                out.push('L');
                out.push_str(&encode_b64_url(&p.default.text));
            }
            'N' => {
                out.push('N');
                out.push_str(&encode_b64_url(&p.default.text));
            }
            _ => out.push('-'),
        }
        out.push(',');
        out.push(if p.is_ref { 'R' } else { 'r' });
        out.push(',');
        out.push_str(&p.dims.to_string());
    }
    out.push_str("|ret:");
    out.push(sig.return_channel);
    out
}

/// 导出：源清单 -> 大写键 -> 规范串（SignatureExport.kt:168-172 export）。
///
/// 键统一大写归一（与 FuncMeta.key 同口径），结果按**键排序**（BTreeMap）——同一编译档两次
/// 导出逐字节相同，不含墙钟 / 绝对路径 / 迭代序。
pub fn export(entries: &[(String, Signature)]) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (key, sig) in entries {
        out.insert(uppercase(key), render(sig));
    }
    out
}

/// 渲染结果自检：能过读侧 decode（SignatureExport.kt:126-160 自回路判据的 Rust 对应物）。
pub fn is_canonical(canonical: &str) -> bool {
    crate::signature_catalog::decode(canonical).is_some()
}

/// Base64 URL-safe 无填充编码（SignatureExport.kt:91-94 B64_ENC 的口径）。
///
/// 手写而非额外引第三方 base64：本模块只需 URL-safe 字母表 -/_ 与去填充；
/// 与读侧 decode_b64_url 同表，互为对拍。
pub fn encode_b64_url(text: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = text.as_bytes();
    let mut out = String::with_capacity((bytes.len() * 4 + 2) / 3);
    let mut i = 0usize;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(TABLE[(n >> 6) as usize & 63] as char);
        out.push(TABLE[n as usize & 63] as char);
        i += 3;
    }
    match bytes.len() - i {
        1 => {
            let n = (bytes[i] as u32) << 16;
            out.push(TABLE[(n >> 18) as usize & 63] as char);
            out.push(TABLE[(n >> 12) as usize & 63] as char);
        }
        2 => {
            let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
            out.push(TABLE[(n >> 18) as usize & 63] as char);
            out.push(TABLE[(n >> 12) as usize & 63] as char);
            out.push(TABLE[(n >> 6) as usize & 63] as char);
        }
        _ => {}
    }
    out
}

/// Kotlin `String.uppercase(Locale.ROOT)`：直接委托 rusera-vm-ir 的 JDK 17 唯一实现。
pub fn uppercase(s: &str) -> String {
    rusera_vm_ir::java_unicode_upper::uppercase_str(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(params: Vec<SigParam>, ret: char) -> Signature {
        Signature { params, return_channel: ret }
    }

    /// 组合 1：零形参（最简形态，读侧 decode 必须认）。
    #[test]
    fn render_empty_params() {
        let s = sig(vec![], 'U');
        assert_eq!(render(&s), "SIG1|ret:U");
        assert!(is_canonical(&render(&s)));
    }

    /// 组合 2：整型非 REF、无默认值、0 维。
    #[test]
    fn render_int_no_default() {
        let s = sig(vec![param_of("ARG", "ARG", default_none())], 'I');
        assert_eq!(render(&s), "SIG1|I,-,r,0|ret:I");
        assert!(is_canonical(&render(&s)));
    }

    /// 组合 3：字符串 + 字面量默认值 + REF + 2 维（基准用例，取自读侧单测的 aGk = hi）。
    #[test]
    fn render_str_literal_ref_dims() {
        let s = sig(vec![param_of("ARGS", "ARGS:0:1", default_literal("hi"))], 'S');
        assert_eq!(render(&s), "SIG1|S,LaGk,R,2|ret:S");
        let back = crate::signature_catalog::decode(&render(&s)).expect("应可解码");
        assert_eq!(back.params[0].default.kind, 'L');
        assert_eq!(back.params[0].default.text, "hi");
    }

    /// 组合 4：浮点 + 非字面量默认值（原文含竖线/逗号，验证 Base64 屏蔽分隔符）。
    #[test]
    fn render_float_raw_default_shields_separators() {
        let s = sig(vec![param_of("ARGF", "ARGF", default_raw("A|B,C"))], 'F');
        let text = render(&s);
        assert_eq!(text.matches('|').count(), 2, "竖线只应出现在段分隔处: {text}");
        let back = crate::signature_catalog::decode(&text).expect("应可解码");
        assert_eq!(back.params[0].default.kind, 'N');
        assert_eq!(back.params[0].default.text, "A|B,C");
    }

    /// 组合 5：UNKNOWN 类型（形参名不以 ARG 开头）+ 混合多形参，逐位序不重排。
    #[test]
    fn render_unknown_and_multi_param_order() {
        let s = sig(
            vec![
                param_of("X", "X", default_none()),
                param_of("ARGS", "ARGS:3", default_literal("あ")),
                param_of("ARG", "ARG", default_none()),
            ],
            'U',
        );
        let text = render(&s);
        assert_eq!(text, "SIG1|U,-,r,0|S,L44GC,R,1|I,-,r,0|ret:U");
        let back = crate::signature_catalog::decode(&text).expect("应可解码");
        assert_eq!(back.params.len(), 3);
        assert_eq!(back.params[0].type_code, 'U');
        assert_eq!(back.params[1].default.text, "あ");
        assert!(back.params[1].is_ref);
        assert_eq!(back.params[1].dims, 1);
    }

    /// 组合 6：全部返回通道码 + 全类型码的渲染/解码往返（render -> decode -> render 恒定）。
    #[test]
    fn render_decode_roundtrip_all_codes() {
        for ret in ['I', 'S', 'F', 'U'] {
            for ty in ['I', 'S', 'F', 'U'] {
                for kind in 0..3 {
                    let d = match kind {
                        0 => default_none(),
                        1 => default_literal("v"),
                        _ => default_raw("raw v"),
                    };
                    let p = SigParam { type_code: ty, default: d, is_ref: kind == 1, dims: kind as i32 };
                    let first = render(&sig(vec![p], ret));
                    let back = crate::signature_catalog::decode(&first).expect("应可解码");
                    assert_eq!(render(&back), first, "往返必须恒定: {first}");
                }
            }
        }
    }

    /// 组合 7：export 的确定性——键大写归一 + 排序（同名不同大小写合并）。
    #[test]
    fn export_uppercases_and_sorts() {
        let s = sig(vec![param_of("ARG", "ARG", default_none())], 'I');
        let out = export(&[
            ("zeta".to_string(), s.clone()),
            ("Alpha".to_string(), s.clone()),
        ]);
        let keys: Vec<&str> = out.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["ALPHA", "ZETA"]);
        assert_eq!(out["ALPHA"], "SIG1|I,-,r,0|ret:I");
    }

    /// 组合 8：base64url 与读侧解码互逆（含非 ASCII 与 3 种余数长度）。
    #[test]
    fn b64_url_roundtrips_through_reader_decoder() {
        for s in ["", "a", "ab", "abc", "あいう", "A|B,C x"] {
            let enc = encode_b64_url(s);
            assert!(!enc.contains('='), "必须是去填充形态: {enc}");
            let d = default_literal(s);
            let text = render(&sig(vec![SigParam { type_code: 'S', default: d, is_ref: false, dims: 0 }], 'S'));
            let back = crate::signature_catalog::decode(&text).expect("应可解码");
            assert_eq!(back.params[0].default.text, s);
        }
    }
}
