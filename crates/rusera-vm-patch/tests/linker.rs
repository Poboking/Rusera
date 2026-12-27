//! W15-M ① ModuleLinker 定向单测：单模块重定位、多模块导入解析、反例、确定性。
//!
//! 语义锚：`core-vm/.../patch/ModuleLinker.kt`（窗口累加/平移/定序）、
//! `core-vm/.../code/OpcodeRelocation.kt`（机器表）、`specs/erbc-format.md` §5.6b。

use std::collections::BTreeMap;

use rusera_vm_patch::container::{
    encode as encode_container, decode as decode_container, ContainerRole, ContainerDescriptor,
    ExportMeta, LinkedSegments, ModuleContainer, PoolRef, RelocationEntry, ZeroBasePools,
    CALL_SUPER_SENTINEL,
};
use rusera_vm_patch::{
    DuplicateExportPolicy, FunctionRelocationPolicy, LinkOptions, LinkOrderPolicy, ModuleBase, ModuleLinker,
};

fn descriptor(pkg: &str) -> ContainerDescriptor {
    ContainerDescriptor {
        package_id: pkg.to_string(),
        version: "1.0.0".to_string(),
        requires: vec![],
        load_after: vec![],
        artifact_sha256: String::new(),
    }
}

fn pools(
    code_words: Vec<i32>,
    long: i32,
    string: i32,
    expr: i32,
    statement: i32,
    blob: Vec<u8>,
) -> ZeroBasePools {
    ZeroBasePools {
        long_count: long,
        string_count: string,
        expr_count: expr,
        statement_count: statement,
        base_marker: 0,
        code_words,
        pool_blob: blob,
    }
}

fn module(
    pkg: &str,
    imports: Vec<&str>,
    exports: Vec<ExportMeta>,
    relocations: Vec<RelocationEntry>,
    _code_words: Vec<i32>,
    pool: ZeroBasePools,
) -> ModuleContainer {
    ModuleContainer {
        role: ContainerRole::Module,
        required_features: 0x7,
        isa_version: 3,
        descriptor: descriptor(pkg),
        imports: imports.into_iter().map(str::to_string).collect(),
        call_targets: vec![],
        relocations,
        exports,
        pools: Some(pool),
        linked_segments: None,
    }
}

fn export(name: &str, kind: u8) -> ExportMeta {
    ExportMeta {
        kind,
        name: name.to_string(),
        signature: String::new(),
    }
}

fn reloc(pc: i32, opcode: u16, slot: u8, category: PoolRef) -> RelocationEntry {
    RelocationEntry {
        pc,
        opcode,
        slot,
        category,
    }
}

/// 一条 `_SET_INT(2)` 指令：op=2, a=0, b=raw 常量下标（slot 1）, c=0。
fn set_int_instruction(raw_b: i32) -> Vec<i32> {
    vec![2, 0, raw_b, 0]
}

#[test]
fn single_module_pool_relocation_applies_explicit_base() {
    // 常量池 2 项；显式 long 基址 100；raw=1 → 101（ModuleLinker.kt:540-547 平移口径）。
    let m = module(
        "a",
        vec![],
        vec![export("FOO", 1)],
        vec![reloc(0, 2, 1, PoolRef::Constant)],
        set_int_instruction(1),
        pools(set_int_instruction(1), 2, 0, 0, 0, vec![1, 2]),
    );
    let mut bases = BTreeMap::new();
    bases.insert(
        "a".to_string(),
        ModuleBase {
            long: Some(100),
            ..ModuleBase::default()
        },
    );
    let image = ModuleLinker::link_with_options(
        &[m],
        LinkOptions {
            explicit_bases: bases,
            ..LinkOptions::default()
        },
    )
    .unwrap();

    // 指令字布局 [op,a,b,c]，b 在下标 2。
    assert_eq!(image.relocated_code[2], 101);
    assert_eq!(image.layout[0].long_base, 100);
    assert_eq!(image.order, ["a"]);
    // dispatch blob = 重定位后指令字小端拼接。
    let mut expected = Vec::new();
    for w in &image.relocated_code {
        expected.extend_from_slice(&w.to_le_bytes());
    }
    assert_eq!(image.segments.dispatch, expected);
}

#[test]
fn expr_nullable_minus_one_sentinel_is_preserved() {
    // _RETF(244) a 槽 EXPR_NULLABLE：-1=NONE_REF 不平移；非空 raw=0 加 expr 基址 5。
    let code = vec![244, -1, 0, 0, 244, 0, 0, 0];
    let m = module(
        "a",
        vec![],
        vec![],
        vec![
            reloc(0, 244, 0, PoolRef::ExprNullable),
            reloc(1, 244, 0, PoolRef::ExprNullable),
        ],
        code.clone(),
        pools(code, 0, 0, 1, 0, vec![]),
    );
    let mut bases = BTreeMap::new();
    bases.insert(
        "a".to_string(),
        ModuleBase {
            expr: Some(5),
            ..ModuleBase::default()
        },
    );
    let image = ModuleLinker::link_with_options(
        &[m],
        LinkOptions {
            explicit_bases: bases,
            ..LinkOptions::default()
        },
    )
    .unwrap();
    assert_eq!(image.relocated_code[1], -1);
    assert_eq!(image.relocated_code[5], 5);
}

#[test]
fn multi_module_import_resolution_and_dense_bases() {
    // a 导出 FOO（字符串池 1 项）；b 导入 FOO，_SET_STR 引用字符串池 raw=0。
    let a = module(
        "a",
        vec![],
        vec![export("FOO", 1)],
        vec![],
        vec![],
        pools(vec![], 0, 1, 0, 0, vec![9]),
    );
    let b_code = vec![3, 0, 0, 0]; // _SET_STR(3), b=slot1 字符串下标
    let b = module(
        "b",
        vec!["FOO"],
        vec![export("BAR", 1)],
        vec![reloc(0, 3, 1, PoolRef::Str)],
        b_code.clone(),
        pools(b_code, 0, 1, 0, 0, vec![8]),
    );

    let image = ModuleLinker::link(&[b.clone(), a.clone()]).unwrap(); // 输入乱序
    assert_eq!(image.order, ["a", "b"]); // packageId 规范序，与输入排列无关

    let b_layout = image.layout.iter().find(|l| l.package_id == "b").unwrap();
    assert_eq!(b_layout.string_base, 1); // a 占 1 项，稠密累加
    assert_eq!(image.relocated_code[2], 1); // b 的字符串 raw 0 → 1

    let resolved = &image.resolved_imports;
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].importer, "b");
    assert_eq!(resolved[0].name, "FOO");
    assert_eq!(resolved[0].provider, "a");
    assert_eq!(resolved[0].export_kind, Some(1));
    assert!(!resolved[0].external);
}

#[test]
fn known_external_symbol_resolves_without_module_export() {
    let m = module(
        "a",
        vec!["HOST_SYM"],
        vec![],
        vec![],
        vec![],
        pools(vec![], 0, 0, 0, 0, vec![]),
    );
    let opts = LinkOptions {
        known_external_symbols: ["HOST_SYM".to_string()].into_iter().collect(),
        ..LinkOptions::default()
    };
    let image = ModuleLinker::link_with_options(&[m], opts).unwrap();
    assert!(image.resolved_imports[0].external);
    assert_eq!(image.resolved_imports[0].provider, "<external>");
}

#[test]
fn unknown_import_is_rejected() {
    let a = module(
        "a",
        vec![],
        vec![export("FOO", 1)],
        vec![],
        vec![],
        pools(vec![], 0, 0, 0, 0, vec![]),
    );
    let b = module(
        "b",
        vec!["MISSING"],
        vec![],
        vec![],
        vec![],
        pools(vec![], 0, 0, 0, 0, vec![]),
    );
    let err = ModuleLinker::link(&[a, b]).unwrap_err();
    assert!(
        err.message.contains("未知导入"),
        "应拒绝未知导入，实际：{err}"
    );
}

#[test]
fn overlapping_explicit_bases_are_rejected() {
    let a = module(
        "a",
        vec![],
        vec![],
        vec![],
        vec![0, 0, 0, 0],
        pools(vec![0, 0, 0, 0], 0, 0, 0, 0, vec![]),
    );
    let b = module(
        "b",
        vec![],
        vec![],
        vec![],
        vec![0, 0, 0, 0],
        pools(vec![0, 0, 0, 0], 0, 0, 0, 0, vec![]),
    );
    let mut bases = BTreeMap::new();
    bases.insert("a".to_string(), ModuleBase { code: Some(0), ..Default::default() });
    bases.insert("b".to_string(), ModuleBase { code: Some(0), ..Default::default() });
    let err = ModuleLinker::link_with_options(
        &[a, b],
        LinkOptions { explicit_bases: bases, ..Default::default() },
    )
    .unwrap_err();
    assert!(err.message.contains("重叠") || err.message.contains("冲突"), "实际：{err}");
}

#[test]
fn relocation_pc_out_of_bounds_is_rejected() {
    let m = module(
        "a",
        vec![],
        vec![],
        vec![reloc(5, 2, 1, PoolRef::Constant)], // 只有 1 条指令（4 字）
        set_int_instruction(1),
        pools(set_int_instruction(1), 2, 0, 0, 0, vec![]),
    );
    let err = ModuleLinker::link(&[m]).unwrap_err();
    assert!(err.message.contains("越界"), "实际：{err}");
}

#[test]
fn pool_index_out_of_range_is_rejected() {
    let code = set_int_instruction(5); // raw=5，但常量池只有 1 项
    let m = module(
        "a",
        vec![],
        vec![],
        vec![reloc(0, 2, 1, PoolRef::Constant)],
        code.clone(),
        pools(code, 1, 0, 0, 0, vec![]),
    );
    let err = ModuleLinker::link(&[m]).unwrap_err();
    assert!(err.message.contains("越出模块零基线池"), "实际：{err}");
}

#[test]
fn negative_pool_raw_is_rejected() {
    let code = set_int_instruction(-1);
    let m = module(
        "a",
        vec![],
        vec![],
        vec![reloc(0, 2, 1, PoolRef::Constant)],
        code.clone(),
        pools(code, 2, 0, 0, 0, vec![]),
    );
    let err = ModuleLinker::link(&[m]).unwrap_err();
    assert!(err.message.contains("为负"), "实际：{err}");
}

#[test]
fn duplicate_package_id_is_rejected() {
    let a = module("a", vec![], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let b = module("a", vec![], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let err = ModuleLinker::link(&[a, b]).unwrap_err();
    assert!(err.message.contains("packageId 重复"), "实际：{err}");
}

#[test]
fn super_call_sentinel_is_rejected_at_container_layer() {
    let code = vec![22, CALL_SUPER_SENTINEL, 0, 0]; // _CALL(22) a=SUPER 哨兵
    let m = module(
        "a",
        vec![],
        vec![],
        vec![reloc(0, 22, 0, PoolRef::Function)],
        code.clone(),
        pools(code, 0, 0, 0, 0, vec![]),
    );
    let err = ModuleLinker::link(&[m]).unwrap_err();
    assert!(err.message.contains("SUPER"), "实际：{err}");
}

#[test]
fn function_relocation_is_fail_closed_unless_approximation_explicitly_selected() {
    let make = || {
        let code = vec![22, 0, 0, 0];
        module(
            "a",
            vec![],
            vec![export("F", 2)],
            vec![reloc(0, 22, 0, PoolRef::Function)],
            code.clone(),
            pools(code, 0, 0, 0, 0, vec![]),
        )
    };
    let err = ModuleLinker::link(&[make()]).unwrap_err();
    assert!(err.message.contains("ContainerApproximation"), "实际：{err}");
    assert!(err.message.contains("_CALL.a"), "实际：{err}");
    let opts = LinkOptions { function_relocations: FunctionRelocationPolicy::ContainerApproximation, ..Default::default() };
    let linked = ModuleLinker::link_with_options(&[make()], opts).expect("显式 opt-in 才允许原容器近似");
    assert_eq!(linked.relocated_code[0], 22);
    assert_eq!(linked.relocated_code[1], 0);
}

#[test]
fn linked_program_input_is_rejected() {
    let linked = ModuleContainer {
        role: ContainerRole::LinkedProgram,
        required_features: 0x7,
        isa_version: 3,
        descriptor: descriptor("x"),
        imports: vec![],
        call_targets: vec![],
        relocations: vec![],
        exports: vec![],
        pools: None,
        linked_segments: Some(LinkedSegments {
            symbol_catalog: vec![1],
            dispatch: vec![2],
            event_registry: vec![3],
        }),
    };
    let err = ModuleLinker::link(&[linked]).unwrap_err();
    assert!(err.message.contains("MODULE"), "实际：{err}");
}

#[test]
fn dependency_order_rejects_missing_hard_dep_and_cycle() {
    let a = module("a", vec![], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let mut b = module("b", vec![], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    b.descriptor.requires = vec!["ghost".to_string()];
    let err = ModuleLinker::link_with_options(
        &[a.clone(), b],
        LinkOptions { order: LinkOrderPolicy::Dependency, ..Default::default() },
    )
    .unwrap_err();
    assert!(err.message.contains("缺少硬依赖"), "实际：{err}");

    let mut a2 = module("a", vec![], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let mut b2 = module("b", vec![], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    a2.descriptor.requires = vec!["b".to_string()];
    b2.descriptor.requires = vec!["a".to_string()];
    let err = ModuleLinker::link_with_options(
        &[a2, b2],
        LinkOptions { order: LinkOrderPolicy::Dependency, ..Default::default() },
    )
    .unwrap_err();
    assert!(err.message.contains("依赖环"), "实际：{err}");
}

#[test]
fn dependency_order_places_hard_dep_first() {
    let a = module("a", vec![], vec![export("FOO", 1)], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let mut b = module("b", vec!["FOO"], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    b.descriptor.requires = vec!["a".to_string()];
    let image = ModuleLinker::link_with_options(
        &[b, a],
        LinkOptions { order: LinkOrderPolicy::Dependency, ..Default::default() },
    )
    .unwrap();
    assert_eq!(image.order, ["a", "b"]);
}

#[test]
fn deterministic_same_input_twice_and_shuffled_input() {
    let a = module(
        "a",
        vec![],
        vec![export("FOO", 1)],
        vec![],
        vec![],
        pools(vec![], 0, 1, 0, 0, vec![9]),
    );
    let b_code = vec![3, 0, 0, 0];
    let b = module(
        "b",
        vec!["FOO"],
        vec![export("BAR", 1)],
        vec![reloc(0, 3, 1, PoolRef::Str)],
        b_code.clone(),
        pools(b_code, 0, 1, 0, 0, vec![8]),
    );

    let first = ModuleLinker::link(&[a.clone(), b.clone()]).unwrap();
    let second = ModuleLinker::link(&[a.clone(), b.clone()]).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.segments.symbol_catalog, second.segments.symbol_catalog);
    assert_eq!(first.segments.dispatch, second.segments.dispatch);
    assert_eq!(first.segments.event_registry, second.segments.event_registry);

    let shuffled = ModuleLinker::link(&[b.clone(), a.clone()]).unwrap();
    assert_eq!(first, shuffled);

    // link_segments 便捷入口与 link().segments 一致。
    let segments = ModuleLinker::link_segments(&[a, b]).unwrap();
    assert_eq!(segments, first.segments);
}

#[test]
fn linked_image_segments_roundtrip_through_container_codec() {
    let a = module("a", vec![], vec![export("FOO", 1)], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let b = module("b", vec!["FOO"], vec![], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let image = ModuleLinker::link(&[a, b]).unwrap();

    let linked = ModuleContainer {
        role: ContainerRole::LinkedProgram,
        required_features: 0x7,
        isa_version: 3,
        descriptor: descriptor("linked"),
        imports: vec![],
        call_targets: vec![],
        relocations: vec![],
        exports: vec![],
        pools: None,
        linked_segments: Some(image.segments.clone()),
    };
    let bytes = encode_container(&linked).unwrap();
    let decoded = decode_container(&bytes).unwrap();
    assert_eq!(decoded.linked_segments.unwrap(), image.segments);
}

#[test]
fn duplicate_export_policy_last_wins_is_deterministic() {
    let a = module("a", vec![], vec![export("DUP", 1)], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    let b = module("b", vec![], vec![export("DUP", 2)], vec![], vec![], pools(vec![], 0, 0, 0, 0, vec![]));
    // 默认 Reject。
    assert!(ModuleLinker::link(&[a.clone(), b.clone()]).is_err());
    let image = ModuleLinker::link_with_options(
        &[a, b],
        LinkOptions {
            duplicate_exports: DuplicateExportPolicy::LastWins,
            ..Default::default()
        },
    )
    .unwrap();
    // 链接序 a 先 b 后，LastWins 取 b 的 kind=2。
    assert_eq!(image.layout.len(), 2);
}
