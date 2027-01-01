//! W27-L3 语句槽 dispatch：Variable / 数组 / 角色表族长尾语句。
//!
//! 本 lane 复用 W19-L4 已端到端打通的合并站点 [`Site::W19Long`]（`OP_W19_LONG`），
//! 新增/接管以下 `kind`（与 runtime `lower_stmt.rs` 发射侧同值字面量对齐）：
//!
//! | kind | 语句 | 语义锚 |
//! |---|---|---|
//! | 4 | `RESET_STAIN` | Kotlin `StatementExecutor.kt:1024-1040`；C# `VariableEvaluator.cs:1903-1930` |
//! | 26 | `DELALLCHARA` | Kotlin `StatementExecutor.kt:968-970`；C# `Process.cs:1264-1266` |
//! | 27 | `REF` | Kotlin `StatementExecutor.kt:1407-1408`（显式 NotImplCodeEE）；C# `FunctionIdentifier.cs:1972-1994` |
//! | 28 | `ADDDEFCHARA` | Kotlin `StatementExecutor.kt:943-949`；C# `Process.cs:1284-1294` |
//! | 29 | `UPCHECK` | Kotlin `ExecContext.kt:139`（宿主 SystemOps 门控）；C# `VariableEvaluator.cs:1780-1839` |
//! | 30 | `CUPCHECK` | Kotlin `ExecContext.kt:140`；C# `VariableEvaluator.cs:1841-1901` |
//! | 31 | `SORTCHARA` | Kotlin `StatementExecutor.kt:987-1005`；C# `FunctionIdentifier.cs:1465-1489` |
//!
//! 纯内建（角色表/污渍）真实落地；上游显式占位（REF）或宿主门控（UPCHECK/CUPCHECK）
//! 按权威原文抛错，不伪装成功、也不用 compile_only 掩盖运行期行为。
//! 文件后半（`W28-L2 L3 ref-aware 接线` 起）另承载 DT_*_REF / ENUM* / ISDEFINED /
//! MAP_GETKEYS / XML_* 的 store-backed 端口通道，与上表 W27-L3 合并站点共用 W19Long 分派表。
#![forbid(unsafe_code)]

use rusera_vm_builtins::stateful::{
    invoke_dt_column_names_ref, invoke_dt_row_add_ref, invoke_dt_row_remove_ref,
    invoke_dt_row_set_ref, invoke_dt_select_ref, invoke_dt_to_xml_ref, invoke_enum_names_ref,
    invoke_map_getkeys_ref, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_ports::variable_store::{EnumAction, EnumKind, UserFuncKind, VariableStorePort};
use rusera_vm_store::{VariableStore, VarType};
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

use crate::dispatch::Action;
use crate::source::{
    ExprIdx, FlatStmtSource, FnId, StmtIdx, EXPR_SYS_INT, EXPR_SYS_STR, NO_EXPR,
};
use crate::sysvar::map_fault;
use crate::vm::{KernelExec, RefTarget};
use crate::long_statements::long_kind;

/// 端口内部不变量错误统一构造：调用点只给稳定的函数/端口名与具体细节。
fn internal_err(at: &'static str, detail: impl Into<String>) -> ErbError {
    ErbError::Internal {
        at,
        detail: detail.into(),
    }
}

/// 给宿主/端口返回的缺省错误补当前源码行号；显式行号保持优先。
fn with_source_line<T>(result: Result<T, ErbError>, source_line: i32) -> Result<T, ErbError> {
    if source_line <= 0 {
        return result;
    }
    match result {
        Err(ErbError::Code { kind, message, line }) if line <= 0 => Err(ErbError::Code {
            kind,
            message,
            line: source_line,
        }),
        Err(ErbError::Exec { kind, message, line }) if line <= 0 => Err(ErbError::Exec {
            kind,
            message,
            line: source_line,
        }),
        other => other,
    }
}

/// W27-L3 使用的 kind 统一来自 [`crate::long_statements::long_kind`]（保留旧别名供模块内分派）。
pub(crate) use crate::long_statements::long_kind as kind;

/// W27-L3 接管的 W19Long kind 集合（含 W19 既有 RESET_STAIN=4）。
pub(crate) fn handles(kind: u8) -> bool {
    kind == long_kind::RESET_STAIN
        || matches!(
            kind,
            kind::DEL_ALL_CHARA
                | kind::REF
                | kind::ADD_DEF_CHARA
                | kind::UPCHECK
                | kind::CUPCHECK
                | kind::SORT_CHARA
        )
}

/// W19Long 站点的 W27-L3 分发入口。`a/b/c` 为站点携带的表达式载荷（语义见各 handler）。
pub(crate) fn dispatch<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    _pc: StmtIdx,
    kind: u8,
    a: ExprIdx,
    b: ExprIdx,
    c: ExprIdx,
) -> Result<Action, ErbError> {
    match kind {
        long_kind::RESET_STAIN => reset_stain(e, a),
        kind::DEL_ALL_CHARA => del_all_chara(e),
        kind::REF => ref_fault(e),
        kind::ADD_DEF_CHARA => add_def_chara(e),
        kind::UPCHECK => upcheck(e),
        kind::CUPCHECK => cupcheck(e, a),
        kind::SORT_CHARA => sort_chara(e, a, b, c),
        _ => Err(e.exec_error(
            ExecErrorKind::UnsupportedStatement,
            &format!("W27-L3 unknown W19Long kind {kind}"),
        )),
    }
}

/// DELALLCHARA：清空全部角色（Kotlin `deleteAllCharacters` → `VariableStore.kt:4373-4384`；
/// C# `VariableEvaluator.cs:1275-1286` `DelAllCharacter` Dispose+Clear）。
/// store 侧 [`rusera_vm_store::VariableStore::clear_characters`] 已逐银行清零并把活动计数归零。
fn del_all_chara<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    e.system_store_mut().clear_characters();
    Ok(Action::Next)
}

/// RESET_STAIN：把目标角色的 STAIN 数组逐元素写回默认污渍（越界抛「尚未定义的角色」）。
///
/// 语义锚：Kotlin `StatementExecutor.kt:1024-1040`（`target` 缺省 0；`cap=getLength(STAIN,0)`；
/// `e<def.size` 写 `stainDefault[e]` 否则 0）；默认表 `[0,0,2,1,8]`（`ExecContext.kt:49`，
/// 源 `ConfigData.cs:169`）。C# `VariableEvaluator.cs:1903-1930`（`SetDefaultStain`，
/// 超表补 0）。角色位闸按本仓 store 约定用**活动角色数**（`store.rs:534-536`），
/// 不用槽容量冒充 `CharacterList.Count`。
fn reset_stain<S: FlatStmtSource>(e: &mut KernelExec<S>, a: ExprIdx) -> Result<Action, ErbError> {
    let target = if a == NO_EXPR { 0 } else { e.eval_int_trunc(a)? };
    let active = e.system_store_mut().active_chara_count() as i64;
    if target < 0 || target >= active {
        // Kotlin StatementExecutor.kt:1031-1033 文案照抄官方 zhs（lang/emuera-zhs.xml:319）。
        return Err(e.code_error("试图引用一个尚未定义的角色"));
    }
    let id = e
        .sys
        .resolve("STAIN")
        .ok_or_else(|| e.exec_error(ExecErrorKind::Internal, "STAIN 系统变量缺失"))?;
    let cap = e.sys.def(id).map(|d| d.dims[0] as i64).unwrap_or(5).max(0);
    // ExecContext.kt:49 stainDefault 出厂默认表（源 ConfigData.cs:169）；复刻目标 4.981 出厂
    // 即此值，纯核固定。宿主经 GameBase/Config 覆盖 stainDefault 属 host/config 装配面（禁改），
    // 接缝为 KernelExec 注入 `stain_default: Option<[i64;5]>` 端口；未注入前恒用出厂表，不造假开关。
    const DEFAULT_STAIN: [i64; 5] = [0, 0, 2, 1, 8];
    for elem in 0..cap {
        let v = DEFAULT_STAIN.get(elem as usize).copied().unwrap_or(0);
        e.sys.write_int(id, &[target, elem], v)?;
    }
    Ok(Action::Next)
}

/// REF：上游原版即显式未实现占位（C# `FunctionIdentifier.cs:1972-1994` 直接
/// `throw new NotImplCodeEE()`；Kotlin `StatementExecutor.kt:1407-1408` 统一抛
/// 「语句 REF 尚未实现（NotImplCodeEE）」）。这里忠实复现该运行期故障，不做 compile_only
/// 兜底（REF 的变量/形参绑定走 #DIM REF 与调用通道，不是本语句槽的编译期折叠）。
fn ref_fault<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    Err(e.code_error("语句 REF 尚未实现（NotImplCodeEE）"))
}

/// ADDDEFCHARA：追加 CSV NO=0 的默认角色；若 `GameBase.defaultChara > 0` 再追加该号。
///
/// 语义锚：Kotlin `StatementExecutor.kt:943-949`（`addCharacterFromCsvNo(0)` +
/// `gameBase.defaultChara`）；C# `Process.cs:1284-1294`（仅 SYSTEM_TITLE 标签可用，
/// `AddCharacterFromCsvNo(0)` + `DefaultCharacter`）。SYSTEM_TITLE 标签阶段门控属 proc 层，
/// 本内核不建模标签相位，故无条件执行槽分配；CSV 模板回填复用 ADDCHARA 的
/// `fill_addchara_template`（CharacterPort 缺失时仅分配空槽，与 h_addchara 同口径）。
fn add_def_chara<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    add_def_chara_no(e, 0)?;
    let def_no = e.game_base.default_chara;
    if def_no > 0 {
        add_def_chara_no(e, def_no)?;
    }
    Ok(Action::Next)
}

fn add_def_chara_no<S: FlatStmtSource>(e: &mut KernelExec<S>, no: i64) -> Result<(), ErbError> {
    // 模板缺失必须在分配槽之前报错（与 h_addchara 同口径，Kotlin VariableStore.kt:2233-2235）。
    if e.host().map_or(false, |h| h.has_character_port()) {
        let exists = e
            .host_mut()
            .expect("has_character_port 已确认")
            .character_port_mut()
            .expect("has_character_port 已确认")
            .exist_csv(no, 0)?;
        if !exists {
            return Err(e.code_error(&format!("ADDDEFCHARA 失败：未定义的角色 NO {no}")));
        }
    }
    let previous_active = e.system_store().active_chara_count();
    let pos = e.add_chara_slot()?;
    if let Err(err) = e.fill_addchara_template(pos, no) {
        // 模板端口/落库中途失败：清掉刚分配槽并恢复追加前活跃数，杜绝「已计数、未填完」幽灵角色。
        e.rollback_added_chara_slot(pos, previous_active)?;
        return Err(err);
    }
    Ok(())
}

/// UPCHECK：UP/PALAM 结算。Kotlin 侧权威行为是 `ExecContext.upcheck()` 的宿主门控缺省实现
/// （`ExecContext.kt:138-140`）：本仓 core-vm 只有这一实现，无结算端口，固定抛 CodeEE
/// 「UPCHECK 需要宿主提供参数结算能力（SystemOps）」。C# 原版完整状态核在
/// `VariableEvaluator.cs:1780-1839`，Kotlin 移植尚未落地；Rust 按 Kotlin 现行行为逐字复现
/// （CodeEE 类别 + 同文案），不降格成 UnsupportedStatement，也不伪造结算。
// 锚：ExecContext.kt:139
fn upcheck<S: FlatStmtSource>(e: &mut KernelExec<S>) -> Result<Action, ErbError> {
    Err(e.code_error("UPCHECK 需要宿主提供参数结算能力（SystemOps）"))
}

/// CUPCHECK：带目标角色的 UPCHECK（Kotlin `StatementExecutor.kt:1371-1374` 先求值目标参数，
/// 再调 `ExecContext.cupcheck(target)`；`ExecContext.kt:140` 的缺省实现固定抛 CodeEE）。
/// Rust 同样先求值目标（参数求值错误照常上抛），随后抛与 Kotlin 逐字的 CodeEE 文案——
/// 不附带 Kotlin 没有的 `target=` 后缀。
// 锚：ExecContext.kt:140
fn cupcheck<S: FlatStmtSource>(e: &mut KernelExec<S>, a: ExprIdx) -> Result<Action, ErbError> {
    if a != NO_EXPR {
        let _target = e.eval_int_trunc(a)?;
    }
    Err(e.code_error("CUPCHECK 需要宿主提供参数结算能力（SystemOps）"))
}

/// SORTCHARA：按角色变量键稳定排序全部角色行，并重绑 MASTER/TARGET/ASSI。
///
/// 语义锚：Kotlin `StatementExecutor.kt:987-1005`（`sortCharactersByStr/Int(name, idx.drop(1), asc)`，
/// `order != DESCENDING` 即升序）；C# `FunctionIdentifier.cs:1465-1489`
/// （`SortChara(key, elem, order, fixMaster:true)`）。`a`=键变量名字符串常量（runtime 降级期
/// 从 `ExprNode::VarRef.name` 取），`b`=固定分量下标表达式（NO_EXPR 表示无分量），
/// `c`=顺序（1 升 / 2 降，对齐 erbc 线值 0/1/2）。
fn sort_chara<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    a: ExprIdx,
    b: ExprIdx,
    c: ExprIdx,
) -> Result<Action, ErbError> {
    if a == NO_EXPR {
        return Err(e.exec_error(
            ExecErrorKind::UnsupportedStatement,
            "SORTCHARA: 键变量名表达式缺失（runtime 降级期未保留 VarRef 名）",
        ));
    }
    let name = match e.eval_value(a)? {
        Value::Str(s) => s.to_string(),
        _ => {
            return Err(e.exec_error(
                ExecErrorKind::InvalidOperand,
                "SORTCHARA: 键变量名必须是字符串常量",
            ))
        }
    };
    // 键解析顺序对齐 Kotlin `resolveVarInfo`（用户变量优先，再系统变量）：
    // 1) SysVars 系统角色变量桥（内建 CHARADATA 列）；
    // 2) 活 store 的 `def_id` 兜底——用户 `#DIM CHARADATA` 全局角色列由 session/runtime
    //    经 `VariableStore::define` 注册进共享 store 后，SysVars 构造期索引可能未含，
    //    直接查活 store（Kotlin `VariableStore.sortCharactersByInt/Str(name, …)` 按名解析）。
    let id = match e.sys.resolve(&name) {
        Some(id) => id,
        None => e.system_store().def_id(&name).ok_or_else(|| {
            e.code_error(&format!(
                "SORTCHARA: 未知角色变量 `{name}`（系统与用户 CHARADATA 均未命中）"
            ))
        })?,
    };
    let def = e
        .system_store()
        .def_by_id(id)
        .or_else(|| e.sys.def(id))
        .ok_or_else(|| e.exec_error(ExecErrorKind::Internal, "SORTCHARA: 变量定义缺失"))?;
    if !def.is_chara() {
        return Err(e.code_error(&format!(
            "SORTCHARA: `{name}` 不是角色变量（CHARADATA 列），无法排序"
        )));
    }
    let is_str = def.typ == VarType::Str;
    let elem = if b == NO_EXPR { -1 } else { e.eval_int_trunc(b)? };
    let order = e.eval_int_trunc(c)?;
    let asc = order != 2;
    let elem_v: Vec<i64> = if elem >= 0 { vec![elem] } else { Vec::new() };
    if is_str {
        e.system_store_mut()
            .sort_characters_by_str(id, &elem_v, asc)
            .map_err(map_fault)?;
    } else {
        e.system_store_mut()
            .sort_characters_by_int(id, &elem_v, asc)
            .map_err(map_fault)?;
    }
    Ok(Action::Next)
}

// ───────────────────────── W28-L2 L3 ref-aware 接线 ─────────────────────────

/// exec 侧 `VariableStorePort`：委托活系统 store（RESULTS/显式目标数组写、变量名枚举、
/// `#DEFINE` 宏名、用户函数种类）；Function 域名字枚举合并 exec image 函数名切片。
///
/// 方法精确分类（`#FUNCTION`/`#FUNCTIONS`）在 FlatImage 帧元数据中无旗标，由装配侧
/// 经 [`VariableStore::set_user_function_kind`] 注入（数据源 = `func_meta::FunctionTable`
/// 的 `is_method`/`returns_str`）；未注入时 image 中存在的函数按普通函数位 1 上报。
/// 单次 stateful ref 调用内的局部/参数数组只读覆盖：exec 通道把 Local*/Arg* 数组
/// 经 [`KernelExec::resolve_scan_array`] 物化为 owned 元素，端口按名优先读覆盖；
/// 全局数组不在此表，仍委托 store。r11 goal②（r10 遗留：ref 通道数组读仅覆盖 store 全局 def）。
#[derive(Default)]
struct LocalArrayOverlay {
    ints: std::collections::HashMap<String, Vec<i64>>,
    /// UTF-16 码元原样保存（`ErbStr` 的 `Rc` 克隆，无编解码/无分配），保留孤立代理项。
    strs: std::collections::HashMap<String, Vec<ErbStr>>,
}

/// 帧数组写目标（Local*/Arg*）：端口写方法按名路由到当前帧槽切片。
#[derive(Clone, Copy)]
enum FrameKind {
    Int,
    Str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameArena {
    Local,
    /// `args_int` / `args_str` 桶（`RefTarget::Arg*` 或指向旧式 ARG/ARGS 的 REF 别名目标）。
    Arg,
    Global,
}

#[derive(Clone, Copy)]
struct FrameTarget {
    arena: FrameArena,
    kind: FrameKind,
    /// 槽绝对基址（局部/参数 = 帧基址；全局 = globals_* 槽位）。
    base: u32,
    /// 末维长度（array_len 上报与写越界校验用）。
    len: u32,
}

/// 帧/参数/全局槽的可写切片组。四类调用通道与全局回写集中为一个值传递，
/// 不再由端口构造器逐个散传六个 `Option<&mut [..]>`。
#[derive(Default)]
struct WriteChannels<'a> {
    frame_int: Option<&'a mut [i64]>,
    frame_str: Option<&'a mut [Option<ErbStr>]>,
    arg_int: Option<&'a mut [i64]>,
    arg_str: Option<&'a mut [ErbStr]>,
    global_int: Option<&'a mut [i64]>,
    global_str: Option<&'a mut [ErbStr]>,
}

struct StoreVariablePort<'a> {
    store: &'a mut VariableStore,
    /// 解构前从 `KernelExec.image()` 收集的用户函数名（FlatImage 装载序，原始大小写）。
    image_funcs: &'a [String],
    /// 本次调用的局部/参数/全局数组物化覆盖（仅读路径；写仍落各宿主通道）。
    overlay: Option<&'a LocalArrayOverlay>,
    /// 本次调用的数组写目标（名 → 槽基址/长度/宿主域）；写方法优先路由到对应切片。
    frame_targets: std::collections::HashMap<String, FrameTarget>,
    /// 当前帧/参数/全局可写切片（与 `frame_targets` 配套；仅写路径可变借用）。
    channels: WriteChannels<'a>,
}

impl<'a> StoreVariablePort<'a> {
    fn new(store: &'a mut VariableStore, image_funcs: &'a [String]) -> Self {
        Self {
            store,
            image_funcs,
            overlay: None,
            frame_targets: std::collections::HashMap::new(),
            channels: WriteChannels::default(),
        }
    }

    fn with_overlay(mut self, overlay: &'a LocalArrayOverlay) -> Self {
        self.overlay = Some(overlay);
        self
    }

    fn with_channels(
        mut self,
        channels: WriteChannels<'a>,
        targets: std::collections::HashMap<String, FrameTarget>,
    ) -> Self {
        self.channels = channels;
        self.frame_targets = targets;
        self
    }

    fn resolve_id(&self, name: &str) -> Result<u32, ErbError> {
        self.store.def_id(name).ok_or_else(|| internal_err("variable_slots::StoreVariablePort", format!("目标数组 {name} 未在 store 定义")))
    }
}

/// 把一个数组实参（Local*/Arg*）物化为 per-call 覆盖；Global* 跳过（仍走 store）。
/// 复用 [`KernelExec::resolve_scan_array`] 的帧基址 / REF 别名 / 元数据解析，避免在端口侧
/// 复制一套局部数组寻址（铁律 11：数组解析语义只落在 expr.rs 一处）。
fn collect_local_array_overlay<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name: &str,
    idx: ExprIdx,
    overlay: &mut LocalArrayOverlay,
) -> Result<(), ErbError> {
    let (_is_str, target, len) = e.resolve_scan_array(idx, "DT_ROW_*")?;
    let len = len as usize;
    let read_int = |slice: &[i64], base: u32| -> Result<Vec<i64>, ErbError> {
        let start = base as usize;
        slice.get(start..start + len).map(<[i64]>::to_vec).ok_or_else(|| {
            internal_err("variable_slots::collect_local_array_overlay", format!(
                    "局部整数数组 {name} 槽位 [{start}, {}) 越界（slice len={}）",
                    start + len,
                    slice.len()
                ))
        })
    };
    match target {
        RefTarget::LocalInt(base) => {
            overlay.ints.insert(name.to_string(), read_int(&e.locals_int, base)?);
        }
        RefTarget::ArgInt(base) => {
            overlay.ints.insert(name.to_string(), read_int(&e.args_int, base)?);
        }
        RefTarget::LocalStr(base) => {
            let start = base as usize;
            let vals = e
                .locals_str
                .get(start..start + len)
                .ok_or_else(|| internal_err("variable_slots::collect_local_array_overlay", format!(
                        "局部字符串数组 {name} 槽位 [{start}, {}) 越界（slice len={}）",
                        start + len,
                        e.locals_str.len()
                    )))?
                .iter()
                .map(|o| o.clone().unwrap_or_else(ErbStr::empty))
                .collect();
            overlay.strs.insert(name.to_string(), vals);
        }
        RefTarget::ArgStr(base) => {
            let start = base as usize;
            let vals = e
                .args_str
                .get(start..start + len)
                .ok_or_else(|| internal_err("variable_slots::collect_local_array_overlay", format!(
                        "参数字符串数组 {name} 槽位 [{start}, {}) 越界（slice len={}）",
                        start + len,
                        e.args_str.len()
                    )))?
                .iter()
                .cloned()
                .collect();
            overlay.strs.insert(name.to_string(), vals);
        }
        // 全局用户数组（Global*）同样物化为只读覆盖；此前漏掉会落到系统 store 报未定义。
        RefTarget::GlobalInt(base) => {
            overlay.ints.insert(name.to_string(), read_int(&e.globals_int, base)?);
        }
        RefTarget::GlobalStr(base) => {
            let start = base as usize;
            let vals = e
                .globals_str
                .get(start..start + len)
                .ok_or_else(|| internal_err("variable_slots::collect_local_array_overlay", format!(
                        "全局字符串数组 {name} 槽位 [{start}, {}) 越界（slice len={}）",
                        start + len,
                        e.globals_str.len()
                    )))?
                .iter()
                .cloned()
                .collect();
            overlay.strs.insert(name.to_string(), vals);
        }
        // 系统 store 数组（Sys*）由 StoreVariablePort::resolve_id 走原 store。
        RefTarget::SysInt { .. } | RefTarget::SysStr { .. } => {}
    }
    Ok(())
}

/// 把一个**写目标**数组实参（Local*/Arg*）登记为帧写目标；Global* 跳过（仍走 store）。
/// 复用 [`KernelExec::resolve_scan_array`] 的帧基址 / REF 别名 / 元数据解析（铁律 11）。
fn register_frame_write<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name: &str,
    idx: ExprIdx,
    targets: &mut std::collections::HashMap<String, FrameTarget>,
) -> Result<(), ErbError> {
    // 系统 store 数组（EXPR_SYS_*）由 StoreVariablePort 原 store 通道写回，
    // resolve_scan_array 只覆盖帧/动态引用，不能对 SYS 调用（否则误报「必须是数组引用」）。
    if matches!(e.image().expr(idx).kind, EXPR_SYS_INT | EXPR_SYS_STR) {
        return Ok(());
    }
    // r14 goal①：rank0 标量帧槽（XML inline 局部标量文档）先走标量臂，
    // 绕过 resolve_scan_array 的 rank≥1 数组闸；GLOBAL 标量返回 None 后落 store。
    if let Some((_is_str, target, len)) = e.resolve_frame_scalar(idx)? {
        let ft = match target {
            RefTarget::LocalInt(b) => FrameTarget {
                arena: FrameArena::Local,
                kind: FrameKind::Int,
                base: b,
                len,
            },
            RefTarget::ArgInt(b) => FrameTarget {
                arena: FrameArena::Arg,
                kind: FrameKind::Int,
                base: b,
                len,
            },
            RefTarget::LocalStr(b) => FrameTarget {
                arena: FrameArena::Local,
                kind: FrameKind::Str,
                base: b,
                len,
            },
            RefTarget::ArgStr(b) => FrameTarget {
                arena: FrameArena::Arg,
                kind: FrameKind::Str,
                base: b,
                len,
            },
            RefTarget::GlobalInt(b) => FrameTarget {
                arena: FrameArena::Global,
                kind: FrameKind::Int,
                base: b,
                len,
            },
            RefTarget::GlobalStr(b) => FrameTarget {
                arena: FrameArena::Global,
                kind: FrameKind::Str,
                base: b,
                len,
            },
            RefTarget::SysInt { .. } | RefTarget::SysStr { .. } => return Ok(()),
        };
        targets.insert(name.to_string(), ft);
        return Ok(());
    }
    let (_is_str, target, len) = e.resolve_scan_array(idx, "REF_WRITE")?;
    let ft = match target {
        RefTarget::LocalInt(base) => FrameTarget {
            arena: FrameArena::Local,
            kind: FrameKind::Int,
            base,
            len,
        },
        RefTarget::ArgInt(base) => FrameTarget {
            arena: FrameArena::Arg,
            kind: FrameKind::Int,
            base,
            len,
        },
        RefTarget::LocalStr(base) => FrameTarget {
            arena: FrameArena::Local,
            kind: FrameKind::Str,
            base,
            len,
        },
        RefTarget::ArgStr(base) => FrameTarget {
            arena: FrameArena::Arg,
            kind: FrameKind::Str,
            base,
            len,
        },
        RefTarget::GlobalInt(base) => FrameTarget {
            arena: FrameArena::Global,
            kind: FrameKind::Int,
            base,
            len,
        },
        RefTarget::GlobalStr(base) => FrameTarget {
            arena: FrameArena::Global,
            kind: FrameKind::Str,
            base,
            len,
        },
        RefTarget::SysInt { .. } | RefTarget::SysStr { .. } => return Ok(()),
    };
    targets.insert(name.to_string(), ft);
    Ok(())
}

impl VariableStorePort for StoreVariablePort<'_> {
    fn array_len(&self, name: &str) -> Result<i64, ErbError> {
        if let Some(o) = self.overlay {
            if let Some(v) = o.ints.get(name) {
                return Ok(v.len() as i64);
            }
            if let Some(v) = o.strs.get(name) {
                return Ok(v.len() as i64);
            }
        }
        if let Some(t) = self.frame_targets.get(name) {
            return Ok(t.len as i64);
        }
        let id = self.resolve_id(name)?;
        let def = self.store.def_by_id(id).ok_or_else(|| internal_err("variable_slots::StoreVariablePort::array_len", format!("def {name} 缺失")))?;
        Ok(def.dims.first().copied().unwrap_or(0) as i64)
    }

    fn write_int_var(&mut self, name: &str, index: i64, value: i64) -> Result<(), ErbError> {
        if let Some(t) = self.frame_targets.get(name).copied() {
            match t.kind {
                FrameKind::Int => {
                    let pos = t.base as usize + index.max(0) as usize;
                    if pos >= t.base as usize + t.len as usize {
                        return Err(internal_err("variable_slots::write_int_var", format!(
                                "整数数组 {name} 下标 {index} 越界（base={}, len={}）",
                                t.base, t.len
                            )));
                    }
                    let slice = match t.arena {
                FrameArena::Global => self.channels.global_int.as_deref_mut(),
                FrameArena::Arg => self.channels.arg_int.as_deref_mut(),
                FrameArena::Local => self.channels.frame_int.as_deref_mut(),
                    }
                    .ok_or_else(|| internal_err("variable_slots::write_int_var", format!("整数切片未注入（{name}）")))?;
                    *slice.get_mut(pos).ok_or_else(|| internal_err("variable_slots::write_int_var", format!(
                            "整数数组 {name} 下标 {index} 越界（base={}, len={}）",
                            t.base, t.len
                        )))? = value;
                    return Ok(());
                }
                FrameKind::Str => {
                    return Err(internal_err("variable_slots::write_int_var", format!("目标数组 {name} 是字符串数组，不能写整数")));
                }
            }
        }
        let id = self.resolve_id(name)?;
        self.store
            .write_int_def(id, &[index], value)
            .map_err(map_fault)
    }

    fn write_str_var(&mut self, name: &str, index: i64, value: &ErbStr) -> Result<(), ErbError> {
        if let Some(t) = self.frame_targets.get(name).copied() {
            match t.kind {
                FrameKind::Str => {
                    let pos = t.base as usize + index.max(0) as usize;
                    if pos >= t.base as usize + t.len as usize {
                        return Err(internal_err("variable_slots::write_str_var", format!(
                                "字符串数组 {name} 下标 {index} 越界（base={}, len={}）",
                                t.base, t.len
                            )));
                    }
                    match t.arena {
                        FrameArena::Global => {
                            let slice = self.channels.global_str.as_deref_mut()
                                .ok_or_else(|| internal_err("variable_slots::write_str_var", format!("字符串切片未注入（{name}）")))?;
                            *slice.get_mut(pos).ok_or_else(|| internal_err("variable_slots::write_str_var", format!(
                                    "字符串数组 {name} 下标 {index} 越界（base={}, len={}）",
                                    t.base, t.len
                                )))? = value.clone();
                        }
                        FrameArena::Arg => {
                            let slice = self.channels.arg_str.as_deref_mut()
                                .ok_or_else(|| internal_err("variable_slots::write_str_var", format!("字符串切片未注入（{name}）")))?;
                            *slice.get_mut(pos).ok_or_else(|| internal_err("variable_slots::write_str_var", format!(
                                    "字符串数组 {name} 下标 {index} 越界（base={}, len={}）",
                                    t.base, t.len
                                )))? = value.clone();
                        }
                        FrameArena::Local => {
                            let slice = self.channels.frame_str.as_deref_mut()
                                .ok_or_else(|| internal_err("variable_slots::write_str_var", format!("字符串切片未注入（{name}）")))?;
                            *slice.get_mut(pos).ok_or_else(|| internal_err("variable_slots::write_str_var", format!(
                                    "字符串数组 {name} 下标 {index} 越界（base={}, len={}）",
                                    t.base, t.len
                                )))? = Some(value.clone());
                        }
                    }
                    return Ok(());
                }
                FrameKind::Int => {
                    return Err(internal_err("variable_slots::write_str_var", format!("目标数组 {name} 是整数数组，不能写字符串")));
                }
            }
        }
        let id = self.resolve_id(name)?;
        self.store
            .write_str_def(id, &[index], value)
            .map_err(map_fault)
    }

    fn write_str_var_at(
        &mut self,
        name: &str,
        indices: &[i64],
        value: &ErbStr,
    ) -> Result<(), ErbError> {
        // 帧数组仅一维：单下标委托 write_str_var 落帧槽；多维帧目标显式报错（不伪装成功）。
        if let Some(t) = self.frame_targets.get(name).copied() {
            if matches!(t.kind, FrameKind::Str) {
                // r14 goal①：标量帧槽（len=1）空下标 → 槽 0；一维数组单下标委托 write_str_var。
                if indices.is_empty() || indices.len() == 1 {
                    let idx = indices.first().copied().unwrap_or(0);
                    return self.write_str_var(name, idx, value);
                }
                return Err(internal_err("variable_slots::write_str_var_at", format!("帧字符串数组 {name} 仅支持一维写回，收到 {} 个下标", indices.len())));
            }
            return Err(internal_err("variable_slots::write_str_var_at", format!("帧目标 {name} 是整数数组，不能按字符串写回")));
        }
        // 多维/标量原样落 store：角色字符串 [role, elem]、一维数组 [i]、标量 []。
        // store.check_flat_inner 按 def.arg_count 校验下标数（XmlMethods.kt:292-299）。
        let id = self.resolve_id(name)?;
        self.store
            .write_str_def(id, indices, value)
            .map_err(map_fault)
    }

    fn read_int_var(&self, name: &str, index: i64) -> Result<i64, ErbError> {
        if let Some(o) = self.overlay {
            if let Some(v) = o.ints.get(name) {
                let i = index.max(0) as usize;
                return v.get(i).copied().ok_or_else(|| internal_err("variable_slots::StoreVariablePort::read_int_var", format!("局部整数数组 {name} 下标 {index} 越界（len={}）", v.len())));
            }
        }
        if let Some(t) = self.frame_targets.get(name).copied() {
            if matches!(t.kind, FrameKind::Int) {
                let pos = t.base as usize + index.max(0) as usize;
                let slice: &[i64] = match t.arena {
                    FrameArena::Global => self.channels.global_int.as_deref().unwrap_or(&[]),
                    FrameArena::Arg => self.channels.arg_int.as_deref().unwrap_or(&[]),
                    FrameArena::Local => self.channels.frame_int.as_deref().unwrap_or(&[]),
                };
                return slice.get(pos).copied().ok_or_else(|| internal_err("variable_slots::StoreVariablePort::read_int_var", format!("整数数组 {name} 下标 {index} 越界")));
            }
        }
        let id = self.resolve_id(name)?;
        self.store.read_int_def(id, &[index]).map_err(map_fault)
    }

    fn read_str_var(&self, name: &str, index: i64) -> Result<ErbStr, ErbError> {
        if let Some(o) = self.overlay {
            if let Some(v) = o.strs.get(name) {
                let i = index.max(0) as usize;
                return v.get(i).cloned().ok_or_else(|| internal_err("variable_slots::StoreVariablePort::read_str_var", format!("局部字符串数组 {name} 下标 {index} 越界（len={}）", v.len())));
            }
        }
        if let Some(t) = self.frame_targets.get(name).copied() {
            if matches!(t.kind, FrameKind::Str) {
                let pos = t.base as usize + index.max(0) as usize;
                let got: Option<ErbStr> = match t.arena {
                    FrameArena::Global => self.channels.global_str.as_deref().unwrap_or(&[]).get(pos).cloned(),
                    FrameArena::Arg => self.channels.arg_str.as_deref().unwrap_or(&[]).get(pos).cloned(),
                    FrameArena::Local => self.channels.frame_str.as_deref().unwrap_or(&[]).get(pos)
                        .map(|o| o.clone().unwrap_or_else(ErbStr::empty)),
                };
                return got.ok_or_else(|| internal_err("variable_slots::StoreVariablePort::read_str_var", format!("字符串数组 {name} 下标 {index} 越界")));
            }
        }
        let id = self.resolve_id(name)?;
        let s = self.store.read_str_def(id, &[index]).map_err(map_fault)?;
        Ok(s.clone())
    }

    fn array_is_str(&self, name: &str) -> Result<bool, ErbError> {
        if let Some(o) = self.overlay {
            if o.strs.contains_key(name) {
                return Ok(true);
            }
            if o.ints.contains_key(name) {
                return Ok(false);
            }
        }
        if let Some(t) = self.frame_targets.get(name) {
            return Ok(matches!(t.kind, FrameKind::Str));
        }
        let id = self.resolve_id(name)?;
        let def = self.store.def_by_id(id).ok_or_else(|| internal_err("variable_slots::StoreVariablePort::array_is_str", format!("def {name} 缺失")))?;
        Ok(def.storage.is_str())
    }

    fn is_defined(&self, name: &str) -> Result<bool, ErbError> {
        // Kotlin ISDEFINED 权威口径查 #DEFINE 宏表（SymbolQueryMethods.kt:54-60，
        // 大小写不敏感）；合并 store 变量定义作为超集，避免宏表未注入时漏判。
        if self.store.def_id(name).is_some() {
            return Ok(true);
        }
        let symbols = self.store.symbol_service();
        let macros = symbols.macro_names();
        Ok(macros.iter().any(|m| m.eq_ignore_ascii_case(name)))
    }

    fn enum_names(&self, kind: EnumKind) -> Result<Vec<String>, ErbError> {
        match kind {
            EnumKind::Variable => Ok(self
                .store
                .defs()
                .iter()
                .map(|d| d.name.clone())
                .collect()),
            EnumKind::Macro => {
                let symbols = self.store.symbol_service();
                Ok(symbols.macro_names().as_slice().to_vec())
            }
            EnumKind::Function => {
                // 源表顺序：先 image 函数表（FlatImage 装载序），再补 store 注入的
                // #FUNCTION/#FUNCTIONS 种类键；大写去重，保留首次出现顺序。
                let mut out: Vec<String> = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for name in self.image_funcs {
                    let key = name.to_ascii_uppercase();
                    if seen.insert(key) {
                        out.push(name.clone());
                    }
                }
                // 权威服务内部是 BTreeMap（键已升序）；直接借用视图收集追加段，免整表快照。
                let symbols = self.store.symbol_service();
                let kinds = symbols.user_function_kinds();
                let injected: Vec<String> = kinds.keys().cloned().collect();
                for key in injected {
                    if seen.insert(key.clone()) {
                        out.push(key);
                    }
                }
                Ok(out)
            }
        }
    }

    fn user_function_kind(&self, name: &str) -> Result<Option<UserFuncKind>, ErbError> {
        let stored = self.store.symbol_service().user_function_kind(name);
        // 装配侧注入的精确种类（#FUNCTION=2 / #FUNCTIONS=3）优先。
        if let Some(k) = stored {
            return Ok(match k {
                2 => Some(UserFuncKind::IntMethod),
                3 => Some(UserFuncKind::StringMethod),
                _ => Some(UserFuncKind::Plain),
            });
        }
        // FlatImage.FuncMeta 仅帧元数据（无 is_method/returns_str 旗标）：镜像中存在
        // 即按普通函数位 1；方法精确分类需装配侧经 store.set_user_function_kind 注入。
        let exists = self
            .image_funcs
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name));
        Ok(if exists {
            Some(UserFuncKind::Plain)
        } else {
            None
        })
    }
}

enum RefKind {
    Dt,
    DtRow,
    Enum,
    Defined,
    Xml,
    Map,
}

fn enum_map(upper: &str) -> (EnumKind, EnumAction) {
    let kind = if upper.starts_with("ENUMVAR") {
        EnumKind::Variable
    } else if upper.starts_with("ENUMMACRO") {
        EnumKind::Macro
    } else {
        EnumKind::Function
    };
    let action = if upper.ends_with("BEGINSWITH") {
        EnumAction::BeginsWith
    } else if upper.ends_with("ENDSWITH") {
        EnumAction::EndsWith
    } else {
        EnumAction::With
    };
    (kind, action)
}

/// 提取 VarRef 目标的变量名与运行期动态下标（XML 写族 inline 写回用）。
///
/// `expr_var_ref` 只回 name/is_system、丢弃下标；这里对系统字符串/整型引用记录
/// （`EXPR_SYS_STR/INT`，`ExprRec.a` = `ProgramBuilder::add_sys_ref` 写入的 call_expr
/// 记录）逐个求值其动态下标实参，得到 `[role, elem]` 等坐标。非系统变量（全局/局部/
/// 字面量）无动态下标，返回空 indices；非 VarRef 表达式返回 `None`。
fn ref_var_target<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    idx: ExprIdx,
    fn_id: u32,
) -> Option<(String, Vec<i64>)> {
    let name = e.image().expr_var_ref(idx, fn_id)?.name;
    let rec = e.image().expr(idx);
    let mut indices = Vec::new();
    if matches!(rec.kind, EXPR_SYS_STR | EXPR_SYS_INT) {
        let crec = e.image().call_expr(rec.a);
        for i in 0..crec.arg_len {
            let ax = e.image().call_arg(crec.arg_start + i);
            if ax == NO_EXPR {
                return Some((name, Vec::new()));
            }
            match e.eval_value(ax).ok()? {
                Value::Int(v) => indices.push(v),
                _ => return None,
            }
        }
    }
    Some((name, indices))
}

/// ref 通道一次调用的只读形状：大写函数名、调用者函数 id、逐参表达式、按需收集的 image 函数名。
struct RefCall {
    upper: String,
    fn_id: u32,
    args: Vec<Option<ExprIdx>>,
    image_funcs: Vec<String>,
}

impl RefCall {
    fn arg_at(&self, i: usize) -> Option<ExprIdx> {
        self.args.get(i).copied().flatten()
    }
}

fn eval_str_arg<S: FlatStmtSource>(e: &mut KernelExec<S>, idx: ExprIdx) -> Result<String, ErbError> {
    match e.eval_value(idx)? {
        Value::Str(s) => Ok(s.to_string()),
        other => Err(e.exec_error(
            ExecErrorKind::InvalidOperand,
            &format!("字符串参数类型错误，got {other:?}"),
        )),
    }
}

fn ref_name_arg<S: FlatStmtSource>(e: &KernelExec<S>, fn_id: u32, idx: ExprIdx) -> Option<String> {
    e.image().expr_var_ref(idx, fn_id).map(|r| r.name)
}

/// W28-L2 L3 ref-aware 通道：DT_*_REF / ENUM* / ISDEFINED / EXIST* / MAP_GETKEYS / XML_* 经
/// store-backed 端口直调 builtins（绕过 host 值参路径，保留目标数组 VarRef 身份）。
/// 返回 `Ok(None)` 表示名字不属本通道；`Ok(Some(v))` 为已处理结果。
///
/// 只做名字归类与参数形状提取；六种数据面分别在 `ref_dt` / `ref_dt_row` / `ref_map` /
/// `ref_enum` / `ref_defined` / `ref_xml` 内实现（各通道独立、按需借用 host/sys）。
pub(crate) fn eval_ref_stateful<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name: &str,
    call_idx: u32,
) -> Result<Option<Value>, ErbError> {
    let upper = name.to_ascii_uppercase();
    let kind = if matches!(upper.as_str(), "DT_COLUMN_NAMES" | "DT_SELECT" | "DT_TOXML") {
        RefKind::Dt
    } else if matches!(upper.as_str(), "DT_ROW_ADD" | "DT_ROW_SET" | "DT_ROW_REMOVE") {
        RefKind::DtRow
    } else if upper.starts_with("ENUMVAR")
        || upper.starts_with("ENUMMACRO")
        || upper.starts_with("ENUMFUNC")
    {
        RefKind::Enum
    } else if matches!(upper.as_str(), "ISDEFINED" | "EXISTFUNCTION" | "EXISTMETH") {
        RefKind::Defined
    } else if matches!(upper.as_str(), "MAP_GETKEYS") {
        RefKind::Map
    } else if upper.starts_with("XML_") {
        RefKind::Xml
    } else {
        return Ok(None);
    };

    let call = e.image().call_expr(call_idx);
    let fn_id = e.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
    // 先把实参 expr 下标取出（随后要 disjoint 解构 e.host/e.sys，不能再借 e）。
    let mut args: Vec<Option<ExprIdx>> = Vec::with_capacity(call.arg_len as usize);
    for i in 0..call.arg_len {
        let x = e.image().call_arg(call.arg_start + i);
        args.push((x != NO_EXPR).then_some(x));
    }
    // Function 域数据面：解构 e 前先把 image 函数名收集成 owned 切片（image 字段私有，
    // 且与 sys.store_mut() 的可变借用不相交）。只有 ENUMFUNC* 与 EXISTFUNCTION/EXISTMETH
    // 需要函数名表；ENUMVAR/ENUMMACRO 与 ISDEFINED 不再为无关查询克隆整表。
    let needs_function_names = (matches!(kind, RefKind::Enum) && upper.starts_with("ENUMFUNC"))
        || (matches!(kind, RefKind::Defined)
            && matches!(upper.as_str(), "EXISTFUNCTION" | "EXISTMETH"));
    let image_funcs: Vec<String> = if needs_function_names {
        (0..e.image().function_count())
            .map(|i| e.image().func(i as FnId).name.clone())
            .collect()
    } else {
        Vec::new()
    };
    let rc = RefCall {
        upper,
        fn_id,
        args,
        image_funcs,
    };
    match kind {
        RefKind::Dt => ref_dt(e, &rc),
        RefKind::DtRow => ref_dt_row(e, &rc),
        RefKind::Map => ref_map(e, &rc),
        RefKind::Enum => ref_enum(e, &rc),
        RefKind::Defined => ref_defined(e, &rc),
        RefKind::Xml => ref_xml(e, &rc),
    }
}

fn ref_dt<S: FlatStmtSource>(e: &mut KernelExec<S>, rc: &RefCall) -> Result<Option<Value>, ErbError> {
        let table_idx = rc.arg_at(0)
            .ok_or_else(|| e.code_error(&format!("{} 缺少表名参数", rc.upper)))?;
        let table = eval_str_arg(e, table_idx)?;
        // DT_SELECT: [table, filter?, sort?, destRef]；DT_COLUMN_NAMES: [table, destRef]；
        // DT_TOXML: [table, schemaDestRef]。
        let dest_idx: Option<ExprIdx>;
        let (filter, sort, dest) = match rc.upper.as_str() {
            "DT_SELECT" => {
                let filter = match rc.arg_at(1) {
                    Some(idx) => Some(eval_str_arg(e, idx)?),
                    None => None,
                };
                let sort = match rc.arg_at(2) {
                    Some(idx) => Some(eval_str_arg(e, idx)?),
                    None => None,
                };
                let di = rc.arg_at(3).ok_or_else(|| {
                    e.code_error(&format!("{} 缺少目标数组引用参数", rc.upper))
                })?;
                let dest = ref_name_arg(e, rc.fn_id, di).ok_or_else(|| {
                    // DT_SELECT 显式目标写命中行 id（整数数组，datatable.rs:1560）。
                    e.code_error(&format!("{} 第 4 参必须是整数数组变量引用", rc.upper))
                })?;
                dest_idx = Some(di);
                (filter, sort, dest)
            }
            "DT_COLUMN_NAMES" => {
                let di = rc.arg_at(1).ok_or_else(|| {
                    e.code_error(&format!("{} 缺少目标数组引用参数", rc.upper))
                })?;
                let dest = ref_name_arg(e, rc.fn_id, di).ok_or_else(|| {
                    e.code_error(&format!("{} 第 2 参必须是字符串数组变量引用", rc.upper))
                })?;
                dest_idx = Some(di);
                (None, None, dest)
            }
            "DT_TOXML" => {
                let di = rc.arg_at(1).ok_or_else(|| {
                    e.code_error(&format!("{} 缺少 schema 目标数组引用参数", rc.upper))
                })?;
                let dest = ref_name_arg(e, rc.fn_id, di).ok_or_else(|| {
                    e.code_error(&format!("{} 第 2 参必须是字符串数组变量引用", rc.upper))
                })?;
                dest_idx = Some(di);
                (None, None, dest)
            }
            _ => unreachable!(),
        };
        // r12 goal①：局部/参数写目标数组登记为帧写回（全局仍走 store）。
        let mut frame_targets = std::collections::HashMap::new();
        if let Some(di) = dest_idx {
            register_frame_write(e, &dest, di, &mut frame_targets)?;
        }
        let KernelExec {
            host, sys, locals_int, locals_str, args_int, args_str, globals_int, globals_str, ..
        } = e;
        let store = sys.store_mut();
        let mut port = StoreVariablePort::new(store, &rc.image_funcs)
            .with_channels(
                WriteChannels {
                    frame_int: Some(locals_int.as_mut_slice()),
                    frame_str: Some(locals_str.as_mut_slice()),
                    arg_int: Some(args_int.as_mut_slice()),
                    arg_str: Some(args_str.as_mut_slice()),
                    global_int: Some(globals_int.as_mut_slice()),
                    global_str: Some(globals_str.as_mut_slice()),
                },
                frame_targets,
            );
        let mut fresh = StatefulState::default();
        let state: &mut StatefulState = match host.as_mut() {
            Some(h) => &mut h.stateful_state,
            None => &mut fresh,
        };
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut port).build(),
            state,
        );
        let result = match rc.upper.as_str() {
            "DT_COLUMN_NAMES" => {
                Value::Int(invoke_dt_column_names_ref(&mut ctx, &table, &dest)?)
            }
            "DT_SELECT" => Value::Int(invoke_dt_select_ref(
                &mut ctx,
                &table,
                filter.as_deref(),
                sort.as_deref(),
                &dest,
            )?),
            "DT_TOXML" => Value::Str(ErbStr::from_str(&invoke_dt_to_xml_ref(
                &mut ctx, &table, &dest,
            )?)),
            _ => unreachable!(),
        };
        Ok(Some(result))
    
}

fn ref_dt_row<S: FlatStmtSource>(e: &mut KernelExec<S>, rc: &RefCall) -> Result<Option<Value>, ErbError> {

        // DT_ROW_ADD/SET/REMOVE 数组组形态：列名/值/id 数组为 VarRef（保留身份，
        // 不按值求值），表名/行 id/count 为标量。Kotlin MapDataTableMethods.kt:1121,1210,1263。
        let table_idx = rc.arg_at(0)
            .ok_or_else(|| e.code_error(&format!("{} 缺少表名参数", rc.upper)))?;
        let table = eval_str_arg(e, table_idx)?;
        let eval_int_arg = |e: &mut KernelExec<S>, idx: ExprIdx| -> Result<i64, ErbError> {
            match e.eval_value(idx)? {
                Value::Int(v) => Ok(v),
                other => Err(e.exec_error(
                    ExecErrorKind::InvalidOperand,
                    &format!("整数参数类型错误，got {other:?}"),
                )),
            }
        };
        enum RowReq {
            Add { table: String, names: String, values: String, count: i64 },
            Set { table: String, id: i64, names: String, values: String, count: i64 },
            Remove { table: String, ids: String, count: i64 },
        }
        let req = match rc.upper.as_str() {
            "DT_ROW_ADD" => {
                let names = ref_name_arg(e, rc.fn_id, rc.arg_at(1).ok_or_else(|| e.code_error("DT_ROW_ADD 缺少列名数组参数"))?,
                )
                .ok_or_else(|| {
                    e.code_error("函数 DT_ROW_ADD 的第 2 个参数必须是字符串一维数组变量")
                })?;
                let values = ref_name_arg(e, rc.fn_id, rc.arg_at(2).ok_or_else(|| e.code_error("DT_ROW_ADD 缺少值数组参数"))?,
                )
                .ok_or_else(|| {
                    e.code_error("函数 DT_ROW_ADD 的第 3 个参数必须是数组变量")
                })?;
                let count = eval_int_arg(
                    e,
                    rc.arg_at(3).ok_or_else(|| e.code_error("DT_ROW_ADD 缺少 count 参数"))?,
                )?;
                RowReq::Add { table, names, values, count }
            }
            "DT_ROW_SET" => {
                let id = eval_int_arg(
                    e,
                    rc.arg_at(1).ok_or_else(|| e.code_error("DT_ROW_SET 缺少行 id 参数"))?,
                )?;
                let names = ref_name_arg(e, rc.fn_id, rc.arg_at(2).ok_or_else(|| e.code_error("DT_ROW_SET 缺少列名数组参数"))?,
                )
                .ok_or_else(|| {
                    e.code_error("函数 DT_ROW_SET 的第 3 个参数必须是字符串一维数组变量")
                })?;
                let values = ref_name_arg(e, rc.fn_id, rc.arg_at(3).ok_or_else(|| e.code_error("DT_ROW_SET 缺少值数组参数"))?,
                )
                .ok_or_else(|| {
                    e.code_error("函数 DT_ROW_SET 的第 4 个参数必须是数组变量")
                })?;
                let count = eval_int_arg(
                    e,
                    rc.arg_at(4).ok_or_else(|| e.code_error("DT_ROW_SET 缺少 count 参数"))?,
                )?;
                RowReq::Set { table, id, names, values, count }
            }
            "DT_ROW_REMOVE" => {
                let ids = ref_name_arg(e, rc.fn_id, rc.arg_at(1).ok_or_else(|| e.code_error("DT_ROW_REMOVE 缺少 id 数组参数"))?,
                )
                .ok_or_else(|| {
                    e.code_error("函数 DT_ROW_REMOVE 的第 2 个参数必须是整数一维数组变量")
                })?;
                let count = eval_int_arg(
                    e,
                    rc.arg_at(2).ok_or_else(|| e.code_error("DT_ROW_REMOVE 缺少 count 参数"))?,
                )?;
                RowReq::Remove { table, ids, count }
            }
            _ => unreachable!(),
        };
        // r11 goal②：局部/参数数组实参物化为 per-call 覆盖（全局数组仍走 store）。
        let mut overlay = LocalArrayOverlay::default();
        let array_slots: &[usize] = match rc.upper.as_str() {
            "DT_ROW_ADD" => &[1, 2],
            "DT_ROW_SET" => &[2, 3],
            "DT_ROW_REMOVE" => &[1],
            _ => &[],
        };
        for &slot in array_slots {
            if let Some(idx) = rc.arg_at(slot) {
                if let Some(name) = ref_name_arg(e, rc.fn_id, idx) {
                    collect_local_array_overlay(e, &name, idx, &mut overlay)?;
                }
            }
        }
        let KernelExec { host, sys, .. } = e;
        let store = sys.store_mut();
        let mut port = StoreVariablePort::new(store, &rc.image_funcs).with_overlay(&overlay);
        let mut fresh = StatefulState::default();
        // DT_ROW_ADD 的 next_row_id 依赖 ClockPort（datatable.rs:377）。host.clock 字段
        // 私有且 clock_mut() 走 &mut self，会与 stateful_state 字段借用冲突（host 本轮
        // 禁改）；HostClock 派生 Clone，故先不可变快照克隆一份供 ClockPort 使用。
        let mut clock_snapshot = if matches!(rc.upper.as_str(), "DT_ROW_ADD") {
            host.as_ref().map(|h| h.clock().clone())
        } else {
            None
        };
        let state: &mut StatefulState = match host.as_mut() {
            Some(h) => &mut h.stateful_state,
            None => &mut fresh,
        };
        let clock: Option<&mut dyn rusera_vm_ports::host_state::ClockPort> =
            clock_snapshot.as_mut().map(|c| c as &mut dyn rusera_vm_ports::host_state::ClockPort);
        let mut ctx = StatefulContext::new(
            Hosts::builder().clock_opt(clock).variable_store(&mut port).build(),
            state,
        );
        let result = match req {
            RowReq::Add { table, names, values, count } => Value::Int(
                invoke_dt_row_add_ref(&mut ctx, &table, &names, &values, count)?,
            ),
            RowReq::Set { table, id, names, values, count } => Value::Int(
                invoke_dt_row_set_ref(&mut ctx, &table, id, &names, &values, count)?,
            ),
            RowReq::Remove { table, ids, count } => Value::Int(
                invoke_dt_row_remove_ref(&mut ctx, &table, &ids, count)?,
            ),
        };
        Ok(Some(result))
    
}

fn ref_map<S: FlatStmtSource>(e: &mut KernelExec<S>, rc: &RefCall) -> Result<Option<Value>, ErbError> {

        // 1 参逗号拼接走 host 值参通道（map.rs）；本通道只接 2/3 参写回。
        if rc.args.len() < 2 {
            return Ok(None);
        }
        let map_idx = rc.arg_at(0)
            .ok_or_else(|| e.code_error(&format!("{} 缺少表名参数", rc.upper)))?;
        let map = eval_str_arg(e, map_idx)?;
        // 3 参 `(name, destStrArray, flag)`：第 2 参是目标字符串数组 VarRef；
        // 2 参 `(name, flag)`：第 2 参是 int 开关（Kotlin MapDataTableMethods.kt:391-395）。
        let (dest, flag) = match rc.arg_at(1).and_then(|i| ref_name_arg(e, rc.fn_id, i)) {
            Some(dest) => {
                let flag_idx = rc.arg_at(2).ok_or_else(|| {
                    e.code_error(&format!("{} 缺少 flag 参数", rc.upper))
                })?;
                let flag = match e.eval_value(flag_idx)? {
                    Value::Int(v) => v,
                    other => {
                        return Err(e.exec_error(
                            ExecErrorKind::InvalidOperand,
                            &format!("flag 参数类型错误，got {other:?}"),
                        ))
                    }
                };
                (Some(dest), flag)
            }
            None => {
                let flag_idx = rc.arg_at(1).ok_or_else(|| {
                    e.code_error(&format!("{} 缺少 flag 参数", rc.upper))
                })?;
                let flag = match e.eval_value(flag_idx)? {
                    Value::Int(v) => v,
                    other => {
                        return Err(e.exec_error(
                            ExecErrorKind::InvalidOperand,
                            &format!("flag 参数类型错误，got {other:?}"),
                        ))
                    }
                };
                (None, flag)
            }
        };
        // r12 goal①：3 参显式 dest 为局部/参数字符串数组时登记帧写回。
        let mut frame_targets = std::collections::HashMap::new();
        if let Some(dn) = &dest {
            if let Some(di) = rc.arg_at(1) {
                register_frame_write(e, dn, di, &mut frame_targets)?;
            }
        }
        let KernelExec {
            host, sys, locals_int, locals_str, args_int, args_str, globals_int, globals_str, ..
        } = e;
        let store = sys.store_mut();
        let mut port = StoreVariablePort::new(store, &rc.image_funcs)
            .with_channels(
                WriteChannels {
                    frame_int: Some(locals_int.as_mut_slice()),
                    frame_str: Some(locals_str.as_mut_slice()),
                    arg_int: Some(args_int.as_mut_slice()),
                    arg_str: Some(args_str.as_mut_slice()),
                    global_int: Some(globals_int.as_mut_slice()),
                    global_str: Some(globals_str.as_mut_slice()),
                },
                frame_targets,
            );
        let mut fresh = StatefulState::default();
        let state: &mut StatefulState = match host.as_mut() {
            Some(h) => &mut h.stateful_state,
            None => &mut fresh,
        };
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut port).build(),
            state,
        );
        let v = invoke_map_getkeys_ref(&mut ctx, &map, dest.as_deref(), flag)?;
        Ok(Some(v))
    
}

fn ref_enum<S: FlatStmtSource>(e: &mut KernelExec<S>, rc: &RefCall) -> Result<Option<Value>, ErbError> {

        let prefix_idx = rc.arg_at(0)
            .ok_or_else(|| e.code_error(&format!("{} 缺少前缀参数", rc.upper)))?;
        let prefix = eval_str_arg(e, prefix_idx)?;
        let dest = match rc.arg_at(1) {
            Some(idx) => ref_name_arg(e, rc.fn_id, idx).ok_or_else(|| {
                e.code_error(&format!("{} 第 2 参必须是字符串数组变量引用", rc.upper))
            })?,
            None => "RESULTS".to_string(),
        };
        let (enum_kind, action) = enum_map(&rc.upper);
        // r12 goal①：ENUM* 第 2 参显式目标为局部/参数字符串数组时登记帧写回。
        let mut frame_targets = std::collections::HashMap::new();
        if let Some(di) = rc.arg_at(1) {
            register_frame_write(e, &dest, di, &mut frame_targets)?;
        }
        let KernelExec {
            sys, locals_int, locals_str, args_int, args_str, globals_int, globals_str, ..
        } = e;
        let store = sys.store_mut();
        let mut port = StoreVariablePort::new(store, &rc.image_funcs)
            .with_channels(
                WriteChannels {
                    frame_int: Some(locals_int.as_mut_slice()),
                    frame_str: Some(locals_str.as_mut_slice()),
                    arg_int: Some(args_int.as_mut_slice()),
                    arg_str: Some(args_str.as_mut_slice()),
                    global_int: Some(globals_int.as_mut_slice()),
                    global_str: Some(globals_str.as_mut_slice()),
                },
                frame_targets,
            );
        let mut state = StatefulState::default();
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut port).build(),
            &mut state,
        );
        let n = invoke_enum_names_ref(&mut ctx, enum_kind, action, &prefix, &dest)?;
        Ok(Some(Value::Int(n)))
    
}

fn ref_defined<S: FlatStmtSource>(e: &mut KernelExec<S>, rc: &RefCall) -> Result<Option<Value>, ErbError> {

        let name_idx = rc.arg_at(0)
            .ok_or_else(|| e.code_error(&format!("{} 缺少名称参数", rc.upper)))?;
        let name = eval_str_arg(e, name_idx)?;
        let source_line = e.current_source_line();
        let KernelExec { sys, .. } = e;
        let store = sys.store_mut();
        let mut port = StoreVariablePort::new(store, &rc.image_funcs);
        let mut state = StatefulState::default();
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut port).build(),
            &mut state,
        );
        let result = rusera_vm_builtins::stateful::invoke_stateful_named(
            &rc.upper,
            &[Some(Value::Str(ErbStr::from_str(&name)))],
            &mut ctx,
        );
        let v = with_source_line(result, source_line)?;
        Ok(Some(v))
    
}

fn ref_xml<S: FlatStmtSource>(e: &mut KernelExec<S>, rc: &RefCall) -> Result<Option<Value>, ErbError> {

        // 仅当存在需保留身份的 VarRef 目标时走 ref 通道：
        // XML_GET/GET_BYNAME 第 3 参为字符串数组目标；写族首参为 inline 文档字符串变量。
        // 写族首参为 inline 文档字符串 VarRef（可能带 [role, elem] 动态下标）；
        // XML_GET/GET_BYNAME 第 3 参为字符串数组目标。
        let arg0_target = rc.arg_at(0).and_then(|i| ref_var_target(e, i, rc.fn_id));
        let arg2_ref = if rc.upper == "XML_GET" || rc.upper == "XML_GET_BYNAME" {
            rc.arg_at(2).and_then(|i| ref_name_arg(e, rc.fn_id, i))
        } else {
            None
        };
        if arg0_target.is_none() && arg2_ref.is_none() {
            return Ok(None);
        }
        let mut values: Vec<Option<Value>> = Vec::with_capacity(rc.args.len());
        for (pos, idx) in rc.args.iter().enumerate() {
            // XML_GET 第 3 参是字符串数组 VarRef 目标：跳过按值求值（1D 数组 0 下标
            // 会报「需要 1 个下标」），目标身份经 ctx.xml_string_target 传递。
            if arg2_ref.is_some() && pos == 2 {
                values.push(None);
                continue;
            }
            match idx {
                Some(i) => values.push(Some(e.eval_value(*i)?)),
                None => values.push(None),
            }
        }
        // 写族（非只读生命周期/查询）的首参字符串 VarRef 承接 inline 文档写回。
        let is_write = !matches!(
            rc.upper.as_str(),
            "XML_DOCUMENT" | "XML_EXIST" | "XML_RELEASE" | "XML_TOSTR"
                | "XML_GET" | "XML_GET_BYNAME"
        );
        // r12 goal①：XML_GET/GET_BYNAME 第 3 参局部/参数字符串数组登记帧写回。
        // r14 goal①：写族首参（inline 文档局部/参数标量串）同样登记帧写回，
        // 使 builtins 回写 inline_outer 时直达帧槽，而非落 store resolve_id 失败。
        let mut frame_targets = std::collections::HashMap::new();
        if let Some(dn) = &arg2_ref {
            if let Some(di) = rc.arg_at(2) {
                register_frame_write(e, dn, di, &mut frame_targets)?;
            }
        }
        if is_write {
            if let Some((dn, _)) = &arg0_target {
                if let Some(di) = rc.arg_at(0) {
                    register_frame_write(e, dn, di, &mut frame_targets)?;
                }
            }
        }
        let source_line = e.current_source_line();
        let KernelExec {
            host, sys, locals_int, locals_str, args_int, args_str, globals_int, globals_str, ..
        } = e;
        let store = sys.store_mut();
        let mut port = StoreVariablePort::new(store, &rc.image_funcs)
            .with_channels(
                WriteChannels {
                    frame_int: Some(locals_int.as_mut_slice()),
                    frame_str: Some(locals_str.as_mut_slice()),
                    arg_int: Some(args_int.as_mut_slice()),
                    arg_str: Some(args_str.as_mut_slice()),
                    global_int: Some(globals_int.as_mut_slice()),
                    global_str: Some(globals_str.as_mut_slice()),
                },
                frame_targets,
            );
        let mut fresh = StatefulState::default();
        let state: &mut StatefulState = match host.as_mut() {
            Some(h) => &mut h.stateful_state,
            None => &mut fresh,
        };
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut port).build(),
            state,
        );
        if let Some(dest) = arg2_ref {
            ctx.set_xml_string_target(dest);
        }
        if is_write {
            if let Some((dest, indices)) = arg0_target {
                ctx.set_xml_inline_target_at(dest, indices);
            }
        }
        let result =
            rusera_vm_builtins::stateful::invoke_stateful_named(&rc.upper, &values, &mut ctx);
        let v = with_source_line(result, source_line)?;
        Ok(Some(v))
    
}

// ---------------- exec 符号权威入口：与存储共享同一 `SymbolService`，无第二份状态 ----------------

impl<S: FlatStmtSource> KernelExec<S> {
    /// 内核符号查询元数据权威（宏名 / 用户函数种类 / RELATION 逆引）。直接借自当前系统
    /// store 的共享句柄；`set_system_store` 换 store 后自动指向新 store 绑定的权威。
    pub fn symbol_service(&self) -> &rusera_vm_types::SymbolService {
        self.system_store().symbol_service()
    }

    /// 装配/装载注入外部权威服务：替 store 换绑共享句柄；此后 exec 读取、store 兼容代理与
    /// 调用方持有的原服务为同一份数据。
    pub fn install_symbol_service(&mut self, symbols: rusera_vm_types::SymbolService) {
        self.system_store_mut().install_symbol_service(symbols);
    }
}

// ---------------- 装配侧数据源注入 helper（仅测试保留；正式装配用 SymbolService 注入）----------------

/// 把 `func_meta::FunctionTable` 的方法旗标批量写入 store 用户函数种类槽，
/// 供 EXISTFUNCTION/EXISTMETH 返回精确位（Kotlin `SymbolQueryMethods.kt:65-84`）：
/// `#FUNCTIONS`（`returns_str`）→ 3（StringMethod）；`#FUNCTION`（`is_method`）→ 2
/// （IntMethod）；普通 @label 不注入，适配器对 image 存在者回退位 1。
///
    /// 装配侧在构造 `KernelExec` 并拿到 `FunctionTable` 后调用
    /// [`KernelExec::symbol_service`] 直接写入；eval_ref_stateful 的 Defined 臂经
    /// [`StoreVariablePort::user_function_kind`] 读取同一权威。
///
/// L35-P3-1 复核（2026-12-27）：全仓零生产调用方（本文件 `w28_l5_seed_tests` 之外无引用），
/// 收 `#[cfg(test)]` 并撤 `lib.rs` 公开导出；session 装配面将来真接 FunctionTable 播种时再提回生产。
#[cfg(test)]
pub fn seed_function_kinds_from_table<S: FlatStmtSource>(
    exec: &mut KernelExec<S>,
    table: &crate::FunctionTable,
) {
    let symbols = exec.symbol_service();
    for m in table.all() {
        if m.returns_str {
            symbols.set_user_function_kind(&m.key, 3);
        } else if m.is_method {
            symbols.set_user_function_kind(&m.key, 2);
        }
    }
}

/// 把 loader/ir 解析出的 `#DEFINE` 宏名表写入 store，供 ISDEFINED/ENUMMACRO 查询
/// （Kotlin `SymbolQueryMethods.kt:54-60`）。生产宏名提取在 rusera-vm-ir/runtime
/// 侧；装配侧取得 `Vec<String>` 后调用本函数。
///
/// L35-P3-1 复核（2026-12-27）：全仓零生产调用方，仅测试保留（同 `seed_function_kinds_from_table`）。
#[cfg(test)]
pub fn seed_macro_names<S: FlatStmtSource>(
    exec: &mut KernelExec<S>,
    names: impl IntoIterator<Item = String>,
) {
    exec.symbol_service()
        .set_macro_names(names.into_iter().collect());
}

#[cfg(test)]
mod w28_l5_seed_tests {
    use super::*;
    use crate::source::ProgramBuilder;
    use crate::vm::ExecConfig;
    use crate::func_meta::{FunctionTable, ProcFuncMeta};

    fn meta(index: i32, key: &str, is_method: bool, returns_str: bool) -> ProcFuncMeta {
        let mut m = ProcFuncMeta::new(index, key).expect("meta");
        m.is_method = is_method;
        m.returns_str = returns_str;
        m
    }

    fn empty_exec() -> KernelExec<impl FlatStmtSource> {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        let img = b.finish().expect("image");
        KernelExec::new(img, ExecConfig::default())
    }

    #[test]
    fn function_table_seed_maps_precise_method_bits() {
        let table = FunctionTable::new(vec![
            meta(0, "FUNC_INT", true, false),
            meta(1, "FUNC_STR", false, true),
            meta(2, "FUNC_PLAIN", false, false),
        ])
        .expect("table");
        let mut exec = empty_exec();
        seed_function_kinds_from_table(&mut exec, &table);
        let s = exec.system_store();
        assert_eq!(s.user_function_kind("FUNC_INT"), Some(2));
        assert_eq!(s.user_function_kind("FUNC_STR"), Some(3));
        // 普通 @label 不注入：留给适配器按 image 存在回退 Plain=1。
        assert_eq!(s.user_function_kind("FUNC_PLAIN"), None);
    }

    #[test]
    fn macro_names_seed_lands_in_store() {
        let mut exec = empty_exec();
        seed_macro_names(&mut exec, vec!["MYMACRO".to_string(), "OTHER".to_string()]);
        assert_eq!(
            exec.system_store().macro_names().as_slice(),
            &["MYMACRO".to_string(), "OTHER".to_string()]
        );
    }

    #[test]
    fn symbol_authority_is_shared_across_store_exec_and_store_replacement() {
        use rusera_vm_types::SymbolService;

        let authority = SymbolService::new();
        let mut exec = empty_exec();
        exec.install_symbol_service(authority.share());
        assert!(exec.symbol_service().same_instance(&authority));
        assert!(exec.system_store().symbol_service().same_instance(&authority));
        assert!(exec.system_store().share_symbols().same_instance(&authority));

        authority.set_macro_names(vec!["BETA".into(), "ALPHA".into()]);
        authority.set_user_function_kind("func_int", 2);
        authority.set_user_function_kind("FUNC_STORE", 3);
        let mut relations = std::collections::BTreeMap::new();
        relations.insert("NAME".to_string(), 7);
        authority.set_relation_keywords(relations);

        // exec 的兼容 store 代理与真实查询端口都直接看到权威写入。
        assert_eq!(
            exec.system_store().macro_names().as_slice(),
            &["BETA".to_string(), "ALPHA".to_string()],
            "宏名保持源表顺序"
        );
        assert_eq!(exec.system_store().user_function_kind("func_int"), Some(2));
        assert_eq!(exec.system_store().relation_keywords().get("NAME"), Some(&7));
        {
            let port = StoreVariablePort::new(exec.system_store_mut(), &[]);
            assert_eq!(port.user_function_kind("FUNC_INT").unwrap(), Some(UserFuncKind::IntMethod));
            assert_eq!(port.user_function_kind("func_store").unwrap(), Some(UserFuncKind::StringMethod));
            assert_eq!(
                port.enum_names(EnumKind::Macro).unwrap(),
                vec!["BETA".to_string(), "ALPHA".to_string()]
            );
            assert_eq!(
                port.enum_names(EnumKind::Function).unwrap(),
                vec!["FUNC_INT".to_string(), "FUNC_STORE".to_string()],
                "追加段从 BTreeMap 借用视图升序收集，无重复快照"
            );
            assert!(port.is_defined("beta").unwrap(), "ISDEFINED 经权威宏表忽略大小写");
        }

        // store 代理写回同一权威，exec 查询路径立即可见。
        exec.system_store_mut().set_user_function_kind("func_from_store", 2);
        exec.system_store_mut().insert_relation_keyword("NICKNAME", 4);
        assert_eq!(authority.user_function_kind("FUNC_FROM_STORE"), Some(2));
        assert_eq!(authority.relation_keywords().get("NICKNAME"), Some(&4));
        {
            let port = StoreVariablePort::new(exec.system_store_mut(), &[]);
            assert_eq!(port.user_function_kind("func_from_store").unwrap(), Some(UserFuncKind::IntMethod));
        }

        // runtime 引导/换 store：新 store 绑定同一权威，exec 访问器自动跟随，无第二份状态。
        let replacement = rusera_vm_store::VariableStore::new_system(4)
            .with_symbol_service(authority.share());
        exec.set_system_store(replacement);
        assert!(exec.symbol_service().same_instance(&authority));
        assert_eq!(
            exec.system_store().macro_names().as_slice(),
            &["BETA".to_string(), "ALPHA".to_string()]
        );
        assert_eq!(exec.system_store().user_function_kind("FUNC_FROM_STORE"), Some(2));
        assert_eq!(exec.system_store().relation_keywords().get("NICKNAME"), Some(&4));

        // 未绑定的新 store 是独立权威，不与旧服务串数据。
        let isolated_store = rusera_vm_store::VariableStore::new_system(2);
        assert!(!isolated_store.symbol_service().same_instance(&authority));
        assert!(isolated_store.macro_names().is_empty());
    }

    /// 种子注入后经真实内建路径（`macro_table`）查询：EXISTMETH 存在方法名返回 1/2、
    /// 普通函数与缺失返回 0；EXISTFUNCTION 普通 1 / #FUNCTION 2 / #FUNCTIONS 3 / 缺失 0。
    /// 锚：Kotlin `SymbolQueryMethods.kt:65-84,173-177`。
    #[test]
    fn exist_meth_and_function_report_seeded_bits() {
        let table = FunctionTable::new(vec![
            meta(0, "FUNC_INT", true, false),
            meta(1, "FUNC_STR", false, true),
            meta(2, "FUNC_PLAIN", false, false),
        ])
        .expect("table");
        let mut exec = empty_exec();
        seed_function_kinds_from_table(&mut exec, &table);

        let mut state = StatefulState::default();
        let plain = ["FUNC_PLAIN".to_string()];
        let store = exec.system_store_mut();
        let mut port = StoreVariablePort::new(store, &plain);
        let mut ctx = StatefulContext::new(
            Hosts::builder().variable_store(&mut port).build(),
            &mut state,
        );

        let query = |builtin: &str, name: &str, ctx: &mut StatefulContext| -> i64 {
            let v = rusera_vm_builtins::stateful::invoke_stateful_named(
                builtin,
                &[Some(Value::Str(ErbStr::from_str(name)))],
                ctx,
            )
            .expect("invoke");
            match v {
                Value::Int(i) => i,
                other => panic!("{builtin} 返回非整数: {other:?}"),
            }
        };

        assert_eq!(query("EXISTMETH", "FUNC_INT", &mut ctx), 1);
        assert_eq!(query("EXISTMETH", "FUNC_STR", &mut ctx), 2);
        assert_eq!(query("EXISTMETH", "FUNC_PLAIN", &mut ctx), 0);
        assert_eq!(query("EXISTMETH", "NO_SUCH", &mut ctx), 0);

        assert_eq!(query("EXISTFUNCTION", "FUNC_INT", &mut ctx), 2);
        assert_eq!(query("EXISTFUNCTION", "FUNC_STR", &mut ctx), 3);
        assert_eq!(query("EXISTFUNCTION", "FUNC_PLAIN", &mut ctx), 1);
        assert_eq!(query("EXISTFUNCTION", "NO_SUCH", &mut ctx), 0);
    }
}

/// L35-P1-5 / ADR-FIX-008 回归：STR 数组端口（overlay / 帧切片 / store def）全链
/// 按 UTF-16 code unit 原样搬运，孤立高/低代理项与成对代理项均不得被替换为 U+FFFD。
#[cfg(test)]
mod str_port_utf16_tests {
    use super::*;
    use crate::source::{
        NamedVar, NamedVarLookup, NamedVarTable, ProgramBuilder, Site, NO_EXPR, OP_RETURN,
        VAR_ARG_STR, VAR_GLOBAL_STR, VAR_LOCAL_STR,
    };
    use crate::vm::{ExecConfig, Frame};
    use rusera_vm_store::{make_def, Storage};

    fn meta(name: &str, entry: u32, end: u32) -> crate::source::FuncMeta {
        crate::source::FuncMeta {
            name: name.to_string(),
            entry,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        }
    }

    fn str_array(kind: u8, base: u32, len: u32) -> NamedVarLookup {
        NamedVarLookup::Found(NamedVar {
            kind,
            base,
            len,
            rank: 1,
            dims: [len, 0, 0],
            is_str: true,
        })
    }

    fn lone_samples() -> [ErbStr; 3] {
        [
            ErbStr::from_units(&[0xD800]),
            ErbStr::from_units(&[0xDC00]),
            ErbStr::from_units(&[0x0041, 0xD800, 0xDC00, 0xD83D, 0xDE00, 0xFFFD]),
        ]
    }

    #[test]
    fn store_str_def_roundtrip_preserves_lone_surrogates() {
        let [hi, lo, mixed] = lone_samples();
        let defs = vec![make_def("S", Storage::GStr1, 0, &[3], true)];
        let mut store = VariableStore::from_defs(defs, 0);
        {
            let mut port = StoreVariablePort::new(&mut store, &[]);
            port.write_str_var("S", 0, &hi).unwrap();
            port.write_str_var("S", 1, &lo).unwrap();
            port.write_str_var_at("S", &[2], &mixed).unwrap();
            assert_eq!(port.read_str_var("S", 0).unwrap().units(), hi.units());
            assert_eq!(port.read_str_var("S", 1).unwrap().units(), lo.units());
            assert_eq!(port.read_str_var("S", 2).unwrap().units(), mixed.units());
        }
        let id = store.def_id("S").expect("S def");
        assert_eq!(store.read_str_def(id, &[0]).unwrap().units(), hi.units());
        assert_eq!(store.read_str_def(id, &[1]).unwrap().units(), lo.units());
        assert_eq!(store.read_str_def(id, &[2]).unwrap().units(), mixed.units());
    }

    #[test]
    fn overlay_collects_local_arg_global_str_arrays_without_loss() {
        let [hi, lo, mixed] = lone_samples();
        let mut b = ProgramBuilder::new();
        b.globals(0, 2);
        let local_e = b.var_expr(crate::source::VarRef::LocalStr(0));
        let arg_e = b.var_expr(crate::source::VarRef::ArgStr(0));
        let global_e = b.var_expr(crate::source::VarRef::GlobalStr(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        let mut m = meta("MAIN", 0, end);
        m.local_str = 2;
        m.arg_str = 2;
        m.str_required = 2;
        b.add_func(m);
        let mut named = NamedVarTable::new(0, 0, 0);
        named.insert_private(0, "L", str_array(VAR_LOCAL_STR, 0, 2));
        named.insert_private(0, "P", str_array(VAR_ARG_STR, 0, 2));
        named.insert_global("G", str_array(VAR_GLOBAL_STR, 0, 2));
        b.set_named_vars(named);
        let img = b.finish().expect("image");
        let mut exec = KernelExec::new(img, ExecConfig::default());
        exec.frames.push(Frame {
            fn_id: 0,
            pc: 0,
            int_base: 0,
            int_len: 0,
            str_base: 0,
            str_len: 2,
            arg_int_base: 0,
            arg_int_len: 0,
            arg_str_base: 0,
            arg_str_len: 2,
            ret_dst: 0,
            ret_str: false,
            tail_skip: 0,
            charged_vars: 0,
            loop_base: 0,
            ref_base: 0,
            ref_len: 0,
            float_base: 0,
            float_len: 0,
            const_int_lo: 0,
            const_int_hi: 0,
            const_str_lo: 0,
            const_str_hi: 0,
        });
        exec.locals_str = vec![Some(hi.clone()), Some(lo.clone())];
        exec.args_str = vec![lo.clone(), mixed.clone()];
        exec.globals_str = vec![mixed.clone(), hi.clone()];

        let mut overlay = LocalArrayOverlay::default();
        collect_local_array_overlay(&mut exec, "L", local_e, &mut overlay).unwrap();
        collect_local_array_overlay(&mut exec, "P", arg_e, &mut overlay).unwrap();
        collect_local_array_overlay(&mut exec, "G", global_e, &mut overlay).unwrap();
        assert_eq!(overlay.strs["L"][0].units(), hi.units());
        assert_eq!(overlay.strs["L"][1].units(), lo.units());
        assert_eq!(overlay.strs["P"][1].units(), mixed.units());
        assert_eq!(overlay.strs["G"][0].units(), mixed.units());

        let port = StoreVariablePort::new(exec.system_store_mut(), &[]).with_overlay(&overlay);
        assert_eq!(port.array_len("P").unwrap(), 2);
        assert_eq!(port.read_str_var("L", 0).unwrap().units(), hi.units());
        assert_eq!(port.read_str_var("P", 1).unwrap().units(), mixed.units());
        assert_eq!(port.read_str_var("G", 0).unwrap().units(), mixed.units());
    }

    #[test]
    fn frame_str_write_routes_local_arg_global_preserving_units() {
        let [hi, lo, mixed] = lone_samples();
        let mut b = ProgramBuilder::new();
        b.globals(0, 2);
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        b.add_func(meta("MAIN", 0, end));
        let img = b.finish().expect("image");
        let mut exec = KernelExec::new(img, ExecConfig::default());

        let mut locals_int = vec![0i64; 2];
        let mut locals_str = vec![None; 2];
        let mut args_int = vec![0i64; 2];
        let mut args_str = vec![ErbStr::empty(); 2];
        let mut globals_int = vec![0i64; 2];
        let mut globals_str = vec![ErbStr::empty(); 2];
        let mut targets = std::collections::HashMap::new();
        for (name, arena) in [
            ("L", FrameArena::Local),
            ("P", FrameArena::Arg),
            ("G", FrameArena::Global),
        ] {
            targets.insert(
                name.to_string(),
                FrameTarget { arena, kind: FrameKind::Str, base: 0, len: 2 },
            );
        }
        {
            let mut port = StoreVariablePort::new(exec.system_store_mut(), &[])
                .with_channels(
                    WriteChannels {
                        frame_int: Some(locals_int.as_mut_slice()),
                        frame_str: Some(locals_str.as_mut_slice()),
                        arg_int: Some(args_int.as_mut_slice()),
                        arg_str: Some(args_str.as_mut_slice()),
                        global_int: Some(globals_int.as_mut_slice()),
                        global_str: Some(globals_str.as_mut_slice()),
                    },
                    targets,
                );
            port.write_str_var("L", 0, &hi).unwrap();
            port.write_str_var_at("P", &[1], &lo).unwrap();
            port.write_str_var("G", 1, &mixed).unwrap();
            // 读回到端口仍按码元一致（frame_targets 读路径）。
            assert_eq!(port.read_str_var("L", 0).unwrap().units(), hi.units());
            assert_eq!(port.read_str_var("P", 1).unwrap().units(), lo.units());
            assert_eq!(port.read_str_var("G", 1).unwrap().units(), mixed.units());
        }
        assert_eq!(locals_str[0].as_ref().unwrap().units(), hi.units());
        assert_eq!(args_str[1].units(), lo.units());
        assert_eq!(globals_str[1].units(), mixed.units());
        // Arg 写必须落 args_str，不得错写 locals_str；反之亦然。
        assert!(locals_str[1].as_ref().map_or(true, |s| s.is_empty()));
        assert!(args_str[0].is_empty());
    }
}
