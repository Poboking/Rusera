//! 链接/装载期字级边界预检（W28-R2-L3 r9 任务①）。
//!
//! 移植 Kotlin 权威：
//! - `core/code/ProgramOverlay.kt:287 checkPoolIndexBounds`：三槽池引用判界，分类面复用
//!   `OpcodeRelocation` 机器表（Rust 侧 = [`crate::instruction_rewriter::classify`]）；
//! - `core/code/ErbcReader.kt:282 requireJumpTargets`：`_JUMP` 家族目标必须落在发起函数区间。
//!
//! 链接器在模块级（`allow_call_sentinels=true`：零基线模块 `_CALL.a` 负哨兵合法）与出口级
//! （`false`：拼接产物残留负 `_CALL.a` 即拒）各跑一次，对齐 `ModuleLinker.kt:251-252` 与
//! `ModuleLinker.kt:344-345`。本模块只做只读判界，不改字。

use crate::instruction_rewriter::{classify, PoolRef};

/// 预检失败（文案结构对齐 Kotlin：pc / op / 下标 / 总数）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkValidationError(pub String);

impl std::fmt::Display for LinkValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for LinkValidationError {}

/// 池引用判界视图（指令字 4 个 i32/条）。
#[derive(Debug, Clone, Copy)]
pub struct PoolBoundsView<'a> {
    pub code_words: &'a [i32],
    pub function_count: usize,
    pub constant_count: usize,
    pub string_count: usize,
    pub expr_count: usize,
    pub statement_count: usize,
}

/// 全指令流池引用/函数表判界扫描（对齐 `checkPoolIndexBounds`）。
///
/// `allow_call_sentinels=true` 时 `_CALL.a` 的负哨兵（super / 外部导入，链接期才回填）放行；
/// `false`（拼接完成产物）任何负 `_CALL.a` 都按残留哨兵拒绝。可空表达式槽的 `-1` 哨兵
/// （`_RETF` 无返回值）恒放行。
pub fn check_pool_index_bounds(
    view: &PoolBoundsView<'_>,
    allow_call_sentinels: bool,
) -> Result<(), LinkValidationError> {
    let words = view.code_words;
    if words.len() % 4 != 0 {
        return Err(LinkValidationError(format!(
            "代码字 {} 个不是 4 的倍数（指令字对齐）",
            words.len()
        )));
    }
    let instr_count = words.len() / 4;
    for pc in 0..instr_count {
        let base = pc * 4;
        let op = words[base];
        for slot in 0..3u8 {
            let pr = classify(op, slot).map_err(|e| LinkValidationError(e.to_string()))?;
            if pr == PoolRef::None {
                continue;
            }
            let index = words[base + slot as usize + 1];
            match pr {
                PoolRef::None => unreachable!(),
                PoolRef::Function => {
                    if allow_call_sentinels && index < 0 {
                        continue;
                    }
                    require_index(op, pc, index, view.function_count, "函数")?;
                }
                PoolRef::ExprNullable => {
                    if index == -1 {
                        continue;
                    }
                    require_index(op, pc, index, view.expr_count, "表达式")?;
                }
                PoolRef::Constant => {
                    require_index(op, pc, index, view.constant_count, "常量")?;
                }
                PoolRef::Str => {
                    require_index(op, pc, index, view.string_count, "字符串")?;
                }
                PoolRef::Expr => {
                    require_index(op, pc, index, view.expr_count, "表达式")?;
                }
                PoolRef::Statement => {
                    require_index(op, pc, index, view.statement_count, "语句")?;
                }
            }
        }
    }
    Ok(())
}

fn require_index(
    op: i32,
    pc: usize,
    index: i32,
    count: usize,
    what: &str,
) -> Result<(), LinkValidationError> {
    if index < 0 || index as usize >= count {
        return Err(LinkValidationError(format!(
            "链接自检失败：pc={pc} op={op} 引用{what}下标 {index}，越界（共 {count} 条）——拒绝链接"
        )));
    }
    Ok(())
}

/// 跳转归属判界所需的函数视图（链接器 DTO 与 runtime 桥均可实现）。
pub trait JumpFunctionLike {
    fn name(&self) -> &str;
    fn entry_pc(&self) -> i32;
    /// `(标签名, 标签 pc)`；`_JUMP_DYN` 按下标取 `label_pcs[index].1`。
    fn label_pcs(&self) -> &[(String, i32)];
    /// 标签条数；缺省由 `label_pcs` 得到，零拷贝实现可覆盖。
    fn label_len(&self) -> usize {
        self.label_pcs().len()
    }
    /// 按下标取标签 pc；缺省由 `label_pcs` 得到，零拷贝实现可覆盖。
    fn label_pc(&self, index: usize) -> Option<i32> {
        self.label_pcs().get(index).map(|(_, pc)| *pc)
    }
}

// 跳转操作码统一来自 crate::opcodes（锚：rusera-vm-tables/generated/opcodes.rs）。
use crate::opcodes::{
    OP_EVAL_INT_JZ, OP_GT_JZ, OP_JUMP, OP_JUMP_DYN, OP_JUMP_IF_FALSE, OP_JUMP_IF_TRUE, OP_LT_JZ,
    OP_STK_JNZ_POP, OP_STK_JZ_KEEP, OP_STK_JZ_POP,
};

/// 跳转目标归属扫描（对齐 `ErbcReader.requireJumpTargets`）：按函数 `entry_pc` 排序取后继
/// 入口为区间右端（末函数以指令流长度为界），任一跳转目标落在发起函数区间外即拒。
pub fn require_jump_targets<F: JumpFunctionLike>(
    code_words: &[i32],
    functions: &[F],
) -> Result<(), LinkValidationError> {
    if code_words.len() % 4 != 0 {
        return Err(LinkValidationError(format!(
            "代码字 {} 个不是 4 的倍数（指令字对齐）",
            code_words.len()
        )));
    }
    let count = (code_words.len() / 4) as i32;
    let mut order: Vec<usize> = (0..functions.len()).collect();
    order.sort_by_key(|&i| functions[i].entry_pc());
    let mut ends = vec![count; functions.len()];
    for (k, &fi) in order.iter().enumerate() {
        ends[fi] = if k + 1 < order.len() {
            functions[order[k + 1]].entry_pc()
        } else {
            count
        };
    }
    for fi in 0..functions.len() {
        let f = &functions[fi];
        let start = f.entry_pc();
        if start < 0 || start > count {
            return Err(LinkValidationError(format!(
                "函数 {} entry_pc={start} 越出指令区间 [0,{count})",
                f.name()
            )));
        }
        let end = ends[fi];
        if end <= start {
            continue; // 空函数（与后继共享 entryPc）区间为空，跳过。
        }
        let mut pc = start;
        while pc < end {
            let base = pc as usize * 4;
            let op = code_words[base];
            let target: i64 = match op {
                OP_JUMP => i64::from(pc) + 1 + i64::from(code_words[base + 1]),
                OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE => {
                    i64::from(pc) + 1 + i64::from(code_words[base + 2])
                }
                OP_EVAL_INT_JZ | OP_LT_JZ | OP_GT_JZ => {
                    i64::from(pc) + 1 + i64::from(code_words[base + 3])
                }
                OP_STK_JZ_POP | OP_STK_JNZ_POP | OP_STK_JZ_KEEP => {
                    i64::from(pc) + 1 + i64::from(code_words[base + 1])
                }
                OP_JUMP_DYN => {
                    let index = code_words[base + 1];
                    let label_count = f.label_len();
                    if index < 0 || index as usize >= label_count {
                        return Err(LinkValidationError(format!(
                            "pc={pc} 的 _JUMP_DYN 标签下标 {index} 越界（函数 {} 共 {} 个标签）",
                            f.name(),
                            label_count
                        )));
                    }
                    let target_pc = f.label_pc(index as usize).expect("label_len 已确认下标存在");
                    i64::from(target_pc)
                }
                _ => {
                    pc += 1;
                    continue;
                }
            };
            if target < i64::from(start) || target >= i64::from(end) {
                return Err(LinkValidationError(format!(
                    "pc={pc} op={op} 跳转目标 {target} 越出函数 {} 的区间 [{start},{end})（跨函数或越界跳转：字节码不完整）",
                    f.name()
                )));
            }
            pc += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FnView {
        name: String,
        entry: i32,
        labels: Vec<(String, i32)>,
    }
    impl JumpFunctionLike for FnView {
        fn name(&self) -> &str {
            &self.name
        }
        fn entry_pc(&self) -> i32 {
            self.entry
        }
        fn label_pcs(&self) -> &[(String, i32)] {
            &self.labels
        }
    }

    #[test]
    fn pool_bounds_reject_negative_and_oob_unless_sentinel_allowed() {
        // _SET_INT(2) b=9，常量池仅 1 条 → 越界。
        let words = vec![2, 0, 9, 0];
        let view = PoolBoundsView {
            code_words: &words,
            function_count: 1,
            constant_count: 1,
            string_count: 0,
            expr_count: 0,
            statement_count: 0,
        };
        assert!(check_pool_index_bounds(&view, true).is_err());
        assert!(check_pool_index_bounds(&view, false).is_err());

        // _CALL(22) a=-1 哨兵：模块级放行，出口级拒绝。
        let call = vec![22, -1, 0, 0];
        let view = PoolBoundsView {
            code_words: &call,
            function_count: 1,
            constant_count: 0,
            string_count: 0,
            expr_count: 0,
            statement_count: 0,
        };
        assert!(check_pool_index_bounds(&view, true).is_ok());
        assert!(check_pool_index_bounds(&view, false).is_err());
    }

    #[test]
    fn jump_target_outside_function_range_rejected() {
        // 单函数区间 [0,1)；_JUMP(19) a=100 → 目标 101 越界。
        let words = vec![19, 100, 0, 0];
        let funcs = vec![FnView {
            name: "F".into(),
            entry: 0,
            labels: vec![],
        }];
        let err = require_jump_targets(&words, &funcs).unwrap_err();
        assert!(err.0.contains("跳转目标"), "{}", err.0);

        // 合法：a=-1 → 目标 0（pc=0, 0+1-1=0）落在 [0,1)。
        let ok = vec![19, -1, 0, 0];
        assert!(require_jump_targets(&ok, &funcs).is_ok());
    }

    #[test]
    fn jump_dyn_label_index_out_of_range_rejected() {
        // _JUMP_DYN(200) a=2，函数无标签。
        let words = vec![200, 2, 0, 0];
        let funcs = vec![FnView {
            name: "F".into(),
            entry: 0,
            labels: vec![],
        }];
        let err = require_jump_targets(&words, &funcs).unwrap_err();
        assert!(err.0.contains("_JUMP_DYN 标签下标"), "{}", err.0);
    }
}
