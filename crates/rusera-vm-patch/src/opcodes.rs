//! patch 层使用的 opcode 数值单一来源；锚为 `rusera-vm-tables/generated/opcodes.rs`。
//! 本 crate 已依赖 ir（仅单向），不反向依赖生成表；新增池引用 opcode 须同步分类表。
pub(crate) const OP_JUMP: i32 = 19;
pub(crate) const OP_JUMP_IF_FALSE: i32 = 20;
pub(crate) const OP_JUMP_IF_TRUE: i32 = 21;
pub(crate) const OP_CALL: i32 = 22;
pub(crate) const OP_RET: i32 = 23;
pub(crate) const OP_EVAL_STR: i32 = 28;
pub(crate) const OP_CALL_BY_NAME: i32 = 198;
pub(crate) const OP_JUMP_DYN: i32 = 200;
pub(crate) const OP_STK_JZ_POP: i32 = 239;
pub(crate) const OP_STK_JNZ_POP: i32 = 240;
pub(crate) const OP_STK_JZ_KEEP: i32 = 241;
pub(crate) const OP_EVAL_INT_JZ: i32 = 246;
pub(crate) const OP_LT_JZ: i32 = 247;
pub(crate) const OP_GT_JZ: i32 = 248;
