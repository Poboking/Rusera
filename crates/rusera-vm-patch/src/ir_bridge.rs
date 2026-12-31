//! `rusera-vm-ir::program::Program` → 程序级链接器输入转换（W28-L3 第三/四轮，任务 3/4）。
//!
//! 链接器本体（[`crate::program_module_linker`]）保持零 kernel 类型依赖的 DTO 形态，
//! 本桥接层在 patch crate（已依赖 rusera-vm-ir）内把解码后的 `Program` 投影成
//! [`crate::program_module_linker::BaseProgramInput`] /
//! [`crate::program_module_linker::ProgramModuleInput`]。
//!
//! 事件分类与外部导入名由调用方注入（ir 核心暂无具体 `EventRegistry` 类型，事件键来自
//! manifest/EventRegistry；外部导入表实现 [`crate::call_relocation::ImportTableView`]）：
//! - [`EventClassifier`]：按大写函数键判定事件标签，写入 `CandidateMeta.is_event`；
//! - 导入表视图：提取 `external_calls`（去重排序）并转成链接器重写用的
//!   [`crate::instruction_rewriter::VecImportTable`]，使 `_CALL` 负哨兵可在主链决议。
//!
//! `Program` 不携带事件/导入的权威来源，由 runtime 从 manifest 与 `PackageImports`
//! 构造上述注入件；链接器按链接序重基 expr/stmt 池并写回结果镜像（常量/串池同链）。

use std::collections::{BTreeMap, BTreeSet};

use rusera_vm_ir::program::Program;

use crate::instruction_rewriter::{ImportTableEntry, VecImportTable};
use crate::link_candidate_assembler::CandidateMeta;
use crate::program_module_linker::{
    BaseProgramInput, LinkedFunctionRecord, PoolCounts, ProgramModuleInput,
};
use crate::call_relocation::{ImportEntryView, ImportTableView};

/// 事件标签分类缝（runtime 从 manifest/EventRegistry 提供；ir 核心暂无具体 EventRegistry 类型）。
/// 四桶旗标（非事件/未提供时全 false，NORMAL 桶由 `event_buckets` 默认派生）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventBucketFlags {
    pub is_only: bool,
    pub is_pri: bool,
    pub is_later: bool,
    pub is_single: bool,
}

pub trait EventClassifier {
    /// 入参为大写归一函数键（`CandidateMeta.key` 同口径）。
    fn is_event(&self, upper_key: &str) -> bool;
    /// 可选事件桶旗标注入；旧分类器只需实现 `is_event`，默认全 false。
    fn event_bucket_flags(&self, upper_key: &str) -> EventBucketFlags {
        let _ = upper_key;
        EventBucketFlags::default()
    }
}

/// 基于大写事件键集合的分类器。
#[derive(Debug, Clone, Default)]
pub struct BTreeSetEventClassifier {
    pub event_keys: BTreeSet<String>,
    /// 可选四桶旗标；事件键未登记旗标时默认全 false（NORMAL）。
    bucket_flags: BTreeMap<String, EventBucketFlags>,
}

impl EventClassifier for BTreeSetEventClassifier {
    fn is_event(&self, upper_key: &str) -> bool {
        self.event_keys.contains(upper_key)
    }

    fn event_bucket_flags(&self, upper_key: &str) -> EventBucketFlags {
        self.bucket_flags.get(upper_key).copied().unwrap_or_default()
    }
}

/// Kotlin `Symbols.EVENT_LABEL_NAMES`（`core/frontend/Symbols.kt:80-84`）：
/// 1.824 系九名 + 蛇版独有 `BEFORE_THROW`/`BEFORE_ERROR`（skia IdentifierDictionary.cs:68-69）。
pub const ERA_TW_EVENT_LABEL_NAMES: &[&str] = &[
    "EVENTFIRST",
    "EVENTTRAIN",
    "EVENTLOAD",
    "EVENTSHOP",
    "EVENTBUY",
    "EVENTCOM",
    "EVENTEND",
    "EVENTTURNEND",
    "EVENTCOMEND",
    "BEFORE_THROW",
    "BEFORE_ERROR",
];

impl BTreeSetEventClassifier {
    /// 用 Kotlin 权威 11 个事件名构造分类器（`Symbols.isEventLabelName` 口径）。
    pub fn era_tw() -> Self {
        Self {
            event_keys: ERA_TW_EVENT_LABEL_NAMES.iter().map(|s| s.to_string()).collect(),
            bucket_flags: BTreeMap::new(),
        }
    }

    /// 登记某事件键的 `#ONLY/#PRI/#LATER/#SINGLE` 旗标（键须为大写规范键）。
    pub fn with_bucket_flags(mut self, upper_key: impl Into<String>, flags: EventBucketFlags) -> Self {
        self.bucket_flags.insert(upper_key.into(), flags);
        self
    }
}

/// 历史公开名兼容别名；实现一直是 BTreeSet，新代码使用 [`BTreeSetEventClassifier`]。
pub type HashSetEventClassifier = BTreeSetEventClassifier;

/// 对齐 `Symbols.isEventLabelName`：大写归一后命中权威事件名单。
pub fn is_event_label_name(name: &str) -> bool {
    let upper = rusera_vm_ir::java_unicode_upper::uppercase_str(name);
    ERA_TW_EVENT_LABEL_NAMES.iter().any(|e| *e == upper)
}

/// 把 ir 指令流拍平成 4 字/条的 i32 字序列（与 `Instruction.WORDS` 同序）。
pub fn flatten_code_words(program: &Program<'_>) -> Vec<i32> {
    program
        .code
        .iter()
        .flat_map(|i| [i.op, i.a, i.b, i.c])
        .collect()
}

/// 把 ir 函数表投影成链接器函数记录（保留绝对 entry_pc/标签 pc）。
pub fn project_functions(program: &Program<'_>) -> Vec<LinkedFunctionRecord> {
    program
        .functions
        .iter()
        .map(|f| LinkedFunctionRecord {
            name: f.name.to_string(),
            entry_pc: f.entry_pc,
            arity: f.arity,
            slot_count: f.slot_count,
            labels: f
                .labels
                .iter()
                .map(|(n, pc)| (n.to_string(), *pc))
                .collect(),
            param_names: f.param_names.iter().map(|n| n.to_string()).collect(),
        })
        .collect()
}

/// 从 ir 函数表生成稠密候选元数据（index = 函数表下标；key 大写归一；事件由分类器标注）。
pub fn project_candidate_metas(
    program: &Program<'_>,
    events: Option<&dyn EventClassifier>,
) -> Vec<CandidateMeta> {
    program
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let key = rusera_vm_ir::java_unicode_upper::uppercase_str(&f.name);
            let mut meta = CandidateMeta::new(i as i32, key.clone(), f.name.to_string())
                .with_def_index(i as i32);
            if let Some(classifier) = events {
                if classifier.is_event(&key) {
                    let flags = classifier.event_bucket_flags(&key);
                    meta = meta
                        .with_event_buckets(flags.is_only, flags.is_pri, flags.is_later, flags.is_single)
                        .as_event();
                }
            }
            meta
        })
        .collect()
}

/// 池计数投影（expr 取 root 数、statement 取语句条数；与 Kotlin 六基线口径一致）。
pub fn project_pool_counts(program: &Program<'_>) -> PoolCounts {
    PoolCounts {
        long: program.constants.len(),
        string: program.strings.len(),
        expr: program.exprs.as_ref().map(|p| p.roots.len()).unwrap_or(0),
        statement: program.stmts.as_ref().map(|p| p.stmts.len()).unwrap_or(0),
    }
}

/// 从导入表视图提取外部调用名（去重排序），并转成链接器重写用的 owned DTO。
pub fn import_table_to_dto(
    imports: Option<&dyn ImportTableView>,
) -> Result<(Vec<String>, Option<VecImportTable>), String> {
    let Some(table) = imports else {
        return Ok((Vec::new(), None));
    };
    let mut names = Vec::new();
    let mut entries = Vec::new();
    for (pos, entry) in table.entries()?.into_iter().enumerate() {
        match entry {
            ImportEntryView::Resolved {
                name,
                import_index,
                physical_index,
            } => {
                if import_index as usize != pos {
                    return Err(format!(
                        "导入表第 {pos} 项 import_index={import_index} 与稠密槽不符"
                    ));
                }
                names.push(name.to_string());
                entries.push(ImportTableEntry {
                    name: name.to_string(),
                    import_index,
                    physical_index,
                    resolved: true,
                });
            }
            ImportEntryView::Unresolved {
                name,
                import_index,
                ..
            } => {
                if import_index as usize != pos {
                    return Err(format!(
                        "导入表第 {pos} 项 import_index={import_index} 与稠密槽不符"
                    ));
                }
                names.push(name.to_string());
                entries.push(ImportTableEntry {
                    name: name.to_string(),
                    import_index,
                    physical_index: -1,
                    resolved: false,
                });
            }
        }
    }
    names.sort();
    names.dedup();
    Ok((names, Some(VecImportTable { entries })))
}

impl ProgramModuleInput {
    /// 从解码后的零基线模块 `Program` 构造链接器输入（无事件/导入注入的便捷版）。
    pub fn from_ir_program(
        package_id: impl Into<String>,
        program: &Program<'_>,
        declared_overrides: Vec<String>,
        signature_hashes: BTreeMap<String, String>,
    ) -> Self {
        Self::from_ir_program_with(
            package_id,
            program,
            declared_overrides,
            signature_hashes,
            None,
            None,
        )
    }

    /// 同 [`Self::from_ir_program`]，但注入事件分类器与外部导入表（runtime 桥接主路径）。
    pub fn from_ir_program_with(
        package_id: impl Into<String>,
        program: &Program<'_>,
        declared_overrides: Vec<String>,
        signature_hashes: BTreeMap<String, String>,
        events: Option<&dyn EventClassifier>,
        imports: Option<&dyn ImportTableView>,
    ) -> Self {
        let (external_calls, import_table) = match import_table_to_dto(imports) {
            Ok(pair) => pair,
            Err(error) => (
                Vec::new(),
                Some(VecImportTable {
                    entries: vec![ImportTableEntry {
                        name: format!("<invalid import table injection>: {error}"),
                        import_index: i32::MIN,
                        physical_index: -1,
                        resolved: false,
                    }],
                }),
            ),
        };
        ProgramModuleInput {
            package_id: package_id.into(),
            code_words: flatten_code_words(program),
            functions: project_functions(program),
            pools: project_pool_counts(program),
            candidate_metas: project_candidate_metas(program, events),
            external_calls,
            declared_overrides,
            signature_hashes,
            descriptor: None,
            import_table,
            constants: program.constants.clone(),
            strings: program.strings.iter().map(|s| s.to_string()).collect(),
            expr_pool: program.exprs.clone(),
            stmt_pool: program.stmts.clone(),
        }
    }
}

impl BaseProgramInput {
    /// 从 base `Program` 构造链接器 base 输入（下标原值即绝对）。
    pub fn from_ir_program(program: &Program<'_>) -> Self {
        BaseProgramInput {
            function_count: program.functions.len(),
            instruction_count: program.code.len(),
            code_words: flatten_code_words(program),
            functions: project_functions(program),
            pools: project_pool_counts(program),
            candidate_metas: project_candidate_metas(program, None),
            constants: program.constants.clone(),
            strings: program.strings.iter().map(|s| s.to_string()).collect(),
            expr_pool: program.exprs.clone(),
            stmt_pool: program.stmts.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instruction_rewriter::{ImportTableEntry, VecImportTable};
    use rusera_vm_ir::program::{FuncInfo, Inst};
    use std::borrow::Cow;

    fn minimal_program() -> Program<'static> {
        Program {
            version: 1,
            strings: vec!["S".to_string().into()],
            constants: vec![10, 20],
            exprs: None,
            stmts: None,
            functions: vec![FuncInfo {
                name: Cow::Owned("Foo".to_string()),
                entry_pc: 0,
                arity: 1,
                slot_count: 2,
                labels: vec![],
                param_names: vec![Cow::Owned("x".to_string())],
            }],
            entry_function: 0,
            global_slots: 0,
            code: vec![Inst::new(23, -1, 0, 0)].into(),
            lines: None,
            call_args: vec![],
        }
    }

    #[test]
    fn base_and_module_conversion_preserve_words_functions_pools() {
        let p = minimal_program();
        let base = BaseProgramInput::from_ir_program(&p);
        assert_eq!(base.function_count, 1);
        assert_eq!(base.instruction_count, 1);
        assert_eq!(base.code_words, vec![23, -1, 0, 0]);
        assert_eq!(base.functions[0].name, "Foo");
        assert_eq!(base.functions[0].arity, 1);
        assert_eq!(base.pools.long, 2);
        assert_eq!(base.pools.string, 1);
        assert_eq!(base.candidate_metas[0].key, "FOO");

        let module = ProgramModuleInput::from_ir_program(
            "mod".to_string(),
            &p,
            vec!["FOO".to_string()],
            BTreeMap::new(),
        );
        assert_eq!(module.package_id, "mod");
        assert_eq!(module.candidate_metas.len(), 1);
        assert_eq!(module.declared_overrides, vec!["FOO"]);
        assert!(module.descriptor.is_none());
        assert!(module.import_table.is_none());
    }

    #[test]
    fn bridge_classifies_events_and_extracts_imports() {
        let p = minimal_program();
        let events = HashSetEventClassifier {
            event_keys: BTreeSet::from(["FOO".to_string()]),
            bucket_flags: BTreeMap::new(),
        }
        .with_bucket_flags(
            "FOO",
            EventBucketFlags { is_only: false, is_pri: true, is_later: true, is_single: true },
        );
        let imports = VecImportTable {
            entries: vec![ImportTableEntry {
                name: "MISSING_X".to_string(),
                import_index: 0,
                physical_index: -1,
                resolved: false,
            }],
        };
        let m = ProgramModuleInput::from_ir_program_with(
            "mod",
            &p,
            vec![],
            BTreeMap::new(),
            Some(&events),
            Some(&imports),
        );
        assert!(m.candidate_metas[0].is_event);
        assert!(m.candidate_metas[0].is_pri);
        assert!(m.candidate_metas[0].is_later);
        assert!(m.candidate_metas[0].is_single);
        assert!(!m.candidate_metas[0].is_only);
        assert_eq!(m.external_calls, vec!["MISSING_X"]);
        assert!(m.import_table.is_some());
        assert_eq!(m.import_table.unwrap().entries.len(), 1);
    }
}
