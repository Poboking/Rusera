//! [W26-L2] ARRAYMSORT / ARRAYMSORTEX —— 数组多视图同步重排。
//!
//! 语义锚（蛇版 4.981，Kotlin 只读参照）：
//! - `core-vm/.../fn/VarWriteMethods.kt:194-202`（ARRAYMSORT：首参键，后续**所有**参数
//!   含键自身按同一序重排；键须 1D，视图 1..3D）、`:206-232`（ARRAYMSORTEX：首参可为
//!   变量引用或变量名字符串，第 2 参字符串一维名字数组，第 3 参升序开关，第 4 参元素数）。
//! - 排序序：`:649-673`（ARRAYMSORT 整数键遇 0 截止、字符串键遇空串截止，升序；
//!   比较器 `Math.Sign(a-b)`  unchecked 回绕减法）、`:682-715`（ARRAYMSORTEX 按 num/ascending；
//!   字符串键 num=-1 遇空串返回 null → 函数返 0）。
//! - 整块视图：`:506-598`（忽略引用上写的下标，按名取整块；多维沿第 0 维逐行重排，
//!   先快照再回写；`rowCount < order.size` 返 false → 函数返 0）。
//!
//! 落点：系统 store 数组（EXPR_SYS_INT/STR，游戏主路径）支持 1..3D；直接帧/全局引用
//! （LOCAL/GLOBAL）经 `frame_array_dims` 取完整 rank/dims，多维沿第 0 维逐行重排（r12）；
//! ARG/DYN/REF 别名无独立元数据时回退 `resolve_scan_array` 的 1D 扁平通道。

use rusera_vm_store::{Storage, VarType};
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

use crate::source::{
    ExprIdx, EXPR_ARG_INT, EXPR_ARG_STR, EXPR_DYN_INT, EXPR_DYN_STR, EXPR_GLOBAL_INT,
    EXPR_GLOBAL_STR, EXPR_LOCAL_INT, EXPR_LOCAL_STR, EXPR_SYS_INT, EXPR_SYS_STR, NamedVarLookup,
    VarRef, VAR_ARG_INT, VAR_ARG_STR, VAR_GLOBAL_INT, VAR_GLOBAL_STR, VAR_LOCAL_INT, VAR_LOCAL_STR,
};
use crate::vm::{KernelExec, RefTarget};

/// 一个可重排数组视图：系统 store 直连，或帧槽扁平目标（1D）。
struct ArrayView {
    is_str: bool,
    rank: u8,
    /// 各维声明长度（系统 def.dims；帧 1D = 扫描长度）。
    dims: Vec<i64>,
    store: ViewStore,
}

enum ViewStore {
    Sys { id: u32 },
    Frame { target: RefTarget },
    Named { base: VarRef },
}

#[derive(Clone)]
enum Cell {
    Int(i64),
    Str(ErbStr),
}

impl ArrayView {
    fn row_count(&self) -> usize {
        self.dims.first().copied().unwrap_or(0).max(0) as usize
    }

    /// 多维视图一行的元素数（rank1 → 1）。
    fn row_width(&self) -> usize {
        if self.rank <= 1 {
            return 1;
        }
        self.dims[1..].iter().product::<i64>().max(1) as usize
    }
}

/// 整数键排序序（Kotlin `buildSortOrder` / `buildSortOrderEx`）。
///
/// `ex=false`（ARRAYMSORT）：遇第一个 0 截止，恒升序。
/// `ex=true`（ARRAYMSORTEX）：`num>0` 限前 num 个；`num==-1` 遇 0 截止；按 ascending 升降。
pub(crate) fn build_order_int(keys: &[i64], ascending: bool, ex: bool, num: i64) -> Vec<usize> {
    let n = keys.len();
    let mut idx: Vec<usize> = if !ex {
        // 遇第一个 0 截止（等价于原手写下标 push 循环）。
        (0..n).take_while(|&i| keys[i] != 0).collect()
    } else {
        let limit = if num > 0 { (num as usize).min(n) } else { n };
        // num != -1 取满 limit；num == -1 再按「遇 0 截止」截断。
        (0..limit)
            .take_while(|&i| num != -1 || keys[i] != 0)
            .collect()
    };
    // 必须给 sort_by 一个全序：wrapping_sub 在 i64::MIN/MAX 混合时不满足传递性，
    // Rust 1.81+ 会因此 panic。直接比较 i64，降序仅在结果上反转。
    idx.sort_by(|&x, &y| {
        let c = keys[x].cmp(&keys[y]);
        if ascending { c } else { c.reverse() }
    });
    idx
}

/// 字符串键排序序。`ex=true` 且 `num==-1` 遇空串返回 `None`（→ 函数返 0，Kotlin :694）。
pub(crate) fn build_order_str(
    keys: &[ErbStr],
    ascending: bool,
    ex: bool,
    num: i64,
) -> Option<Vec<usize>> {
    let n = keys.len();
    let mut idx: Vec<usize> = if !ex {
        // 遇第一个空串截止。
        (0..n).take_while(|&i| !keys[i].is_empty()).collect()
    } else {
        let limit = if num > 0 { (num as usize).min(n) } else { n };
        if num == -1 {
            // num==-1：范围遇到空键即放弃整个排序（Kotlin 返回 null → 函数返 0）。
            if keys[..limit].iter().any(|k| k.is_empty()) {
                return None;
            }
        }
        (0..limit).collect()
    };
    idx.sort_by(|&x, &y| {
        // Kotlin String.compareTo = UTF-16 码元字典序（VarWriteMethods.kt:659）。
        let c = keys[x].units().cmp(keys[y].units());
        if ascending {
            c
        } else {
            c.reverse()
        }
    });
    Some(idx)
}

fn is_var_ref_kind(kind: u8) -> bool {
    matches!(
        kind,
        EXPR_LOCAL_INT
            | EXPR_LOCAL_STR
            | EXPR_GLOBAL_INT
            | EXPR_GLOBAL_STR
            | EXPR_ARG_INT
            | EXPR_ARG_STR
            | EXPR_SYS_INT
            | EXPR_SYS_STR
            | EXPR_DYN_INT
            | EXPR_DYN_STR
    )
}

impl<S: crate::source::FlatStmtSource> KernelExec<S> {
    /// ARRAYMSORT / ARRAYMSORTEX 统一入口（expr.rs 分发臂调用）。
    pub(crate) fn eval_array_msort_call(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
        ex: bool,
    ) -> Result<Value, ErbError> {
        if ex {
            self.eval_array_msortex(call_idx, depth)
        } else {
            self.eval_array_msort(call_idx)
        }
    }

    fn eval_array_msort(&mut self, call_idx: u32) -> Result<Value, ErbError> {
        let arg_len = self.image().call_expr(call_idx).arg_len as usize;
        if arg_len < 1 {
            return Err(self.code_error("函数 ARRAYMSORT 至少需要 1 个参数"));
        }
        let key_e = self
            .call_arg_expr(call_idx, 0)?
            .ok_or_else(|| self.code_error("函数 ARRAYMSORT：第 1 个参数必须是变量引用"))?;
        let key = self.decode_array_view(key_e, "ARRAYMSORT 第1个参数", true)?;
        // ARRAYMSORT 非 EX 路径：字符串键遇空串仅截止，不会返回 None。
        let order = self
            .build_key_order(&key, false, true, -1)?
            .expect("ARRAYMSORT order always present");
        for i in 0..arg_len {
            let e = self.call_arg_expr(call_idx, i as u32)?.ok_or_else(|| {
                self.code_error(&format!("函数 ARRAYMSORT：第 {} 个参数必须是变量引用", i + 1))
            })?;
            let view = self.decode_array_view(e, &format!("ARRAYMSORT 第{}个参数", i + 1), false)?;
            if !self.view_reorder(&view, &order)? {
                return Ok(Value::Int(0));
            }
        }
        Ok(Value::Int(1))
    }

    fn eval_array_msortex(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let arg_len = self.image().call_expr(call_idx).arg_len as usize;
        if arg_len < 2 {
            return Err(self.code_error("函数 ARRAYMSORTEX 至少需要 2 个参数"));
        }
        // 第 1 参：变量引用原样使用；否则按变量名字符串动态解析（Kotlin convertKey :625-630）。
        let key = match self.call_arg_expr(call_idx, 0)? {
            Some(e) if is_var_ref_kind(self.image().expr(e).kind) => {
                self.decode_array_view(e, "ARRAYMSORTEX 第1个参数", false)?
            }
            _ => {
                let name = self.eval_str_arg(call_idx, 0, "ARRAYMSORTEX", depth)?;
                self.decode_named_sys_view(&name)?
            }
        };
        // 第 3 参省略/空位一律升序；显式 0 降序（Kotlin :208-211）。
        let ascending = match self.call_arg_expr(call_idx, 2)? {
            None => true,
            Some(_) => self.eval_int_arg(call_idx, 2, "ARRAYMSORTEX", depth)? != 0,
        };
        // 第 4 参：参与排序元素数；缺省 -1（到第一个 0/空串为止）；显式 0 直接放弃（:212-214）。
        let num = if arg_len < 4 {
            -1
        } else {
            self.eval_int_arg(call_idx, 3, "ARRAYMSORTEX", depth)?
        };
        if num == 0 {
            return Ok(Value::Int(0));
        }
        let Some(order) = self.build_key_order(&key, true, ascending, num)? else {
            return Ok(Value::Int(0));
        };

        let names_e = self
            .call_arg_expr(call_idx, 1)?
            .ok_or_else(|| self.code_error("函数 ARRAYMSORTEX：第 2 个参数必须是变量引用"))?;
        let names = self.decode_array_view(names_e, "ARRAYMSORTEX 第2个参数", false)?;
        if !names.is_str || names.rank != 1 {
            return Err(self.code_error(
                "函数 ARRAYMSORTEX：第 2 个参数必须是字符串一维数组",
            ));
        }
        // 先把所有名字解析成视图（任一非法则此前数组未被改动，Kotlin :222-227）。
        let mut views: Vec<ArrayView> = Vec::with_capacity(names.row_count());
        for i in 0..names.row_count() {
            let name = self.view_read_str(&names, i, 0)?;
            let name_s = String::from_utf16_lossy(name.units());
            views.push(self.decode_named_sys_view(&name_s)?);
        }
        for view in &views {
            if !self.view_reorder(view, &order)? {
                return Ok(Value::Int(0));
            }
        }
        Ok(Value::Int(1))
    }

    /// 键快照 → 排序序。`ex=true` 时字符串键空串可返回 None（调用方转返 0）。
    fn build_key_order(
        &mut self,
        key: &ArrayView,
        ex: bool,
        ascending: bool,
        num: i64,
    ) -> Result<Option<Vec<usize>>, ErbError> {
        if key.is_str {
            let mut keys = Vec::with_capacity(key.row_count());
            for i in 0..key.row_count() {
                keys.push(self.view_read_str(key, i, 0)?);
            }
            Ok(build_order_str(&keys, ascending, ex, num))
        } else {
            let mut keys = Vec::with_capacity(key.row_count());
            for i in 0..key.row_count() {
                keys.push(self.view_read_int(key, i, 0)?);
            }
            Ok(Some(build_order_int(&keys, ascending, ex, num)))
        }
    }

    /// 编译表达式实参 → 数组视图。
    fn decode_array_view(
        &mut self,
        e: ExprIdx,
        label: &str,
        require_one_d: bool,
    ) -> Result<ArrayView, ErbError> {
        let rec = self.image().expr(e);
        let kind = rec.kind;
        match kind {
            EXPR_SYS_INT | EXPR_SYS_STR => {
                let is_str = kind == EXPR_SYS_STR;
                let (name, _prefix) = self.sys_ref(rec.a)?;
                let id = self
                    .sys
                    .resolve(&name)
                    .ok_or_else(|| self.code_error(&format!("函数 {label}：未定义的变量 {name}")))?;
                self.sys_view_from_id(id, is_str, label, require_one_d)
            }
            EXPR_LOCAL_INT
            | EXPR_LOCAL_STR
            | EXPR_GLOBAL_INT
            | EXPR_GLOBAL_STR
            | EXPR_ARG_INT
            | EXPR_ARG_STR
            | EXPR_DYN_INT
            | EXPR_DYN_STR => {
                // 帧/动态数组经 W25-L2 扫描通道取基址与末维长度（REF 别名已穿透）。
                let (is_str, target, len) = self.resolve_scan_array(e, label)?;
                // r12 goal②：直接帧/全局引用取完整 rank/dims，多维沿第 0 维逐行重排
                // （view_reorder 多维快照+flat 回写已就绪）；DYN/ARG/REF 别名无元数据时
                // 回退一维扁平通道（既有行为）。
                let (rank, mut dims) = match self.frame_array_dims(e) {
                    Some((r, d)) if r >= 1 && !d.is_empty() => (r, d),
                    _ => (1u8, vec![len as i64]),
                };
                // 无界末维声明为 0 时用扫描实际长度兜底（与 resolve_scan_array 的 len 回退一致）。
                if let Some(last) = dims.last_mut() {
                    if *last <= 0 {
                        *last = len as i64;
                    }
                }
                if dims.iter().any(|d| *d <= 0) {
                    return Err(self.code_error(&format!("函数 {label}：变量维度非法（存在非正维度）")));
                }
                if require_one_d && rank != 1 {
                    return Err(self.code_error(&format!("函数 {label}：必须是 1 维数组")));
                }
                Ok(ArrayView {
                    is_str,
                    rank,
                    dims,
                    store: ViewStore::Frame { target },
                })
            }
            _ => Err(self.code_error(&format!("函数 {label}：参数必须是变量引用"))),
        }
    }

    /// 系统 store 变量 id → 视图（类型/常量/角色/维数校验，Kotlin requireArray :600-622）。
    fn sys_view_from_id(
        &self,
        id: u32,
        is_str: bool,
        label: &str,
        require_one_d: bool,
    ) -> Result<ArrayView, ErbError> {
        let def = self
            .sys
            .def(id)
            .ok_or_else(|| self.exec_error(ExecErrorKind::Internal, "system variable definition missing"))?;
        let expect = if is_str { VarType::Str } else { VarType::Int };
        if def.typ != expect {
            return Err(self.code_error(&format!("函数 {label}：变量类型不符")));
        }
        if def.is_const {
            return Err(self.code_error(&format!("函数 {label}：变量是常量，不能重排")));
        }
        if matches!(
            def.storage,
            Storage::CInt1 | Storage::CInt2 | Storage::CStr1
        ) {
            return Err(self.code_error(&format!("函数 {label}：变量是角色变量，不能重排")));
        }
        let rank = def.rank;
        if !(1..=3).contains(&rank) {
            return Err(self.code_error(&format!("函数 {label}：变量不是数组")));
        }
        if require_one_d && rank != 1 {
            return Err(self.code_error(&format!("函数 {label}：必须是 1 维数组")));
        }
        if def.dims[..rank as usize].iter().any(|&d| d == 0) {
            return Err(self.code_error(&format!("函数 {label}：变量维度非法（存在零维度）")));
        }
        let dims: Vec<i64> = def.dims[..rank as usize].iter().map(|&d| d as i64).collect();
        Ok(ArrayView {
            is_str,
            rank,
            dims,
            store: ViewStore::Sys { id },
        })
    }

    /// ARRAYMSORTEX 名字串 → 系统 store 视图。裸名优先；`NAME:sub...` 去下标后按名解析
    /// （整块排序忽略引用下标，Kotlin ArrayView 按名取整块 :503-505）。
    /// 复杂表达式（函数调用/运算）非官方支持域：C# `ArrayMultiSortExMethod` 对字符串名先
    /// `GetConvertedTerm` 重解析（FunctionMethodCreator.cs:575），`CheckVariableTerm`
    /// （:537-540）拒绝 `IsCalc`/非 `VariableTerm`（NotVarFunc），即重解析结果必须是裸变量
    /// 引用。本函数裸名 + `NAME:下标` 覆盖受支持子集；`eval_runtime_expr`（getvar.rs）
    /// 把任意表达式求值为 `Value`，并非变量引用接缝，且 getvar.rs 不属 W28-L2 独占面，不在此补。
    fn decode_named_sys_view(&self, name: &str) -> Result<ArrayView, ErbError> {
        let label = "ARRAYMSORTEX";
        let bare = name.split_once(':').map_or(name, |(bare, _)| bare);
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        match self.image().named_user_var(bare, fn_id) {
            NamedVarLookup::Found(nv) => {
                let base = match nv.kind {
                    VAR_GLOBAL_INT => VarRef::GlobalInt(nv.base),
                    VAR_GLOBAL_STR => VarRef::GlobalStr(nv.base),
                    VAR_LOCAL_INT => VarRef::LocalInt(nv.base),
                    VAR_LOCAL_STR => VarRef::LocalStr(nv.base),
                    VAR_ARG_INT => VarRef::ArgInt(nv.base),
                    VAR_ARG_STR => VarRef::ArgStr(nv.base),
                    _ => {
                        return Err(self.code_error(&format!(
                            "函数 {label}：用户变量 \"{name}\" 类别不支持数组排序"
                        )))
                    }
                };
                if !(1..=3).contains(&nv.rank) {
                    return Err(self.code_error(&format!("函数 {label}：变量不是数组")));
                }
                let mut dims: Vec<i64> = nv.dims[..nv.rank as usize]
                    .iter()
                    .map(|&d| d as i64)
                    .collect();
                if let Some(last) = dims.last_mut() {
                    if *last <= 0 && nv.rank == 1 {
                        *last = nv.len as i64;
                    }
                }
                if dims.iter().any(|d| *d <= 0) {
                    return Err(self.code_error(&format!(
                        "函数 {label}：用户变量 \"{name}\" 维度非法（存在非正维度）"
                    )));
                }
                return Ok(ArrayView {
                    is_str: nv.is_str,
                    rank: nv.rank,
                    dims,
                    store: ViewStore::Named { base },
                });
            }
            NamedVarLookup::Unsupported(reason) => {
                return Err(self.code_error(&format!(
                    "函数 {label}：用户变量 \"{name}\" 在降级期不支持：{reason}"
                )))
            }
            NamedVarLookup::Missing => {}
        }
        let (id, is_str) = match self.sys.resolve(name) {
            Some(id) => {
                let def = self
                    .sys
                    .def(id)
                    .ok_or_else(|| self.exec_error(ExecErrorKind::Internal, "system var def missing"))?;
                (id, def.typ == VarType::Str)
            }
            None => {
                let base = name.split_once(':').map_or(name, |(bare, _)| bare);
                let id = self.sys.resolve(base).ok_or_else(|| {
                    self.code_error(&format!("函数 {label}：\"{name}\" 未定义"))
                })?;
                let def = self
                    .sys
                    .def(id)
                    .ok_or_else(|| self.exec_error(ExecErrorKind::Internal, "system var def missing"))?;
                (id, def.typ == VarType::Str)
            }
        };
        self.sys_view_from_id(id, is_str, label, false)
    }

    fn sys_indices(view: &ArrayView, row: usize, col: usize) -> Vec<i64> {
        match view.rank {
            1 => vec![row as i64],
            2 => vec![row as i64, col as i64],
            _ => {
                let d1 = view.dims.get(1).copied().unwrap_or(1).max(1) as usize;
                vec![row as i64, (col / d1) as i64, (col % d1) as i64]
            }
        }
    }

    fn frame_varref(target: RefTarget, flat: usize) -> Result<crate::source::VarRef, ErbError> {
        let off = u32::try_from(flat).map_err(|_| ErbError::Internal {
            at: "array_sort",
            detail: "frame array offset overflow".into(),
        })?;
        let add = |base: u32| {
            base.checked_add(off).ok_or_else(|| ErbError::Internal {
                at: "array_sort",
                detail: "slot overflow".into(),
            })
        };
        Ok(match target {
            RefTarget::LocalInt(base) => crate::source::VarRef::LocalInt(add(base)?),
            RefTarget::LocalStr(base) => crate::source::VarRef::LocalStr(add(base)?),
            RefTarget::GlobalInt(base) => crate::source::VarRef::GlobalInt(add(base)?),
            RefTarget::GlobalStr(base) => crate::source::VarRef::GlobalStr(add(base)?),
            RefTarget::ArgInt(base) => crate::source::VarRef::ArgInt(add(base)?),
            RefTarget::ArgStr(base) => crate::source::VarRef::ArgStr(add(base)?),
            RefTarget::SysInt { .. } | RefTarget::SysStr { .. } => {
                return Err(ErbError::Internal {
                    at: "array_sort",
                    detail: "system store REF target 不支持数组排序帧视图".into(),
                })
            }
        })
    }

    fn named_varref(base: VarRef, flat: usize) -> Result<VarRef, ErbError> {
        let off = u32::try_from(flat).map_err(|_| ErbError::Internal {
            at: "array_sort",
            detail: "named array offset overflow".into(),
        })?;
        let add = |base: u32| {
            base.checked_add(off).ok_or_else(|| ErbError::Internal {
                at: "array_sort",
                detail: "named slot overflow".into(),
            })
        };
        Ok(match base {
            VarRef::GlobalInt(b) => VarRef::GlobalInt(add(b)?),
            VarRef::GlobalStr(b) => VarRef::GlobalStr(add(b)?),
            VarRef::LocalInt(b) => VarRef::LocalInt(add(b)?),
            VarRef::LocalStr(b) => VarRef::LocalStr(add(b)?),
            VarRef::ArgInt(b) => VarRef::ArgInt(add(b)?),
            VarRef::ArgStr(b) => VarRef::ArgStr(add(b)?),
            other => {
                return Err(ErbError::Internal {
                    at: "array_sort",
                    detail: format!("named sort view has non-frame base {other:?}"),
                })
            }
        })
    }

    fn view_read_int(&mut self, view: &ArrayView, row: usize, col: usize) -> Result<i64, ErbError> {
        match &view.store {
            ViewStore::Sys { id } => {
                let idx = Self::sys_indices(view, row, col);
                self.read_int_sys_def(*id, &idx)
            }
            ViewStore::Frame { target } => {
                let flat = row * view.row_width() + col;
                let vr = Self::frame_varref(*target, flat)?;
                self.read_int_var(vr)
            }
            ViewStore::Named { base } => {
                let flat = row * view.row_width() + col;
                self.read_int_var(Self::named_varref(*base, flat)?)
            }
        }
    }

    fn view_read_str(&mut self, view: &ArrayView, row: usize, col: usize) -> Result<ErbStr, ErbError> {
        match &view.store {
            ViewStore::Sys { id } => {
                let idx = Self::sys_indices(view, row, col);
                self.sys.read_str(*id, &idx)
            }
            ViewStore::Frame { target } => {
                let flat = row * view.row_width() + col;
                let vr = Self::frame_varref(*target, flat)?;
                self.read_str_var(vr)
            }
            ViewStore::Named { base } => {
                let flat = row * view.row_width() + col;
                self.read_str_var(Self::named_varref(*base, flat)?)
            }
        }
    }

    fn view_write_int(
        &mut self,
        view: &ArrayView,
        row: usize,
        col: usize,
        value: i64,
    ) -> Result<(), ErbError> {
        match &view.store {
            ViewStore::Sys { id } => {
                let idx = Self::sys_indices(view, row, col);
                self.write_int_sys_def(*id, &idx, value)
            }
            ViewStore::Frame { target } => {
                let flat = row * view.row_width() + col;
                let vr = Self::frame_varref(*target, flat)?;
                self.write_int_var(vr, value)
            }
            ViewStore::Named { base } => {
                let flat = row * view.row_width() + col;
                self.write_int_var(Self::named_varref(*base, flat)?, value)
            }
        }
    }

    fn view_write_str(
        &mut self,
        view: &ArrayView,
        row: usize,
        col: usize,
        value: ErbStr,
    ) -> Result<(), ErbError> {
        match &view.store {
            ViewStore::Sys { id } => {
                let idx = Self::sys_indices(view, row, col);
                self.sys.write_str(*id, &idx, value)
            }
            ViewStore::Frame { target } => {
                let flat = row * view.row_width() + col;
                let vr = Self::frame_varref(*target, flat)?;
                self.write_str_var(vr, value)
            }
            ViewStore::Named { base } => {
                let flat = row * view.row_width() + col;
                self.write_str_var(Self::named_varref(*base, flat)?, value)
            }
        }
    }

    fn view_read_cell(&mut self, view: &ArrayView, row: usize, col: usize) -> Result<Cell, ErbError> {
        if view.is_str {
            Ok(Cell::Str(self.view_read_str(view, row, col)?))
        } else {
            Ok(Cell::Int(self.view_read_int(view, row, col)?))
        }
    }

    fn view_write_cell(
        &mut self,
        view: &ArrayView,
        row: usize,
        col: usize,
        cell: Cell,
    ) -> Result<(), ErbError> {
        match cell {
            Cell::Int(v) => self.view_write_int(view, row, col, v),
            Cell::Str(s) => self.view_write_str(view, row, col, s),
        }
    }

    /// 按 order 重排视图（Kotlin ArrayView.reorder :559-577）。
    /// `rowCount < order.len()` 返 false（调用方转函数返 0）；先快照再回写。
    fn view_reorder(&mut self, view: &ArrayView, order: &[usize]) -> Result<bool, ErbError> {
        if view.row_count() < order.len() {
            return Ok(false);
        }
        if view.rank == 1 {
            let mut snapshot: Vec<Cell> = Vec::with_capacity(order.len());
            for &m in order {
                snapshot.push(self.view_read_cell(view, m, 0)?);
            }
            for (m, cell) in snapshot.into_iter().enumerate() {
                self.view_write_cell(view, m, 0, cell)?;
            }
            return Ok(true);
        }
        let width = view.row_width();
        let mut snapshot: Vec<Vec<Cell>> = Vec::with_capacity(order.len());
        for &r in order {
            let mut row = Vec::with_capacity(width);
            for c in 0..width {
                row.push(self.view_read_cell(view, r, c)?);
            }
            snapshot.push(row);
        }
        for (m, row) in snapshot.into_iter().enumerate() {
            for (c, cell) in row.into_iter().enumerate() {
                self.view_write_cell(view, m, c, cell)?;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod order_guard_tests {
    use super::*;

    #[test]
    fn integer_key_order_is_total_at_i64_extremes() {
        let keys = [i64::MIN, i64::MAX, i64::MIN, 0, i64::MAX];
        let asc = build_order_int(&keys, true, true, 5);
        assert_eq!(asc, vec![0, 2, 3, 1, 4]);
        let desc = build_order_int(&keys, false, true, 5);
        assert_eq!(desc, vec![1, 4, 3, 0, 2]);
    }

    #[test]
    fn three_dimensional_indices_tolerate_zero_middle_dimension() {
        let view = ArrayView {
            is_str: false,
            rank: 3,
            dims: vec![2, 0, 3],
            store: ViewStore::Sys { id: 0 },
        };
        assert_eq!(
            KernelExec::<crate::source::FlatImage>::sys_indices(&view, 1, 2),
            vec![1, 2, 0]
        );
    }
}
