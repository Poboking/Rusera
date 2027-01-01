//! Eager 全量降级与 lazy 按函数降级共享的装载规划器。
//!
//! 唯一实现预扫描（LOCAL/RESULT/COUNT/RETURN）、函数区间/PC owner、全局与
//! 私有槽位布局、命名/维度/初值投影及函数名索引。两条路径仅消费同一份
//! `LowerProgramPlan`：eager 借用其布局做全量发射，lazy 将同样的值移入
//! `LazyState` 供首次函数降级使用；不在这里分配 builder、不决定延迟/统计策略。

use crate::build_global_plan;
use crate::build_private_plan;
use crate::compute_function_ends;
use crate::function_index_by_upper;
use crate::invalid;
use crate::scan_nodes;
use crate::AdapterError;
use crate::BootMeta;
use crate::ExprLookup;
use crate::ExprNode;
use crate::FunctionLookup;
use crate::GlobalPlan;
use crate::HashMap;
use crate::PrivateInitTable;
use crate::PrivatePlan;
use crate::Program;
use crate::Scan;
use crate::StmtBody;
use crate::StmtLookup;
use crate::StrLookup;
use crate::VarDimsTable;
use crate::VarType;

/// 两路共享规划结果。所有向量/表为本次规划唯一 owned 实例；调用方按值接管。
pub(crate) struct LowerProgramPlan<'p, 'm> {
    pub(crate) epool: ExprLookup<'p>,
    pub(crate) sarena: ExprLookup<'p>,
    pub(crate) sstr: StrLookup<'p>,
    pub(crate) stmts: StmtLookup<'p>,
    pub(crate) tbase: u32,
    pub(crate) result_slots: u32,
    pub(crate) count_base: u32,
    pub(crate) count_slots: u32,
    pub(crate) code_len: u32,
    pub(crate) entries: Vec<u32>,
    pub(crate) ends: Vec<u32>,
    pub(crate) pc_owner: Vec<u32>,
    pub(crate) private: PrivatePlan,
    pub(crate) dim_owners: Vec<usize>,
    pub(crate) global_plan: GlobalPlan,
    pub(crate) var_dims: VarDimsTable,
    pub(crate) private_init: PrivateInitTable,
    pub(crate) global_int_base: u32,
    pub(crate) global_str_base: u32,
    pub(crate) global_total_int: u32,
    pub(crate) global_total_str: u32,
    pub(crate) sys_names: HashMap<String, VarType>,
    pub(crate) func_by_upper: crate::lower_support::FnUpperIndex,
    /// 仅 `meta == Some` 时存在；供随后的形参摘要按函数三方对账。
    pub(crate) lookup: Option<FunctionLookup<'p, 'm>>,
}

/// 与 `LowerPlan` 无关的映射长度计算，供 mapped 输入预扫描 RETURN 元数。
fn scan_max_return_mapped(m: &rusera_vm_ir::MappedStmtPool) -> Result<u32, AdapterError> {
    let total = m.stmt_count() as usize;
    if total == 0 {
        return Ok(0);
    }
    let workers = std::thread::available_parallelism()
        .map(|p| p.get())
        .unwrap_or(4)
        .min(8)
        .max(1)
        .min(total);
    let chunk = (total + workers - 1) / workers;
    let parts: Result<Vec<u32>, String> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for w in 0..workers {
            let lo = w * chunk;
            let hi = (lo + chunk).min(total);
            if lo >= hi {
                continue;
            }
            handles.push(scope.spawn(move || -> Result<u32, String> {
                let mut mx = 0u32;
                for i in lo..hi {
                    let i = i as u32;
                    if m.record_tag(i) != Some(32) {
                        continue;
                    }
                    let st = m.decode_stmt(i)?;
                    if let StmtBody::Returns(v) = &st.body {
                        mx = mx.max(v.len() as u32);
                    }
                }
                Ok(mx)
            }));
        }
        let mut mx = Vec::with_capacity(handles.len());
        for h in handles {
            mx.push(
                h.join()
                    .map_err(|e| format!("max_return worker panicked: {e:?}"))??,
            );
        }
        Ok(mx)
    });
    parts
        .map(|v| v.into_iter().max().unwrap_or(0))
        .map_err(|e| AdapterError::Invalid {
            pc: 0,
            what: format!("RETURN 预扫描解码失败：{e}"),
        })
}

/// 唯一规划入口。`global_plan_override` 为生产 seed 结果；`mapped` 只在 lazy
/// mmap 语句池路径提供，eager 与内存/owned Program 传 `None`。
pub(crate) fn plan_lowering<'p, 'm, 't>(
    prog: &'p Program<'_>,
    meta: Option<&'m BootMeta>,
    global_plan_override: Option<GlobalPlan>,
    mapped: Option<&'t rusera_vm_ir::MappedStmtPool>,
    mapped_expr: Option<&'t rusera_vm_ir::MappedExprPool>,
) -> Result<LowerProgramPlan<'p, 'm>, AdapterError> {
    let code_len_usize = prog.code.len();
    if code_len_usize > u32::MAX as usize {
        return invalid(0, "code length exceeds u32");
    }
    let code_len = code_len_usize as u32;
    let __pt0 = std::time::Instant::now();
    let mut __pperf = String::new();

    // 1. 静态预扫描 + 借用视图（零拷贝）。
    let mut scan = Scan::default();
    let epool: ExprLookup<'p> = match prog.exprs.as_ref() {
        Some(ep) => {
            if let Some(me) = mapped_expr {
                let (max_local, any_local, max_result, max_count, any_count) =
                    me.expr_scan_metrics();
                scan.any_local |= any_local;
                scan.max_local = scan.max_local.max(max_local);
                scan.max_result = scan.max_result.max(max_result);
                scan.any_count |= any_count;
                scan.max_count = scan.max_count.max(max_count);
                ExprLookup::Absent
            } else {
                scan_nodes(&ep.nodes, &mut scan);
                ExprLookup::Slice(ep.nodes.as_slice())
            }
        }
        None => ExprLookup::Absent,
    };
    let (sarena, sstr, stmts_view): (ExprLookup<'p>, StrLookup<'p>, StmtLookup<'p>) =
        match prog.stmts.as_ref() {
            Some(sp) => {
                if let Some(m) = mapped {
                    // 极简壳：段 3 节点不常驻，预扫描指标由 MappedStmtPool 构建期一次流式算出；
                    // 每函数降级时按本地语句解码局部节点 arena（见 lazy::lower_body）。
                    let (max_local, any_local, max_result, max_count, any_count) =
                        m.stmt_scan_metrics();
                    scan.any_local |= any_local;
                    scan.max_local = scan.max_local.max(max_local);
                    scan.max_result = scan.max_result.max(max_result);
                    scan.any_count |= any_count;
                    scan.max_count = scan.max_count.max(max_count);
                    scan.max_return = scan.max_return.max(scan_max_return_mapped(m)?);
                    (
                        ExprLookup::Absent,
                        StrLookup::Slice(&[]),
                        StmtLookup::Absent,
                    )
                } else {
                    scan_nodes(&sp.nodes, &mut scan);
                    for st in &sp.stmts {
                        if let StmtBody::Returns(v) = &st.body {
                            scan.max_return = scan.max_return.max(v.len() as u32);
                        }
                    }
                    (
                        ExprLookup::Slice(sp.nodes.as_slice()),
                        StrLookup::Slice(sp.strings.as_slice()),
                        StmtLookup::Pool(sp.stmts.as_slice()),
                    )
                }
            }
            None => (ExprLookup::Absent, StrLookup::Slice(&[]), StmtLookup::Absent),
        };

    // 2. 槽位基础布局与函数 PC 区间/owner。
    let tbase = if scan.any_local {
        scan.max_local
            .checked_add(1)
            .ok_or_else(|| AdapterError::Invalid {
                pc: 0,
                what: "local index overflow".into(),
            })?
    } else {
        0
    };
    let mut entries: Vec<u32> = Vec::with_capacity(prog.functions.len());
    for f in &prog.functions {
        if f.entry_pc < 0 || f.entry_pc as usize > code_len_usize {
            return invalid(
                0,
                format!(
                    "function `{}` entry_pc {} out of range 0..={code_len}",
                    f.name, f.entry_pc
                ),
            );
        }
        entries.push(f.entry_pc as u32);
    }
    let result_slots = scan
        .max_result
        .saturating_add(1)
        .max(scan.max_return)
        .max(1);
    let count_base = result_slots;
    let count_slots = if scan.any_count {
        scan.max_count.saturating_add(1)
    } else {
        0
    };
    // 3. 全局 plan 与私有 plan 的唯一构建次序。真实 seed plan 直接采用；
    //    只有 meta 的次级路径保持空 CSV/ERD seed 口径。
    let global_plan: GlobalPlan = match global_plan_override {
        Some(plan) => plan,
        None => match meta {
            Some(m) => build_global_plan(m, &HashMap::new(), &HashMap::new()),
            None => GlobalPlan::default(),
        },
    };
    let base_global_int =
        count_base
            .checked_add(count_slots)
            .ok_or_else(|| AdapterError::Invalid {
                pc: 0,
                what: "global slot count overflow".into(),
            })?;

    // 函数区间/PC owner、meta 函数索引、大写函数名索引三路互不依赖，与私有计划
    // （只依赖 lookup）并行；主线程拿到 lookup 后立刻构建私有计划，与另两路重叠。
    let (ends, pc_owner, lookup, private, dim_owners, func_by_upper) =
        std::thread::scope(|scope| -> Result<_, AdapterError> {
            let h_owner = scope.spawn(|| -> Result<(Vec<u32>, Vec<u32>), AdapterError> {
                let ends = compute_function_ends(&entries, code_len);
                let mut pc_owner = vec![u32::MAX; code_len_usize];
                for (fi, (&ep, &end)) in entries.iter().zip(ends.iter()).enumerate() {
                    for owner in &mut pc_owner[ep as usize..end as usize] {
                        if *owner != u32::MAX {
                            return invalid(
                                ep,
                                format!(
                                    "function `{}` overlaps function[{}] entry pc {ep}",
                                    prog.functions[fi].name, *owner
                                ),
                            );
                        }
                        *owner = fi as u32;
                    }
                }
                Ok((ends, pc_owner))
            });
            let h_lookup = scope.spawn(|| meta.map(|m| FunctionLookup::new(prog, m)));
            let h_upper = scope.spawn(|| function_index_by_upper(prog));

            let lookup = h_lookup
                .join()
                .map_err(|_| AdapterError::Invalid {
                    pc: 0,
                    what: "FunctionLookup worker panicked".into(),
                })?;
            let (private, dim_owners) = match meta {
                Some(_) => build_private_plan(
                    prog,
                    meta.expect("meta checked above"),
                    lookup.as_ref().ok_or_else(|| AdapterError::Invalid {
                        pc: 0,
                        what: "FunctionLookup missing alongside BootMeta".into(),
                    })?,
                    tbase,
                    base_global_int,
                    0,
                    global_plan.real_slots,
                    mapped,
                )?,
                None => (
                    PrivatePlan {
                        by_func: vec![HashMap::new(); prog.functions.len()],
                        dyn_int: vec![0; prog.functions.len()],
                        dyn_str: vec![0; prog.functions.len()],
                        static_int: 0,
                        static_str: 0,
                        static_real_base: 0,
                        static_real_count: 0,
                    },
                    Vec::new(),
                ),
            };
            let (ends, pc_owner) = h_owner.join().map_err(|_| AdapterError::Invalid {
                pc: 0,
                what: "function owner worker panicked".into(),
            })??;
            let func_by_upper = h_upper.join().map_err(|_| AdapterError::Invalid {
                pc: 0,
                what: "function upper index worker panicked".into(),
            })?;
            Ok((ends, pc_owner, lookup, private, dim_owners, func_by_upper))
        })?;
    __pperf.push_str(&format!("ends_owner={}ms functions={} code_len={}\n", __pt0.elapsed().as_millis(), prog.functions.len(), code_len));
    let global_int = base_global_int
        .checked_add(private.static_int)
        .ok_or_else(|| AdapterError::Invalid {
            pc: 0,
            what: "static private global slot count overflow".into(),
        })?;
    let var_dims = VarDimsTable::from_plans(&private, &global_plan);
    let private_init = PrivateInitTable::from_plan(&private, prog.functions.len());
    __pperf.push_str(&format!("private={}ms private_dims={}\n", __pt0.elapsed().as_millis(), meta.map(|m| m.private_dims.len()).unwrap_or(0)));
    let global_int_base = global_int;
    let global_str_base = private.static_str;
    let global_total_int = global_int
        .checked_add(global_plan.int_slots)
        .ok_or_else(|| AdapterError::Invalid {
            pc: 0,
            what: "global user int slot count overflow".into(),
        })?;
    let global_total_str = private
        .static_str
        .checked_add(global_plan.str_slots)
        .ok_or_else(|| AdapterError::Invalid {
            pc: 0,
            what: "global user str slot count overflow".into(),
        })?;

    // 4. 命名系统变量索引与函数名 O(1) 索引。两路共用同一构造。
    let mut sys_names: HashMap<String, VarType> = HashMap::new();
    for d in rusera_vm_store::named_system_defs() {
        sys_names
            .entry(d.name.to_ascii_uppercase())
            .or_insert(d.typ);
    }
    __pperf.push_str(&format!("index={}ms total={}ms\n", __pt0.elapsed().as_millis(), __pt0.elapsed().as_millis()));
    let _ = std::fs::write("/data/user/0/com.eratw.port.rusera.debug/files/eratw/update/rust-plan-perf.txt", &__pperf);

    Ok(LowerProgramPlan {
        epool,
        sarena,
        sstr,
        stmts: stmts_view,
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
    })
}
