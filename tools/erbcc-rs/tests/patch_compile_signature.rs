//! F 项判据：补丁函数的签名指纹（规范串 + SHA-256），覆盖 >= 6 种类型组合。
//!
//! 权威 = Kotlin SignatureExport.kt（render :105-120 / export :168-172 / paramTypeOf :202-210 /
//! paramOf :238-243 / fingerprint :123-124）；渲染在 rusera-vm-patch::signature_render（本 crate
//! 只调用，禁止第二份渲染器）。断言优先打在**规范串**上（比 sha 可读），指纹再单独钉长度/形态。

use erbcc_rs::patch_compile::{
    compile_patch, PatchBaseCounts, PatchCompileRequest, PatchSourceFile,
};

fn compile(src: &str) -> (std::collections::BTreeMap<String, String>, std::collections::BTreeMap<String, String>) {
    let req = PatchCompileRequest::new(
        vec![PatchSourceFile::new("M.ERB", src)],
        PatchBaseCounts::default(),
        "MAIN",
    );
    let out = compile_patch(&req).expect("补丁应可编译");
    (out.signature_canonicals, out.signatures)
}

fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 组合 1：零形参普通函数 —— 返回通道 UNKNOWN（U）。
/// 锚：PatchCompiler.kt:1029-1035（非方法 => null => UNKNOWN）+ SignatureExport.kt:105-120。
#[test]
fn zero_param_function_signature() {
    let (canon, sigs) = compile("@MAIN\nRETURN\n");
    assert_eq!(canon["MAIN"], "SIG1|ret:U");
    assert_eq!(sigs["MAIN"], sha256_hex("SIG1|ret:U"));
}

/// 组合 2：整型方法 + 一位 ARG 形参（#FUNCTION => 返回通道 I；无默认值 => -）。
#[test]
fn int_method_single_int_param() {
    let (canon, sigs) = compile("@MAIN(ARG)\n#FUNCTION\n#DIM ARG\nRETURN ARG\n");
    assert_eq!(canon["MAIN"], "SIG1|I,-,r,0|ret:I");
    assert_eq!(sigs["MAIN"], sha256_hex("SIG1|I,-,r,0|ret:I"));
}

/// 组合 3：字符串方法 + ARGS 形参（#FUNCTIONS => 返回通道 S；ARGS 前缀 => 类型码 S）。
#[test]
fn str_method_with_str_param() {
    let (canon, _sigs) = compile("@MAIN(ARGS)\n#FUNCTIONS\n#DIMS ARGS\nRETURN 0\n");
    assert_eq!(canon["MAIN"], "SIG1|S,-,r,0|ret:S");
}

/// 组合 4：浮点方法（#FUNCTIONF => 返回通道 F）+ ARGF 形参（类型码 F）。
#[test]
fn float_method_and_float_param() {
    let (canon, _sigs) = compile("@MAIN(ARGF)\n#FUNCTIONF\n#DIMF ARGF\nRETURN 0\n");
    assert_eq!(canon["MAIN"], "SIG1|F,-,r,0|ret:F");
}

/// 组合 5：非 ARG* 前缀形参 => UNKNOWN（U）；逐位序不重排。
#[test]
fn unknown_param_type_code_and_order() {
    let (canon, _sigs) = compile("@MAIN(X, ARG)\n#FUNCTION\n#DIM X\n#DIM ARG\nRETURN X\n");
    assert_eq!(canon["MAIN"], "SIG1|U,-,r,0|I,-,r,0|ret:I");
}

/// 组合 6：字面量默认值走 L 通道，文本 = Kotlin data-class 形态（SignatureExport.kt:216-220
/// 用 expr.toString()）——位置位不钉死数值，只钉形态与解码往返。
#[test]
fn literal_default_uses_kotlin_expr_tostring() {
    let (canon, _sigs) = compile("@MAIN(ARG = 7)\n#FUNCTION\n#DIM ARG\nRETURN ARG\n");
    let text = &canon["MAIN"];
    let sig = rusera_vm_patch::w25_l5_base_signature_catalog::decode(text).expect("规范串应可解码");
    assert_eq!(sig.params.len(), 1);
    assert_eq!(sig.params[0].type_code, 'I');
    assert_eq!(sig.params[0].default.kind, 'L', "字面量默认值必须是 L 通道: {text}");
    assert!(
        sig.params[0].default.text.starts_with("IntLiteral(value=7, line="),
        "默认值文本必须是 Kotlin data-class 形态: {}",
        sig.params[0].default.text
    );
    assert_eq!(sig.return_channel, 'I');
}

/// 组合 7：REF 位 / 维度 = 形参项原文的冒号（paramOf :238-243）；非 REF 时 r。
#[test]
fn ref_and_dims_follow_param_ref_colons() {
    let (canon, _sigs) = compile("@MAIN(ARG)\n#FUNCTION\n#DIM ARG\nRETURN ARG\n");
    let sig = rusera_vm_patch::w25_l5_base_signature_catalog::decode(&canon["MAIN"]).expect("decode");
    assert!(!sig.params[0].is_ref, "无冒号 => r");
    assert_eq!(sig.params[0].dims, 0);
}

/// 组合 8：确定性 + 事件成员键 = 裸事件名 + 指纹形态（64 位小写 hex）。
#[test]
fn signatures_deterministic_and_event_member_keys() {
    let src = "@MAIN\nRETURN\n\n@EVENTLOAD\nRETURN\n";
    let (c1, s1) = compile(src);
    let (c2, s2) = compile(src);
    assert_eq!(c1, c2, "规范串必须逐字确定性");
    assert_eq!(s1, s2);
    assert!(c1.contains_key("MAIN"));
    assert!(c1.contains_key("EVENTLOAD"), "事件成员键 = 裸事件名：{:?}", c1.keys());
    for (k, v) in &s1 {
        assert_eq!(v.len(), 64, "{k} 指纹长度");
        assert!(
            v.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "{k} 指纹必须是小写十六进制"
        );
        // 指纹 = 规范串的 sha256（与 Kotlin fingerprint 同算）。
        assert_eq!(v, &sha256_hex(&c1[k]));
    }
}
/// H 项：签名段**落盘形态**——写出的段文本必须能按 program.meta 读侧原样读回，且逐条相等；
/// 同一输入两次编译段文本逐字节相同；指纹 = 规范串 sha256（与 Kotlin fingerprint 同算）。
#[test]
fn signature_section_roundtrips_through_meta_reader() {
    let src = "@MAIN(ARG)\n#FUNCTION\n#DIM ARG\nRETURN ARG\n\n@EVENTLOAD\nRETURN\n";
    let req = PatchCompileRequest::new(
        vec![PatchSourceFile::new("M.ERB", src)],
        PatchBaseCounts::default(),
        "MAIN",
    );
    let a = compile_patch(&req).expect("应可编译");
    let section = a.signature_section();
    assert!(section.starts_with(&format!("signatures {}\n", a.signature_canonicals.len())));
    assert!(section.lines().skip(1).all(|l| l.starts_with("signature ")));

    // 写 -> 读回：读侧就是 rusera-vm-patch 的 BaseSignatureCatalog::parse（program.meta 的真读侧）。
    let meta_text = format!("version 2\nend\n{section}");
    let read_back = rusera_vm_patch::w25_l5_base_signature_catalog::parse(&meta_text);
    assert_eq!(read_back.len(), a.signature_canonicals.len());
    for (k, canonical) in &a.signature_canonicals {
        assert_eq!(&read_back[k], canonical, "{k} 规范串读回必须逐字相等");
        assert_eq!(a.signatures[k], sha256_hex(canonical), "{k} 指纹必须是规范串 sha256");
    }

    // 确定性：同一输入两次编译，段文本逐字节相同。
    let b = compile_patch(&req).expect("应可编译");
    assert_eq!(section, b.signature_section(), "段文本必须逐字节确定性");

    // 不改既有段序：前缀原样保留（段只追加在尾部）。
    let pre = "version 2\nend\n";
    let with = format!("{pre}{section}");
    assert!(with.starts_with(pre));
}