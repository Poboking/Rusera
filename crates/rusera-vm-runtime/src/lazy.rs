//! W7-LAZY：按函数懒降级（W6 设计 `docs/agent/RECON-W6-LAZY.md`）。
//!
//! - boot（`boot_lazy`）只做轻量元数据：函数表、形参/缺省值、私有/全局计划、命名变量表、
//!   系统变量名表与每函数 pc 区间；**不再**一次性 `lower_pc` 全 12 万函数。
//! - `FlatImage` 仍是 append-only：每个函数的语句窗口在首次进入时整段追加到表尾，函数表
//!   `entry/end` 只在降级成功后发布（`FlatImage::set_func_window`）。失败的降级 `rollback`
//!   到 `FlatImage::checkpoint`，不污染 `StmtIdx` 空间。
//! - `ensure_function(fn_id)` 幂等：`Lowered` 直接返回；`Failed` 重放同一错误；`Unlowered`
//!   降级一次并缓存。exec 在 `push_callee` / `push_callee_typed` 注入 `prepare_function` 钩子。
//! - 函数体内的跳转目标必须落在本函数 `[entry_pc, end_pc)`（`== end_pc` 映射到本函数末尾
//!   的兜底 `RETURN 0` 哨兵）；跨函数跳转在该函数首次降级时 fail-closed 返回
//!   `PrepareError`（eager 路径按全程序 `base` 表物化，靠函数表重叠检查拒绝重叠函数，
//!   正常 erbc 由编译器保证函数内跳转）。
//! - 已知语义差异（TODO(verify)）：`AdapterError::Invalid` 类错误从 boot 推迟到首次调用该
//!   函数时（`PrepareError`）；非入口函数末尾若在 erbc 层没有显式 RETURN，eager 会落到
//!   下一函数/全局哨兵，这里落入本函数哨兵 `RETURN 0`（编译器为每函数生成 RETURN 的前提下
//!   无差）。

use std::collections::HashMap;
use std::time::Instant;

use rusera_vm_exec::{FlatStmtSource, GapNeutral, PrepareError};

use super::lower_driver::prepare_data_sections;
use crate::checked_slot_add;
use crate::global_static_reset_layout;
use crate::invalid;
use crate::plan_lowering;
use crate::program;
use crate::register_private_defaults;
use crate::source_line_at;
use crate::summarize_func_params;
use crate::unsupported;
use crate::AdapterError;
use crate::BootMeta;
use crate::DeferredGap;
use crate::ExprNode;
use crate::FlatImage;
use crate::FnId;
use crate::FuncMeta;
use crate::FuncParamSummary;
use crate::GlobalPlan;
use crate::Lower;
use crate::LowerCode;
use crate::LowerEmit;
use crate::LowerPlanView;
use crate::LowerProgramPlan;
use crate::LowerState;
use crate::NamedVar;
use crate::NamedVarLookup;
use crate::NamedVarTable;
use crate::PendingSite;
use crate::PendingStmt;
use crate::PrivateInitTable;
use crate::PrivatePlan;
use crate::PrivateSlot;
use crate::Program;
use crate::ProgramBuilder;
use crate::Site;
use crate::StmtIdx;
use crate::StmtLookup;
use crate::StrLookup;
use crate::VarDimsTable;
use crate::VarType;
use crate::NO_EXPR;
use crate::OP_GAP;
use crate::OP_RETURN;
use crate::VAR_GLOBAL_INT;
use crate::VAR_GLOBAL_STR;
use crate::VAR_LOCAL_INT;
use crate::VAR_LOCAL_STR;

/// W17-L4：按失败 IR 指令的 opcode 类型化 gap 的中性结果。
///
/// 不读取错误文案。调用类指令在调用返回位失败；纯求值指令在表达式结果位失败；
/// 其余（含落入 `OP_GAP` 的整条语句 marker）是语句位。参数入口哨兵由 `ensure`
/// 明确覆盖为 `Statement`，不会把碰巧位于 `_CALL` pc 的函数入口误判为调用返回位。
pub(crate) fn gap_class_for_opcode(op: i32) -> GapNeutral {
    use crate::ir_op;
    match op {
        ir_op::CALL | ir_op::CALL_BY_NAME | ir_op::CALL_STR | ir_op::RETS => GapNeutral::CallReturn,
        ir_op::EVAL_INT | ir_op::EVAL_STR | ir_op::EVAL_INT_JZ => GapNeutral::ExprResult,
        _ => GapNeutral::Statement,
    }
}

/// 单函数降级槽位状态（`LazyState::slots[fn_id]`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FnSlot {
    /// 尚未降级：`FuncMeta.entry == end == 0`。
    Unlowered,
    /// 已降级并发布语句窗口 `[entry, end)`（含末尾兜底 `RETURN` 哨兵）。
    Lowered {
        entry: StmtIdx,
        end: StmtIdx,
        gap_count: u32,
    },
    /// 首次降级失败：后续调用重放同一错误（不重复尝试、不重复回滚）。
    Failed { erbc_pc: u32, what: String },
}

/// 懒降级的运行期计数（`AdaptedImage::lazy_stats` 返回）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LazyStats {
    /// 已成功降级（含单条 gap 哨兵）的函数数。
    pub lowered_functions: u32,
    /// 首次降级失败被缓存的函数数。
    pub failed_functions: u32,
    /// 已追加进 `FlatImage` 的语句数（含哨兵）。
    pub lowered_statements: u32,
    /// 已记录的 `DeferredGap` 条数。
    pub deferred_gaps: u32,
}

/// 懒降级独立计时快照（`AdaptedImage::lazy_timing_stats` 返回）；不参与语义状态相等。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LazyTimingStats {
    /// 各函数成功 `lower_pc` 累计降级耗时（纳秒）。
    pub total_lower_ns: u128,
    pub stmt_decode_ns: u128,
    pub stmt_arena_ns: u128,
    pub expr_arena_ns: u128,
    pub prepare_ns: u128,
    pub emit_ns: u128,
}

/// 懒降级运行期状态：boot 期产出的轻量元数据 + 每函数状态槽。
#[derive(Clone, Debug)]
pub(crate) struct LazyState {
    pub(crate) prog: Program<'static>,
    pub(crate) call_args: Vec<program::CallSite<'static>>,
    pub(crate) entries: Vec<u32>,
    pub(crate) ends: Vec<u32>,
    pub(crate) pc_owner: Vec<u32>,
    pub(crate) code_len: u32,
    pub(crate) tbase: u32,
    pub(crate) result_slots: u32,
    pub(crate) count_base: u32,
    pub(crate) count_slots: u32,
    pub(crate) private: PrivatePlan,
    pub(crate) fn_params: Vec<FuncParamSummary>,
    /// 函数名大写索引（声明序首项）；懒降级每个 FuncCall 不再扫整张函数表。
    pub(crate) func_by_upper: crate::lower_support::FnUpperIndex,
    pub(crate) sys_names: HashMap<String, VarType>,
    pub(crate) globals: GlobalPlan,
    pub(crate) global_int_base: u32,
    pub(crate) global_str_base: u32,
    pub(crate) slots: Vec<FnSlot>,
    pub(crate) stats: LazyStats,
    pub(crate) timing: LazyTimingStats,
    /// 磁盘 erbc 零拷贝段 3 映射池：Some 时 `prog.stmts` 为壳（不含 `stmts`/`strings`）。
    pub(crate) mapped: Option<std::sync::Arc<rusera_vm_ir::MappedStmtPool>>,
    /// 段 2 表达式节点只读池：Some 时 `prog.exprs.nodes` 为空壳，按根号局部解码。
    pub(crate) mapped_expr: Option<std::sync::Arc<rusera_vm_ir::MappedExprPool>>,
}

impl PartialEq for LazyState {
    fn eq(&self, other: &Self) -> bool {
        self.prog == other.prog
            && self.call_args == other.call_args
            && self.entries == other.entries
            && self.ends == other.ends
            && self.pc_owner == other.pc_owner
            && self.code_len == other.code_len
            && self.tbase == other.tbase
            && self.result_slots == other.result_slots
            && self.count_base == other.count_base
            && self.count_slots == other.count_slots
            && self.private == other.private
            && self.fn_params == other.fn_params
            && self.func_by_upper == other.func_by_upper
            && self.sys_names == other.sys_names
            && self.globals == other.globals
            && self.global_int_base == other.global_int_base
            && self.global_str_base == other.global_str_base
            && self.slots == other.slots
            && self.mapped == other.mapped
            && self.mapped_expr == other.mapped_expr
            // timing 独立存放且不参与相等：两次独立装载的耗时必然不同，语义状态一致即相等。
            && self.stats.lowered_functions == other.stats.lowered_functions
            && self.stats.failed_functions == other.stats.failed_functions
            && self.stats.lowered_statements == other.stats.lowered_statements
            && self.stats.deferred_gaps == other.stats.deferred_gaps
    }
}

impl Eq for LazyState {}

/// `boot_lazy` 产物：可直接装进 `AdaptedImage`。
pub(crate) struct LazyBoot {
    pub(crate) inner: FlatImage,
    pub(crate) deferred: Vec<DeferredGap>,
    pub(crate) var_dims: VarDimsTable,
    pub(crate) private_init: PrivateInitTable,
    pub(crate) lazy: LazyState,
}

#[derive(Clone, Copy)]
struct FunctionCodeView<'a> {
    epool: crate::ExprLookup<'a>,
    sarena: crate::ExprLookup<'a>,
    sstr: StrLookup<'a>,
    stmts: StmtLookup<'a>,
}

/// lower_body 第二阶段纯规划结果；全 owned，随后原样交给第三阶段发射。
struct PreparedBody {
    pending: Vec<Vec<PendingStmt>>,
    gap_by_idx: HashMap<u32, String>,
    sections: HashMap<(u32, usize), Vec<Vec<rusera_vm_exec::DataItem>>>,
    base: Vec<u32>,
    sentinel_idx: StmtIdx,
}

/// 第三阶段唯一的可变输出借用组；避免发射 helper 继续膨胀位置参数。
struct BodyEmitTarget<'a> {
    image: &'a mut FlatImage,
    deferred: &'a mut Vec<DeferredGap>,
}

#[derive(Default)]
struct LowerPhaseAcc {
    stmt_decode: u64,
    stmt_arena: u64,
    expr_arena: u64,
    prepare: u64,
    emit: u64,
}

impl LazyState {
    fn err<T>(erbc_pc: u32, what: impl Into<String>) -> Result<T, PrepareError> {
        Err(PrepareError {
            erbc_pc,
            what: what.into(),
        })
    }

    /// 函数体整体降级：只编排「视图 → 批次规划 → 物质化发射」，各阶段独立可测。
    fn lower_body(
        &self,
        fn_id: FnId,
        fi: usize,
        ep: u32,
        end_pc: u32,
        stmt_base: StmtIdx,
        image: &mut FlatImage,
        deferred: &mut Vec<DeferredGap>,
        phases: &mut LowerPhaseAcc,
    ) -> Result<(StmtIdx, u32), PrepareError> {
        let n = (end_pc - ep) as usize;
        if n == 0 {
            return Self::err(
                ep,
                format!(
                    "function[{}] has empty body range [{ep}, {end_pc})",
                    self.prog.functions[fi].name
                ),
            );
        }
        let prog = &self.prog;
        let mapped_ref = self.mapped.as_deref();
        // 仅 mmap 路径需要：按本函数 [ep,end_pc) 的 statement marker 解码本函数语句池窗口；
        // owned/内存路径直接借用 prog.stmts，零解码零拷贝。
        let __p = Instant::now();
        let local_stmts = self.decode_local_stmts(ep, end_pc)?;
        phases.stmt_decode += __p.elapsed().as_nanos() as u64;
        // 极简壳下段 3 节点不常驻：按本函数语句引用的根节点局部解码（子节点递归），
        // 降级结束后随 local_arena 释放，不再常驻 1.13M 节点（~200 MB）。
        let __p = Instant::now();
        let local_arena = match mapped_ref {
            Some(m) => Some(crate::StmtNodeArena::build(m, &local_stmts).map_err(|e| {
                PrepareError { erbc_pc: ep, what: e }
            })?),
            None => None,
        };
        phases.stmt_arena += __p.elapsed().as_nanos() as u64;
        // 段 2 表达式节点同样不常驻：仅按本函数指令引用的 `_EVAL_*` 根号局部解码。
        let __p = Instant::now();
        let local_epool_arena = match self.mapped_expr.as_deref() {
            Some(me) => {
                let mut roots: Vec<u32> = Vec::new();
                if let Some(ep_) = prog.exprs.as_ref() {
                    for pc in ep..end_pc {
                        let ins = &prog.code[pc as usize];
                        let op = ins.op;
                        let a = ins.a;
                        if matches!(
                            op,
                            crate::ir_op::EVAL_INT
                                | crate::ir_op::EVAL_STR
                                | crate::ir_op::EVAL_INT_JZ
                        ) && a >= 0
                        {
                            if let Some(&node) = ep_.roots.get(a as usize) {
                                roots.push(node);
                            }
                        }
                    }
                }
                Some(
                    crate::StmtNodeArena::build_expr(me, &roots).map_err(|e| PrepareError {
                        erbc_pc: ep,
                        what: e,
                    })?,
                )
            }
            None => None,
        };
        phases.expr_arena += __p.elapsed().as_nanos() as u64;
        let epool: crate::ExprLookup<'_> = match &local_epool_arena {
            Some(a) => crate::ExprLookup::Local(a),
            None => match prog.exprs.as_ref() {
                Some(ep_) => crate::ExprLookup::Slice(ep_.nodes.as_slice()),
                None => crate::ExprLookup::Absent,
            },
        };
        let (sarena, sstr): (crate::ExprLookup<'_>, StrLookup<'_>) = match prog.stmts.as_ref() {
            Some(sp) => (
                match &local_arena {
                    Some(a) => crate::ExprLookup::Local(a),
                    None => crate::ExprLookup::Slice(sp.nodes.as_slice()),
                },
                match mapped_ref {
                    Some(m) => StrLookup::Mapped(m),
                    None => StrLookup::Slice(sp.strings.as_slice()),
                },
            ),
            None => (crate::ExprLookup::Absent, StrLookup::Slice(&[])),
        };
        let stmts_view = match mapped_ref {
            Some(m) => StmtLookup::Local {
                sorted: &local_stmts,
                total: m.stmt_count() as usize,
            },
            None => match prog.stmts.as_ref() {
                Some(sp) => StmtLookup::Pool(sp.stmts.as_slice()),
                None => StmtLookup::Absent,
            },
        };
        let view = FunctionCodeView {
            epool,
            sarena,
            sstr,
            stmts: stmts_view,
        };
        let __p = Instant::now();
        let prepared = self.prepare_body_batch(ep, end_pc, stmt_base, view, image)?;
        phases.prepare += __p.elapsed().as_nanos() as u64;
        let mut target = BodyEmitTarget { image, deferred };
        let __p = Instant::now();
        let (window_end, gap_count) =
            self.emit_body_window(fi, ep, end_pc, view, prepared, &mut target)?;
        phases.emit += __p.elapsed().as_nanos() as u64;
        let _ = fn_id;
        Ok((window_end, gap_count))
    }

    /// mmap 按需局部解码；owned 路径返回空向量，不触碰语句池。
    fn decode_local_stmts(
        &self,
        ep: u32,
        end_pc: u32,
    ) -> Result<Vec<(u32, rusera_vm_ir::program::Stmt)>, PrepareError> {
        let Some(m) = self.mapped.as_deref() else {
            return Ok(Vec::new());
        };
        let n = (end_pc - ep) as usize;
        let mut idxs: Vec<u32> = Vec::with_capacity(n);
        for pc in ep..end_pc {
            let ins = &self.prog.code[pc as usize];
            if crate::is_stmt_marker_opcode(ins.op) && ins.a >= 0 {
                idxs.push(ins.a as u32);
            }
        }
        idxs.sort_unstable();
        idxs.dedup();
        decode_mapped_stmts_local(m, &idxs).map_err(|e| PrepareError {
            erbc_pc: ep,
            what: e,
        })
    }

    /// 第二阶段：只做纯 lowering 与静态数据节/base 计算，不向镜像发射任何语句。
    fn prepare_body_batch(
        &self,
        ep: u32,
        end_pc: u32,
        stmt_base: StmtIdx,
        view: FunctionCodeView<'_>,
        image: &mut FlatImage,
    ) -> Result<PreparedBody, PrepareError> {
        let n = (end_pc - ep) as usize;
        let prog = &self.prog;
        let mut pending: Vec<Vec<PendingStmt>> = Vec::with_capacity(n);
        let mut gap_by_idx: HashMap<u32, String> = HashMap::new();
        for pc in ep..end_pc {
            let mut lower = Lower {
                code: LowerCode {
                    prog,
                    call_args: &self.call_args,
                    epool: view.epool,
                    sarena: view.sarena,
                    sstr: view.sstr,
                    stmts: view.stmts,
                    code_len: self.code_len,
                    pc_owner: &self.pc_owner,
                },
                plan: LowerPlanView {
                    tbase: self.tbase,
                    result_slots: self.result_slots,
                    count_base: self.count_base,
                    count_slots: self.count_slots,
                    private: &self.private,
                    fn_params: &self.fn_params,
                    func_by_upper: &self.func_by_upper,
                    sys_names: &self.sys_names,
                    globals: &self.globals,
                    global_int_base: self.global_int_base,
                    global_str_base: self.global_str_base,
                    private_static_real_base: self.private.static_real_base,
                },
                emit: LowerEmit { b: &mut *image },
                state: LowerState { expr_depth: 0 },
            };
            match lower.lower_pc(pc as usize) {
                Ok(stmts) => pending.push(stmts),
                Err(AdapterError::Unsupported { what, .. }) => {
                    gap_by_idx.insert(pc, what);
                    pending.push(vec![PendingStmt {
                        op: OP_GAP,
                        site: PendingSite::None,
                    }]);
                }
                Err(e) => return Self::err(pc, e.to_string()),
            }
        }
        // W29：收集本函数 PRINTDATA/STRDATA 静态数据节（数据行落 NOP），挂到 consumer 语句上。
        let mut sections: HashMap<(u32, usize), Vec<Vec<rusera_vm_exec::DataItem>>> = HashMap::new();
        for sec in prepare_data_sections(&prog.code, view.stmts, view.sstr, ep, 0, n, &mut pending)
        {
            sections.insert((sec.pc, sec.pos), sec.groups);
        }
        // 每 pc 的绝对起始语句下标（`base[k]` 对应 erbc pc `ep + k`）。
        let mut base: Vec<u32> = vec![stmt_base; n + 1];
        let mut total: u64 = 0;
        for k in 0..n {
            total += pending[k].len() as u64;
            let abs = u64::from(stmt_base) + total;
            if abs > u64::from(u32::MAX) {
                return Self::err(ep + k as u32, "exec statement count overflow");
            }
            base[k + 1] = abs as u32;
        }
        let sentinel_idx = base[n];
        Ok(PreparedBody {
            pending,
            gap_by_idx,
            sections,
            base,
            sentinel_idx,
        })
    }

    /// 第三阶段：把已规划的批次物质化为 exec 语句，登记源行/等待规格/数据节/deferred gap，
    /// 追加函数 RETURN 0 哨兵并核对 base/sentinel 连续下标不漂移。
    fn emit_body_window(
        &self,
        fi: usize,
        ep: u32,
        end_pc: u32,
        view: FunctionCodeView<'_>,
        prepared: PreparedBody,
        target: &mut BodyEmitTarget<'_>,
    ) -> Result<(StmtIdx, u32), PrepareError> {
        let prog = &self.prog;
        let image = &mut *target.image;
        let deferred = &mut *target.deferred;
        let PreparedBody {
            pending,
            mut gap_by_idx,
            mut sections,
            base,
            sentinel_idx,
        } = prepared;
        let stmt_base = base[0];
        let resolve_target = |target: u32, cur_pc: u32| -> Result<StmtIdx, PrepareError> {
            if target < ep || target > end_pc {
                return Err(PrepareError {
                    erbc_pc: cur_pc,
                    what: format!(
                        "jump target pc {target} escapes function `{}` body [{ep}, {end_pc}) (cross-function jump needs eager lowering)",
                        prog.functions[fi].name
                    ),
                });
            }
            Ok(base[(target - ep) as usize])
        };
        let mut emitted: u32 = 0;
        let mut gap_count: u32 = 0;
        for (k, pcu) in (ep..end_pc).enumerate() {
            let gap_what = gap_by_idx.remove(&pcu);
            for (j, ps) in pending[k].iter().enumerate() {
                let site = crate::site_build::materialize_site(
                    &ps.site,
                    image,
                    pcu,
                    |target| resolve_target(target, pcu),
                    |pc, what| PrepareError {
                        erbc_pc: pc,
                        what: what.into(),
                    },
                )?;
                let idx = image.add_stmt(ps.op, site);
                let expected = stmt_base + emitted;
                if idx != expected {
                    return Self::err(
                        pcu,
                        format!("exec statement index drift: got {idx}, expected {expected}"),
                    );
                }
                image.set_stmt_erbc_pc(idx, pcu);
                if let Some(line) = source_line_at(&prog.code, view.stmts, pcu) {
                    image.set_stmt_source_line(idx, line);
                }
                if let PendingSite::WaitInput { spec: Some(spec) } = &ps.site {
                    image.set_wait_spec(idx, spec.clone());
                }
                if let Some(groups) = sections.remove(&(pcu, j)) {
                    image.add_data_section(idx, groups);
                }
                if let Some(what) = gap_what.as_ref() {
                    deferred.push(DeferredGap::new(pcu, idx, what.clone()));
                    gap_count += 1;
                }
                emitted += 1;
            }
        }
        // 函数末尾 RETURN 0 哨兵：target==end_pc 与自然落空都落这里，不跨函数窗口。
        let sentinel = image.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        let expected = stmt_base + emitted;
        if sentinel != expected {
            return Self::err(
                end_pc,
                format!("sentinel index drift: got {sentinel}, expected {expected}"),
            );
        }
        let window_end = sentinel + 1;
        if window_end != sentinel_idx + 1 {
            return Self::err(
                end_pc,
                format!("function window drift: base end {sentinel_idx}, sentinel {sentinel}"),
            );
        }
        Ok((window_end, gap_count))
    }
    /// 单个函数入口：幂等降级/缓存。失败时回滚语句表并截回 `deferred`。
    pub(crate) fn ensure(
        &mut self,
        fn_id: FnId,
        image: &mut FlatImage,
        deferred: &mut Vec<DeferredGap>,
    ) -> Result<(), PrepareError> {
        let fi = fn_id as usize;
        if fi >= self.slots.len() {
            return Self::err(
                0,
                format!(
                    "function id {fn_id} out of range (function_count {})",
                    self.slots.len()
                ),
            );
        }
        match &self.slots[fi] {
            FnSlot::Lowered { .. } => return Ok(()),
            FnSlot::Failed { erbc_pc, what } => {
                return Self::err(
                    *erbc_pc,
                    format!("function id {fn_id} previously failed to lower: {what}"),
                );
            }
            FnSlot::Unlowered => {}
        }
        let ep = self.entries[fi];
        let end_pc = self.ends[fi];
        // 含 REF/具名/系统形参的函数：exec 无帧级引用绑定，入口单条 fail-closed 哨兵
        // （eager 在 boot 期替换 `pending[ep]`，这里在首次进入时产出同样的 gap）。
        if let Some(reason) = self.fn_params[fi].unsupported.clone() {
            let stmt_base = FlatStmtSource::stmt_count(image);
            let idx = image.add_stmt(OP_GAP, Site::None);
            if idx != stmt_base {
                return Self::err(
                    ep,
                    format!("gap sentinel index drift: got {idx}, expected {stmt_base}"),
                );
            }
            image.set_stmt_erbc_pc(idx, ep);
            if let Some(line) = source_line_at(
                &self.prog.code,
                StmtLookup::Pool(
                    self.prog
                        .stmts
                        .as_ref()
                        .map(|s| s.stmts.as_slice())
                        .unwrap_or(&[]),
                ),
                ep,
            ) {
                image.set_stmt_source_line(idx, line);
            }
            image.set_func_window(fn_id, stmt_base, stmt_base + 1);
            deferred.push(DeferredGap::new(ep, idx, reason));
            self.slots[fi] = FnSlot::Lowered {
                entry: stmt_base,
                end: stmt_base + 1,
                gap_count: 1,
            };
            self.stats.lowered_functions += 1;
            self.stats.lowered_statements += 1;
            self.stats.deferred_gaps += 1;
            return Ok(());
        }
        let t0 = Instant::now();
        let cp = image.checkpoint_append();
        let deferred_len = deferred.len();
        let stmt_base = FlatStmtSource::stmt_count(image);
        let mut phases = LowerPhaseAcc::default();
        match self.lower_body(
            fn_id,
            fi,
            ep,
            end_pc,
            stmt_base,
            image,
            deferred,
            &mut phases,
        ) {
            Ok((window_end, gap_count)) => {
                image.set_func_window(fn_id, stmt_base, window_end);
                self.slots[fi] = FnSlot::Lowered {
                    entry: stmt_base,
                    end: window_end,
                    gap_count,
                };
                self.stats.lowered_functions += 1;
                self.stats.lowered_statements += window_end - stmt_base;
                self.stats.deferred_gaps += gap_count;
                self.timing.total_lower_ns += t0.elapsed().as_nanos();
                self.timing.stmt_decode_ns += phases.stmt_decode as u128;
                self.timing.stmt_arena_ns += phases.stmt_arena as u128;
                self.timing.expr_arena_ns += phases.expr_arena as u128;
                self.timing.prepare_ns += phases.prepare as u128;
                self.timing.emit_ns += phases.emit as u128;
                if cfg!(target_os = "android") && self.stats.lowered_functions % 32 == 0 {
                    let dump = format!(
                        "n={} total={:.1}ms stmt_decode={:.1} stmt_arena={:.1} expr_arena={:.1} prepare={:.1} emit={:.1} stmts={}\n",
                        self.stats.lowered_functions,
                        self.timing.total_lower_ns as f64 / 1e6,
                        self.timing.stmt_decode_ns as f64 / 1e6,
                        self.timing.stmt_arena_ns as f64 / 1e6,
                        self.timing.expr_arena_ns as f64 / 1e6,
                        self.timing.prepare_ns as f64 / 1e6,
                        self.timing.emit_ns as f64 / 1e6,
                        self.stats.lowered_statements,
                    );
                    let _ = std::fs::write(
                        "/data/user/0/com.eratw.port.rusera.debug/files/eratw/update/rust-lazy-perf.txt",
                        dump,
                    );
                }
                Ok(())
            }
            Err(pe) => {
                image.rollback_append(&cp);
                deferred.truncate(deferred_len);
                let what = format!(
                    "function `{}` failed to lower: {}",
                    self.prog.functions[fi].name, pe.what
                );
                self.slots[fi] = FnSlot::Failed {
                    erbc_pc: pe.erbc_pc,
                    what: what.clone(),
                };
                self.stats.failed_functions += 1;
                Err(PrepareError {
                    erbc_pc: pe.erbc_pc,
                    what,
                })
            }
        }
    }
}

/// borrowed → owned 深拷贝（`LazyState` 持有 `'static` 程序，`AdaptedImage` 不再借 `ProgramImage`）。
/// boot：只建轻量元数据 + 空语句表（全部函数 `Unlowered`），与 eager 同源同校验。
///
/// [W22-L3] `prog` 按值接收 `Program<'static>`（调用方经 [`program::Program::into_owned`]
/// 取得），boot 末尾直接移动进 `LazyState`，不再对整份程序做第二次深拷贝。
/// `boot_lazy` 的一次性装配输入。owned 的调用点/seed plan/mapped 池按值 move，
/// 元数据只借用；取代原先六位置参数，保持零额外拷贝与字段语义。
pub(crate) struct LazyBootConfig<'a> {
    /// owned 入参：生产路径把 `prog.call_args` move 进来，避免对十五万调用点深克隆。
    pub(crate) call_args: Vec<program::CallSite<'static>>,
    pub(crate) image_funcs: Option<&'a [rusera_vm_ir::FuncMeta]>,
    pub(crate) meta: Option<&'a BootMeta>,
    /// 生产 seed plan；`None` 时规划器按空 CSV/ERD seed 口径生成。
    pub(crate) global_plan_override: Option<GlobalPlan>,
    pub(crate) mapped: Option<std::sync::Arc<rusera_vm_ir::MappedStmtPool>>,
    pub(crate) mapped_expr: Option<std::sync::Arc<rusera_vm_ir::MappedExprPool>>,
}

pub(crate) fn boot_lazy(
    prog: Program<'static>,
    config: LazyBootConfig<'_>,
) -> Result<LazyBoot, AdapterError> {
    let __bt0 = std::time::Instant::now();
    let mut __bperf = String::new();
    let LazyBootConfig {
        call_args,
        image_funcs,
        meta,
        global_plan_override,
        mapped,
        mapped_expr,
    } = config;
    // 与 eager 共用唯一规划器：预扫描/区间/layout/private/global plan 只此一份。
    // lazy 按值接管规划结果，随后只做自己的 builder 预热与按函数延迟发射。
    let LowerProgramPlan {
        epool: _,
        sarena: _,
        sstr: _,
        stmts: _,
        tbase,
        result_slots,
        count_base,
        count_slots,
        code_len,
        entries,
        ends,
        pc_owner,
        private,
        dim_owners,
        global_plan,
        var_dims,
        private_init,
        global_int_base,
        global_str_base,
        global_total_int,
        global_total_str,
        sys_names,
        func_by_upper,
        lookup,
    } = plan_lowering(
        &prog,
        meta,
        global_plan_override,
        mapped.as_deref(),
        mapped_expr.as_deref(),
    )?;
    let mut builder = ProgramBuilder::new();
    __bperf.push_str(&format!("plan={}ms\n", __bt0.elapsed().as_millis()));
    let __bt_summ = std::time::Instant::now();
    let fn_params = summarize_func_params(
        &prog,
        image_funcs,
        meta,
        lookup.as_ref(),
        &private,
        Some(&dim_owners),
        &mut builder,
    )?;
    register_private_defaults(&mut builder, &private);
    __bperf.push_str(&format!("summarize={}ms\n", __bt_summ.elapsed().as_millis()));
    drop(lookup);
    let __bt_funcs = std::time::Instant::now();

    // 函数表（entry/end 先置 0，首次降级成功后 `set_func_window` 发布）。
    for (fi, f) in prog.functions.iter().enumerate() {
        let ep = entries[fi];
        let declared_count: usize = match image_funcs {
            Some(funcs) => {
                let im = funcs.get(fi).ok_or_else(|| {
                    AdapterError::ImageMismatch(format!(
                        "function[{fi}] missing from image functions (len {})",
                        funcs.len()
                    ))
                })?;
                im.param_count()
            }
            None => f.arity.max(0) as usize,
        };
        let summary = &fn_params[fi];
        let arg_int_count = summary.arg_int;
        let arg_str_count = summary.arg_str;
        if declared_count != (arg_int_count + arg_str_count) as usize {
            return invalid(
                ep,
                format!(
                    "function `{}` declared param_count {declared_count} disagrees with params int={arg_int_count} str={arg_str_count}",
                    f.name
                ),
            );
        }
        let arg_int = summary.arg_int_len;
        let arg_str = summary.arg_str_len;
        if f.arity < 0 {
            return unsupported(
                ep,
                format!(
                    "function `{}` negative arity {} (varargs) not mapped in M0",
                    f.name, f.arity
                ),
            );
        }
        if f.slot_count < 0 {
            return invalid(
                ep,
                format!("function `{}` negative slot_count {}", f.name, f.slot_count),
            );
        }
        let temp_slots =
            tbase
                .checked_add(f.slot_count as u32)
                .ok_or_else(|| AdapterError::Invalid {
                    pc: ep,
                    what: format!("function `{}` local slot count overflow", f.name),
                })?;
        let local_int =
            temp_slots
                .checked_add(private.dyn_int[fi])
                .ok_or_else(|| AdapterError::Invalid {
                    pc: ep,
                    what: format!("function `{}` private INT slot count overflow", f.name),
                })?;
        let local_str =
            temp_slots
                .checked_add(private.dyn_str[fi])
                .ok_or_else(|| AdapterError::Invalid {
                    pc: ep,
                    what: format!("function `{}` private STR slot count overflow", f.name),
                })?;
        let fid = builder.add_func(FuncMeta {
            name: f.name.to_string(),
            entry: 0,
            end: 0,
            local_int,
            local_str,
            arg_int,
            arg_str,
            int_required: arg_int_count,
            str_required: arg_str_count,
            int_defaults: vec![0; (arg_int - arg_int_count) as usize],
            str_defaults: vec![0; (arg_str - arg_str_count) as usize],
        });
        builder.set_func_params(fid, summary.params.clone());
        builder.set_func_param_defaults(fid, summary.defaults.clone());
    }
    // 命名变量表（GETVAR/GETVARS）：与 eager 同一套私有/全局绑定口径。
    __bperf.push_str(&format!("func_loop={}ms\n", __bt_funcs.elapsed().as_millis()));
    let __bt_named = std::time::Instant::now();
    let mut named = NamedVarTable::new(result_slots, count_base, count_slots);
    for (fi, plan) in private.by_func.iter().enumerate() {
        for (name, b) in plan {
            let val = match &b.unsupported {
                Some(reason) => {
                    NamedVarLookup::Unsupported(format!("private variable `{name}`: {reason}"))
                }
                None => match b.slot {
                    Some(slot) => {
                        let (kind, is_str) = match slot {
                            PrivateSlot::LocalInt => (VAR_LOCAL_INT, false),
                            PrivateSlot::LocalStr => (VAR_LOCAL_STR, true),
                            PrivateSlot::GlobalInt => (VAR_GLOBAL_INT, false),
                            PrivateSlot::GlobalStr => (VAR_GLOBAL_STR, true),
                        };
                        let mut dims = [0u32; 3];
                        for (i, &d) in b.dims.iter().take(3).enumerate() {
                            dims[i] = d;
                        }
                        NamedVarLookup::Found(NamedVar {
                            kind,
                            base: b.base,
                            len: b.len,
                            rank: b.dims.len().min(3) as u8,
                            dims,
                            is_str,
                        })
                    }
                    None => NamedVarLookup::Unsupported(format!(
                        "private variable `{name}` has no slot"
                    )),
                },
            };
            named.insert_private(fi as u32, name, val);
        }
    }
    for (name, b) in global_plan.entries() {
        let val = match &b.unsupported {
            Some(reason) => {
                NamedVarLookup::Unsupported(format!("global variable `{name}`: {reason}"))
            }
            None => {
                let base = if b.is_str {
                    global_str_base.checked_add(b.base)
                } else {
                    global_int_base.checked_add(b.base)
                };
                match base {
                    Some(base) => {
                        let mut dims = [0u32; 3];
                        for (i, &d) in b.dims.iter().take(3).enumerate() {
                            dims[i] = d;
                        }
                        NamedVarLookup::Found(NamedVar {
                            kind: if b.is_str {
                                VAR_GLOBAL_STR
                            } else {
                                VAR_GLOBAL_INT
                            },
                            base,
                            len: b.len,
                            rank: b.dims.len().min(3) as u8,
                            dims,
                            is_str: b.is_str,
                        })
                    }
                    None => NamedVarLookup::Unsupported(format!(
                        "global variable `{name}` slot overflow"
                    )),
                }
            }
        };
        named.insert_global(name, val);
    }
    builder.set_named_vars(named);

    builder.globals(global_total_int, global_total_str);
    let (static_int_slots, static_int_defaults, static_str_slots, static_str_defaults) =
        global_static_reset_layout(&private);
    builder.set_global_static_reset_layout(
        static_int_slots,
        static_int_defaults,
        static_str_slots,
        static_str_defaults,
    );
    builder.globals_real(crate::checked_private_real_globals(&private)?);
    builder.set_global_const(global_plan.global_const_intervals(global_int_base, global_str_base));
    for (rel, v) in &global_plan.int_init {
        builder.push_global_int_init(
            checked_slot_add(global_int_base, *rel, 0, "global user INT init")?,
            *v,
        );
    }
    for (rel, s) in &global_plan.str_init {
        builder.push_global_str_init(
            checked_slot_add(global_str_base, *rel, 0, "global user STR init")?,
            s.clone(),
        );
    }
    builder.set_block_blocks(1);
    __bperf.push_str(&format!("named={}ms\n", __bt_named.elapsed().as_millis()));
    let __bt_finish = std::time::Instant::now();
    let inner = builder.finish().map_err(AdapterError::Finish)?;
    __bperf.push_str(&format!("finish={}ms total={}ms\n", __bt_finish.elapsed().as_millis(), __bt0.elapsed().as_millis()));
    let _ = std::fs::write("/data/user/0/com.eratw.port.rusera.debug/files/eratw/update/rust-adapt-perf.txt", &__bperf);
    let n = entries.len();
    let lazy = LazyState {
        prog,
        call_args,
        entries,
        ends,
        pc_owner,
        code_len,
        tbase,
        result_slots,
        count_base,
        count_slots,
        private,
        fn_params,
        func_by_upper,
        sys_names,
        globals: global_plan,
        global_int_base,
        global_str_base,
        slots: vec![FnSlot::Unlowered; n],
        stats: LazyStats::default(),
        timing: LazyTimingStats::default(),
        mapped,
        mapped_expr,
    };
    Ok(LazyBoot {
        inner,
        deferred: Vec::new(),
        var_dims,
        private_init,
        lazy,
    })
}

/// mmap 模式按已排序去重的语句池下标列表解码（**当前调用线程内联执行**）。
///
/// 单函数语句窗口通常几十到几百条，mmap 随机访问解码仅数十微秒；若为每个函数
/// `std::thread::scope` 新建 worker，运行期数千次懒降级会触发十万次量级 OS 线程创建，
/// 反而使抽样降级慢一倍以上。这里零 spawn、零额外线程栈分配，批次峰值仅为返回的
/// 局部 `Vec<(u32, Stmt)>`（降完函数立即释放）。
fn decode_mapped_stmts_local(
    m: &rusera_vm_ir::MappedStmtPool,
    sorted_idxs: &[u32],
) -> Result<Vec<(u32, rusera_vm_ir::program::Stmt)>, String> {
    if sorted_idxs.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(sorted_idxs.len());
    for &i in sorted_idxs {
        out.push((i, m.decode_stmt(i)?));
    }
    Ok(out)
}

#[cfg(test)]
mod gap_class_tests {
    use super::gap_class_for_opcode;
    use crate::ir_op;
    use rusera_vm_exec::GapNeutral;

    #[test]
    fn gap_classification_is_opcode_typed() {
        for op in [
            ir_op::CALL,
            ir_op::CALL_BY_NAME,
            ir_op::CALL_STR,
            ir_op::RETS,
        ] {
            assert_eq!(gap_class_for_opcode(op), GapNeutral::CallReturn, "op {op}");
        }
        for op in [ir_op::EVAL_INT, ir_op::EVAL_STR, ir_op::EVAL_INT_JZ] {
            assert_eq!(gap_class_for_opcode(op), GapNeutral::ExprResult, "op {op}");
        }
        assert_eq!(gap_class_for_opcode(29), GapNeutral::Statement);
        assert_eq!(
            gap_class_for_opcode(ir_op::PRINT_LITERAL),
            GapNeutral::Statement
        );
    }
}
