//! rusera-vm-runtime：真实 erbc.v1 装载面（`rusera-vm-ir::ProgramImage`）到
//! `rusera-vm-exec::KernelExec` 的 `FlatStmtSource` 适配层（M0）。
//!
//! 实现要点（均为「翻译」，不静默近似；未支持面显式 [`AdapterError::Unsupported`]）：
//! - erbc 指令序列 → exec 平铺语句；原 pc → exec 起始下标 = `base[pc]`（跳转目标同映射）。
//! - `LOCAL/LOCALS:i` → `LocalInt/LocalStr(i)`；erbc 匿名槽 `a` → `LocalInt/LocalStr(temp_base + a)`
//!   （`temp_base = max(LOCAL 下标)+1`，帧局部量 = `temp_base + slot_count`）。
//! - `ARG/ARGS:i` → `ArgInt/ArgStr(i)`；调用实参 = 调用点 `call_args` 指示的调用方温度槽表达式。
//! - `RESULT:i` → `GlobalInt(i)`（保留 `result_slots` 槽）；`COUNT:i` → `GlobalInt(count_base + i)`。
//! - 语句 marker（指令 op 29..=197，`a` = 语句池下标）→ 语句池记录降为 exec 语句：
//!   `SET`（赋值/复合赋值）、`PRINT*`（PRINTL/PRINTVL/PRINTFORML）、`RETURN`。
//! - 显式 `RETURN` 对齐 Kotlin `StatementExecutor.execReturnFlat`：先依返回值列表写全局
//!   `RESULT[0..]`，再 `OP_RETURN` 返回 `RESULT[0]`；`_RET a=NONE` 返回 0。
//! - 装载入口 [`AdaptedImage::open`] 只经 `ProgramImage::open` 读一次盘；原始字节、
//!   解码模型、调用点元数据与逐函数形参名都取自 `ProgramImage` 的 `raw_bytes()` /
//!   `decoded()` / `call_args()` / `functions()` 访问器，不再重读 `program.erbc`。
//!   [`AdaptedImage::from_image`] 可直接适配已装载映像，[`AdaptedImage::from_image_and_bytes`]
//!   仅保留为兼容入口（先核对调用方字节与 `raw_bytes()` 一致）。
//!   内存/Mod 链接产物（`w28_l3_program_link::link_manifest_containers`）经
//!   [`AdaptedImage::from_program`] 直连降级，无需 `Program::encode` → `from_bytes` 往返。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use rusera_vm_exec::{
    CallArgSpec, ConsoleDelta, ExprIdx, FlatImage, FlatStmtSource, FnId, FormExprPiece, FormIdx,
    FuncMeta, GapNeutral, KernelExec, NamedVar, NamedVarLookup, NamedVarTable, ParamDefault,
    ParamSlot, ParamTarget, PrintKind, ProgramBuilder, SetArrayRec, Site, SplitRec, StmtIdx,
    VarDims, VarRef, VarSetRec, EXPR_ADD, EXPR_AND, EXPR_ARG_ERROR, EXPR_BIT_AND, EXPR_BIT_NOT,
    EXPR_BIT_OR, EXPR_BIT_XOR, EXPR_DEC_AFTER, EXPR_DIV, EXPR_EQ, EXPR_GE, EXPR_GT, EXPR_INC_AFTER,
    EXPR_LE, EXPR_LT, EXPR_MOD, EXPR_MUL, EXPR_NE, EXPR_NEG, EXPR_NOT, EXPR_OR, EXPR_REF_ARG,
    EXPR_REF_ARG_VALUE, EXPR_SHL, EXPR_SHR, EXPR_STR_ADD, EXPR_STR_MUL, EXPR_SUB, FORM_PIECE_CURLY,
    FORM_PIECE_PERCENT, FORM_PIECE_TEXT, FORM_PIECE_YEN_AT, INPUT_KIND_ANYVALUE,
    INPUT_KIND_MOUSEKEY, INPUT_KIND_NUMBER, INPUT_KIND_TEXT, INPUT_KIND_TNUMBER, INPUT_KIND_TTEXT,
    NO_DST, NO_EXPR, OP_ADDCHARA, OP_ALIGNMENT, OP_ARRAY_COPY, OP_ARRAY_REMOVE, OP_ARRAY_SHIFT,
    OP_ARRAY_SORT, OP_ASSERT, OP_ASSIGN, OP_AWAIT, OP_BEGIN, OP_BIT, OP_CALL_BY_NAME,
    OP_CALL_TYPED, OP_CALL_TYPED_TRY, OP_CLEARLINE, OP_CUSTOM_DRAWLINE, OP_CVARSET, OP_DATA,
    OP_DATALIST, OP_DEL_DATA, OP_END_NOSKIP, OP_FONT_STYLE, OP_GAP, OP_HTML_PRINT, OP_JUMP,
    OP_JUMP_IF_FALSE, OP_LOADCHARA, OP_LOAD_DATA, OP_LOAD_GLOBAL, OP_LOAD_VAR, OP_NOP, OP_NOSKIP,
    OP_PRINT, OP_PRINTV, OP_PRINT_BUTTON, OP_PRINT_DATA, OP_PRINT_PLAIN, OP_REDRAW, OP_RESETDATA,
    OP_RESET_COLOR, OP_RESET_GLOBAL, OP_RETURN, OP_REUSE_LAST_LINE, OP_SAVECHARA, OP_SAVE_DATA,
    OP_SAVE_GLOBAL, OP_SAVE_LOAD_GAME, OP_SAVE_VAR, OP_SET_COLOR, OP_SET_COLOR_BY_NAME,
    OP_SET_FONT, OP_SET_TEXT_BG, OP_SKIP_DISP, OP_SPLIT, OP_STOP_BGM, OP_STOP_SOUND, OP_STRDATA,
    OP_STRLEN_FORM, OP_SWAP, OP_THROW, OP_TWAIT, OP_VARSET, OP_W19_LONG, OP_W21_L4, OP_WAIT_INPUT,
    VAR_ARG_INT, VAR_ARG_STR, VAR_GLOBAL_INT, VAR_GLOBAL_STR, VAR_LOCAL_FLOAT, VAR_LOCAL_INT,
    VAR_LOCAL_STR,
};
use rusera_vm_ir::program::{self, ArgBody, ExprNode, FormConv, FormPart, Program, StmtBody};
use rusera_vm_ir::{BootMeta, LoadError, LoadOptions, ProgramImage};
use rusera_vm_store::VarType;

/// GETVAR/GETVARS 运行期语义定向单测（W6-CORE `w6-vars`）。
#[cfg(test)]
mod getvar_tests;
/// 全局 `#DIM` 装载计划（`program.meta` 的 `global-dims` 段 → 装载期全局变量槽位）。
mod global_dims;
/// A3 PRINT 族语句降级（从 `lower_stmt` 的 Print 臂搬出；调用点由 w2-core 接）。
pub mod hooked_call_return;
/// W7-KEYWORD：运行期关键字表装载（CSV 系统表 + ERD 用户字典）。
mod keyword_tables;
/// Lowering 驱动域：`Lower::lower_pc` 与 `lower_program` / `lower_program_inner`（自 `lib.rs` 机械拆分）。
mod lower_driver;
/// Lowering 表达式域：表达式 / 变量引用 / 降级辅助（自 `lib.rs` 机械拆分）。
mod lower_expr;
mod lower_short;
/// Lowering 语句域：`Lower::lower_stmt`（自 `lib.rs` 机械拆分）。
mod lower_stmt;
mod stmt_print;
pub use keyword_tables::{
    load_keyword_tables, load_keyword_tables_from_image, load_keyword_tables_with_sizes,
    load_keyword_tables_with_sizes_and_fold, load_keyword_tables_with_sizes_from_image,
    load_keyword_tables_with_sizes_from_image_prefetched,
    load_keyword_tables_with_sizes_prefetched, read_use_erd_config,
    read_use_erd_config_with_diagnostics, ErdSourcePrefetch, KeywordFoldTables, KeywordLoadReport,
};
/// W10-ITEM：`VariableSize.csv` 磁盘装载（`VariableSizeLoader.load`）。
mod var_size;
pub use var_size::{load_variable_sizes, load_variable_sizes_with_status};
mod game_base;
pub use game_base::{load_config_map_with_diagnostics, load_game_base, load_game_base_with_status};
/// W28-R2-L3 r15：sizes + GameBase + 29 槽关键字表的单一运行期装载入口（Kotlin GameDataLoader.loadBase 组装侧）。
mod game_data_bundle;
pub use game_data_bundle::{
    load_game_data_bundle, load_game_data_bundle_from_image, GameDataBundle,
};
/// W28-R2-L3 r16：一次性 boot 装载门面（ProgramImage → lazy AdaptedImage → global plan → GameDataBundle）。
mod runtime_boot;
pub use runtime_boot::{RuntimeBoot, RuntimeBootError};
mod builder_tx;
#[cfg(test)]
mod eager_tx_tests;
/// W7-KEYWORD：GETNUM/GETNUMB/ERDNAME 端到端定向单测。
#[cfg(test)]
mod keyword_tests;
#[cfg(test)]
mod local_window_tests;
#[cfg(test)]
mod test_support;

use global_dims::build_global_plan;
pub use global_dims::{GlobalBinding, GlobalPlan};

/// W7-LAZY：按函数懒降级（boot 只建轻量元数据；函数体首次进入时降级并缓存）。
mod lazy;
pub use lazy::{LazyStats, LazyTimingStats};
/// Code-layer instruction disassembly.
pub mod disassembly;
/// 语义短名；旧波次路径别名见下。
pub use disassembly as disasm;
/// Named IR opcode constants wired to the generated opcode table by unit tests.
mod ir_op;
/// Private-variable owner resolution from typed body references.
mod private_owner;
mod site_build;
mod stmt_kind;
#[doc(hidden)]
pub use disassembly as w26_l3_disasm;
/// Legacy binary patch overlay chain and erbc stream probing.
#[cfg(test)]
pub mod legacy_patch;
#[cfg(test)]
#[doc(hidden)]
pub use legacy_patch as w28_l3_legacy_patch;
/// Program/module linking chain.
pub mod program_link;
#[doc(hidden)]
pub use program_link as w28_l3_program_link;
// [W28-R2-L3 r10] decoded Program 走 patch 池/跳转边界预检的薄 adapter（不接 AdaptedImage 主链）。
// 校验适配器不接主装载链，全 workspace 仅自身单测使用；保留测试覆盖但不发布为库 API。
#[cfg(test)]
pub mod decoded_validation;
pub(crate) use lower_driver::lower_program_inner;
// `lower_program` 严格包装仅测试模块经 `super::lower_program` 使用；非 test 构建不导出，
// 与拆分前它在 lib.rs 中仅测试引用、非 test 下报 dead_code 的口径一致。
#[cfg(test)]
pub(crate) use lower_driver::lower_program;

/// 静态变量下标上限（防构造巨型时钟/全局表；超限显式报错）。
const MAX_STATIC_INDEX: u32 = 65_535;
/// IR statement-marker opcode range, sourced from the generated cross-language table.
pub(crate) const STMT_MARKER_MIN: i32 = rusera_vm_tables::INTERNAL_COUNT as i32;
pub(crate) const STMT_MARKER_MAX: i32 = rusera_vm_tables::MAX_STATEMENT_OPCODE as i32;

#[inline]
pub(crate) fn is_stmt_marker_opcode(op: i32) -> bool {
    (STMT_MARKER_MIN..=STMT_MARKER_MAX).contains(&op)
}

/// 适配失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterError {
    /// 读取 erbc 文件失败。
    Io(String),
    /// `ProgramImage::open` 失败（meta / stmt.idx / 容器）。
    Load(String),
    /// `program::decode` 或 `Program::validate` 失败。
    Decode(String),
    /// `Program` 与 `ProgramImage` 对不上（同字节路径的防御性交叉校验）。
    ImageMismatch(String),
    /// erbc 合法但 M0 适配面不支持（显式，不近似）。
    Unsupported { pc: u32, what: String },
    /// erbc 不合法 / 自相矛盾（跳转出界、元数据缺失等）。
    Invalid { pc: u32, what: String },
    /// `ProgramBuilder::finish` 校验失败。
    Finish(String),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdapterError::Io(m) => write!(f, "io: {m}"),
            AdapterError::Load(m) => write!(f, "load: {m}"),
            AdapterError::Decode(m) => write!(f, "decode: {m}"),
            AdapterError::ImageMismatch(m) => write!(f, "image mismatch: {m}"),
            AdapterError::Unsupported { pc, what } => write!(f, "unsupported at pc {pc}: {what}"),
            AdapterError::Invalid { pc, what } => write!(f, "invalid at pc {pc}: {what}"),
            AdapterError::Finish(m) => write!(f, "finish: {m}"),
        }
    }
}

impl std::error::Error for AdapterError {}

/// 单函数形参表的交叉校验记录（`ProgramImage::functions()` 对 `Program::decoded()`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamNameCheck {
    /// 函数名（与 `functions()[i].name` 一致）。
    pub function: String,
    /// `FuncMeta::param_count()`（取声明 arity）。
    pub image_param_count: usize,
    /// `Program::decoded()` 侧按 arity 归一化的声明形参数。
    pub decoded_param_count: usize,
    /// 两侧一致的形参名（顺序保留）。
    pub param_names: Vec<String>,
}

/// 从 `ProgramImage` 适配时实际取用并交叉核对过的访问器摘要。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ImageCheckReport {
    /// `image.raw_bytes().len()`（打开路径实际取用的原始字节长度）。
    pub raw_bytes_len: usize,
    /// 逐函数形参名与声明形参数对拍结果（长度等于函数数）。
    pub functions: Vec<ParamNameCheck>,
    /// `image.call_args()` 与 `decoded().call_args` 一致的调用点条数。
    pub call_args_sites: usize,
    /// 上述调用点的实参总数。
    pub call_args_args: usize,
}

/// 适配期未能静态降级的 erbc 指令：在该 pc 放一条 fail-closed 哨兵语句（op 255）。
///
/// 这是显式的延迟缺口记录，不是“跳过”：执行流一旦落到该语句，exec 返回
/// `UnsupportedStatement`（`unsupported opcode 255 at <stmt>`），`AdaptedImage::deferred_gaps`
/// 给出 erbc pc ↔ exec 语句下标 ↔ 原因原文的对应关系。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredGap {
    /// erbc 指令 pc（适配期静态降级失败的位置）。
    pub pc: u32,
    /// 该 pc 对应的 exec 语句下标（落入即 `UnsupportedStatement`）。
    pub stmt: StmtIdx,
    /// 未映射原因原文。
    pub what: String,
}

impl DeferredGap {
    /// 构造一条 deferred gap。
    pub fn new(pc: u32, stmt: StmtIdx, what: impl Into<String>) -> Self {
        Self {
            pc,
            stmt,
            what: what.into(),
        }
    }
}

/// 适配后的可执行映像：`FlatImage` + 真实映像的观测统计。
#[derive(Clone, Debug)]
pub struct AdaptedImage {
    inner: FlatImage,
    entry_id: FnId,
    entry_name: String,
    mapped_bytes: u64,
    strings_bytes: u64,
    block_window_bytes: u64,
    block_blocks: u32,
    checks: ImageCheckReport,
    deferred: Vec<DeferredGap>,
    /// Typed neutral result of each deferred gap, parallel to `deferred`.
    gap_classes: Vec<GapNeutral>,
    /// `VARSIZE` 的用户变量声明尺寸台账（私有按函数索引 + 全局用户变量）。
    var_dims_table: VarDimsTable,
    /// 纯私有局部量帧初值与 CONST 写保护区间（按函数索引）。
    private_init: PrivateInitTable,
    /// Named `LOCAL`/`LOCALS` window per function (`lowering tbase`); read-only
    /// after construction. Slots from `tbase` onward are temps/dynamic privates.
    local_windows: Vec<u32>,
    /// W7-LAZY 运行期状态（`None` = eager 全量降级镜像）。
    lazy: Option<Box<lazy::LazyState>>,
}

impl PartialEq for AdaptedImage {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
            && self.entry_id == other.entry_id
            && self.entry_name == other.entry_name
            && self.mapped_bytes == other.mapped_bytes
            && self.strings_bytes == other.strings_bytes
            && self.block_window_bytes == other.block_window_bytes
            && self.block_blocks == other.block_blocks
            && self.checks == other.checks
            && self.deferred == other.deferred
            && self.gap_classes == other.gap_classes
            && self.var_dims_table == other.var_dims_table
            && self.private_init == other.private_init
            && self.local_windows == other.local_windows
            && match (&self.lazy, &other.lazy) {
                (None, None) => true,
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
    }
}

impl Eq for AdaptedImage {}

/// Single owner of the three-file erbc-out load and its typed error mapping.
fn open_program_image(dir: &Path, options: &LoadOptions) -> Result<ProgramImage, AdapterError> {
    ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        options,
    )
    .map_err(|error| match error {
        LoadError::Io(message) => AdapterError::Io(message),
        other => AdapterError::Load(other.to_string()),
    })
}

mod image_forward;
mod image_lifecycle;

mod entrypoint;
pub use entrypoint::{
    console_event_lines, run_entry, run_entry_id, run_entry_id_typed, run_entry_typed,
    RunEntryError,
};
pub(crate) use entrypoint::{deferred_gap_info, verify_against_image};

// ============================== 共享 lowering 接口 ==============================

mod lower_support;
pub(crate) use lower_support::*;
mod params;
pub(crate) use params::*;
mod lower_plan;
pub(crate) use lower_plan::{plan_lowering, LowerProgramPlan};

/// w7-lazy: Lower sink abstraction. Full path writes ProgramBuilder; lazy path appends
/// directly into an existing FlatImage (append-only, continuous index space).
pub trait LowerSink {
    fn add_dyn_var_ref(
        &mut self,
        base_kind: u8,
        base_slot: u32,
        dims: &[u32],
        args: &[ExprIdx],
    ) -> u32;
    fn add_sys_ref(&mut self, name: &str, indices: &[ExprIdx]) -> u32;
    fn int_const(&mut self, v: i64) -> ExprIdx;
    fn str_const(&mut self, s: &str) -> ExprIdx;
    fn var_expr(&mut self, var: VarRef) -> ExprIdx;
    fn binary(&mut self, kind: u8, a: ExprIdx, b: ExprIdx) -> ExprIdx;
    fn unary(&mut self, kind: u8, a: ExprIdx) -> ExprIdx;
    fn float_const(&mut self, v: f64) -> ExprIdx;
    fn ternary(&mut self, cond: ExprIdx, t: ExprIdx, f: ExprIdx) -> ExprIdx;
    fn add_func_call(&mut self, name: &str, args: &[ExprIdx]) -> ExprIdx;
    fn push_string(&mut self, s: &str) -> u32;
    fn add_form_expr(&mut self, pieces: &[FormExprPiece]) -> ExprIdx;
    fn template_form(&mut self, template: &str, placeholder_exprs: &[ExprIdx]) -> FormIdx;
    fn set_array_val_count(&self) -> u32;
    fn push_set_array_val(&mut self, e: ExprIdx) -> u32;
    fn add_set_array_rec(&mut self, rec: SetArrayRec) -> u32;
    fn add_varset_rec(&mut self, rec: VarSetRec) -> u32;
    fn literal_form(&mut self, text: &str) -> FormIdx;
    fn add_call_arg_spec(&mut self, spec: CallArgSpec) -> u32;
    /// 通用 `ExprRec{kind,a,b}` 发射（W9-REF：`EXPR_REF_ARG` 的 `a` = 变量名字符串池 id）。
    fn add_expr(&mut self, kind: u8, a: u32, b: u32) -> ExprIdx;
    /// W17-L4：`KeywordIndexArg`（`变量名:关键字` 字符串下标）编码发射：`var_name` 入串池，
    /// `dim` 与关键字表达式下标进 `expr_const`，产出 `EXPR_KEYWORD_INDEX` 表达式。
    /// exec 求值见 `rusera-vm-exec/src/expr.rs::eval_keyword_index_arg`。
    fn keyword_index_arg(&mut self, var_name: &str, dim: i32, keyword: ExprIdx) -> ExprIdx;
    fn add_stmt(&mut self, op: u8, site: Site) -> StmtIdx;
    fn push_global_int_init(&mut self, idx: u32, value: i64);
    fn push_global_str_init(&mut self, idx: u32, value: String);
    fn push_savevar_name(&mut self, name: String) -> u32;
    fn push_func_local_int_init(&mut self, fn_id: u32, slot: u32, value: i64);
    fn push_func_local_str_init(&mut self, fn_id: u32, slot: u32, sid: u32);
    fn add_split_rec(&mut self, rec: SplitRec) -> u32;
    /// [rall-l4] `Site::W21L4` 变长实参侧表（与 exec 的 `FlatImage::push_w21l4_args` 同语义）。
    fn push_w21l4_args(&mut self, args: &[ExprIdx]) -> u32;
    /// [rall-l4] `Site::W21L4` 命中标志目标侧表。
    fn push_w21l4_num_dst(&mut self, dst: Option<rusera_vm_exec::VarRef>) -> u32;
}
macro_rules! lower_sink_impl {
    ($ty:ty) => {
        impl LowerSink for $ty {
            fn add_dyn_var_ref(
                &mut self,
                base_kind: u8,
                base_slot: u32,
                dims: &[u32],
                args: &[ExprIdx],
            ) -> u32 {
                <$ty>::add_dyn_var_ref(self, base_kind, base_slot, dims, args)
            }
            fn add_sys_ref(&mut self, name: &str, indices: &[ExprIdx]) -> u32 {
                <$ty>::add_sys_ref(self, name, indices)
            }
            fn int_const(&mut self, v: i64) -> ExprIdx {
                <$ty>::int_const(self, v)
            }
            fn str_const(&mut self, s: &str) -> ExprIdx {
                <$ty>::str_const(self, s)
            }
            fn var_expr(&mut self, var: VarRef) -> ExprIdx {
                <$ty>::var_expr(self, var)
            }
            fn binary(&mut self, kind: u8, a: ExprIdx, b: ExprIdx) -> ExprIdx {
                <$ty>::binary(self, kind, a, b)
            }
            fn unary(&mut self, kind: u8, a: ExprIdx) -> ExprIdx {
                <$ty>::unary(self, kind, a)
            }
            fn float_const(&mut self, v: f64) -> ExprIdx {
                <$ty>::float_const(self, v)
            }
            fn ternary(&mut self, cond: ExprIdx, t: ExprIdx, f: ExprIdx) -> ExprIdx {
                <$ty>::ternary(self, cond, t, f)
            }
            fn add_func_call(&mut self, name: &str, args: &[ExprIdx]) -> ExprIdx {
                <$ty>::add_func_call(self, name, args)
            }
            fn push_string(&mut self, s: &str) -> u32 {
                <$ty>::push_string(self, s)
            }
            fn add_form_expr(&mut self, pieces: &[FormExprPiece]) -> ExprIdx {
                <$ty>::add_form_expr(self, pieces)
            }
            fn template_form(&mut self, template: &str, placeholder_exprs: &[ExprIdx]) -> FormIdx {
                <$ty>::template_form(self, template, placeholder_exprs)
            }
            fn set_array_val_count(&self) -> u32 {
                <$ty>::set_array_val_count(self)
            }
            fn push_set_array_val(&mut self, e: ExprIdx) -> u32 {
                <$ty>::push_set_array_val(self, e)
            }
            fn add_set_array_rec(&mut self, rec: SetArrayRec) -> u32 {
                <$ty>::add_set_array_rec(self, rec)
            }
            fn add_varset_rec(&mut self, rec: VarSetRec) -> u32 {
                <$ty>::add_varset_rec(self, rec)
            }
            fn literal_form(&mut self, text: &str) -> FormIdx {
                <$ty>::literal_form(self, text)
            }
            fn add_call_arg_spec(&mut self, spec: CallArgSpec) -> u32 {
                <$ty>::add_call_arg_spec(self, spec)
            }
            fn add_expr(&mut self, kind: u8, a: u32, b: u32) -> ExprIdx {
                <$ty>::add_expr(self, kind, a, b)
            }
            fn keyword_index_arg(&mut self, var_name: &str, dim: i32, keyword: ExprIdx) -> ExprIdx {
                <$ty>::keyword_index(self, var_name, dim as u32, keyword)
            }
            fn add_stmt(&mut self, op: u8, site: Site) -> StmtIdx {
                <$ty>::add_stmt(self, op, site)
            }
            fn push_global_int_init(&mut self, idx: u32, value: i64) {
                <$ty>::push_global_int_init(self, idx, value)
            }
            fn push_global_str_init(&mut self, idx: u32, value: String) {
                <$ty>::push_global_str_init(self, idx, value)
            }
            fn push_savevar_name(&mut self, name: String) -> u32 {
                <$ty>::push_savevar_name(self, name)
            }
            fn push_func_local_int_init(&mut self, fn_id: u32, slot: u32, value: i64) {
                <$ty>::push_func_local_int_init(self, fn_id, slot, value)
            }
            fn push_func_local_str_init(&mut self, fn_id: u32, slot: u32, sid: u32) {
                <$ty>::push_func_local_str_init(self, fn_id, slot, sid)
            }
            fn add_split_rec(&mut self, rec: SplitRec) -> u32 {
                <$ty>::add_split_rec(self, rec)
            }
            fn push_w21l4_args(&mut self, args: &[ExprIdx]) -> u32 {
                <$ty>::push_w21l4_args(self, args)
            }
            fn push_w21l4_num_dst(&mut self, dst: Option<rusera_vm_exec::VarRef>) -> u32 {
                <$ty>::push_w21l4_num_dst(self, dst)
            }
        }
    };
}
lower_sink_impl!(ProgramBuilder);
lower_sink_impl!(FlatImage);
/// 段 3 局部串表访问视图：常驻 `&[String]`（内存/owned 路径）或零拷贝 mmap（磁盘 erbc 路径）。
#[derive(Clone, Copy)]
pub(crate) enum StrLookup<'a> {
    Slice(&'a [String]),
    Mapped(&'a rusera_vm_ir::MappedStmtPool),
}

impl<'a> StrLookup<'a> {
    #[inline]
    pub(crate) fn get(self, id: usize) -> Option<&'a str> {
        match self {
            StrLookup::Slice(s) => s.get(id).map(String::as_str),
            StrLookup::Mapped(m) => m.get_str(id),
        }
    }
}

/// 取某 erbc pc 对应源语句的声明行（仅语句池标记指令）；0 行表示合成/未知，不写入镜像。
/// 一个源语句降级成多条 flat 语句时全部继承同一源码行。
fn source_line_at(
    code: &[rusera_vm_ir::program::Inst],
    stmts: StmtLookup<'_>,
    pc: u32,
) -> Option<i32> {
    let inst = code.get(pc as usize)?;
    if !is_stmt_marker_opcode(inst.op) || inst.a < 0 {
        return None;
    }
    let line = stmts.get(inst.a as u32)?.line;
    (line != 0).then_some(line)
}

/// 段 3 语句记录访问视图：常驻池切片，或当前函数区间内按需解码、降完即弃的临时切片。
#[derive(Clone, Copy)]
pub(crate) enum StmtLookup<'a> {
    Pool(&'a [rusera_vm_ir::program::Stmt]),
    /// `(语句池下标, Stmt)` 升序去重列表 + 语句池总条数（报错文案用）。
    Local {
        sorted: &'a [(u32, rusera_vm_ir::program::Stmt)],
        total: usize,
    },
    Absent,
}

impl<'a> StmtLookup<'a> {
    #[inline]
    pub(crate) fn get(self, pool_idx: u32) -> Option<&'a rusera_vm_ir::program::Stmt> {
        match self {
            StmtLookup::Pool(s) => s.get(pool_idx as usize),
            StmtLookup::Local { sorted, .. } => sorted
                .binary_search_by_key(&pool_idx, |(k, _)| *k)
                .ok()
                .map(|pos| &sorted[pos].1),
            StmtLookup::Absent => None,
        }
    }

    pub(crate) fn total_len(self) -> usize {
        match self {
            StmtLookup::Pool(s) => s.len(),
            StmtLookup::Local { total, .. } => total,
            StmtLookup::Absent => 0,
        }
    }
}

/// 被降级的不可变程序/语句/表达式视图与代码布局（全部借用，零拷贝）。
struct LowerCode<'a> {
    prog: &'a Program<'a>,
    call_args: &'a [program::CallSite<'a>],
    epool: ExprLookup<'a>,
    sarena: ExprLookup<'a>,
    sstr: StrLookup<'a>,
    stmts: StmtLookup<'a>,
    code_len: u32,
    pc_owner: &'a [u32],
}

/// 共享规划器产出的帧/全局槽位、私有布局、形参摘要与名字索引视图。
struct LowerPlanView<'a> {
    tbase: u32,
    result_slots: u32,
    count_base: u32,
    count_slots: u32,
    private: &'a PrivatePlan,
    fn_params: &'a [FuncParamSummary],
    /// 函数名 ASCII 大写 → 最小函数下标（构建一次，FuncCall 热路径 O(1)）。
    /// 与旧 `iter().position(eq_ignore_ascii_case)` 保持同一「声明序首个」裁决。
    func_by_upper: &'a HashMap<String, usize>,
    /// A2：命名系统变量名（大写）→ 类型。来源 `rusera_vm_store::named_system_defs()`
    /// （跨语言表只导出不手抄：`VariableStore.kt:2400-2700` 的命名系统变量表）。
    sys_names: &'a HashMap<String, VarType>,
    /// ERH 全局 `#DIM` 计划（`program.meta` 的 `global-dims` 段解析）。
    globals: &'a GlobalPlan,
    /// 全局用户在全局 INT 槽位区的起点（静态私有 INT 之后）。
    global_int_base: u32,
    /// 全局用户在全局 STR 槽位区的起点（静态私有 STR 之后）。
    global_str_base: u32,
    /// 进程级 REAL 桶中静态私有 REAL 的显式起点（用户 REAL 保留槽数之后）。
    private_static_real_base: u32,
}

/// 降级期发射目标（eager=`ProgramBuilder`，lazy=追加中的 `FlatImage`）。
struct LowerEmit<'b, B: LowerSink> {
    b: &'b mut B,
}

/// 单次降级的可变瞬态（目前仅表达式递归深度护栏）。
struct LowerState {
    /// 表达式降级递归深度（恶意/畸形 AST 的深度上限，防栈溢出）。
    expr_depth: usize,
}

struct Lower<'a, 'b, B: LowerSink> {
    code: LowerCode<'a>,
    plan: LowerPlanView<'a>,
    emit: LowerEmit<'b, B>,
    state: LowerState,
}

/// 构建函数名大写索引（保留声明序首个，等价旧 `position(eq_ignore_ascii_case)`）。
fn function_index_by_upper(prog: &Program<'_>) -> HashMap<String, usize> {
    let mut index = HashMap::with_capacity(prog.functions.len());
    for (fi, f) in prog.functions.iter().enumerate() {
        index.entry(f.name.to_ascii_uppercase()).or_insert(fi);
    }
    index
}

/// 槽位基址 + 相对下标的统一溢出检查（lowering 期失败携带 pc 与所属域）。
fn checked_slot_add(base: u32, offset: u32, pc: u32, domain: &str) -> Result<u32, AdapterError> {
    base.checked_add(offset)
        .ok_or_else(|| AdapterError::Invalid {
            pc,
            what: format!("{domain} slot overflow: base={base} offset={offset}"),
        })
}

fn invalid<T>(pc: u32, what: impl Into<String>) -> Result<T, AdapterError> {
    Err(AdapterError::Invalid {
        pc,
        what: what.into(),
    })
}

fn unsupported<T>(pc: u32, what: impl Into<String>) -> Result<T, AdapterError> {
    Err(AdapterError::Unsupported {
        pc,
        what: what.into(),
    })
}

/// 便捷函数：直接创建一个 `KernelExec<AdaptedImage>`。
pub fn kernel_from_dir(dir: &Path) -> Result<KernelExec<AdaptedImage>, AdapterError> {
    let image = AdaptedImage::open(dir)?;
    Ok(KernelExec::new(image, rusera_vm_exec::ExecConfig::default()))
}

/// 返回默认 fixture 根（`workspace-android/fixtures`）：`CARGO_MANIFEST_DIR/../../fixtures`。
pub fn default_fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
