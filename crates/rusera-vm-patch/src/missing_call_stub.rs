//! 缺名残桩（移植 `core/patch/MissingCallStub.kt`，2026-11-24 S9 改判 L3）。
//!
//! 链接器为每个**未解析外部导入名**合成一个 3 指令微函数，死 `_CALL` 改写为跳它的
//! 「运行期按名调用」：
//!
//! ```text
//! _EVAL_STR      R0, <expr: StrLiteral(name)>
//! _CALL_BY_NAME  R0, 0, none
//! _RET           none
//! ```
//!
//! 运行期三路（未命中抛 `NotDefinedFunc` / 事件名走 `CallToEventFunc` / 多余实参被
//! 三重夹取忽略）全部由 kernel 运行期解析器负责，本模块只产确定性的指令字与元数据。
//!
//! 语义锚（Kotlin 权威源，只读）：
//! - 常量与 3 指令形状：`MissingCallStub.kt:37-53`；
//! - 指令字编码：`MissingCallStub.kt:63-67`（`_EVAL_STR`/`_CALL_BY_NAME`/`_RET`）；
//! - 函数记录/元数据：`MissingCallStub.kt:70-81`；
//! - opcode 数值：`code/OpcodeTable.kt:133`（`_RET=23`）、`:148`（`_EVAL_STR=28`）、
//!   `:544`（`_CALL_BY_NAME=198`）；槽编码 `code/Instruction.kt:81-127`（local(0)=0、NONE=-1）。
//!
//! 确定性纪律：残桩按大写名全域去重一份、sort 后落物理表尾；同一组合同名只合成一个。

use crate::link_candidate_assembler::CandidateMeta;

/// 残桩候选在诊断/冲突报告里的归属名（同 `ModuleLinker.BASE_OWNER_ID` 合成标记约定）。
pub const OWNER_ID: &str = "·missing·";

/// 残桩 `FuncMeta.key` 前缀：ERB 标识符不可能含 `·`，不与真函数撞键、不进事件桶。
pub const KEY_PREFIX: &str = "·MISSING·";

/// 残桩函数表 position 标记（合成约定，与转码器 `·event-entry·` 同风格）。
pub const POSITION: &str = "·missing-stub·";

/// 每个残桩占用的指令条数（`_EVAL_STR` + `_CALL_BY_NAME` + `_RET`）。
pub const INSTRUCTIONS: usize = 3;

/// 每条指令 4 个 i32 字（`Instruction.WORDS`，`rusera_vm_ir::program::WORDS` 同值）。
pub const WORDS_PER_INSTRUCTION: usize = 4;

/// 每个残桩占用的指令字数（[`INSTRUCTIONS`] × 4）。
pub const WORDS: usize = INSTRUCTIONS * WORDS_PER_INSTRUCTION;

// 数值统一来自 crate::opcodes；此处保留原公开常量名供外部使用。
pub const OP_EVAL_STR: i32 = crate::opcodes::OP_EVAL_STR;
pub const OP_CALL_BY_NAME: i32 = crate::opcodes::OP_CALL_BY_NAME;
pub const OP_RET: i32 = crate::opcodes::OP_RET;

/// 局部槽 R0 编码（`SlotAddr.local(0)` = 0）。
pub const SLOT_LOCAL_R0: i32 = 0;
/// 无操作数哨兵（`SlotAddr.NONE` = -1）。
pub const SLOT_NONE: i32 = -1;

/// 残桩函数记录（对齐 Kotlin `FunctionInfo` 的链接期装配面；arity 0 / slotCount 1）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubFunctionInfo {
    /// 导入原文名（栈可读）。
    pub name: String,
    /// 绝对入口 pc（链接器按残桩落尾位置填）。
    pub entry_pc: i32,
    pub arity: i32,
    pub slot_count: i32,
}

impl StubFunctionInfo {
    pub fn new(raw_name: impl Into<String>, entry_pc: i32) -> Self {
        Self {
            name: raw_name.into(),
            entry_pc,
            arity: 0,
            slot_count: 1,
        }
    }
}

/// 一个残桩的指令字（12 字 = 3 条）。
///
/// `expr_index` = 组合池里 `StrLiteral(name)` 的下标（链接器在模块池追加完后统一落尾，
/// 下标确定后才填字）。`_CALL_BY_NAME` 的 b=0（零实参、无 try/尾跳/CALLF/str-ret 位）；
/// `_RET` 无返回值。锚：`MissingCallStub.kt:56-67`。
pub fn words(expr_index: i32) -> [i32; WORDS] {
    [
        OP_EVAL_STR,
        expr_index,
        SLOT_LOCAL_R0,
        0,
        OP_CALL_BY_NAME,
        SLOT_LOCAL_R0,
        0,
        SLOT_NONE,
        OP_RET,
        SLOT_NONE,
        0,
        0,
    ]
}

/// 残桩函数记录：`name` = 调用方给定键名（链接器传大写键；独立测试可直接传原文名），arity 0 / slotCount 1（只占 R0）。
/// 锚：`MissingCallStub.kt:70-71`。
pub fn function_info(name: &str, entry_pc: i32) -> StubFunctionInfo {
    StubFunctionInfo::new(name, entry_pc)
}

/// 残桩元数据：合成键不撞名、非事件非方法、position 标记合成约定。
/// 锚：`MissingCallStub.kt:74-81`。
pub fn func_meta(index: i32, upper_key: &str, raw_name: &str) -> CandidateMeta {
    CandidateMeta::new(index, format!("{KEY_PREFIX}{upper_key}"), raw_name)
        .with_def_index(index)
        .with_position(POSITION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_three_instructions_with_expr_index() {
        let w = words(42);
        assert_eq!(w.len(), 12);
        assert_eq!(w[0], OP_EVAL_STR);
        assert_eq!(w[1], 42);
        assert_eq!(w[2], SLOT_LOCAL_R0);
        assert_eq!(w[4], OP_CALL_BY_NAME);
        assert_eq!(w[5], SLOT_LOCAL_R0);
        assert_eq!(w[7], SLOT_NONE);
        assert_eq!(w[8], OP_RET);
        assert_eq!(w[9], SLOT_NONE);
    }

    #[test]
    fn function_info_is_zero_arity_one_slot() {
        let f = function_info("MissingFunc", 100);
        assert_eq!(f.name, "MissingFunc");
        assert_eq!(f.entry_pc, 100);
        assert_eq!(f.arity, 0);
        assert_eq!(f.slot_count, 1);
    }

    #[test]
    fn func_meta_uses_collision_free_key() {
        let m = func_meta(7, "FOO", "Foo");
        assert_eq!(m.index, 7);
        assert_eq!(m.def_index, 7);
        assert_eq!(m.key, format!("{KEY_PREFIX}FOO"));
        assert_eq!(m.name, "Foo");
        assert_eq!(m.position, POSITION);
        assert!(!m.is_event);
        assert!(!m.is_method);
    }
}
