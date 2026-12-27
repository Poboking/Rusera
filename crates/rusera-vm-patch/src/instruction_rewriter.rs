//! 程序级链接器的字级指令重写（W28-L3 第三轮，任务 1）。
//!
//! 把零基线模块的指令字按合并窗口做两类改写：
//!
//! 1. **机械池平移**：常量/串/表达式/语句池操作数加对应 base 偏移（分类表移植
//!    Kotlin `core/code/OpcodeRelocation.kt`，权威 = `specs/erbc-format.md §5.6b`）。
//!    槽号/跳转偏移/标志位/立即数一律 `NONE`，一个字都不动；`_RETF` 的可空表达式槽
//!    （-1 哨兵）不平移。
//! 2. **`_CALL` 语义决议**：`FUNCTION` 槽只出现在 `_CALL.a`，**不做机械平移**——
//!    负哨兵（super / 外部导入）与模块内下标统一交给 [`crate::call_relocation::resolve_call`]
//!    （super 链 / 折 NOP / 导入表 / 净偏移），决议成绝对函数下标；未解析导入可经
//!    `stub_resolver` 折到链接器合成的缺名残桩。
//!
//! 与 Kotlin 的差异（已核 `OpcodeRelocation.kt:99-236`）：Kotlin 表按 `Opcode.NAMES` 稠密
//! 建满并在类初始化 fail-closed；Rust 侧以显式非空表 + marker 区间覆盖权威表登记的全部池
//! 引用操作码，未知操作码按 `NONE` 处理（语句 marker 区间 29..=197 覆盖全部 isa 语句）。
//! 手写表与活注册表导出稠密表等价是已知取舍；新增池引用操作码须同步本表（可用 `dump-opcodes` 导出核对）。
//!
//! 语义锚：`OpcodeRelocation.kt:99-236`（分类表）、`ModuleLinker.kt` rewriteModuleInstructions、
//! `call_relocation.rs:117-177`（resolve_call）。

use crate::call_relocation::{
    resolve_call, CallOutcome, CallRelocationError, ImportEntryView, ImportTableView, SuperCatalog,
    DIRECT_CALL_FLAG, TRY_CALL_FLAG,
};
pub use crate::container::PoolRef;

use crate::opcodes::OP_CALL;

/// ir LSC 目录 → 字级决议 trait 适配（patch 本地 trait 对 ir 外来类型的孤儿实现）。
impl SuperCatalog for rusera_vm_ir::symbol_catalog::SymbolCatalog {
    fn super_index_of(&self, containing_function: i32) -> i32 {
        rusera_vm_ir::symbol_catalog::SymbolCatalog::super_index_of(self, containing_function)
    }
}

/// 可克隆的最小外部导入表 DTO（`ProgramModuleInput` 持有；runtime 可从 manifest 导入表填充）。
#[derive(Debug, Clone, Default)]
pub struct VecImportTable {
    pub entries: Vec<ImportTableEntry>,
}

/// 一条导入槽：`resolved=true` 时 `physical_index` 为 LSC 胜者绝对下标；否则为未解析名。
#[derive(Debug, Clone)]
pub struct ImportTableEntry {
    pub name: String,
    pub import_index: i32,
    pub physical_index: i32,
    pub resolved: bool,
}

impl ImportTableView for VecImportTable {
    fn entry_at(&self, ext_idx: i32) -> Option<ImportEntryView<'_>> {
        // 常规稠密表（下标 == import_index）走 O(1)；稀疏/乱序表才回退线性扫描。
        let e = usize::try_from(ext_idx)
            .ok()
            .and_then(|i| self.entries.get(i))
            .filter(|e| e.import_index == ext_idx)
            .or_else(|| self.entries.iter().find(|e| e.import_index == ext_idx))?;
        Some(if e.resolved {
            ImportEntryView::Resolved {
                name: &e.name,
                import_index: e.import_index,
                physical_index: e.physical_index,
            }
        } else {
            ImportEntryView::Unresolved {
                name: &e.name,
                import_index: e.import_index,
                reason: "unresolved import",
            }
        })
    }

    fn entry_count(&self) -> usize {
        self.entries.len()
    }

    fn entries(&self) -> Result<Vec<ImportEntryView<'_>>, String> {
        let mut ordered = Vec::with_capacity(self.entries.len());
        for (pos, e) in self.entries.iter().enumerate() {
            if e.import_index < 0 {
                return Err(format!("导入表 DTO entries[{pos}] 携带非法槽位/注入错误：{}", e.name));
            }
            ordered.push((e.import_index, e));
        }
        ordered.sort_by_key(|(idx, _)| *idx);
        for (pos, (idx, _)) in ordered.iter().enumerate() {
            if *idx as usize != pos {
                return Err(format!(
                    "导入表 DTO 槽位必须从 0 稠密唯一：期望 {pos}，实际 {idx}"
                ));
            }
        }
        Ok(ordered
            .into_iter()
            .map(|(_, e)| {
                if e.resolved {
                    ImportEntryView::Resolved {
                        name: &e.name,
                        import_index: e.import_index,
                        physical_index: e.physical_index,
                    }
                } else {
                    ImportEntryView::Unresolved {
                        name: &e.name,
                        import_index: e.import_index,
                        reason: "unresolved import",
                    }
                }
            })
            .collect())
    }
}

/// 一个模块在各池/函数空间的合并 base 偏移（零基线模块编译期 base=0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RewriteOffsets {
    pub constant: i64,
    pub string: i64,
    pub expr: i64,
    pub statement: i64,
    /// `_CALL` 模块内函数下标 → 合并空间的净偏移（= 函数窗口起点）。
    pub function: i64,
}

/// 重写上下文（每模块/每函数切片一份）。
pub struct RewriteContext<'a> {
    pub package_id: &'a str,
    pub offsets: RewriteOffsets,
    /// 本指令切片所属函数的**绝对物理下标**（CALL_SUPER 决议对象）。
    pub containing_function: i32,
    /// 外部导入表（无表但出现外部哨兵 = 配置错误，由 resolve_call 报错）。
    pub imports: Option<&'a dyn crate::call_relocation::ImportTableView>,
    /// 最终 LSC（super 链 / 胜者）。
    pub catalog: &'a dyn SuperCatalog,
    /// 未解析导入名 → 链接器合成残桩的绝对函数下标（可选）。
    pub stub_resolver: Option<&'a dyn Fn(&str) -> Option<i32>>,
}

/// 重写报告（诊断/测试断言用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RewriteReport {
    /// 被机械平移的池槽数。
    pub pool_slots_shifted: usize,
    /// 经 resolve_call / 残桩决议的 `_CALL` 数。
    pub calls_resolved: usize,
    /// 决议为按名缺失且无残桩可折的导入名（调用字保持原样，由上层决定报错/残桩）。
    pub calls_missing: Vec<String>,
    /// 折到 CALL_SUPER 的次数。
    pub calls_super: usize,
}

/// 取一条指令某槽（0=a,1=b,2=c）的重定位类别。分类表唯一真相在
/// [`crate::container::relocation_for_opcode`]，与容器重定位和装载判界共用。
pub fn classify(op: i32, slot: u8) -> Result<PoolRef, crate::error::PatchError> {
    if slot > 2 {
        return Err(crate::error::PatchError::new(
            crate::error::PatchErrorKind::Relocation,
            format!("slot={slot}"),
            "指令只有 a/b/c 三槽（0..=2）",
        ));
    }
    match crate::container::relocation_for_opcode(op) {
        Ok((a, b, c)) => Ok(match slot {
            0 => a,
            1 => b,
            _ => c,
        }),
        Err(e) => Err(e),
    }
}

/// 重写一段连续指令字（4 字/条）。调用方按函数切片传入，`containing_function` 为该函数
/// 绝对物理下标。返回平移/决议报告；遇到越界或外部哨兵无导入表等硬错误返回 `Err`。
pub fn rewrite_function_words(
    words: &mut [i32],
    ctx: &RewriteContext<'_>,
) -> Result<RewriteReport, CallRelocationError> {
    if words.len() % 4 != 0 {
        return Err(CallRelocationError(format!(
            "指令切片 {} 字不是 4 的倍数（残尾拒绝改写）",
            words.len()
        )));
    }
    let mut report = RewriteReport::default();
    for inst in words.chunks_exact_mut(4) {
        let op = inst[0];
        if op == OP_CALL {
            let operand = inst[1];
            let outcome = resolve_call(
                operand,
                ctx.containing_function,
                ctx.offsets.function,
                ctx.imports,
                ctx.catalog,
                ctx.package_id,
            )?;
            match outcome {
                CallOutcome::Internal { absolute_index }
                | CallOutcome::External { absolute_index } => {
                    inst[1] = absolute_index;
                    report.calls_resolved += 1;
                }
                CallOutcome::SuperCall { absolute_index } => {
                    inst[1] = absolute_index;
                    // super 必须直调物理入口，防 dispatch 再次解析 super 形成环。
                    inst[2] |= DIRECT_CALL_FLAG as i32;
                    report.calls_resolved += 1;
                    report.calls_super += 1;
                }
                CallOutcome::NoSuperNop => {
                    inst.fill(0);
                    report.calls_resolved += 1;
                }
                CallOutcome::MissingByName { name } => {
                    if inst[2] & TRY_CALL_FLAG != 0 {
                        // TRY 族缺目标：整条 NOP，不保留哨兵/返回槽写入。
                        inst.fill(0);
                        report.calls_resolved += 1;
                    } else if let Some(stub) = ctx.stub_resolver.and_then(|f| f(&name)) {
                        inst[1] = stub;
                        report.calls_resolved += 1;
                    } else {
                        report.calls_missing.push(name);
                    }
                }
            }
            continue;
        }
        for slot in 0..3u8 {
            let pr = classify(op, slot).map_err(|e| CallRelocationError(e.to_string()))?;
            let operand_idx = slot as usize + 1; // a=inst[1], b=inst[2], c=inst[3]
            let operand = inst[operand_idx];
            match pr {
                PoolRef::None => {}
                PoolRef::Constant => {
                    shift_pool(operand, ctx.offsets.constant, &mut inst[operand_idx], &mut report)?;
                }
                PoolRef::Str => {
                    shift_pool(operand, ctx.offsets.string, &mut inst[operand_idx], &mut report)?;
                }
                PoolRef::Expr => {
                    shift_pool(operand, ctx.offsets.expr, &mut inst[operand_idx], &mut report)?;
                }
                PoolRef::ExprNullable => {
                    // -1 = 无表达式（_RETF 浮点返回通道），哨兵不平移。
                    if operand >= 0 {
                        shift_pool(operand, ctx.offsets.expr, &mut inst[operand_idx], &mut report)?;
                    }
                }
                PoolRef::Statement => {
                    shift_pool(operand, ctx.offsets.statement, &mut inst[operand_idx], &mut report)?;
                }
                // _CALL 已在上方按整条指令处理（含 DIRECT/TRY/NOP）。
                PoolRef::Function => {}
            }
        }
    }
    Ok(report)
}

/// 非空池槽机械平移：`v + base`，负操作数（除可空哨兵外）与越界 fail-closed。
fn shift_pool(
    value: i32,
    base: i64,
    out: &mut i32,
    report: &mut RewriteReport,
) -> Result<(), CallRelocationError> {
    if value < 0 {
        return Err(CallRelocationError(format!(
            "池引用操作数为负 {value}（非可空槽不允许哨兵）"
        )));
    }
    let shifted = value as i64 + base;
    if !(0..=i32::MAX as i64).contains(&shifted) {
        return Err(CallRelocationError(format!(
            "池下标平移后越界：{value} + {base} = {shifted}"
        )));
    }
    *out = shifted as i32;
    report.pool_slots_shifted += 1;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockCatalog {
        super_of: i32,
    }
    impl SuperCatalog for MockCatalog {
        fn super_index_of(&self, _physical_index: i32) -> i32 {
            self.super_of
        }
    }

    fn ctx<'a>(catalog: &'a MockCatalog, offsets: RewriteOffsets) -> RewriteContext<'a> {
        RewriteContext {
            package_id: "mod",
            offsets,
            containing_function: 0,
            imports: None,
            catalog,
            stub_resolver: None,
        }
    }

    #[test]
    fn mechanical_pool_slots_shift_by_base() {
        // _SET_INT(2) b=3；_SET_STR(3) b=5；marker(100) a=7；_EVAL_STR(28) a=9。
        let mut words = vec![
            2, 0, 3, 0,
            3, 0, 5, 0,
            100, 7, 0, 0,
            28, 9, 0, 0,
        ];
        let cat = MockCatalog { super_of: -1 };
        let off = RewriteOffsets {
            constant: 100,
            string: 200,
            expr: 300,
            statement: 400,
            function: 0,
        };
        let report = rewrite_function_words(&mut words, &ctx(&cat, off)).unwrap();
        assert_eq!(words[2], 103); // 常量
        assert_eq!(words[6], 205); // 串
        assert_eq!(words[9], 407); // 语句
        assert_eq!(words[13], 309); // 表达式
        assert_eq!(report.pool_slots_shifted, 4);
    }

    #[test]
    fn nullable_expr_sentinel_minus_one_unchanged() {
        // _RETF(244) a=-1（无返回值）必须保持 -1；a=2 正常平移。
        let mut words = vec![244, -1, 0, 0, 244, 2, 0, 0];
        let cat = MockCatalog { super_of: -1 };
        let off = RewriteOffsets { expr: 50, ..Default::default() };
        let report = rewrite_function_words(&mut words, &ctx(&cat, off)).unwrap();
        assert_eq!(words[1], -1);
        assert_eq!(words[5], 52);
        assert_eq!(report.pool_slots_shifted, 1);
    }

    #[test]
    fn call_internal_uses_function_net_offset() {
        // _CALL(22) a=4（模块内函数下标），function base=50 → 54。
        let mut words = vec![22, 4, 0, 0];
        let cat = MockCatalog { super_of: -1 };
        let off = RewriteOffsets { function: 50, ..Default::default() };
        let report = rewrite_function_words(&mut words, &ctx(&cat, off)).unwrap();
        assert_eq!(words[1], 54);
        assert_eq!(report.calls_resolved, 1);
        assert_eq!(report.calls_super, 0);
    }

    #[test]
    fn call_super_sentinel_resolves_to_catalog_chain() {
        let mut words = vec![22, crate::call_relocation::CALL_SUPER_SENTINEL, 0, 0];
        let cat = MockCatalog { super_of: 7 };
        let off = RewriteOffsets::default();
        let report = rewrite_function_words(&mut words, &ctx(&cat, off)).unwrap();
        assert_eq!(words[1], 7);
        assert_ne!(words[2] & DIRECT_CALL_FLAG as i32, 0);
        assert_eq!(report.calls_super, 1);
    }

    #[test]
    fn eval_float_is_pool_249_not_lt_jz_247() {
        let mut words = vec![249, 3, 0, 0];
        let cat = MockCatalog { super_of: -1 };
        let off = RewriteOffsets { expr: 50, ..Default::default() };
        let report = rewrite_function_words(&mut words, &ctx(&cat, off)).unwrap();
        assert_eq!(words[1], 53);
        assert_eq!(report.pool_slots_shifted, 1);
        assert_eq!(classify(247, 0).unwrap(), PoolRef::None);
        assert_eq!(classify(249, 0).unwrap(), PoolRef::Expr);
        assert!(classify(-1, 0).is_err(), "负/越界 opcode 必须报错，不能 fail-open 成 None");
        assert!(classify(250, 0).is_err());
        assert!(classify(249, 3).is_err());
    }

    #[test]
    fn trycall_super_without_parent_folds_whole_instruction_to_nop() {
        let mut words = vec![22, crate::call_relocation::TRY_CALL_SUPER_SENTINEL, 9, 7, 23, -1, 0, 0];
        let cat = MockCatalog { super_of: -1 };
        let report = rewrite_function_words(&mut words, &ctx(&cat, RewriteOffsets::default())).unwrap();
        assert_eq!(&words[..4], &[0, 0, 0, 0]);
        assert_eq!(&words[4..], &[23, -1, 0, 0]);
        assert_eq!(report.calls_resolved, 1);
    }

    #[test]
    fn unresolved_try_call_folds_nop_while_plain_call_uses_stub() {
        let table = VecImportTable {
            entries: vec![ImportTableEntry {
                name: "Missing_Name".into(),
                import_index: 0,
                physical_index: -1,
                resolved: false,
            }],
        };
        let cat = MockCatalog { super_of: -1 };
        let mut ctx = ctx(&cat, RewriteOffsets::default());
        ctx.imports = Some(&table);
        ctx.stub_resolver = Some(&|name| (name == "Missing_Name").then_some(42));
        let mut words = vec![22, -1, TRY_CALL_FLAG, 3, 22, -1, 0, 0];
        let report = rewrite_function_words(&mut words, &ctx).unwrap();
        assert_eq!(&words[..4], &[0, 0, 0, 0]);
        assert_eq!(words[4 + 1], 42);
        assert_eq!(report.calls_resolved, 2);
        assert!(report.calls_missing.is_empty());
    }

    #[test]
    fn incomplete_trailing_word_is_rejected_not_silently_dropped() {
        let cat = MockCatalog { super_of: -1 };
        let mut words = vec![2, 0, 1, 0, 3];
        assert!(rewrite_function_words(&mut words, &ctx(&cat, RewriteOffsets::default())).is_err());
    }

    #[test]
    fn injected_import_dto_rejects_sparse_and_duplicate_slots() {
        let entry = |name: &str, import_index: i32| ImportTableEntry {
            name: name.into(),
            import_index,
            physical_index: 1,
            resolved: true,
        };
        let sparse = VecImportTable { entries: vec![entry("A", 1)] };
        assert!(sparse.entries().unwrap_err().contains("稠密"));
        let duplicate = VecImportTable { entries: vec![entry("A", 0), entry("B", 0)] };
        assert!(duplicate.entries().unwrap_err().contains("稠密"));
        let dense = VecImportTable { entries: vec![entry("A", 0), entry("B", 1)] };
        assert_eq!(dense.entries().unwrap().len(), 2);
    }
}
