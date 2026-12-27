//! Kotlin→Rust 移植：`patch/LinkFingerprint.kt:38`（链接产物缓存指纹，ABI-8 候选）。
//!
//! Mod 组合变更时链接一次、产物落盘 `linked_<fingerprint>.erbc`，启动按指纹命中直接 mmap。
//! 任何能改变编译/链接/运行语义的量都必须进指纹。本模块逐行累积规范化 material 后交注入哈希器
//! （Kotlin `HashingPort.sha256Hex` 在本边界 crate 以 `&dyn Fn(&[u8])->String` 注入承载）。
//!
//! 归一口径（`LinkFingerprint.kt:25-36`）：
//! - 排序归一（顺序无语义的名字集合）：requires/loadAfter、override/entityRef 键、各 schema/路由/dims 渲染行；
//! - 保持列表序（顺序有物理/叠加语义）：externalCalls（哨兵槽位）、moduleArtifactSha256s（函数窗口分配序）、
//!   csvKeyword/csvValue 条目序（同格叠加按序生效）。
//!
//! Rust 适配：规范 Model 已落地于 `model::ModuleDescriptor`；本模块仍以独立命名的
//! [`FingerprintManifest`] 及其 `Fingerprint*` 快照 DTO 承载指纹读取的稳定投影，
//! 与全保真规范域类型明确隔离，后续可从规范模型投影填充快照。
//!
//! 锚：`LinkFingerprint.kt:38`（object）、`:41`（Inputs）、`:58`（compute）、`:112-142`（七个 render）。

/// 指纹输入（不可变快照；字段语义见 Kotlin 类 KDoc 十因子）（`LinkFingerprint.kt:41`）。
#[derive(Debug, Clone, Default)]
pub struct LinkFingerprintInputs {
    pub base_program_sha256: String,
    /// 链接序模块产物哈希（`ModuleLinkOrder.plan` 后的序）；列表序进指纹。
    pub module_artifact_sha256s: Vec<String>,
    pub compiler_abi: String,
    pub linker_version: String,
    pub bytecode_isa_version: i64,
    pub builtin_registry_fingerprint: String,
    pub runtime_profile_fingerprint: String,
    pub resolution_policy: String,
    pub variable_schema_fingerprint: String,
    pub entity_schema_fingerprint: String,
    /// 链接组合的全部 Manifest（链接序）。
    pub manifests: Vec<FingerprintManifest>,
}

/// 参与指纹的单个 Manifest 字段快照（对应 `ModuleDescriptor` 被 compute 读取的子集）。
#[derive(Debug, Clone, Default)]
pub struct FingerprintManifest {
    pub package_id: String,
    pub version: String,
    pub requires: Vec<String>,
    pub load_after: Vec<String>,
    /// 哨兵槽语义：保持列表序。
    pub external_calls: Vec<String>,
    pub override_keys: Vec<String>,
    pub entity_ref_keys: Vec<String>,
    pub csv_keyword_patches: Vec<FingerprintCsvKeywordPatch>,
    pub csv_value_patches: Vec<FingerprintCsvValuePatch>,
    pub component_schemas: Vec<FingerprintComponentSchema>,
    pub entity_archetypes: Vec<FingerprintEntityArchetype>,
    pub relationship_schemas: Vec<FingerprintRelationshipSchema>,
    pub chara_routes: Vec<FingerprintCharaRoute>,
    pub global_dims: Vec<FingerprintDimSpec>,
    /// (大写键, 该族 dims)；条目按键排序。
    pub private_dims: Vec<(String, Vec<FingerprintDimSpec>)>,
    /// (大写键, 宏值)；条目按键排序。
    pub exported_macros: Vec<(String, String)>,
    pub artifact_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintCsvKeywordPatch {
    pub table_name: String,
    pub index: i64,
    pub keyword: String,
    pub is_alias: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintCsvValuePatch {
    pub table: String,
    pub row: String,
    pub column: String,
    /// 操作枚举名（Kotlin `op.name`），避免耦合未移植的 CsvOp 类型。
    pub op: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintComponentField {
    pub name: String,
    /// 类型码名（Kotlin `f.type.name`，不做大写归一）。
    pub type_name: String,
    pub is_entity_ref: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintComponentSchema {
    pub name: String,
    pub fields: Vec<FingerprintComponentField>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintEntityArchetype {
    pub name: String,
    pub components: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintRelationshipSchema {
    pub name: String,
    pub directed: bool,
    pub dedupe_edges: bool,
    pub cascade_on_destroy: bool,
    pub auto_inverse: bool,
    /// auto_inverse=true 时 Kotlin `inverseName!!` 非空；Rust 以 Option 承载。
    pub inverse_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintCharaRoute {
    pub variable: String,
    pub cells: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintDimSpec {
    pub name: String,
    pub is_str: bool,
    pub dims: Vec<i64>,
    pub is_const: bool,
    pub is_ref: bool,
    pub is_global: bool,
}

/// material 组件转义：百分号编码会与外层列表分隔符或渲染语法冲突的字节。
/// 普通标识符/十六进制摘要原样保留，因此既有无特殊字符的 material 字节不变。
fn escape_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(
            ch,
            '%' | ',' | '|' | ':' | '=' | '\n' | '\r' | '[' | ']' | '{' | '}' | '(' | ')' | '@' | '!' | '$' | '>' | '<'
        ) {
            out.push_str(&format!("%{:02X}", ch as u32));
        } else {
            out.push(ch);
        }
    }
    out
}

/// 计算指纹（`LinkFingerprint.kt:58`）：逐行累积 material 后一次性交哈希器。
pub fn compute(inputs: &LinkFingerprintInputs, hasher: &dyn Fn(&[u8]) -> String) -> String {
    let mut material = String::new();
    let mut line = |key: &str, value: &str| {
        material.push_str(key);
        material.push('=');
        material.push_str(value);
        material.push('\n');
    };

    line("base", &inputs.base_program_sha256);
        line("modules", &inputs.module_artifact_sha256s.iter().map(|s| escape_component(s)).collect::<Vec<_>>().join(","));
    line("compilerAbi", &inputs.compiler_abi);
    line("linker", &inputs.linker_version);
    line("isa", &inputs.bytecode_isa_version.to_string());
    line("builtin", &inputs.builtin_registry_fingerprint);
    line("profile", &inputs.runtime_profile_fingerprint);
    line("policy", &inputs.resolution_policy);
    line("varSchema", &inputs.variable_schema_fingerprint);
    line("entitySchema", &inputs.entity_schema_fingerprint);

    for m in &inputs.manifests {
        line("pkg", &m.package_id);
        line("version", &m.version);
        line("requires", &upper_sorted(&m.requires));
        line("loadAfter", &upper_sorted(&m.load_after));
        // 哨兵槽语义：externalCalls 保持列表序。
        line("ext", &m.external_calls.iter().map(|s| escape_component(s)).collect::<Vec<_>>().join(","));
        line("override", &upper_sorted_dedup(&m.override_keys));
        line("entityRefs", &upper_sorted_dedup(&m.entity_ref_keys));
        line("csvKeyword", &m.csv_keyword_patches.iter().map(render_csv_keyword).collect::<Vec<_>>().join(","));
        line("csvValue", &m.csv_value_patches.iter().map(render_csv_value).collect::<Vec<_>>().join(","));
        line("schema", &sorted_join(&m.component_schemas.iter().map(render_component).collect::<Vec<_>>(), "|"));
        line("archetype", &sorted_join(&m.entity_archetypes.iter().map(render_archetype).collect::<Vec<_>>(), "|"));
        line("relation", &sorted_join(&m.relationship_schemas.iter().map(render_relationship).collect::<Vec<_>>(), "|"));
        // 无路由不落行（`LinkFingerprint.kt:93-95`，既有无路由 manifest 指纹逐字节不变）。
        if !m.chara_routes.is_empty() {
            line("charaRoutes", &sorted_join(&m.chara_routes.iter().map(render_chara_route).collect::<Vec<_>>(), "|"));
        }
        line("dims", &sorted_join(&m.global_dims.iter().map(render_dim).collect::<Vec<_>>(), "|"));
        let private = m
            .private_dims
            .iter()
            .map(|(k, dims)| {
                let rendered = dims.iter().map(render_dim).collect::<Vec<_>>().join(",");
                format!("{}:{}", escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&k)), rendered)
            })
            .collect::<Vec<_>>();
        line("privateDims", &sorted_join(&private, "|"));
        let macros = m
            .exported_macros
            .iter()
            .map(|(k, v)| format!("{}={}", escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&k)), escape_component(v)))
            .collect::<Vec<_>>();
        line("macros", &sorted_join(&macros, ","));
        line("artifact", &m.artifact_sha256);
    }

    hasher(material.as_bytes())
}

/// 大写归一后排序（不去重），逗号连接（requires/loadAfter 口径，`:79-80`）。
fn upper_sorted(items: &[String]) -> String {
    let mut v: Vec<String> = items.iter().map(|s| escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&s))).collect();
    v.sort();
    v.join(",")
}

/// 大写归一、去重后排序（override/entityRef 名字集合口径，`:83-84`）。
fn upper_sorted_dedup(items: &[String]) -> String {
    let mut v: Vec<String> = items.iter().map(|s| escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&s))).collect();
    v.sort();
    v.dedup();
    v.join(",")
}

/// 排序后用 sep 连接（各渲染行集合口径）。
fn sorted_join(items: &[String], sep: &str) -> String {
    let mut v = items.to_vec();
    v.sort();
    v.join(sep)
}

fn render_csv_keyword(p: &FingerprintCsvKeywordPatch) -> String {
    format!(
        "{}[{}]{}",
        escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&p.table_name)),
        p.index,
        escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&p.keyword))
    ) + if p.is_alias { "@alias" } else { "" }
}

fn render_csv_value(p: &FingerprintCsvValuePatch) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&p.table)),
        escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&p.row)),
        escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&p.column)),
        p.op,
        p.value.as_deref().map(escape_component).unwrap_or_else(|| "%N".to_string())
    )
}

fn render_component(s: &FingerprintComponentSchema) -> String {
    let fields = s
        .fields
        .iter()
        .map(|f| {
            format!(
                "{}:{}{}",
                escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&f.name)),
                f.type_name,
                if f.is_entity_ref { "!ref" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{}({})", escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&s.name)), fields)
}

fn render_archetype(a: &FingerprintEntityArchetype) -> String {
    let mut comps: Vec<String> = a.components.iter().map(|c| escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&c))).collect();
    comps.sort();
    format!("{}={{{}}}", escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&a.name)), comps.join(","))
}

fn render_relationship(r: &FingerprintRelationshipSchema) -> String {
    let mut out = escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&r.name));
    out.push(if r.directed { '>' } else { '<' });
    if r.dedupe_edges {
        out.push('d');
    }
    if r.cascade_on_destroy {
        out.push('c');
    }
    if r.auto_inverse {
        out.push_str("->");
        out.push_str(&escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(
            r.inverse_name.as_deref().unwrap_or(""),
        )));
    }
    out
}

fn render_chara_route(r: &FingerprintCharaRoute) -> String {
    // 域模型是 ordered cells（声明序保真）；不得为“规范化”擅改格位顺序。
    let cells = r.cells.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(",");
    format!("{}[{}]", escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&r.variable)), cells)
}

fn render_dim(d: &FingerprintDimSpec) -> String {
    let mut out = escape_component(&rusera_vm_ir::java_unicode_upper::uppercase_str(&d.name));
    if d.is_str {
        out.push('$');
    }
    let dims = d.dims.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",");
    out.push_str(&format!("[{dims}]"));
    if d.is_const {
        out.push('c');
    }
    if d.is_ref {
        out.push('r');
    }
    if d.is_global {
        out.push('g');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn mock_hasher(captured: &RefCell<Vec<u8>>) -> impl Fn(&[u8]) -> String + '_ {
        move |b: &[u8]| {
            *captured.borrow_mut() = b.to_vec();
            // 内容敏感的确定性哈希（FNV-1a），用于区分同长度不同序的 material。
            let mut h: u64 = 0xcbf29ce484222325;
            for &x in b {
                h ^= x as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            format!("{h:016x}")
        }
    }

    fn base_inputs() -> LinkFingerprintInputs {
        LinkFingerprintInputs {
            base_program_sha256: "BASE".into(),
            module_artifact_sha256s: vec!["M1".into(), "M2".into()],
            compiler_abi: "abi".into(),
            linker_version: "lv".into(),
            bytecode_isa_version: 4,
            builtin_registry_fingerprint: "B".into(),
            runtime_profile_fingerprint: "P".into(),
            resolution_policy: "STRICT".into(),
            variable_schema_fingerprint: "V".into(),
            entity_schema_fingerprint: "E".into(),
            manifests: vec![FingerprintManifest {
                package_id: "pkg".into(),
                version: "1.0".into(),
                requires: vec!["b".into(), "a".into()],
                load_after: vec!["z".into()],
                external_calls: vec!["ext1".into(), "ext2".into()],
                override_keys: vec!["OV".into(), "ov".into()],
                entity_ref_keys: vec!["R1".into()],
                component_schemas: vec![FingerprintComponentSchema {
                    name: "comp".into(),
                    fields: vec![FingerprintComponentField { name: "f".into(), type_name: "I".into(), is_entity_ref: true }],
                }],
                entity_archetypes: vec![FingerprintEntityArchetype { name: "arch".into(), components: vec!["c2".into(), "c1".into()] }],
                relationship_schemas: vec![FingerprintRelationshipSchema {
                    name: "rel".into(),
                    directed: true,
                    dedupe_edges: true,
                    cascade_on_destroy: false,
                    auto_inverse: true,
                    inverse_name: Some("inv".into()),
                }],
                chara_routes: vec![FingerprintCharaRoute { variable: "chara".into(), cells: vec![3, 1, 2] }],
                global_dims: vec![FingerprintDimSpec { name: "d".into(), is_str: true, dims: vec![2], is_const: false, is_ref: true, is_global: true }],
                private_dims: vec![("pk".into(), vec![FingerprintDimSpec { name: "pd".into(), is_str: false, dims: vec![1], is_const: true, is_ref: false, is_global: false }])],
                exported_macros: vec![("m".into(), "v".into())],
                artifact_sha256: "ART".into(),
                ..Default::default()
            }],
        }
    }

    #[test]
    fn set_order_normalized_but_external_calls_order_preserved() {
        let captured = RefCell::new(Vec::new());
        let h = mock_hasher(&captured);
        let a = compute(&base_inputs(), &h);

        let mut shuffled = base_inputs();
        let m = &mut shuffled.manifests[0];
        m.requires = vec!["a".into(), "b".into()];
        m.entity_archetypes[0].components = vec!["c1".into(), "c2".into()];
        let captured2 = RefCell::new(Vec::new());
        let h2 = mock_hasher(&captured2);
        let b = compute(&shuffled, &h2);
        assert_eq!(a, b, "集合字段排序归一后指纹应相同");

        // 真改内容（不是同值赋值）必须改变指纹。
        let mut changed = base_inputs();
        changed.manifests[0].component_schemas[0].fields[0].name = "g".into();
        let cap_changed = RefCell::new(Vec::new());
        let hc = compute(&changed, &mock_hasher(&cap_changed));
        assert_ne!(a, hc, "字段真扰动必须改变指纹");

        // component_schemas 集合真实换序 → 排序后指纹相同。
        let mut two = base_inputs();
        two.manifests[0].component_schemas.push(FingerprintComponentSchema {
            name: "comp_b".into(),
            fields: vec![FingerprintComponentField { name: "x".into(), type_name: "S".into(), is_entity_ref: false }],
        });
        let mut reversed = two.clone();
        reversed.manifests[0].component_schemas.reverse();
        let cap_two_a = RefCell::new(Vec::new());
        let cap_two_b = RefCell::new(Vec::new());
        let ha = compute(&two, &mock_hasher(&cap_two_a));
        let hb = compute(&reversed, &mock_hasher(&cap_two_b));
        assert_eq!(ha, hb);
        assert_eq!(cap_two_a.borrow().as_slice(), cap_two_b.borrow().as_slice());

        // externalCalls 保持列表序：交换顺序 ⇒ 不同。
        let mut reordered = base_inputs();
        reordered.manifests[0].external_calls = vec!["ext2".into(), "ext1".into()];
        let captured3 = RefCell::new(Vec::new());
        let h3 = mock_hasher(&captured3);
        let c = compute(&reordered, &h3);
        assert_ne!(a, c, "externalCalls 列表序进指纹，交换应改变指纹");
    }

    #[test]
    fn empty_chara_routes_omit_line_and_material_has_core_lines() {
        let captured = RefCell::new(Vec::new());
        let h = mock_hasher(&captured);
        let mut inputs = base_inputs();
        inputs.manifests[0].chara_routes.clear();
        let _ = compute(&inputs, &h);
        let material = String::from_utf8(captured.borrow().clone()).unwrap();
        assert!(!material.contains("charaRoutes="), "无路由不落行");
        assert!(material.contains("base=BASE\n"));
        assert!(material.contains("policy=STRICT\n"));
        assert!(material.contains("pkg=pkg\n"));
        assert!(material.contains("requires=A,B\n"));
        assert!(material.contains("ext=ext1,ext2\n"));
        assert!(material.contains("override=OV\n"), "重复键去重");
    }

    #[test]
    fn renderers_match_kotlin_shape() {
        assert_eq!(
            render_csv_keyword(&FingerprintCsvKeywordPatch { table_name: "t".into(), index: 3, keyword: "k".into(), is_alias: true }),
            "T[3]K@alias"
        );
        assert_eq!(
            render_relationship(&FingerprintRelationshipSchema {
                name: "r".into(), directed: false, dedupe_edges: true, cascade_on_destroy: true,
                auto_inverse: true, inverse_name: Some("back".into()),
            }),
            "R<dc->BACK"
        );
        assert_eq!(
            render_dim(&FingerprintDimSpec { name: "x".into(), is_str: true, dims: vec![1, 2], is_const: true, is_ref: true, is_global: false }),
            "X$[1,2]cr"
        );
        assert_eq!(
            render_component(&FingerprintComponentSchema { name: "c".into(), fields: vec![FingerprintComponentField { name: "f".into(), type_name: "I".into(), is_entity_ref: true }] }),
            "C(F:I!ref)"
        );
        assert_eq!(
            render_chara_route(&FingerprintCharaRoute { variable: "x".into(), cells: vec![3, 1, 2] }),
            "X[3,1,2]",
            "路由格保持声明序"
        );
    }

    #[test]
    fn delimiter_characters_in_components_cannot_alias_distinct_fingerprints() {
        let cap_a = RefCell::new(Vec::new());
        let mut a = base_inputs();
        a.manifests[0].requires = vec!["A,B".into(), "C".into()];
        let ha = compute(&a, &mock_hasher(&cap_a));
        let cap_b = RefCell::new(Vec::new());
        let mut b = base_inputs();
        b.manifests[0].requires = vec!["A".into(), "B,C".into()];
        let hb = compute(&b, &mock_hasher(&cap_b));
        assert_ne!(&*cap_a.borrow(), &*cap_b.borrow());
        assert_ne!(ha, hb);
        let ma = String::from_utf8(cap_a.borrow().clone()).unwrap();
        assert!(ma.contains("requires=A%2CB,C\n"), "{ma}");
    }
}
