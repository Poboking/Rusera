//! W28-L4 定向测试：ManifestCodec 编解码往返 + fail-closed。
//! 语义锚：ManifestCodec.kt:199（encode）/ :483（decode）。

use std::collections::{HashMap, HashSet};

use rusera_vm_patch::model::{
    ComponentFieldSpec, ComponentFieldType, ComponentSchema, CsvPatchOp, CsvKeywordPatch,
    CsvValuePatch, DimSpec, HookDeclaration, HookPhase, InteractionHookDeclaration, InteractionPhase,
    JobCatchUp, JobDeclaration, JobTemplateDeclaration, ModuleDescriptor, PhaseDeclaration,
    RelationshipSchema, WriteGrantDeclaration,
};
use rusera_vm_patch::{ManifestCodec, ManifestFormatException};

fn rich_descriptor() -> ModuleDescriptor {
    let mut d = ModuleDescriptor {
        package_id: "com.example.demo".to_string(),
        version: "1.2.3".to_string(),
        requires: vec!["base@[1.0.0,2.0.0]".to_string()],
        load_after: vec!["com.example.base".to_string()],
        external_calls: vec!["ERA.Example.Call".to_string()],
        override_functions: HashSet::from(["FUNCTION_A".to_string()]),
        display_name: "示例 Mod".to_string(),
        author: "tester".to_string(),
        description: "往返测试".to_string(),
        min_api: 3,
        declaration_positions: HashMap::from([("global-dim G1".to_string(), "manifest:12".to_string())]),
        ..Default::default()
    };

    let mut g1 = DimSpec::new("G1", false, vec![]);
    g1.is_global = true;
    g1.is_savedata = true;
    d.global_dims.push(g1);
    let mut g2 = DimSpec::new("G2S", true, vec![10]);
    g2.is_global = true;
    d.global_dims.push(g2);

    d.private_dims.insert("FUNC_A".to_string(), vec![DimSpec::new("LOCAL_X", false, vec![4])]);

    d.csv_patches.push(CsvKeywordPatch::new("CSV1", 0, "K0", false).unwrap());
    d.csv_patches.push(CsvKeywordPatch::new("CSV1", -1, "K1", false).unwrap());
    d.csv_patches.push(CsvKeywordPatch::new("CSV1", 3, "ALIAS_K", true).unwrap());

    d.csv_value_patches.push(
        CsvValuePatch::new("CSV1", "row1", "K0", CsvPatchOp::Add, Some("42".to_string())).unwrap(),
    );

    d.entity_refs = HashSet::from(["G1".to_string()]);

    d.component_schemas.push(
        ComponentSchema::new(
            "com.example.demo",
            "COMP1",
            vec![ComponentFieldSpec::new("HP", ComponentFieldType::Int, false).unwrap()],
        )
        .unwrap(),
    );
    d.entity_archetypes.push(
        rusera_vm_patch::model::EntityArchetype::new("ARCH1", vec!["COMP1".to_string()]).unwrap(),
    );
    d.relationship_schemas.push(
        RelationshipSchema::new("REL_A", true, true, false, true, Some("REL_B".to_string())).unwrap(),
    );
    d.relationship_schemas
        .push(RelationshipSchema::new("REL_B", true, true, false, false, None).unwrap());

    d.hook_declarations
        .push(HookDeclaration::new("FUNC_A", HookPhase::Prefix, 0, false, false, false, 0, true).unwrap());
    d.interaction_hook_declarations
        .push(InteractionHookDeclaration::new(InteractionPhase::Main, 1).unwrap());
    d.phase_declarations.push(PhaseDeclaration::new("CUSTOM_PHASE", 0).unwrap());
    d.job_declarations
        .push(JobDeclaration::new("JOB1", "CUSTOM_PHASE", 1, Some(7), 2).unwrap());
    d.job_template_declarations.push(
        JobTemplateDeclaration::new("TPL1", "DAY_START", 0, JobCatchUp::MissOnce, None).unwrap(),
    );

    d.write_grants.push(WriteGrantDeclaration::new("G1", false).unwrap());
    d.character_write_grants.push(WriteGrantDeclaration::new("BASE", false).unwrap());
    d.array_write_grants.push(WriteGrantDeclaration::new("CSTR", true).unwrap());

    d.chara_routes.push(rusera_vm_patch::model::CharaRouteDeclaration::new("BASE", vec![0, 3]).unwrap());
    d
}

#[test]
fn encode_decode_roundtrip_is_lossless_and_deterministic() {
    let original = rich_descriptor();
    let bytes = ManifestCodec::encode(&original);
    assert!(bytes.starts_with(b"RT2MANIFEST/11"), "scoped writes 应升到 /11 魔数");

    let decoded = ManifestCodec::decode(&bytes).expect("合法 manifest 必须解码成功");

    // 关键字段逐一保真。
    assert_eq!(decoded.package_id, original.package_id);
    assert_eq!(decoded.version, original.version);
    assert_eq!(decoded.requires, original.requires);
    assert_eq!(decoded.load_after, original.load_after);
    assert_eq!(decoded.external_calls, original.external_calls);
    assert_eq!(decoded.override_functions, original.override_functions);
    assert_eq!(decoded.display_name, original.display_name);
    assert_eq!(decoded.min_api, original.min_api);
    assert_eq!(decoded.global_dims.len(), 2);
    assert_eq!(decoded.global_dims[0].name, "G1");
    assert!(decoded.global_dims[0].is_global);
    assert_eq!(decoded.private_dims.get("FUNC_A").unwrap()[0].name, "LOCAL_X");
    assert_eq!(decoded.csv_patches.len(), 3);
    assert_eq!(decoded.csv_value_patches.len(), 1);
    assert_eq!(decoded.entity_refs, original.entity_refs);
    assert_eq!(decoded.component_schemas.len(), 1);
    assert_eq!(decoded.entity_archetypes.len(), 1);
    assert_eq!(decoded.relationship_schemas.len(), 2);
    assert_eq!(decoded.hook_declarations.len(), 1);
    assert_eq!(decoded.interaction_hook_declarations.len(), 1);
    assert_eq!(decoded.phase_declarations.len(), 1);
    assert_eq!(decoded.job_declarations.len(), 1);
    assert_eq!(decoded.job_template_declarations.len(), 1);
    assert_eq!(decoded.write_grants.len(), 1);
    assert_eq!(decoded.character_write_grants.len(), 1);
    assert_eq!(decoded.array_write_grants.len(), 1);
    assert_eq!(decoded.chara_routes.len(), 1);
    assert_eq!(decoded.declaration_positions, original.declaration_positions);

    // 规范化再编码必须逐字节一致（无损往返 + 确定性）。
    assert_eq!(decoded, original, "decode 必须语义无损");
    let reencoded = ManifestCodec::encode(&decoded);
    assert_eq!(reencoded, bytes, "decode→encode 必须 canonical 无损");

    // 同描述符两次编码一致。
    assert_eq!(ManifestCodec::encode(&original), bytes);
}

#[test]
fn minimal_descriptor_uses_base_magic_and_roundtrips() {
    let d = ModuleDescriptor { package_id: "p".to_string(), version: "0.1.0".to_string(), ..Default::default() };
    let bytes = ManifestCodec::encode(&d);
    assert!(bytes.starts_with(b"RT2MANIFEST/3"));
    let decoded = ManifestCodec::decode(&bytes).unwrap();
    assert_eq!(decoded.package_id, "p");
    assert_eq!(decoded.version, "0.1.0");
}

#[test]
fn malformed_bytes_fail_closed() {
    assert!(ManifestCodec::decode(b"").is_err());
    assert!(ManifestCodec::decode(b"not a manifest at all").is_err());
    assert!(ManifestCodec::decode(b"RT2MANIFEST/99\n").is_err());
    // 截断的合法头也必须报错，不得返回半成品。
    let good = ManifestCodec::encode(&rich_descriptor());
    assert!(ManifestCodec::decode(&good[..good.len() / 2]).is_err());
}

#[test]
fn decode_error_carries_message() {
    let err: ManifestFormatException = ManifestCodec::decode(b"RT2MANIFEST/3\n").unwrap_err();
    assert!(!err.0.is_empty());
}
