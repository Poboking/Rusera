//! W15-M ② 旧存档侧车迁移定向测试：
//! - v3 EntityRefDeclarationCodec 严格口径（ERF3/version1/有序/scope/容量/UTF-8）；
//! - sidecar v2/v3 边界与 `migrate_to_v2_if_possible` / `migrate_bytes_to_v2`；
//! - 旧 .rt2 读入不丢字段（binding/三 blob/chunks/state 尾段）。
//!
//! 语义锚：`core-vm/.../save/EntityRefDeclarationCodec.kt:14-133`、
//! `core-vm/.../save/SidecarSaveBundle.kt:280-300`、`specs/mod-save.yaml`。

use rusera_vm_mod::binary::Writer;
use rusera_vm_mod::entity_ref::{
    decode_declarations, encode_declarations, EntityRefDeclaration, EntityRefScope, MAGIC,
};
use rusera_vm_mod::sidecar::{
    decode as decode_sidecar, encode as encode_sidecar, migrate_bytes_to_v2,
    migrate_to_v2_if_possible, PackageChunk, SidecarBinding, SidecarSaveBundle,
    SidecarStateSegments,
};

fn decl(pkg: &str, key: &str, scope: EntityRefScope) -> EntityRefDeclaration {
    EntityRefDeclaration::new(pkg, key, scope)
}

/// 用大端 Writer 手构声明帧（允许喂非法输入给解码器）。
fn frame(entries: &[(&str, &str, u8)]) -> Vec<u8> {
    let mut w = Writer::new();
    w.write_i32(MAGIC);
    w.write_u16(1);
    w.write_i32(entries.len() as i32);
    for (pkg, key, scope) in entries {
        w.write_i32(pkg.len() as i32);
        w.write_bytes(pkg.as_bytes());
        w.write_i32(key.len() as i32);
        w.write_bytes(key.as_bytes());
        w.write_u8(*scope);
    }
    w.into_bytes()
}

fn full_bundle(declaration: Vec<u8>) -> SidecarSaveBundle {
    SidecarSaveBundle {
        binding: SidecarBinding {
            unique_code: 0x0102_0304_0506_0708,
            script_version: 3,
            save_text_hash: 0x1234_5678,
        },
        registry_snapshot: b"registry".to_vec(),
        virtual_no_snapshot: b"virtual-no".to_vec(),
        entity_graph_payload: b"entity-graph".to_vec(),
        chunks: vec![
            PackageChunk {
                package_id: "pkg.a".to_string(),
                payload: b"payload-a".to_vec(),
            },
            PackageChunk {
                package_id: "pkg.b".to_string(),
                payload: b"payload-b".to_vec(),
            },
        ],
        entity_ref_declaration: declaration,
        state_segments: SidecarStateSegments {
            decision_state: b"decision-state".to_vec(),
            job_state: b"job-state".to_vec(),
        },
    }
}

// ---------------------------------------------------------------------------
// EntityRefDeclarationCodec
// ---------------------------------------------------------------------------

#[test]
fn codec_encode_decode_canonical_order_and_deterministic() {
    // 输入乱序 + 同包同键不同 scope：编码端必须按 (pkg,key,scope) 排序。
    let input = vec![
        decl("pkg.b", "KEY_B", EntityRefScope::Global),
        decl("pkg.a", "KEY_A", EntityRefScope::Chara),
        decl("pkg.a", "KEY_A", EntityRefScope::Normal),
    ];
    let encoded = encode_declarations(&input).unwrap();
    assert_eq!(&encoded[..4], b"ERF3");
    assert_eq!(u16::from_be_bytes([encoded[4], encoded[5]]), 1);
    assert_eq!(i32::from_be_bytes([encoded[6], encoded[7], encoded[8], encoded[9]]), 3);

    let decoded = decode_declarations(&encoded).unwrap();
    assert_eq!(
        decoded,
        vec![
            decl("pkg.a", "KEY_A", EntityRefScope::Normal),
            decl("pkg.a", "KEY_A", EntityRefScope::Chara),
            decl("pkg.b", "KEY_B", EntityRefScope::Global),
        ]
    );
    // 确定性：同输入两次编码逐字节相同。
    assert_eq!(encode_declarations(&input).unwrap(), encoded);
    // 空声明 = 10 字节头（count=0），可解码为空向量。
    let empty = encode_declarations(&[]).unwrap();
    assert_eq!(empty.len(), 10);
    assert!(decode_declarations(&empty).unwrap().is_empty());
}

#[test]
fn codec_rejects_malformed_frames_fail_closed() {
    let valid = frame(&[("pkg.a", "KEY_A", 0)]);

    // 魔数错。
    let mut bad_magic = valid.clone();
    bad_magic[0..4].copy_from_slice(b"XXXX");
    assert!(decode_declarations(&bad_magic).is_err());

    // 版本错。
    let mut bad_version = valid.clone();
    bad_version[4..6].copy_from_slice(&2u16.to_be_bytes());
    assert!(decode_declarations(&bad_version).is_err());

    // scope 编码越界。
    let mut bad_scope = valid.clone();
    *bad_scope.last_mut().unwrap() = 3;
    assert!(decode_declarations(&bad_scope).is_err());

    // 乱序。
    assert!(decode_declarations(&frame(&[("pkg.b", "K", 0), ("pkg.a", "K", 0)])).is_err());
    // 重复（严格升序不允许相等）。
    assert!(decode_declarations(&frame(&[("pkg.a", "K", 0), ("pkg.a", "K", 0)])).is_err());
    // 尾部多余字节。
    let mut trailing = valid.clone();
    trailing.push(0xAA);
    assert!(decode_declarations(&trailing).is_err());
    // 截断。
    assert!(decode_declarations(&valid[..valid.len() - 3]).is_err());
    // key 非大写 canonical 形。
    assert!(decode_declarations(&frame(&[("pkg.a", "k", 0)])).is_err());
    // key 含首尾空白。
    assert!(decode_declarations(&frame(&[("pkg.a", " K", 0)])).is_err());
    // packageId 为空。
    assert!(decode_declarations(&frame(&[("", "K", 0)])).is_err());
    // count 超容量。
    let mut w = Writer::new();
    w.write_i32(MAGIC);
    w.write_u16(1);
    w.write_i32((1 << 20) + 1);
    assert!(decode_declarations(&w.into_bytes()).is_err());
    // count 与实际条目数不符（头声称 2 条但只有 1 条 → 截断）。
    let mut count_mismatch = valid.clone();
    count_mismatch[6..10].copy_from_slice(&2i32.to_be_bytes());
    assert!(decode_declarations(&count_mismatch).is_err());
    // 非法 UTF-8。
    let mut w = Writer::new();
    w.write_i32(MAGIC);
    w.write_u16(1);
    w.write_i32(1);
    w.write_i32(1);
    w.write_u8(0xFF);
    w.write_i32(1);
    w.write_bytes(b"K");
    w.write_u8(0);
    assert!(decode_declarations(&w.into_bytes()).is_err());
    // 段长不足 10 字节。
    assert!(decode_declarations(&[0u8; 9]).is_err());
}

// ---------------------------------------------------------------------------
// sidecar v2/v3 边界与迁移
// ---------------------------------------------------------------------------

#[test]
fn sidecar_v3_roundtrip_preserves_raw_declaration_and_all_fields() {
    let declarations = vec![
        decl("pkg.a", "FOO", EntityRefScope::Normal),
        decl("pkg.b", "BAR", EntityRefScope::Global),
    ];
    let encoded = encode_declarations(&declarations).unwrap();
    let bundle = full_bundle(encoded.clone());

    let bytes = encode_sidecar(&bundle).unwrap();
    assert_eq!(&bytes[..4], b"ERT2");
    assert_eq!(u16::from_be_bytes([bytes[4], bytes[5]]), 3);

    let decoded = decode_sidecar(&bytes).unwrap();
    // 原始声明段字节逐字节保留（不重新编码，避免规范化丢字段）。
    assert_eq!(decoded.entity_ref_declaration, encoded);
    assert_eq!(decoded, bundle);
    assert_eq!(decoded.entity_ref_declarations().unwrap(), declarations);
    // 其余字段：binding / 三 blob / chunks / state 尾段全部在。
    assert_eq!(decoded.binding.unique_code, 0x0102_0304_0506_0708);
    assert_eq!(decoded.registry_snapshot, b"registry");
    assert_eq!(decoded.virtual_no_snapshot, b"virtual-no");
    assert_eq!(decoded.entity_graph_payload, b"entity-graph");
    assert_eq!(decoded.chunks.len(), 2);
    assert_eq!(decoded.chunks[0].package_id, "pkg.a");
    assert_eq!(decoded.chunks[0].payload, b"payload-a");
    assert_eq!(decoded.state_segments.decision_state, b"decision-state");
    assert_eq!(decoded.state_segments.job_state, b"job-state");
}

#[test]
fn sidecar_v3_decode_rejects_malformed_declaration() {
    // 声明段内容是坏魔数：容器编码不校验内容，但解码期必须严格拒载（Kotlin 同口径）。
    let bundle = full_bundle(vec![0u8; 10]);
    let bytes = encode_sidecar(&bundle).unwrap();
    assert!(decode_sidecar(&bytes).is_err());

    // scope 非法的合法长度帧同样拒载。
    let bad_scope = frame(&[("pkg.a", "KEY", 3)]);
    let bundle = full_bundle(bad_scope);
    let bytes = encode_sidecar(&bundle).unwrap();
    assert!(decode_sidecar(&bytes).is_err());
}

#[test]
fn migrate_v2_is_noop_and_canonical_bytes_unchanged() {
    let bundle = full_bundle(Vec::new());
    let bytes = encode_sidecar(&bundle).unwrap();
    let decoded = decode_sidecar(&bytes).unwrap();

    let (migrated, changed) = migrate_to_v2_if_possible(decoded.clone()).unwrap();
    assert!(!changed);
    assert_eq!(migrated, decoded);
    assert_eq!(encode_sidecar(&migrated).unwrap(), bytes);

    let (out, changed_bytes) = migrate_bytes_to_v2(&bytes).unwrap();
    assert!(!changed_bytes);
    assert_eq!(out, bytes);
}

#[test]
fn migrate_v3_empty_codec_strips_to_v2_and_preserves_fields() {
    // 生产侧不写「空声明 v3」，但防御性迁移必须能把 codec 空帧（10 字节 count=0）降版。
    let empty_codec = encode_declarations(&[]).unwrap();
    let bundle = full_bundle(empty_codec);
    let bytes = encode_sidecar(&bundle).unwrap();
    assert_eq!(u16::from_be_bytes([bytes[4], bytes[5]]), 3);

    let decoded = decode_sidecar(&bytes).unwrap();
    let (migrated, changed) = migrate_to_v2_if_possible(decoded).unwrap();
    assert!(changed);
    assert!(migrated.entity_ref_declaration.is_empty());

    let out = encode_sidecar(&migrated).unwrap();
    assert_eq!(u16::from_be_bytes([out[4], out[5]]), 2);
    // 降版后所有非声明字段不丢。
    let expected = full_bundle(Vec::new());
    assert_eq!(decode_sidecar(&out).unwrap(), expected);

    // 字节级入口同结果。
    let (out_bytes, changed_bytes) = migrate_bytes_to_v2(&bytes).unwrap();
    assert!(changed_bytes);
    assert_eq!(out_bytes, out);
}

#[test]
fn migrate_v3_nonempty_refuses_without_silent_drop() {
    let declarations = vec![decl("pkg.a", "FOO", EntityRefScope::Normal)];
    let encoded = encode_declarations(&declarations).unwrap();
    let bundle = full_bundle(encoded.clone());
    let bytes = encode_sidecar(&bundle).unwrap();

    let decoded = decode_sidecar(&bytes).unwrap();
    let err = migrate_to_v2_if_possible(decoded).unwrap_err();
    assert!(err.to_string().contains("禁止静默丢弃"), "实际：{err}");

    let err = migrate_bytes_to_v2(&bytes).unwrap_err();
    assert!(err.to_string().contains("禁止静默丢弃"), "实际：{err}");

    // 原 .rt2 字节未被改动，仍可按 v3 解码且声明段原样保留。
    let still_v3 = decode_sidecar(&bytes).unwrap();
    assert_eq!(still_v3.entity_ref_declaration, encoded);
    assert_eq!(u16::from_be_bytes([bytes[4], bytes[5]]), 3);
}

#[test]
fn old_v2_rt2_read_in_does_not_lose_fields() {
    // 旧存档（v2，无声明段）读入再编码必须逐字段保留且规范化字节一致。
    let bundle = full_bundle(Vec::new());
    let bytes = encode_sidecar(&bundle).unwrap();
    let decoded = decode_sidecar(&bytes).unwrap();
    assert_eq!(decoded, bundle);
    assert_eq!(encode_sidecar(&decoded).unwrap(), bytes);

    // 无 state 尾段的最小 v2 也不丢 chunks/三 blob。
    let mut minimal = full_bundle(Vec::new());
    minimal.state_segments = SidecarStateSegments::EMPTY;
    let bytes = encode_sidecar(&minimal).unwrap();
    let decoded = decode_sidecar(&bytes).unwrap();
    assert_eq!(decoded, minimal);
}
