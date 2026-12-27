//! W28-L4 定向测试：DeclarationRegistry 声明事务 + 冻结快照关键语义。
//! 语义锚：DeclarationRegistry.kt:472（构造）/ :516（freeze）/ :261（Snapshot）。

use std::collections::{HashMap, HashSet};

use rusera_vm_patch::model::{
    CharaRouteDeclaration, ComponentFieldSpec, ComponentFieldType, ComponentSchema, CsvPatchOp,
    CsvValuePatch, DimSpec, EntityRefScope, HookDeclaration, HookPhase, JobDeclaration,
    ModuleDescriptor, PhaseDeclaration, RelationshipSchema,
};
use rusera_vm_patch::{
    DeclarationConflictException, DeclarationDomain, DeclarationRegistry, MIRROR_SCHEMA_NAME,
};

fn pkg(id: &str) -> ModuleDescriptor {
    ModuleDescriptor { package_id: id.to_string(), version: "1.0.0".to_string(), ..Default::default() }
}

fn registry_with_capacity(capacity: i32) -> DeclarationRegistry {
    let mut caps = HashMap::new();
    caps.insert("CSV1".to_string(), capacity);
    DeclarationRegistry::new(Vec::<String>::new(), caps, HashMap::new(), None)
}

#[test]
fn global_dim_cross_package_duplicate_rejected_at_freeze() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p1 = pkg("p1");
    let mut d = DimSpec::new("DUP", false, vec![]);
    d.is_global = true;
    p1.global_dims.push(d);
    reg.add_package(p1, "p1.manifest").unwrap();

    let mut p2 = pkg("p2");
    let mut d2 = DimSpec::new("dup", false, vec![]); // 小写归一后同名
    d2.is_global = true;
    p2.global_dims.push(d2);
    reg.add_package(p2, "p2.manifest").unwrap();

    let err: DeclarationConflictException = reg.freeze().unwrap_err();
    assert_eq!(err.conflicts.len(), 1);
    assert_eq!(err.conflicts[0].domain, DeclarationDomain::GlobalDim);
    assert_eq!(err.conflicts[0].first.source, "p1.manifest", "保留首个全局声明来源");
    assert_eq!(err.conflicts[0].second.source, "p2.manifest");
    assert!(err.conflicts[0].first.declaration.contains("global-dim DUP"));
    assert!(err.conflicts[0].second.declaration.contains("global-dim dup"));
    assert!(err.conflicts[0].reason.contains("Global×Global 重复"), "{}", err.conflicts[0].reason);
    assert!(err.package_ids.contains(&"p1".to_string()));
    assert!(err.package_ids.contains(&"p2".to_string()));
    assert!(err.to_string().contains("声明事务冲突"));
    assert!(err.to_string().contains("global-dims"));
}

#[test]
fn successful_freeze_snapshot_covers_all_domains() {
    let mut reg = registry_with_capacity(10);
    let mut p = pkg("com.example.demo");

    let mut g1 = DimSpec::new("G1", false, vec![]);
    g1.is_global = true;
    p.global_dims.push(g1);
    p.private_dims
        .insert("FUNC_A".to_string(), vec![DimSpec::new("LOCAL_X", false, vec![4])]);

    p.csv_patches.push(rusera_vm_patch::model::CsvKeywordPatch::new("CSV1", 0, "K0", false).unwrap());
    p.csv_patches.push(rusera_vm_patch::model::CsvKeywordPatch::new("CSV1", -1, "K1", false).unwrap());
    p.csv_patches.push(rusera_vm_patch::model::CsvKeywordPatch::new("CSV1", 3, "ALIAS_K", true).unwrap());
    p.csv_value_patches.push(
        CsvValuePatch::new("CSV1", "r1", "K0", CsvPatchOp::Add, Some("42".to_string())).unwrap(),
    );

    p.component_schemas.push(
        ComponentSchema::new("com.example.demo", "COMP1",
            vec![ComponentFieldSpec::new("HP", ComponentFieldType::Int, false).unwrap()]).unwrap(),
    );
    p.entity_archetypes.push(
        rusera_vm_patch::model::EntityArchetype::new("ARCH1", vec!["COMP1".to_string()]).unwrap(),
    );
    p.relationship_schemas.push(
        RelationshipSchema::new("REL_A", true, true, false, true, Some("REL_B".to_string())).unwrap(),
    );
    p.relationship_schemas
        .push(RelationshipSchema::new("REL_B", true, true, false, false, None).unwrap());

    p.hook_declarations
        .push(HookDeclaration::new("FUNC_A", HookPhase::Prefix, 0, false, false, false, 0, true).unwrap());
    p.phase_declarations.push(PhaseDeclaration::new("CUSTOM_PHASE", 0).unwrap());
    p.job_declarations
        .push(JobDeclaration::new("JOB1", "CUSTOM_PHASE", 1, None, 0).unwrap());

    p.chara_routes.push(CharaRouteDeclaration::new("BASE", vec![0, 3]).unwrap());
    p.entity_refs = HashSet::from(["G1".to_string()]);

    reg.add_package(p, "demo.manifest").unwrap();
    let snap = reg.freeze().expect("干净事务必须冻结成功");

    assert!(snap.global_dim("g1").is_some());
    assert_eq!(snap.private_dims_of("com.example.demo", "FUNC_A").len(), 1);
    assert_eq!(snap.csv_keyword_index("CSV1", "K0"), Some(0));
    assert_eq!(snap.csv_keyword_index("CSV1", "K1"), Some(1)); // -1 自动分配最小空闲位
    assert_eq!(snap.csv_keyword_index("CSV1", "ALIAS_K"), Some(3));
    assert!(snap.component_schema("COMP1").is_some());
    assert!(snap.archetype("ARCH1").is_some());
    assert!(snap.relationship("REL_A").is_some());
    assert_eq!(snap.hooks_for("func_a").len(), 1);
    assert!(snap.has_phase("custom_phase"));
    assert_eq!(snap.jobs_of("com.example.demo").len(), 1);

    // chara 显式格派生镜像 schema 与逐格字段。
    let mirror = snap.chara_field_routes.mirror_schema.as_ref().expect("应派生镜像 schema");
    assert_eq!(mirror.schema.name, MIRROR_SCHEMA_NAME);
    assert_eq!(mirror.schema.fields.len(), 2);
    assert_eq!(snap.chara_field_routes.routes.len(), 2);
    assert_eq!(
        snap.entity_ref_declarations["com.example.demo"]["G1"],
        EntityRefScope::Global
    );

    // 值补丁终局：末位写者生效，writers 全留档。
    let plan = snap.csv_cell_plan("CSV1", "r1", "K0").unwrap();
    assert_eq!(plan.effective_op, CsvPatchOp::Add);
    assert_eq!(plan.effective_value.as_deref(), Some("42"));
    assert_eq!(plan.writers.len(), 1);
}

#[test]
fn csv_value_patches_last_writer_wins_and_keeps_all_writers() {
    let mut reg = registry_with_capacity(10);
    let mut p1 = pkg("p1");
    p1.csv_value_patches.push(
        CsvValuePatch::new("CSV1", "r", "K", CsvPatchOp::Add, Some("a".to_string())).unwrap(),
    );
    reg.add_package(p1, "p1").unwrap();

    let mut p2 = pkg("p2");
    p2.csv_value_patches.push(
        CsvValuePatch::new("CSV1", "r", "K", CsvPatchOp::Replace, Some("b".to_string())).unwrap(),
    );
    reg.add_package(p2, "p2").unwrap();

    let snap = reg.freeze().unwrap();
    let plan = snap.csv_cell_plan("CSV1", "r", "K").unwrap();
    assert_eq!(plan.effective_op, CsvPatchOp::Replace);
    assert_eq!(plan.effective_value.as_deref(), Some("b"));
    assert_eq!(plan.writers.len(), 2);
    assert_eq!(plan.writers[0].package_id, "p1");
    assert_eq!(plan.writers[1].package_id, "p2");
}

#[test]
fn chara_route_rejected_family_reports_conflict() {
    let mut reg = registry_with_capacity(10);
    let mut p = pkg("p1");
    p.chara_routes.push(CharaRouteDeclaration::new("RELATION", vec![0]).unwrap());
    reg.add_package(p, "p1").unwrap();

    let err = reg.freeze().unwrap_err();
    assert_eq!(err.conflicts[0].domain, DeclarationDomain::CharaRoute);
    assert!(err.to_string().contains("关系桥"));
}

#[test]
fn entity_ref_private_dim_rejected_but_chara_scope_accepted() {
    // 私有 INT dim 不得作为持久 entity-ref 槽。
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    let mut d = DimSpec::new("P", false, vec![]);
    d.is_private = true;
    p.global_dims.push(d);
    p.entity_refs = HashSet::from(["P".to_string()]);
    reg.add_package(p, "p1").unwrap();
    let err = reg.freeze().unwrap_err();
    assert_eq!(err.conflicts[0].domain, DeclarationDomain::EntityRef);

    // chara 数据 dim → CHARA 作用域。
    let mut reg2 = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p2 = pkg("p2");
    let mut d2 = DimSpec::new("C", false, vec![]);
    d2.is_chara_data = true;
    p2.global_dims.push(d2);
    p2.entity_refs = HashSet::from(["C".to_string()]);
    reg2.add_package(p2, "p2").unwrap();
    let snap = reg2.freeze().unwrap();
    assert_eq!(snap.entity_ref_declarations["p2"]["C"], EntityRefScope::Chara);
}

#[test]
fn freeze_is_idempotent_and_rejects_late_add_and_duplicate() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    reg.add_package(pkg("p1"), "p1").unwrap();
    let s1 = reg.freeze().unwrap();
    let ids1 = s1.package_ids.clone();
    let s2 = reg.freeze().unwrap();
    assert_eq!(s2.package_ids, ids1);

    // 冻结后追加被拒。
    assert!(reg.add_package(pkg("p2"), "p2").is_err());

    // 重复 packageId 在冻结前也被拒。
    let mut reg2 = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    reg2.add_package(pkg("dup"), "a").unwrap();
    assert!(reg2.add_package(pkg("dup"), "b").is_err());
}

#[test]
fn relationship_missing_inverse_and_job_unknown_phase_rejected() {
    // 自动反向边指向未声明类型。
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.relationship_schemas.push(
        RelationshipSchema::new("REL_A", true, true, false, true, Some("GHOST".to_string())).unwrap(),
    );
    reg.add_package(p, "p1").unwrap();
    let err = reg.freeze().unwrap_err();
    assert_eq!(err.conflicts[0].domain, DeclarationDomain::RelationshipSchema);
    let rel = &err.conflicts[0];
    assert!(rel.reason.contains("自动反向边指向未声明的关系类型"), "{}", rel.reason);
    assert_eq!(rel.first.source, "p1");
    assert!(rel.first.declaration.contains("relationship-schema REL_A"), "{:?}", rel.first);
    assert!(rel.second.declaration.contains("inverseName GHOST"), "{:?}", rel.second);

    // 任务引用未声明相位。
    let mut reg2 = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p2 = pkg("p2");
    p2.job_declarations
        .push(JobDeclaration::new("J1", "NOPE_PHASE", 1, None, 0).unwrap());
    reg2.add_package(p2, "p2").unwrap();
    let err2 = reg2.freeze().unwrap_err();
    assert_eq!(err2.conflicts[0].domain, DeclarationDomain::PhaseJob);
}

#[test]
fn component_schema_field_owner_conflict_keeps_first_declaration_site() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.component_schemas.push(ComponentSchema::new("p1", "SCHEMA_A",
        vec![ComponentFieldSpec::new("HP", ComponentFieldType::Int, false).unwrap()]).unwrap());
    p.component_schemas.push(ComponentSchema::new("p1", "SCHEMA_B",
        vec![ComponentFieldSpec::new("hp", ComponentFieldType::Int, false).unwrap()]).unwrap());
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    let hit = err.conflicts.iter().find(|c| c.domain == DeclarationDomain::ComponentSchema && c.reason.contains("字段名已被占")).expect("应有字段占用冲突");
    assert!(hit.reason.contains("字段名已被占"), "{}", hit.reason);
    assert_eq!(hit.first.source, "p1.manifest");
    assert!(hit.first.declaration.contains("SCHEMA_A"), "first site 保留首个拥有者: {:?}", hit.first);
    assert!(hit.second.declaration.contains("SCHEMA_B"));
}

#[test]
fn private_dims_report_empty_function_empty_name_and_same_function_duplicates() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.private_dims.insert("".to_string(), vec![DimSpec::new("IGNORED", false, vec![])]);
    p.private_dims.insert("FUNC_A".to_string(), vec![
        DimSpec::new("", false, vec![]),
        DimSpec::new("HP", false, vec![]),
        DimSpec::new("hp", false, vec![]),
    ]);
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    let dims: Vec<_> = err.conflicts.iter().filter(|c| c.domain == DeclarationDomain::GlobalDim).collect();
    assert_eq!(dims.len(), 3, "{:?}", err.conflicts);
    assert!(dims.iter().any(|c| c.reason.contains("私有声明的函数键为空")), "{:?}", dims);
    assert!(dims.iter().any(|c| c.reason.contains("私有变量名为空")), "{:?}", dims);
    let dup = dims.iter().find(|c| c.reason.contains("同一函数内私有 #DIM 重名")).expect("同函数大小写归一后应重名");
    assert_eq!(dup.first.source, "p1.manifest");
    assert!(dup.first.declaration.contains("FUNC_A/HP"), "{:?}", dup.first);
    assert!(dup.second.declaration.contains("FUNC_A/hp"), "{:?}", dup.second);
}

#[test]
fn phases_reject_builtin_and_duplicates_jobs_reject_same_package_id_duplicate() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.phase_declarations.push(PhaseDeclaration::new("ACTION", 0).unwrap());
    p.phase_declarations.push(PhaseDeclaration::new("CUSTOM_PHASE", 0).unwrap());
    p.phase_declarations.push(PhaseDeclaration::new("custom_phase", 0).unwrap());
    p.job_declarations.push(JobDeclaration::new("J", "ACTION", 1, None, 0).unwrap());
    p.job_declarations.push(JobDeclaration::new("J", "ACTION", 2, None, 0).unwrap());
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    let hit = |needle: &str| err.conflicts.iter().find(|c| c.domain == DeclarationDomain::PhaseJob && c.reason.contains(needle)).unwrap_or_else(|| panic!("缺冲突 {needle}: {:?}", err.conflicts));
    let fixed = hit("引擎固定相位冲突");
    assert!(fixed.reason.contains("Mod 不得占用固定相位名"));
    let dup_phase = hit("同名相位已声明");
    assert_eq!(dup_phase.first.source, "p1.manifest");
    assert!(dup_phase.first.declaration.contains("phase CUSTOM_PHASE"), "{:?}", dup_phase.first);
    assert!(dup_phase.second.declaration.contains("phase custom_phase"), "{:?}", dup_phase.second);
    let dup_job = hit("同包 jobId 重复声明");
    assert!(dup_job.key.contains("|J"));
    assert_eq!(dup_job.first.source, "p1.manifest");
    assert_eq!(dup_job.first.declaration, dup_job.second.declaration);
    assert_eq!(err.conflicts.len(), 3, "{:?}", err.conflicts);
}

#[test]
fn hooks_interactions_and_job_templates_report_in_package_duplicates() {
    use rusera_vm_patch::model::{InteractionHookDeclaration, InteractionPhase, JobCatchUp, JobTemplateDeclaration};
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.hook_declarations.push(HookDeclaration::new("FUNC_A", HookPhase::Prefix, 0, false, false, false, 0, true).unwrap());
    p.hook_declarations.push(HookDeclaration::new("func_a", HookPhase::Prefix, 1, false, false, false, 0, true).unwrap());
    p.interaction_hook_declarations.push(InteractionHookDeclaration::new(InteractionPhase::Main, 0).unwrap());
    p.interaction_hook_declarations.push(InteractionHookDeclaration::new(InteractionPhase::Main, 1).unwrap());
    p.job_template_declarations.push(JobTemplateDeclaration::new("T1", "ACTION", 0, JobCatchUp::MissOnce, None).unwrap());
    p.job_template_declarations.push(JobTemplateDeclaration::new("T1", "ACTION", 1, JobCatchUp::MissOnce, None).unwrap());
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    assert_eq!(err.conflicts.len(), 3, "{:?}", err.conflicts);
    let h = err.conflicts.iter().find(|c| c.domain == DeclarationDomain::Hook).unwrap();
    assert!(h.reason.contains("同一包对同一函数同一相位重复声明 hook"), "{}", h.reason);
    assert!(h.key.starts_with("p1|FUNC_A|"), "{}", h.key);
    assert_eq!(h.first.declaration, h.second.declaration);
    let i = err.conflicts.iter().find(|c| c.domain == DeclarationDomain::Interaction).unwrap();
    assert!(i.reason.contains("同一包对同一交互阶段重复声明钩子"), "{}", i.reason);
    assert_eq!(i.key, "p1|MAIN");
    assert_eq!(i.first.declaration, i.second.declaration);
    let t = err.conflicts.iter().find(|c| c.domain == DeclarationDomain::PhaseJob).unwrap();
    assert!(t.reason.contains("同包 templateKey 重复声明"), "{}", t.reason);
    assert!(t.key.starts_with("p1|T1"), "{}", t.key);
    assert_eq!(t.first.declaration, t.second.declaration);
}

#[test]
fn hook_empty_canonical_target_reports_conflict() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    let mut h = HookDeclaration::new("TEMP", HookPhase::Prefix, 0, false, false, false, 0, true).unwrap();
    h.target_key = "  ".to_string();
    p.hook_declarations.push(h);
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    assert_eq!(err.conflicts.len(), 1, "{:?}", err.conflicts);
    assert_eq!(err.conflicts[0].domain, DeclarationDomain::Hook);
    assert!(err.conflicts[0].reason.contains("hook 目标函数键为空"), "{}", err.conflicts[0].reason);
}

#[test]
fn chara_reserved_mirror_name_collision_is_reported() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.component_schemas.push(ComponentSchema::new("p1", MIRROR_SCHEMA_NAME,
        vec![ComponentFieldSpec::new("HP", ComponentFieldType::Int, false).unwrap()]).unwrap());
    p.chara_routes.push(CharaRouteDeclaration::new("BASE", vec![0]).unwrap());
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    let hit = err.conflicts.iter().find(|c| c.domain == DeclarationDomain::CharaRoute && c.reason.contains("保留名")).expect("应报保留镜像 schema 名冲突");
    assert!(hit.reason.contains(MIRROR_SCHEMA_NAME), "{}", hit.reason);
    assert_eq!(hit.first.source, "p1.manifest");
}

#[test]
fn chara_mirror_field_colliding_with_declared_component_owner_is_reported() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.component_schemas.push(ComponentSchema::new("p1", "USER",
        vec![ComponentFieldSpec::new("BASE:0", ComponentFieldType::Int, false).unwrap()]).unwrap());
    p.chara_routes.push(CharaRouteDeclaration::new("BASE", vec![0]).unwrap());
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    let hit = err.conflicts.iter().find(|c| c.domain == DeclarationDomain::CharaRoute && c.reason.contains("撞名")).expect("应报镜像字段与 owner 撞名");
    assert!(hit.reason.contains("镜像字段名与已声明组件字段撞名"), "{}", hit.reason);
    assert!(hit.first.declaration.contains("USER"), "first 指向已有 owner: {:?}", hit.first);
    assert_eq!(hit.first.source, "p1.manifest");
}

#[test]
fn chara_explicit_cell_above_system_family_upper_is_rejected() {
    let mut reg = DeclarationRegistry::new(Vec::<String>::new(), HashMap::new(), HashMap::new(), None);
    let mut p = pkg("p1");
    p.chara_routes.push(CharaRouteDeclaration::new("BASE", vec![100]).unwrap());
    reg.add_package(p, "p1.manifest").unwrap();
    let err = reg.freeze().unwrap_err();
    let hit = err.conflicts.iter().find(|c| c.domain == DeclarationDomain::CharaRoute).expect("应报越界格");
    assert!(hit.reason.contains("显式格下标越出出厂尺寸"), "{}", hit.reason);
    assert!(hit.reason.contains("100"), "{}", hit.reason);
    assert_eq!(hit.first.source, "p1.manifest");
    assert_eq!(hit.first.declaration, hit.second.declaration);
}
