//! W19-L4 内核执行侧：P0-4 数组语句族（ARRAYCOPY/ARRAYSHIFT/ARRAYREMOVE/SWAP/ARRAYSORT）
//! 与 P0-7 长尾小语句族合并站点 [`Site::W19Long`]。
//!
//! 语义权威（只读参考，行号随 1.824 基线）：
//! - ARRAYCOPY：C# `Process.cs:1711-1772`（`CopyArray(src=arg1, dst=arg2)`，Kotlin
//!   `StatementExecutor.kt:2668-2728`）；
//! - ARRAYSHIFT：C# `Process.cs:1614-1660` + `VariableEvaluator.cs:707-773`，
//!   Kotlin `StatementExecutor.kt:2494-2571`；
//! - ARRAYREMOVE：C# `Process.cs:1661-1677` + `VariableEvaluator.cs:845-887`，
//!   Kotlin `StatementExecutor.kt:2574-2606`；
//! - ARRAYSORT：C# `Process.cs:1678-1710` + `VariableEvaluator.cs:889-958`，
//!   Kotlin `StatementExecutor.kt:2609-2660`；
//! - SWAP：C# `Process.cs:1371-1395`，Kotlin `StatementExecutor.kt:2177-2193`。
//!
//! 数组在本内核按一维平铺槽建模：`dst: VarRef` 指向元素 0，元素 `i` 经
//! [`elem_ref`] 重建同种类 `VarRef` 后走既有 `read/write_*_var`。系统数组
//! （Sys/Dyn）与长度未知的形态在本 lane 显式 `Unsupported`，不伪装成功。
#![forbid(unsafe_code)]

use rusera_vm_ports::host_state::{AudioChannel, AudioPort};
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

use crate::dispatch::Action;
use crate::source::{
    ArrayRemoveSite, ArrayShiftSite, ArraySortSite, FlatStmtSource, NamedVarLookup, Site, StmtIdx,
    SwapSite, VarRef, NO_EXPR, VAR_ARG_INT, VAR_ARG_STR, VAR_GLOBAL_INT, VAR_GLOBAL_STR,
    VAR_LOCAL_INT, VAR_LOCAL_STR,
};
use crate::vm::KernelExec;

/// [`Site::W19Long`] 的 `kind` 取值（与 runtime lowering 侧约定一致）。
pub(crate) mod long_kind {
    pub const DEL_CHARA: u8 = 1;
    /// W20-L1：LOADCHARA 经 OP_W19_LONG 兼容站点承载。
    pub const LOAD_CHARA: u8 = 2;
    /// W20-L1：SAVECHARA 经 OP_W19_LONG 兼容站点承载。
    pub const SAVE_CHARA: u8 = 3;
    pub const RESET_STAIN: u8 = 4;
    pub const DOTRAIN: u8 = 5;
    pub const SET_IMAGE_LAYER_L: u8 = 6;
    pub const RANDOMIZE: u8 = 7;
    pub const INIT_RAND: u8 = 8;
    pub const DUMP_RAND: u8 = 9;
    pub const QUIT: u8 = 10;
    pub const PLAY_SOUND: u8 = 11;
    pub const SET_SOUND_VOLUME: u8 = 12;
    pub const PLAY_BGM: u8 = 13;
    pub const CALL_SHARP: u8 = 14;
    /// W20-L3 B8：CLEARTEXTBOX（C# Process.cs:1798-1800）。
    pub const CLEAR_TEXT_BOX: u8 = 15;
    /// W20-L3 B8：PRINT_RECT（Kotlin StatementExecutor.kt:656-657，显示图形端口缺口）。
    pub const PRINT_RECT: u8 = 16;
    /// W20-L3 B8：PRINT_SPACE（Kotlin StatementExecutor.kt:658-659，显示图形端口缺口）。
    pub const PRINT_SPACE: u8 = 17;
    // ── W27-L3：变量/数组/角色表长尾（原 variable_slots::kind）──
    pub const DEL_ALL_CHARA: u8 = 26;
    pub const REF: u8 = 27;
    pub const ADD_DEF_CHARA: u8 = 28;
    pub const UPCHECK: u8 = 29;
    pub const CUPCHECK: u8 = 30;
    pub const SORT_CHARA: u8 = 31;
    // ── W27-L2：显示渲染/样式/工具提示（原 display::display_kind）──
    pub const BAR: u8 = 40;
    pub const BARL: u8 = 41;
    pub const SET_BG_COLOR_BY_NAME: u8 = 42;
    pub const HTML_ISLAND: u8 = 43;
    pub const HTML_ISLAND_CLEAR: u8 = 44;
    pub const PRINT_ABL: u8 = 45;
    pub const PRINT_PALAM: u8 = 46;
    pub const PRINT_ITEM: u8 = 47;
    pub const PRINT_SHOPITEM: u8 = 48;
    pub const SET_BG_IMAGE: u8 = 49;
    pub const REMOVE_BG_IMAGE: u8 = 50;
    pub const CLEAR_BG_IMAGE: u8 = 51;
    pub const PRINT_IMG: u8 = 52;
    // ── W27-L5：系统/音频/更新/退出族（原 system_statements::kind）──
    pub const SET_BGM_VOLUME: u8 = 53;
    pub const SKIP_LOG: u8 = 54;
    pub const FORCE_KANA: u8 = 55;
    pub const UPDATE_CHECK: u8 = 56;
    pub const CALL_TRAIN: u8 = 57;
    pub const STOP_CALL_TRAIN: u8 = 58;
    pub const FORCE_QUIT: u8 = 59;
    pub const QUIT_AND_RESTART: u8 = 60;
    pub const FORCE_QUIT_AND_RESTART: u8 = 61;
}

/// 空音频槽先 materialize：`AudioPort::info` 在 ports 层是 Factory 副作用入口，
/// 返回 `Option<SoundInfo>` 而非错误通道，故这里显式弃值并命名调用意图。
pub(crate) fn materialize_audio_slot<A: AudioPort + ?Sized>(audio: &mut A, channel: AudioChannel) {
    let _ = audio.info(channel);
}

/// 把数组基址 `base` 的第 `i` 个元素重建为同种类 `VarRef`。
fn elem_ref(base: VarRef, i: u32) -> Option<VarRef> {
    let add = |x: u32| x.checked_add(i);
    Some(match base {
        VarRef::GlobalInt(x) => VarRef::GlobalInt(add(x)?),
        VarRef::GlobalStr(x) => VarRef::GlobalStr(add(x)?),
        VarRef::LocalInt(x) => VarRef::LocalInt(add(x)?),
        VarRef::LocalStr(x) => VarRef::LocalStr(add(x)?),
        VarRef::ArgInt(x) => VarRef::ArgInt(add(x)?),
        VarRef::ArgStr(x) => VarRef::ArgStr(add(x)?),
        _ => return None,
    })
}

fn unsupported<S: FlatStmtSource>(e: &KernelExec<S>, what: &str) -> ErbError {
    e.exec_error(ExecErrorKind::UnsupportedStatement, what)
}

/// 求值 PLAYSOUND/PLAYBGM 的文件名实参。缺表达式按 InvalidOperand 报错，
/// 不把缺失实参伪装成空文件名成功（C# 解析期即要求 SP_HTML_PRINT 实参）；
/// 数值实参按字符串化兜底（与 extended_statements::eval_str 同式）。
fn eval_audio_file<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    idx: u32,
) -> Result<ErbStr, ErbError> {
    if idx == NO_EXPR {
        return Err(e.exec_error(
            ExecErrorKind::InvalidOperand,
            "audio statement: 缺少文件名表达式",
        ));
    }
    e.eval_text(idx)
}

/// 只读取数组 `[start, start + len)` 区间（避免整表 load/clone；未触及区段不动）。
fn load_int_range<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    base: VarRef,
    start: usize,
    len: usize,
) -> Result<Vec<i64>, ErbError> {
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let r = elem_ref(base, (start + i) as u32).ok_or_else(|| {
            unsupported(e, "array operation on unsupported VarRef kind (Sys/Dyn array)")
        })?;
        out.push(e.read_int_var(r)?);
    }
    Ok(out)
}

fn store_int_range<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    base: VarRef,
    start: usize,
    vals: &[i64],
) -> Result<(), ErbError> {
    for (i, &v) in vals.iter().enumerate() {
        let r = elem_ref(base, (start + i) as u32).ok_or_else(|| {
            unsupported(e, "array write on unsupported VarRef kind (Sys/Dyn array)")
        })?;
        e.write_int_var(r, v)?;
    }
    Ok(())
}

fn load_str_range<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    base: VarRef,
    start: usize,
    len: usize,
) -> Result<Vec<ErbStr>, ErbError> {
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let r = elem_ref(base, (start + i) as u32).ok_or_else(|| {
            unsupported(e, "array operation on unsupported VarRef kind (Sys/Dyn array)")
        })?;
        out.push(e.read_str_var(r)?);
    }
    Ok(out)
}

fn store_str_range<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    base: VarRef,
    start: usize,
    vals: &[ErbStr],
) -> Result<(), ErbError> {
    for (i, v) in vals.iter().enumerate() {
        let r = elem_ref(base, (start + i) as u32).ok_or_else(|| {
            unsupported(e, "array write on unsupported VarRef kind (Sys/Dyn array)")
        })?;
        e.write_str_var(r, v.clone())?;
    }
    Ok(())
}

/// ARRAYREMOVE（C# `Process.cs:1661-1677`；Kotlin `StatementExecutor.kt:2574-2606`）。
pub(crate) fn h_array_remove<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::ArrayRemove(payload) = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "arrayremove site mismatch"));
    };
    let ArrayRemoveSite { dst, len, is_str, start, count } = *payload;
    if len == 0 {
        return Err(unsupported(e, "ARRAYREMOVE: array length unknown (system/chara array not supported)"));
    }
    let start = if start == NO_EXPR { 0 } else { e.eval_int(start)? };
    if start < 0 {
        return Err(e.code_error(&format!("ARRAYREMOVE函数: 第2个参数被是负值({start})")));
    }
    let cnt = if count == NO_EXPR { 0 } else { e.eval_int(count)? };
    let len_i = len as i64;
    if start >= len_i {
        return Err(e.code_error(&format!(
            "命令ARRAYREMOVE的第二个参数({start})超出了数组的范围"
        )));
    }
    // 只搬迁受影响后缀 [start, len)：尾部前移 num 格、末尾补默认值。
    let start_u = start as usize;
    let n = len as usize;
    let num = if cnt <= 0 {
        n.saturating_sub(start_u)
    } else {
        (cnt as usize).min(n.saturating_sub(start_u))
    };
    let tail_start = start_u + num;
    let tail_len = n - tail_start;
    if is_str {
        let mut vals = load_str_range(e, dst, tail_start, tail_len)?;
        vals.resize(tail_len + num, ErbStr::empty());
        store_str_range(e, dst, start_u, &vals)?;
    } else {
        let mut vals = load_int_range(e, dst, tail_start, tail_len)?;
        vals.resize(tail_len + num, 0);
        store_int_range(e, dst, start_u, &vals)?;
    }
    Ok(Action::Next)
}

/// 区间平移通用算法（Kotlin `StatementExecutor.kt:2544-2570` 的 region 版）：
/// `shift>0` 右移（头部填 `fill`），`shift<0` 左移（尾部填 `fill`）；位移超过区间长度则整段填充。
fn shift_region<T: Clone>(region: &mut [T], fill: T, shift: i64) {
    let n = region.len();
    if shift == 0 || n == 0 {
        return;
    }
    let abs = shift.unsigned_abs() as usize;
    if abs >= n {
        for x in region.iter_mut() {
            *x = fill.clone();
        }
        return;
    }
    let old = region.to_vec();
    if shift > 0 {
        let keep = n - abs;
        for i in 0..abs {
            region[i] = fill.clone();
        }
        for i in 0..keep {
            region[abs + i] = old[i].clone();
        }
    } else {
        let keep = n - abs;
        for i in 0..keep {
            region[i] = old[abs + i].clone();
        }
        for i in keep..n {
            region[i] = fill.clone();
        }
    }
}

/// ARRAYSHIFT（C# `Process.cs:1614-1660`；Kotlin `StatementExecutor.kt:2494-2571`）。
pub(crate) fn h_array_shift<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::ArrayShift(payload) = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "arrayshift site mismatch"));
    };
    let ArrayShiftSite { dst, len, is_str, shift, fill, start, end } = *payload;
    if len == 0 {
        return Err(unsupported(e, "ARRAYSHIFT: array length unknown (system/chara array not supported)"));
    }
    let shift_v = if shift == NO_EXPR { 0 } else { e.eval_int(shift)? };
    let start_v = if start == NO_EXPR { 0 } else { e.eval_int(start)? };
    let end_eval = if end == NO_EXPR { None } else { Some(e.eval_int(end)?) };
    let fill_str = if is_str {
        if fill == NO_EXPR { ErbStr::empty() } else { match e.eval_value(fill)? {
            Value::Str(s) => s,
            _ => return Err(e.exec_error(ExecErrorKind::InvalidOperand, "ARRAYSHIFT fill must be string")),
        } }
    } else { ErbStr::empty() };
    let fill_int = if is_str { 0 } else if fill == NO_EXPR { 0 } else { e.eval_int(fill)? };
    if shift_v == 0 {
        return Ok(Action::Next);
    }
    if shift_v == i64::MIN {
        return Err(e.code_error(&format!("ARRAYSHIFT函数: 第2个参数溢出（{shift_v}）")));
    }
    if start_v < 0 {
        return Err(e.code_error(&format!("ARRAYSHIFT函数: 第4个参数被是负值({start_v})")));
    }
    let len_i = len as i64;
    if start_v >= len_i {
        return Err(e.code_error(&format!(
            "命令ARRAYSHIFT的第四个参数({start_v})超出了数组的范围"
        )));
    }
    // end：缺省 = 到末尾（-1）；显式 0 = 整条 no-op；负值报错。
    let end_v: Option<i64> = if let Some(ev) = end_eval {
        if ev < 0 {
            return Err(e.code_error(&format!("ARRAYSHIFT函数: 第5个参数被是负值({ev})")));
        }
        if ev == 0 {
            return Ok(Action::Next);
        }
        Some(ev)
    } else {
        None
    };
    let start_u = start_v as usize;
    let mut num = match end_v {
        None => len as usize - start_u,
        Some(ev) => (ev as usize).saturating_sub(start_u),
    };
    if start_u + num > len as usize {
        num = len as usize - start_u;
    }
    if num == 0 {
        return Ok(Action::Next);
    }
    if is_str {
        let mut region = load_str_range(e, dst, start_u, num)?;
        shift_region(&mut region, fill_str, shift_v);
        store_str_range(e, dst, start_u, &region)?;
    } else {
        let mut region = load_int_range(e, dst, start_u, num)?;
        shift_region(&mut region, fill_int, shift_v);
        store_int_range(e, dst, start_u, &region)?;
    }
    Ok(Action::Next)
}

/// ARRAYSORT（C# `Process.cs:1678-1710`；Kotlin `StatementExecutor.kt:2609-2660`）。
pub(crate) fn h_array_sort<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::ArraySort(payload) = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "arraysort site mismatch"));
    };
    let ArraySortSite { dst, len, is_str, order, start, end } = *payload;
    if len == 0 {
        return Err(unsupported(e, "ARRAYSORT: array length unknown (system/chara array not supported)"));
    }
    let start_v = if start == NO_EXPR { 0 } else { e.eval_int(start)? };
    if start_v < 0 {
        return Err(e.code_error(&format!("ARRAYSORT函数: 第3个参数被是负值({start_v})")));
    }
    let len_i = len as i64;
    // count 缺省 = -1（排到末尾）；显式 0 = no-op；负值报错（文案照抄 Kotlin 复刻的官方 quirks）。
    let mut count_v: i64 = if end == NO_EXPR { -1 } else { e.eval_int(end)? };
    if end != NO_EXPR {
        if count_v < 0 {
            return Err(e.code_error(&format!("ARRAYSORT函数: 第4个参数被是负值({count_v})")));
        }
        if count_v == 0 {
            return Ok(Action::Next);
        }
    }
    if start_v >= len_i {
        return Err(e.code_error(&format!(
            "命令ARRAYSORT的第三参数({start_v})超出了数组的范围"
        )));
    }
    if count_v <= 0 {
        count_v = len_i - start_v;
    }
    let Some(end_v) = start_v.checked_add(count_v) else {
        return Err(e.code_error(&format!(
            "命令ARRAYSORTの第３引数({start_v})と第4変数({count_v})の和が配列の範囲を超えています"
        )));
    };
    if end_v > len_i {
        return Err(e.code_error(&format!(
            "命令ARRAYSORTの第３引数({start_v})と第4変数({count_v})の和が配列の範囲を超えています"
        )));
    }
    let start_u = start_v as usize;
    let end_u = end_v as usize;
    let desc = order == 2;
    if is_str {
        let mut region = load_str_range(e, dst, start_u, end_u - start_u)?;
        region.sort_by(|a, b| a.units().cmp(b.units()));
        if desc {
            region.reverse();
        }
        store_str_range(e, dst, start_u, &region)?;
    } else {
        let mut region = load_int_range(e, dst, start_u, end_u - start_u)?;
        region.sort_unstable();
        if desc {
            region.reverse();
        }
        store_int_range(e, dst, start_u, &region)?;
    }
    Ok(Action::Next)
}

/// SWAP（C# `Process.cs:1371-1395`；Kotlin `StatementExecutor.kt:2177-2193`）。
pub(crate) fn h_swap<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::Swap(payload) = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "swap site mismatch"));
    };
    let SwapSite { a, b } = *payload;
    let a_str = matches!(a, VarRef::GlobalStr(_) | VarRef::LocalStr(_) | VarRef::ArgStr(_) | VarRef::SysStr(_) | VarRef::DynStr(_));
    let b_str = matches!(b, VarRef::GlobalStr(_) | VarRef::LocalStr(_) | VarRef::ArgStr(_) | VarRef::SysStr(_) | VarRef::DynStr(_));
    if a_str != b_str {
        return Err(e.code_error("需要替换的变量的类型不相同"));
    }
    if a_str {
        let va = e.read_str_var(a)?;
        let vb = e.read_str_var(b)?;
        e.write_str_var(a, vb)?;
        e.write_str_var(b, va)?;
    } else {
        let va = e.read_int_var(a)?;
        let vb = e.read_int_var(b)?;
        e.write_int_var(a, vb)?;
        e.write_int_var(b, va)?;
    }
    Ok(Action::Next)
}

/// ARRAYCOPY 的数组端点：用户变量走一维平铺槽，实存系统变量（如 `RESULTS`）走
/// [`KernelExec::sys`] 仓储；两者在复制循环里按同一口径读写。
#[derive(Clone, Copy)]
enum ArrayEndpoint {
    Flat { base: VarRef, len: u32, is_str: bool },
    Sys { id: u32, len: u32, is_str: bool },
}

impl ArrayEndpoint {
    fn len(self) -> u32 {
        match self {
            Self::Flat { len, .. } | Self::Sys { len, .. } => len,
        }
    }
    fn is_str(self) -> bool {
        match self {
            Self::Flat { is_str, .. } | Self::Sys { is_str, .. } => is_str,
        }
    }
}

/// 按运行期名字解析一维数组（ARRAYCOPY 用）。判序对齐 Kotlin `resolveVarInfo`：
/// 先查降级期具名用户表（私有/全局），再回落保留伪数组 `RESULT`/`COUNT`（本内核用
/// 平铺保留槽模拟），再查系统变量仓储（`RESULTS` 等实存系统数组）；未知名报 CodeEE。
fn resolve_named_array<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name: &str,
) -> Result<ArrayEndpoint, ErbError> {
    let fn_id = e.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
    match e.image().named_user_var(name, fn_id) {
        NamedVarLookup::Found(nv) => {
            let base = match nv.kind {
                VAR_GLOBAL_INT => VarRef::GlobalInt(nv.base),
                VAR_GLOBAL_STR => VarRef::GlobalStr(nv.base),
                VAR_LOCAL_INT => VarRef::LocalInt(nv.base),
                VAR_LOCAL_STR => VarRef::LocalStr(nv.base),
                VAR_ARG_INT => VarRef::ArgInt(nv.base),
                VAR_ARG_STR => VarRef::ArgStr(nv.base),
                _ => {
                    return Err(unsupported(
                        e,
                        "ARRAYCOPY: unsupported named variable kind (Sys/REF/FLOAT)",
                    ))
                }
            };
            Ok(ArrayEndpoint::Flat { base, len: nv.len, is_str: nv.is_str })
        }
        NamedVarLookup::Unsupported(reason) => Err(unsupported(
            e,
            &format!("ARRAYCOPY: variable `{name}` unsupported at lowering: {reason}"),
        )),
        NamedVarLookup::Missing => match name.to_ascii_uppercase().as_str() {
            "RESULT" => Ok(ArrayEndpoint::Flat {
                base: VarRef::GlobalInt(0),
                len: e.image().getvar_result_slots(),
                is_str: false,
            }),
            "COUNT" => Ok(ArrayEndpoint::Flat {
                base: VarRef::GlobalInt(e.image().getvar_count_base()),
                len: e.image().getvar_count_slots(),
                is_str: false,
            }),
            _ => {
                if let Some(id) = e.sys.resolve(name) {
                    let def = e.sys.def(id).ok_or_else(|| {
                        e.exec_error(ExecErrorKind::SiteMismatch, "system variable def missing")
                    })?;
                    let is_str = match def.typ {
                        rusera_vm_store::VarType::Int => false,
                        rusera_vm_store::VarType::Str => true,
                        _ => {
                            return Err(unsupported(
                                e,
                                "ARRAYCOPY: system float variable not supported",
                            ))
                        }
                    };
                    if def.rank != 1 || def.storage.is_chara() {
                        return Err(unsupported(
                            e,
                            &format!("ARRAYCOPY: system variable `{name}` rank/chara unsupported"),
                        ));
                    }
                    Ok(ArrayEndpoint::Sys { id, len: def.dims[0], is_str })
                } else {
                    Err(e.code_error(&format!(
                        "ARRAYCOPY函数: 第1/2个参数(\"{name}\")不是变量名或数组"
                    )))
                }
            }
        },
    }
}

fn load_endpoint_str<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    ep: ArrayEndpoint,
    n: usize,
) -> Result<Vec<ErbStr>, ErbError> {
    let mut out = Vec::with_capacity(n);
    match ep {
        ArrayEndpoint::Flat { base, .. } => {
            for i in 0..n {
                let r = elem_ref(base, i as u32).ok_or_else(|| {
                    unsupported(e, "array operation on unsupported VarRef kind (Sys/Dyn array)")
                })?;
                out.push(e.read_str_var(r)?);
            }
        }
        ArrayEndpoint::Sys { id, .. } => {
            for i in 0..n {
                out.push(e.sys.read_str(id, &[i as i64])?);
            }
        }
    }
    Ok(out)
}

fn store_endpoint_str<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    ep: ArrayEndpoint,
    vals: &[ErbStr],
) -> Result<(), ErbError> {
    match ep {
        ArrayEndpoint::Flat { base, .. } => {
            for (i, v) in vals.iter().enumerate() {
                let r = elem_ref(base, i as u32).ok_or_else(|| {
                    unsupported(e, "array write on unsupported VarRef kind (Sys/Dyn array)")
                })?;
                e.write_str_var(r, v.clone())?;
            }
        }
        ArrayEndpoint::Sys { id, .. } => {
            for (i, v) in vals.iter().enumerate() {
                e.sys.write_str(id, &[i as i64], v.clone())?;
            }
        }
    }
    Ok(())
}

fn load_endpoint_int<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    ep: ArrayEndpoint,
    n: usize,
) -> Result<Vec<i64>, ErbError> {
    let mut out = Vec::with_capacity(n);
    match ep {
        ArrayEndpoint::Flat { base, .. } => {
            for i in 0..n {
                let r = elem_ref(base, i as u32).ok_or_else(|| {
                    unsupported(e, "array operation on unsupported VarRef kind (Sys/Dyn array)")
                })?;
                out.push(e.read_int_var(r)?);
            }
        }
        ArrayEndpoint::Sys { id, .. } => {
            for i in 0..n {
                out.push(e.read_int_sys_def(id, &[i as i64])?);
            }
        }
    }
    Ok(out)
}

fn store_endpoint_int<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    ep: ArrayEndpoint,
    vals: &[i64],
) -> Result<(), ErbError> {
    match ep {
        ArrayEndpoint::Flat { base, .. } => {
            for (i, &v) in vals.iter().enumerate() {
                let r = elem_ref(base, i as u32).ok_or_else(|| {
                    unsupported(e, "array write on unsupported VarRef kind (Sys/Dyn array)")
                })?;
                e.write_int_var(r, v)?;
            }
        }
        ArrayEndpoint::Sys { id, .. } => {
            for (i, &v) in vals.iter().enumerate() {
                e.write_int_sys_def(id, &[i as i64], v)?;
            }
        }
    }
    Ok(())
}

/// ARRAYCOPY（C# `Process.cs:1711-1772`；Kotlin `StatementExecutor.kt:2668-2728`）。
/// 数据流：第 1 参数数组 → 第 2 参数数组（`CopyArray(src, dst)`，Kotlin 注释记 isa 方向相反，按源码）。
pub(crate) fn h_array_copy<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::ArrayCopy { src, dst } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "arraycopy site mismatch"));
    };
    let src_name = match e.eval_value(src)? {
        Value::Str(s) => s,
        _ => return Err(e.exec_error(ExecErrorKind::InvalidOperand, "ARRAYCOPY source name must be string")),
    };
    let dst_name = match e.eval_value(dst)? {
        Value::Str(s) => s,
        _ => return Err(e.exec_error(ExecErrorKind::InvalidOperand, "ARRAYCOPY destination name must be string")),
    };
    let src_name_str = src_name.to_string();
    let dst_name_str = dst_name.to_string();
    let src_ep = resolve_named_array(e, &src_name_str)?;
    let dst_ep = resolve_named_array(e, &dst_name_str)?;
    if src_ep.len() == 0 || dst_ep.len() == 0 {
        let bad = if src_ep.len() == 0 { &src_name_str } else { &dst_name_str };
        return Err(e.code_error(&format!(
            "ARRAYCOPY命令的参数\"{bad}\"不是一个数组变量"
        )));
    }
    if src_ep.is_str() != dst_ep.is_str() {
        return Err(e.code_error("ARRAYCOPY命令的两个参数的数组变量类型不一致"));
    }
    let n = src_ep.len().min(dst_ep.len()) as usize;
    if src_ep.is_str() {
        let src_arr = load_endpoint_str(e, src_ep, n)?;
        store_endpoint_str(e, dst_ep, &src_arr)?;
    } else {
        let src_arr = load_endpoint_int(e, src_ep, n)?;
        store_endpoint_int(e, dst_ep, &src_arr)?;
    }
    Ok(Action::Next)
}

/// P0-7 长尾小语句族合并处理器。纯内建（RNG）真实落地；宿主能力缺口显式 Unsupported。
pub(crate) fn h_w19_long<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    if matches!(e.image().site(pc), Site::PrintImg { .. }) {
        return crate::display::h_print_img_site(e, pc);
    }
    let Site::W19Long { kind, a, b, c } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "w19long site mismatch"));
    };
    // 派发链遮挡说明：OP_W19_LONG 最终注册 h_w19_long_w28 → h_w19_long_w27 →
    // save_statements::h_w19_long → 本函数。QUIT(10)/DUMP_RAND(9)/DOTRAIN(5)/LOAD_CHARA(2)/
    // SAVE_CHARA(3) 已被前三层稳定截获；本函数只保留自己真正承接的 kind，避免
    // 「永远不会执行到的 Unsupported 文案」误导读者。直接调用本函数遇到这些 kind
    // 与未知 kind 同样落到尾部 unsupported。
    match kind {
        long_kind::RANDOMIZE => {
            let seed = if a == NO_EXPR { 0 } else { e.eval_int(a)? };
            e.reseed_rng(seed as u64);
            Ok(Action::Next)
        }
        long_kind::INIT_RAND => {
            // W27-L4：INITRAND = SetRand(RANDDATA) 状态装载，不是 reseed(0)。
            // C# VariableEvaluator.cs:222-225（InitRanddata → rand.SetRand(RANDDATA)）、
            // FunctionIdentifier.cs:1757-1776；Kotlin StatementExecutor.kt:559-568（rng.loadState）。
            e.init_rand()?;
            Ok(Action::Next)
        }
        long_kind::DEL_CHARA => {
            // DELCHARA：store 真删除（按槽清空 + 左移压缩 + chara_active 递减）。
            // 语义锚：C# VariableEvaluator.cs:1241-1249（OoR 判定 + Dispose + RemoveAt）；
            // Kotlin VariableStore.deleteCharacter（VariableStore.kt:2320-2326）→
            // CharacterTable.removeAt（CharacterTable.kt:164-169）。
            // 注意：C# Process.cs:1614-1660 是 ARRAYSHIFT，不是 DELCHARA（契约锚点订正）。
            let pos = e.eval_int(a)?;
            e.system_store_mut()
                .delete_character(pos)
                .map_err(crate::sysvar::map_fault)?;
            Ok(Action::Next)
        }
        long_kind::PLAY_SOUND => {
            // C# Instraction.Child.cs:2779-2822 PLAYSOUND：文件名 + 可选重复次数（缺省 1，
            // :2795 max(Opt,1)）；遍历 10 个 Sound 槽，空槽先 Factory（:2804-2805），
            // 取首个 !isPlaying 的声道，全忙回落 0（:2811-2812），再 Sound[i].play(file, repeat)。
            // headless 端口把播放请求（文件/重复次数）记入命令队列并置播放态，不伪造出声。
            let file = eval_audio_file(e, a)?;
            let repeat = if b == NO_EXPR { 1 } else { e.eval_int(b)?.max(1) };
            if let Some(host) = e.host_mut() {
                // W25-L4：经 SoundResourcePaths 按游戏根 sound/ 解析真实文件名（大小写/Win32 回落）；
                // 未设声音根或盘上无匹配时回落原始文件名（headless 不吞错、不伪造出声）。
                let file_text = String::from_utf16_lossy(file.units());
                let play_file = match host.resolve_sound_path(&file_text) {
                    Some(resolved) => ErbStr::from_str(&resolved),
                    None => file.clone(),
                };
                let audio = host.audio_mut();
                let count = audio.sound_channel_count();
                let mut chosen: Option<usize> = None;
                for i in 0..count {
                    let channel = AudioChannel::Sound(i);
                    materialize_audio_slot(audio, channel); // 空槽先 Factory（C# :2804-2805）
                    if !audio.is_playing(channel) {
                        chosen = Some(i);
                        break;
                    }
                }
                let channel = AudioChannel::Sound(chosen.unwrap_or(0));
                audio.play(channel, play_file, repeat);
            }
            Ok(Action::Next)
        }
        long_kind::SET_SOUND_VOLUME => {
            // C# Instraction.Child.cs:2886-2904 SETSOUNDVOLUME：遍历 Sound[0..10]，
            // 空槽 Factory 后逐个 setVolume（Sound.NAudio.cs:487 夹取 0..=100）。
            let volume = e.eval_int(a)?;
            if let Some(host) = e.host_mut() {
                let audio = host.audio_mut();
                let count = audio.sound_channel_count();
                for i in 0..count {
                    audio.set_volume(AudioChannel::Sound(i), volume);
                }
            }
            Ok(Action::Next)
        }
        long_kind::PLAY_BGM => {
            // C# Instraction.Child.cs:2843-2871 PLAYBGM：GlobalStatic.Bgm.play(filepath, -1)
            // （-1 无限循环，:2864）；Bgm 槽在 HostAudio 独立维护。
            let file = eval_audio_file(e, a)?;
            if let Some(host) = e.host_mut() {
                let file_text = String::from_utf16_lossy(file.units());
                let play_file = match host.resolve_sound_path(&file_text) {
                    Some(resolved) => ErbStr::from_str(&resolved),
                    None => file.clone(),
                };
                host.audio_mut().play(AudioChannel::Bgm, play_file, -1);
            }
            Ok(Action::Next)
        }
        // W27-L3：RESET_STAIN(4) 与 DELALLCHARA/REF/ADDDEFCHARA/UPCHECK/CUPCHECK/SORTCHARA
        // （kind 26-31）统一交 variable_slots 真实 handler。
        kind if crate::variable_slots::handles(kind) => {
            crate::variable_slots::dispatch(e, pc, kind, a, b, c)
        }
        long_kind::SET_IMAGE_LAYER_L => Err(unsupported(
            e,
            "SETIMAGELAYERL: 图形图层属宿主显示端口 (TODO(verify): GraphicsPort 图层命令)",
        )),
        long_kind::CALL_SHARP => Err(unsupported(
            e,
            "CALLSHARP: 带参 SHARP 调用形状需走 call 通道 (TODO(verify): tag21 Call 体降级)",
        )),
        long_kind::CLEAR_TEXT_BOX => {
            // C# Process.cs:1798-1800 `Console.ClearText()`：清空控制台文本框。
            // 与 PRINT 族不同，CLEARTEXTBOX 不被 skipPrint 门控（Kotlin :697-699 无条件）。
            if let Some(host) = e.host_mut() {
                host.set_text_box("");
            }
            Ok(Action::Next)
        }
        // W27-L2：PRINT_RECT/PRINT_SPACE 落到宿主显示图形账本（display）。
        long_kind::PRINT_RECT | long_kind::PRINT_SPACE => {
            crate::display::h_w27_long(e, kind, a, b, c)
        }
        // W27-L2 Display 渲染/样式/工具提示族新增 kind（40..=52）。
        kind if crate::display::is_display_kind(kind) => {
            crate::display::h_w27_long(e, kind, a, b, c)
        }
        _ => Err(unsupported(e, &format!("W19Long unknown kind {kind}"))),
    }
}
