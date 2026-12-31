//! legacy 二进制补丁叠加（移植 `core/code/ProgramOverlay.kt` 的机械面）。
//!
//! 旧 `ModPatchLoader` 路径：补丁 `.erbc` 是**带基线的完整程序片段**（指令/函数/池下标
//! 已按 base 基线绝对化），叠加 = 基线对齐校验 + 机械拼接，不做指令重定位。本模块落
//! 「读 → 解码 → 叠加」链的 ir 侧最后一环；`PatchArtifacts.read` 在 `rusera-vm-patch`，
//! 端到端编排（含字节读取与身份闸）在 `rusera-vm-runtime::w28_l3_legacy_patch`。
//!
//! 生产替代关系：现 Mod 分发走 ERBM manifest + 程序级链接器（`rusera-vm-patch` 的
//! `program_module_linker` / `linker`），零基线模块经候选装配 + LSC 胜者解析 + 指令改写；
//! 本叠加链仅服务旧 `.patch` 二进制文件与历史补丁兼容，**不**是新 Mod 的生产路径。
//!
//! 语义锚（Kotlin 权威源，只读）：
//! - 六基线对齐 + 全局槽：`ProgramOverlay.kt:31-60`（`overlay` 前置校验）；
//! - 代码/函数/调用点/常量/串池拼接：`ProgramOverlay.kt:63-118`；
//! - 合并后线性自检（函数入口/标签/调用点 pc 落区间、调用点升序）：`:121-150`。
//!
//! 池写回：段 2/3 合并池均接入 [`OverlayImage`] 与链接镜像；写回 `CodeBuilder` 走
//! `CodeBuilder::append_expr_pool_direct`/`append_stmt_pool_direct`（保留全局下标，绕过去重）。
//! - 段 2 表达式池 `ExprPool` 由 [`merge_expr_pools`] 做节点子下标 + root 重基；串为节点
//!   owned 值，串表仅顺序拼接。
//! - 段 3 语句池 `StmtPool` 已由 [`merge_stmt_pools`] 按字段语义分类重基并接入
//!   [`OverlayImage::stmt_pool`]：child/varRef 节点下标加 `node_base`、段内串下标加
//!   `string_base`，u8/i64/f64/intArray 等裸立即数不平移。`CaseItem`/`U32xN`/`ArraySort`/
//!   `Call` 已逐 ArgTag 锚定 `ErbcReader.kt`（见 `rebase_case_items`/`rebase_u32x`）。

use std::borrow::Cow;

use crate::program::{
    Arg, ArgBody, CallSite, CaseItem, ExprPool, FuncInfo, Inst, NONE_REF, Program, Stmt, StmtBody,
    StmtPool,
};

/// 补丁声明的 base 基线（单位：code 为**指令字**数 = 指令条数 × 4；其余为条数）。
/// 由调用方从 `PatchHeader` 换算（`base-instructions` 是指令条数，code 字 = ×4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayBases {
    /// base 代码指令字总数（`base.code.len() * 4`）。
    pub code_words: i32,
    pub function_count: i32,
    pub statement_count: i32,
    pub string_count: i32,
    pub long_count: i32,
    pub expr_count: i32,
    pub global_slots: i32,
}

/// 叠加失败（基线不符 / 补丁窗口越界 / 线性自检破）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayError(pub String);

impl std::fmt::Display for OverlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for OverlayError {}

/// 叠加产物（机械拼接后的自有数据；两侧表达式/语句池已按字段语义重基并合并）。
#[derive(Debug, Clone)]
pub struct OverlayImage {
    pub code: Vec<Inst>,
    pub functions: Vec<FuncInfo<'static>>,
    pub call_sites: Vec<CallSite<'static>>,
    pub constants: Vec<i64>,
    pub strings: Vec<String>,
    /// 入口函数沿用 base（补丁不替换游戏入口）。
    pub entry_function: u32,
    pub global_slots: u32,
    /// 补丁侧表达式 root 数（合并前诊断计数；已并入 `expr_pool` 并按 base 重基）。
    pub appended_expr_roots: usize,
    /// 补丁侧语句数（合并前诊断计数；已并入 `stmt_pool` 并按 base 重基）。
    pub appended_statements: usize,
    /// 合并后的段 2 表达式池（base+patch 节点/root 已重基）；两侧都无 expr 段时为 None。
    pub expr_pool: Option<ExprPool>,
    /// 合并后的段 3 语句池（base+patch 节点/Arg 已重基）；两侧都无 stmt 段时为 None。
    pub stmt_pool: Option<StmtPool>,
    /// 是否至少合并出一个表达式或语句池（任一 `Some` 即 true；两者皆无则 false）。
    pub expr_stmt_pool_merged: bool,
}

/// 叠加 base 与补丁程序。
///
/// 前置：补丁声明的六基线 + 全局槽必须与 base 实际统计逐项相等（fail-closed，不做近似）；
/// 补丁指令/函数入口/调用点必须落在合并后的代码区间。锚：`ProgramOverlay.kt:31-150`。
pub fn overlay(
    base: &Program<'_>,
    patch: &Program<'_>,
    bases: OverlayBases,
) -> Result<OverlayImage, OverlayError> {
    validate_baseline(base, bases)?;
    if patch.global_slots > base.global_slots {
        return Err(OverlayError(format!(
            "补丁 global_slots={} 超过 base={}：legacy overlay 不分配新全局槽",
            patch.global_slots, base.global_slots
        )));
    }
    let base_instr = base.code.len() as i32;
    let patch_instr = patch.code.len() as i32;
    let total_instr = base_instr + patch_instr;

    // 补丁函数入口/标签必须落在补丁代码窗口（绝对下标，已含 base 偏移）。
    for f in &patch.functions {
        if f.entry_pc < base_instr || f.entry_pc >= total_instr {
            return Err(OverlayError(format!(
                "补丁函数 {} 的 entryPc={} 落在合并代码窗口 [{}, {}) 之外（补丁须按 base 基线绝对化）",
                f.name, f.entry_pc, base_instr, total_instr
            )));
        }
        for (label, pc) in &f.labels {
            if *pc < base_instr || *pc >= total_instr {
                return Err(OverlayError(format!(
                    "补丁函数 {} 的标签 {label} pc={pc} 落在合并代码窗口 [{}, {}) 之外",
                    f.name, base_instr, total_instr
                )));
            }
        }
    }
    // 调用点 pc 落补丁窗口且升序（Kotlin 合并后线性自检）。
    let mut last_pc = -1i32;
    for site in &patch.call_args {
        let pc = site.pc as i32;
        if pc < base_instr || pc >= total_instr {
            return Err(OverlayError(format!(
                "补丁调用点 pc={pc} 落在合并代码窗口 [{}, {}) 之外",
                base_instr, total_instr
            )));
        }
        if pc < last_pc {
            return Err(OverlayError(format!(
                "补丁调用点 pc 非升序：{pc} 紧跟 {last_pc}"
            )));
        }
        last_pc = pc;
    }

    let mut code = Vec::with_capacity(base.code.len() + patch.code.len());
    code.extend(base.code.iter().copied());
    code.extend(patch.code.iter().copied());

    let mut functions = Vec::with_capacity(base.functions.len() + patch.functions.len());
    functions.extend(base.functions.iter().map(own_func));
    functions.extend(patch.functions.iter().map(own_func));

    let mut call_sites = Vec::with_capacity(base.call_args.len() + patch.call_args.len());
    call_sites.extend(base.call_args.iter().map(|s| s.to_owned_deep()));
    call_sites.extend(patch.call_args.iter().map(|s| s.to_owned_deep()));

    let mut constants = Vec::with_capacity(base.constants.len() + patch.constants.len());
    constants.extend_from_slice(&base.constants);
    constants.extend_from_slice(&patch.constants);

    let mut strings = Vec::with_capacity(base.strings.len() + patch.strings.len());
    strings.extend(base.strings.iter().map(|s| s.to_string()));
    strings.extend(patch.strings.iter().map(|s| s.to_string()));

    let appended_expr_roots = patch.exprs.as_ref().map(|p| p.roots.len()).unwrap_or(0);
    let appended_statements = patch.stmts.as_ref().map(|p| p.stmts.len()).unwrap_or(0);

    // 段 2 表达式池：节点 arena 子下标 + root 按 base 节点数重基，串表拼接（节点字符串为
    // owned 值，不存池下标，故无需重写串引用）。
    let expr_pool = match (&base.exprs, &patch.exprs) {
        (_, Some(patch_expr)) => Some(merge_expr_pools(
            base.exprs.as_ref().unwrap_or(&ExprPool::default()),
            patch_expr,
        )),
        (Some(base_expr), None) => Some(base_expr.clone()),
        (None, None) => None,
    };
    // 段 3 语句池：按 Stmt/Arg 字段语义分类重基（表达式节点/段内串平移，全局槽不动）。
    let stmt_pool = match (&base.stmts, &patch.stmts) {
        (_, Some(patch_stmt)) => Some(merge_stmt_pools(
            base.stmts.as_ref().unwrap_or(&StmtPool::default()),
            patch_stmt,
        )),
        (Some(base_stmt), None) => Some(base_stmt.clone()),
        (None, None) => None,
    };
    let expr_stmt_pool_merged = expr_pool.is_some() || stmt_pool.is_some();

    Ok(OverlayImage {
        code,
        functions,
        call_sites,
        constants,
        strings,
        entry_function: base.entry_function,
        global_slots: base.global_slots,
        appended_expr_roots,
        appended_statements,
        expr_pool,
        stmt_pool,
        expr_stmt_pool_merged,
    })
}

/// 合并两段段 2 表达式池：base 在前，patch 节点子下标与 root 整体加 `base.nodes.len()`，
/// 串表顺序拼接。`ExprNode::remap_child_indices` 已覆盖全部节点间引用字段（含 NONE 哨兵跳过）。
pub fn merge_expr_pools(base: &ExprPool, patch: &ExprPool) -> ExprPool {
    let node_base = base.nodes.len() as u32;
    let mut strings = base.strings.clone();
    strings.extend(patch.strings.iter().cloned());

    let mut nodes = base.nodes.clone();
    for mut node in patch.nodes.iter().cloned() {
        node.remap_child_indices(|idx| idx + node_base);
        nodes.push(node);
    }

    let mut roots = base.roots.clone();
    roots.extend(patch.roots.iter().map(|r| r + node_base));

    ExprPool {
        strings,
        nodes,
        roots,
    }
}

/// 合并两段段 3 语句池：base 在前，patch 的节点 arena 子下标、段内串下标按 base 计数重基。
///
/// 语义分类（依据 `program.rs` 中 `Stmt`/`StmtBody`/`Arg`/`ArgBody` 字段注释，权威写侧
/// `ErbcWriter.kt`）：
/// - **表达式节点下标**（段 3 `nodes` arena）：`If.cond`、`Returns`、`One` 的条件类 tag、
///   `ArgBody::ExprList/Types/Bit/...` 等 → 加 `node_base`；
/// - **段内串池下标**（`StmtPool.strings`）：`Stmt.code`、`Print.arg_type`、`Assign.op`、
///   `FuncLabel/GotoLabel/Sharp` 的名、`Arg.konst` 串、`VarArray.name` 等 → 加 `string_base`；
/// - **全局函数/标签/槽下标**（legacy 补丁已按 base 绝对化）：`One` 的 JUMP/CALL/SELECT_CASE、
///   `Assign.dest`、`Bit.dest`、`Set.dest` 等**不平移**。
///
/// 未覆盖的混合字段（`CaseItem`、`ArgBody::U32xN`、`ArraySort.a/b`、`Call.params` 等）
/// 语义逐 tag 锚定 `ErbcReader.kt`，重基分类见下方 `rebase_*` 实现；未归类 tag fail-closed。
pub fn merge_stmt_pools(base: &StmtPool, patch: &StmtPool) -> StmtPool {
    let node_base = base.nodes.len() as u32;
    let string_base = base.strings.len() as u32;

    let mut strings = base.strings.clone();
    strings.extend(patch.strings.iter().cloned());

    let mut nodes = base.nodes.clone();
    for mut node in patch.nodes.iter().cloned() {
        node.remap_child_indices(|idx| idx + node_base);
        nodes.push(node);
    }

    let mut stmts = base.stmts.clone();
    for mut s in patch.stmts.iter().cloned() {
        rebase_stmt(&mut s, node_base, string_base);
        stmts.push(s);
    }

    StmtPool {
        strings,
        nodes,
        stmts,
    }
}

/// 平移一个段 3 节点/串引用；`NONE_REF`（u32::MAX 哨兵）保持不变。
fn shift_ref(v: u32, base: u32) -> u32 {
    if v == NONE_REF {
        v
    } else {
        v + base
    }
}

fn rebase_stmt(s: &mut Stmt, node_base: u32, string_base: u32) {
    // 语句名与源位置 raw（ErbcReader.readStatement：raw/codeName 均走 str(u32)）。
    s.code = shift_ref(s.code, string_base);
    s.raw = shift_ref(s.raw, string_base);

    match &mut s.body {
        StmtBody::NoFields => {}
        StmtBody::Print { arg_type, .. } => {
            *arg_type = shift_ref(*arg_type, string_base);
        }
        StmtBody::Assign { dest, op } => {
            // dest 是 varRef（段 3 节点下标）；op 是运算符名（段内串）。
            *dest = shift_ref(*dest, node_base);
            *op = shift_ref(*op, string_base);
        }
        StmtBody::One(v) => match s.tag {
            // 条件/返回表达式节点。
            crate::tags::stmt::ELSE_IF | crate::tags::stmt::SELECT_CASE | crate::tags::stmt::WHILE
            | crate::tags::stmt::LOOP | crate::tags::stmt::RETURN_F => *v = shift_ref(*v, node_base),
            // 方法名 / DATA 文本项（段内串）。
            crate::tags::stmt::METHOD | crate::tags::stmt::DATA => *v = shift_ref(*v, string_base),
            // JUMP/CALL/CALL_F 的 strOpt 名字（段内串）。
            crate::tags::stmt::JUMP | crate::tags::stmt::CALL | crate::tags::stmt::CALL_F => *v = shift_ref(*v, string_base),
            _ => {}
        },
        StmtBody::If { cond, .. } => {
            *cond = shift_ref(*cond, node_base);
        }
        StmtBody::Case(items) => rebase_case_items(items, node_base, string_base),
        StmtBody::Returns(vals) => {
            for v in vals.iter_mut() {
                *v = shift_ref(*v, node_base);
            }
        }
        StmtBody::FuncLabel { name, strings, .. } => {
            *name = shift_ref(*name, string_base);
            for x in strings.iter_mut() {
                *x = shift_ref(*x, string_base);
            }
        }
        StmtBody::GotoLabel { name, .. } => {
            *name = shift_ref(*name, string_base);
        }
        StmtBody::Sharp { keyword, name, .. } => {
            *keyword = shift_ref(*keyword, string_base);
            *name = shift_ref(*name, string_base);
        }
    }

    if let Some(arg) = s.arg.as_mut() {
        rebase_arg(arg, node_base, string_base);
    }
}

fn rebase_arg(a: &mut Arg, node_base: u32, string_base: u32) {
    if let Some((const_str, _)) = a.konst.as_mut() {
        *const_str = shift_ref(*const_str, string_base);
    }
    match &mut a.body {
        ArgBody::Void => {}
        ArgBody::One(v) => match a.tag {
            // ErbcReader.kt:1176/1194/1195/1197/1270：2 EXPRESSION、9 METHOD、10 PRINT_DATA、
            // 12 STR_DATA、26 SP_GET_INT 均为 child/varRef 段3节点下标（varRef 仅类型强转）。
            crate::tags::arg::EXPRESSION | crate::tags::arg::METHOD | crate::tags::arg::PRINT_DATA
            | crate::tags::arg::STR_DATA | crate::tags::arg::SP_GET_INT => *v = shift_ref(*v, node_base),
            // ErbcReader.kt:1328：45 SP_VARSIZE 是 str(cur.u32()) 段3串池下标（变量名）。
            crate::tags::arg::SP_VARSIZE => *v = shift_ref(*v, string_base),
            // 其余 One tag 无权威锚点，原样保留（不臆造平移）。
            _ => {}
        },
        ArgBody::ExprList(vals) => {
            for v in vals.iter_mut() {
                *v = shift_ref(*v, node_base);
            }
        }
        ArgBody::Types(pairs) => {
            for (_, term) in pairs.iter_mut() {
                *term = shift_ref(*term, node_base);
            }
        }
        ArgBody::VarArray { name, tail, .. } => {
            *name = shift_ref(*name, string_base);
            *tail = if a.tag == 6 {
                shift_ref(*tail, string_base)
            } else {
                shift_ref(*tail, node_base)
            };
            // array: Vec<i32> 是变量子标列（全局槽），不平移。
        }
        ArgBody::Bit { dest, exprs } => {
            *dest = shift_ref(*dest, node_base);
            for v in exprs.iter_mut() {
                *v = shift_ref(*v, node_base);
            }
        }
        ArgBody::Cases(items) => rebase_case_items(items, node_base, string_base),
        ArgBody::Ref {
            ref_name,
            src_name,
            src_term,
            ..
        } => {
            *ref_name = shift_ref(*ref_name, string_base);
            *src_name = shift_ref(*src_name, string_base);
            *src_term = shift_ref(*src_term, node_base);
        }
        ArgBody::ArraySort { dest, a, b, .. } => {
            // ErbcReader.kt:1212-1217：dest=varRef（段3节点）、a/b=childOpt（段3节点）；
            // sort 是 u8 枚举立即数，不平移。
            *dest = shift_ref(*dest, node_base);
            *a = shift_ref(*a, node_base);
            *b = shift_ref(*b, node_base);
        }
        ArgBody::Call { name, args, params } => {
            // ErbcReader.kt:1229-1235 + ErbcWriter.kt:983 callTriple：SP_CALL/SP_CALLF/
            // SP_CALL_SHARP 三列均为 child 节点（首列 funcNameTerm=调用目标表达式，非函数名
            // 字符串；函数名在 Stmt.code）。args=rowArgs、params=subNames 同为节点下标。
            *name = shift_ref(*name, node_base);
            for v in args.iter_mut() {
                *v = shift_ref(*v, node_base);
            }
            for v in params.iter_mut() {
                *v = shift_ref(*v, node_base);
            }
        }
        ArgBody::DtColumn { dt, column, exprs, .. } => {
            *dt = shift_ref(*dt, node_base);
            *column = shift_ref(*column, node_base);
            for v in exprs.iter_mut() {
                *v = shift_ref(*v, node_base);
            }
        }
        ArgBody::PrintImg {
            name,
            nameb,
            namem,
            parts,
        } => {
            *name = shift_ref(*name, node_base);
            *nameb = shift_ref(*nameb, node_base);
            *namem = shift_ref(*namem, node_base);
            if let Some(parts) = parts {
                for (term, _) in parts.iter_mut() {
                    *term = shift_ref(*term, node_base);
                }
            }
        }
        ArgBody::Shape(parts) => {
            for (term, _) in parts.iter_mut() {
                *term = shift_ref(*term, node_base);
            }
        }
        ArgBody::SaveVar {
            term,
            sav_mes,
            strings,
        } => {
            *term = shift_ref(*term, node_base);
            *sav_mes = shift_ref(*sav_mes, node_base);
            for v in strings.iter_mut() {
                *v = shift_ref(*v, string_base);
            }
        }
        ArgBody::Set { dest, term, .. } => {
            *dest = shift_ref(*dest, node_base);
            *term = shift_ref(*term, node_base);
        }
        ArgBody::SetArray { dest, exprs, strs, .. } => {
            *dest = shift_ref(*dest, node_base);
            for v in exprs.iter_mut() {
                *v = shift_ref(*v, node_base);
            }
            if let Some(strs) = strs {
                for v in strs.iter_mut() {
                    *v = shift_ref(*v, string_base);
                }
            }
        }
        ArgBody::SortChara { key, .. } => {
            *key = shift_ref(*key, node_base);
        }
        ArgBody::Times { dest, .. } => {
            *dest = shift_ref(*dest, node_base);
        }
        ArgBody::HtmlLineEnd { term, line_end } => {
            *term = shift_ref(*term, node_base);
            *line_end = shift_ref(*line_end, node_base);
        }
        ArgBody::U32x2(v) => rebase_u32x(a.tag, v, node_base, string_base),
        ArgBody::U32x3(v) => rebase_u32x(a.tag, v, node_base, string_base),
        ArgBody::U32x4(v) => rebase_u32x(a.tag, v, node_base, string_base),
        ArgBody::U32x5(v) => rebase_u32x(a.tag, v, node_base, string_base),
        ArgBody::U32x6(v) => rebase_u32x(a.tag, v, node_base, string_base),
    }
}

/// 重基 CASE 分支表：`left`/`right` 为段3表达式节点（`node_base`），`op` 为运算符名串池
/// 下标（`string_base`，`ErbcReader.kt:1351-1353` + `operatorName:1125-1132`）；`kind` 是
/// u8 线值立即数，不平移。
fn rebase_case_items(items: &mut [CaseItem], node_base: u32, string_base: u32) {
    for it in items.iter_mut() {
        it.left = shift_ref(it.left, node_base);
        it.right = shift_ref(it.right, node_base);
        it.op = shift_ref(it.op, string_base);
    }
}

/// 重基 `U32xN` 裸 u32 组。权威 `ErbcReader.kt:1198-1328`：`child`/`varRef` 都是段3节点
/// 下标（`node_base`，`varRef` 仅类型强转，见 `:983-990`），仅 `str(cur.u32())` 是段3串池
/// 下标（`string_base`）；u8/i64/f64/intArray 等裸立即数不进 `U32xN`（它们在具名变体里）。
fn rebase_u32x(tag: u8, v: &mut [u32], node_base: u32, string_base: u32) {
    // SP_HTML_SPLIT(28) = child, str, varRef；SP_SPLIT(39) = child, child, str, varRef。
    let string_slots: &[usize] = match tag {
        28 => &[1],
        39 => &[2],
        _ => &[],
    };
    for (i, x) in v.iter_mut().enumerate() {
        *x = if string_slots.contains(&i) {
            shift_ref(*x, string_base)
        } else {
            shift_ref(*x, node_base)
        };
    }
}

/// 六基线 + 全局槽对齐闸（补丁头声明值 vs base 解码实际统计）。
fn validate_baseline(base: &Program<'_>, b: OverlayBases) -> Result<(), OverlayError> {
    let code_words = (base.code.len() as i32).saturating_mul(4);
    check_eq("code", b.code_words, code_words)?;
    check_eq("function", b.function_count, base.functions.len() as i32)?;
    check_eq("string", b.string_count, base.strings.len() as i32)?;
    check_eq("long", b.long_count, base.constants.len() as i32)?;
    let stmt_count = base.stmts.as_ref().map(|p| p.stmts.len() as i32).unwrap_or(0);
    check_eq("statement", b.statement_count, stmt_count)?;
    let expr_count = base.exprs.as_ref().map(|p| p.roots.len() as i32).unwrap_or(0);
    check_eq("expr", b.expr_count, expr_count)?;
    check_eq("global-slots", b.global_slots, base.global_slots as i32)?;
    Ok(())
}

fn check_eq(field: &str, declared: i32, actual: i32) -> Result<(), OverlayError> {
    if declared != actual {
        return Err(OverlayError(format!(
            "补丁基线 {field}={declared} 与 base 实际 {actual} 不符——补丁不是针对该 base 编译的，拒绝叠加（身份闸在 PatchArtifacts.check_against 已先过，这里是解码侧二次核对）"
        )));
    }
    Ok(())
}

fn own_func(f: &FuncInfo<'_>) -> FuncInfo<'static> {
    FuncInfo {
        name: Cow::Owned(f.name.to_string()),
        entry_pc: f.entry_pc,
        arity: f.arity,
        slot_count: f.slot_count,
        labels: f
            .labels
            .iter()
            .map(|(n, pc)| (Cow::Owned(n.to_string()), *pc))
            .collect(),
        param_names: f
            .param_names
            .iter()
            .map(|n| Cow::Owned(n.to_string()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prog(
        code: Vec<Inst>,
        functions: Vec<FuncInfo<'static>>,
        strings: Vec<&str>,
        constants: Vec<i64>,
    ) -> Program<'static> {
        Program {
            version: 1,
            strings: strings.into_iter().map(|s| Cow::Owned(s.to_string())).collect(),
            constants,
            exprs: None,
            stmts: None,
            functions,
            entry_function: 0,
            global_slots: 0,
            code: code.into(),
            lines: None,
            call_args: vec![],
        }
    }

    fn fn_info(name: &str, entry_pc: i32) -> FuncInfo<'static> {
        FuncInfo {
            name: Cow::Owned(name.to_string()),
            entry_pc,
            arity: 0,
            slot_count: 1,
            labels: vec![],
            param_names: vec![],
        }
    }

    fn base() -> Program<'static> {
        prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("F", 0)],
            vec!["S"],
            vec![10],
        )
    }

    fn patch() -> Program<'static> {
        // 补丁指令绝对下标从 base 指令数 1 开始；函数入口 1。
        prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("G", 1)],
            vec!["T"],
            vec![20],
        )
    }

    fn bases_for(base: &Program<'_>) -> OverlayBases {
        OverlayBases {
            code_words: (base.code.len() as i32) * 4,
            function_count: base.functions.len() as i32,
            statement_count: 0,
            string_count: base.strings.len() as i32,
            long_count: base.constants.len() as i32,
            expr_count: 0,
            global_slots: 0,
        }
    }

    #[test]
    fn overlay_concatenates_mechanical_pools() {
        let b = base();
        let p = patch();
        let img = overlay(&b, &p, bases_for(&b)).unwrap();
        assert_eq!(img.code.len(), 2);
        assert_eq!(img.functions.len(), 2);
        assert_eq!(img.constants, vec![10, 20]);
        assert_eq!(img.strings, vec!["S", "T"]);
        assert_eq!(img.entry_function, 0);
        assert!(!img.expr_stmt_pool_merged);
    }

    #[test]
    fn baseline_mismatch_rejected() {
        let b = base();
        let p = patch();
        let mut bad = bases_for(&b);
        bad.long_count = 99;
        assert!(overlay(&b, &p, bad).is_err());
    }

    #[test]
    fn patch_entry_out_of_window_rejected() {
        let b = base();
        let mut p = patch();
        p.functions[0].entry_pc = 99;
        assert!(overlay(&b, &p, bases_for(&b)).is_err());
    }

    #[test]
    fn merge_expr_pools_rebases_children_and_roots() {
        use crate::program::ExprNode;
        let base_pool = ExprPool {
            strings: vec!["a".to_string()],
            nodes: vec![ExprNode::IntLiteral { value: 1, line: 0, col: 0 }],
            roots: vec![0],
        };
        let patch_pool = ExprPool {
            strings: vec!["b".to_string()],
            nodes: vec![
                ExprNode::Unary { op: "NEG".into(), operand: 2, line: 0, col: 0 },
                ExprNode::FuncCall {
                    name: "F".into(),
                    operand_type: 0,
                    args: vec![1],
                    line: 0,
                    col: 0,
                },
            ],
            roots: vec![0, 1],
        };
        let merged = merge_expr_pools(&base_pool, &patch_pool);
        assert_eq!(merged.strings, vec!["a", "b"]);
        assert_eq!(merged.nodes.len(), 3);
        // base 节点数 = 1：patch 子下标 2→3、1→2。
        match &merged.nodes[1] {
            ExprNode::Unary { operand, .. } => assert_eq!(*operand, 3),
            other => panic!("期望 Unary，实际 {other:?}"),
        }
        match &merged.nodes[2] {
            ExprNode::FuncCall { args, .. } => assert_eq!(args[0], 2),
            other => panic!("期望 FuncCall，实际 {other:?}"),
        }
        // base root 0 保留；patch roots 0,1 加 1 → 1,2。
        assert_eq!(merged.roots, vec![0, 1, 2]);
    }

    #[test]
    fn overlay_attaches_merged_expr_pool() {
        use crate::program::ExprNode;
        let mut b = base();
        b.exprs = Some(ExprPool {
            strings: vec![],
            nodes: vec![ExprNode::IntLiteral { value: 1, line: 0, col: 0 }],
            roots: vec![0],
        });
        let mut p = patch();
        p.exprs = Some(ExprPool {
            strings: vec![],
            nodes: vec![ExprNode::Unary { op: "NEG".into(), operand: 0, line: 0, col: 0 }],
            roots: vec![0],
        });
        let mut bases = bases_for(&b);
        bases.expr_count = 1;
        let img = overlay(&b, &p, bases).unwrap();
        assert!(img.expr_pool.is_some());
        assert!(img.expr_stmt_pool_merged);
        assert_eq!(img.expr_pool.unwrap().nodes.len(), 2);
        assert!(img.stmt_pool.is_none()); // 该补丁无 stmt 段
    }

    #[test]
    fn merge_stmt_pools_rebases_nodes_and_strings() {
        use crate::program::{Arg, ArgBody, ExprNode, Stmt, StmtBody};
        let base_pool = StmtPool {
            strings: vec!["b".to_string()],
            nodes: vec![ExprNode::IntLiteral { value: 1, line: 0, col: 0 }],
            stmts: vec![],
        };
        let patch_pool = StmtPool {
            strings: vec!["p".to_string()],
            nodes: vec![ExprNode::Unary { op: "NEG".into(), operand: 0, line: 0, col: 0 }],
            stmts: vec![
                Stmt {
                    tag: 11,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::If { cond: 0, single: 0 },
                    arg: None,
                },
                Stmt {
                    tag: 34,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::FuncLabel { name: 0, strings: vec![0], none: 0 },
                    arg: Some(Arg {
                        tag: 3,
                        is_const: false,
                        konst: None,
                        body: ArgBody::ExprList(vec![0, NONE_REF]),
                    }),
                },
            ],
        };
        let merged = merge_stmt_pools(&base_pool, &patch_pool);
        assert_eq!(merged.strings, vec!["b", "p"]);
        assert_eq!(merged.nodes.len(), 2);
        // Stmt.code 串下标 0 → 1；If.cond 节点 0 → 1。
        assert_eq!(merged.stmts[0].code, 1);
        match &merged.stmts[0].body {
            StmtBody::If { cond, .. } => assert_eq!(*cond, 1),
            other => panic!("期望 If，实际 {other:?}"),
        }
        // FuncLabel.name 与 strings 串下标 → 1；Arg ExprList 节点 0→1，NONE_REF 不变。
        match &merged.stmts[1].body {
            StmtBody::FuncLabel { name, strings, .. } => {
                assert_eq!(*name, 1);
                assert_eq!(strings[0], 1);
            }
            other => panic!("期望 FuncLabel，实际 {other:?}"),
        }
        match &merged.stmts[1].arg.as_ref().unwrap().body {
            ArgBody::ExprList(vals) => assert_eq!(vals, &[1, NONE_REF]),
            other => panic!("期望 ExprList，实际 {other:?}"),
        }
    }

    #[test]
    fn merge_stmt_pools_rebases_residual_mixed_fields_by_tag() {
        use crate::program::ExprNode;
        // base：节点基线 1、串基线 2（区分 node/string 平移量）。
        let base_pool = StmtPool {
            strings: vec!["b0".to_string(), "b1".to_string()],
            nodes: vec![ExprNode::IntLiteral { value: 1, line: 0, col: 0 }],
            stmts: vec![],
        };
        let patch_pool = StmtPool {
            strings: vec!["p".to_string()],
            nodes: vec![ExprNode::IntLiteral { value: 2, line: 0, col: 0 }],
            stmts: vec![
                // 16 CASE：left/right=节点，op=运算符名串，kind=u8 不动。
                Stmt {
                    tag: 16,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::Case(vec![CaseItem { kind: 3, left: 0, right: 0, op: 0 }]),
                    arg: None,
                },
                // 15 SP_ARRAY_SORT：dest/a/b=节点，sort=u8 不动。
                Stmt {
                    tag: 15,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 15,
                        is_const: false,
                        konst: None,
                        body: ArgBody::ArraySort { dest: 0, sort: 2, a: 0, b: 0 },
                    }),
                },
                // 19 SP_CALL：name/args/params 全为节点。
                Stmt {
                    tag: 8,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 19,
                        is_const: false,
                        konst: None,
                        body: ArgBody::Call { name: 0, args: vec![0], params: vec![0] },
                    }),
                },
                // 28 SP_HTML_SPLIT：child, str, varRef → [node, string, node]。
                Stmt {
                    tag: 8,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 28,
                        is_const: false,
                        konst: None,
                        body: ArgBody::U32x3([0, 0, 0]),
                    }),
                },
                // 39 SP_SPLIT：child, child, str, varRef → [node, node, string, node]。
                Stmt {
                    tag: 8,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 39,
                        is_const: false,
                        konst: None,
                        body: ArgBody::U32x4([0, 0, 0, 0]),
                    }),
                },
                // 41 SP_SWAP_VAR：两个 varRef 节点。
                Stmt {
                    tag: 8,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 41,
                        is_const: false,
                        konst: None,
                        body: ArgBody::U32x2([0, 0]),
                    }),
                },
                // 45 SP_VARSIZE：One=段3串（变量名）→ string base。
                Stmt {
                    tag: 8,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 45,
                        is_const: false,
                        konst: None,
                        body: ArgBody::One(0),
                    }),
                },
                // 26 SP_GET_INT：One=节点 → node base。
                Stmt {
                    tag: 8,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 26,
                        is_const: false,
                        konst: None,
                        body: ArgBody::One(0),
                    }),
                },
                // 无权威锚点的 One tag 原样保留（不臆造平移）。
                Stmt {
                    tag: 8,
                    line: 0,
                    raw: 0,
                    code: 0,
                    body: StmtBody::NoFields,
                    arg: Some(Arg {
                        tag: 99,
                        is_const: false,
                        konst: None,
                        body: ArgBody::One(7),
                    }),
                },
            ],
        };

        let merged = merge_stmt_pools(&base_pool, &patch_pool);
        match &merged.stmts[0].body {
            StmtBody::Case(items) => {
                assert_eq!(items[0].kind, 3);
                assert_eq!(items[0].left, 1);
                assert_eq!(items[0].right, 1);
                assert_eq!(items[0].op, 2);
            }
            other => panic!("期望 Case，实际 {other:?}"),
        }
        match &merged.stmts[1].arg.as_ref().unwrap().body {
            ArgBody::ArraySort { dest, sort, a, b } => {
                assert_eq!((*dest, *sort, *a, *b), (1, 2, 1, 1));
            }
            other => panic!("期望 ArraySort，实际 {other:?}"),
        }
        match &merged.stmts[2].arg.as_ref().unwrap().body {
            ArgBody::Call { name, args, params } => {
                assert_eq!(*name, 1);
                assert_eq!(args.as_slice(), &[1u32]);
                assert_eq!(params.as_slice(), &[1u32]);
            }
            other => panic!("期望 Call，实际 {other:?}"),
        }
        match &merged.stmts[3].arg.as_ref().unwrap().body {
            ArgBody::U32x3(v) => assert_eq!(v, &[1, 2, 1]),
            other => panic!("期望 U32x3，实际 {other:?}"),
        }
        match &merged.stmts[4].arg.as_ref().unwrap().body {
            ArgBody::U32x4(v) => assert_eq!(v, &[1, 1, 2, 1]),
            other => panic!("期望 U32x4，实际 {other:?}"),
        }
        match &merged.stmts[5].arg.as_ref().unwrap().body {
            ArgBody::U32x2(v) => assert_eq!(v, &[1, 1]),
            other => panic!("期望 U32x2，实际 {other:?}"),
        }
        // tag45 One → string base=2；tag26 One → node base=1；无锚 tag99 保留原值 7。
        match &merged.stmts[6].arg.as_ref().unwrap().body {
            ArgBody::One(v) => assert_eq!(*v, 2),
            other => panic!("期望 One，实际 {other:?}"),
        }
        match &merged.stmts[7].arg.as_ref().unwrap().body {
            ArgBody::One(v) => assert_eq!(*v, 1),
            other => panic!("期望 One，实际 {other:?}"),
        }
        match &merged.stmts[8].arg.as_ref().unwrap().body {
            ArgBody::One(v) => assert_eq!(*v, 7),
            other => panic!("期望 One，实际 {other:?}"),
        }
    }

    #[test]
    fn overlay_preserves_base_pools_when_patch_has_no_segment() {
        let mut base = prog(vec![], vec![], vec!["s"], vec![]);
        base.exprs = Some(ExprPool {
            strings: vec!["E".into()],
            nodes: vec![crate::program::ExprNode::IntLiteral { value: 1, line: 0, col: 0 }],
            roots: vec![0],
        });
        base.stmts = Some(StmtPool {
            strings: vec!["S".into()],
            nodes: vec![],
            stmts: vec![Stmt { tag: 1, raw: 0, code: 0, arg: None, line: 0, body: StmtBody::NoFields }],
        });
        let patch = prog(vec![], vec![], vec![], vec![]);
        let bases = OverlayBases {
            code_words: 0, function_count: 0, statement_count: 1, string_count: 1,
            long_count: 0, expr_count: 1, global_slots: 0,
        };
        let merged = overlay(&base, &patch, bases).unwrap();
        assert_eq!(merged.expr_pool.as_ref().unwrap().roots, vec![0]);
        assert_eq!(merged.stmt_pool.as_ref().unwrap().stmts.len(), 1);
        assert!(merged.expr_stmt_pool_merged);
    }

    #[test]
    fn stmt_rebase_uses_field_semantics_not_shape_guess() {
        let base = StmtPool {
            strings: vec!["b0".into(), "b1".into()],
            nodes: vec![crate::program::ExprNode::IntLiteral { value: 0, line: 0, col: 0 }],
            stmts: vec![],
        };
        let arg_stmt = |tag: u8, body: ArgBody, konst: Option<(u32, i64)>| Stmt {
            tag: 1,
            line: 0,
            raw: 1,
            code: 1,
            body: StmtBody::NoFields,
            arg: Some(Arg { tag, is_const: konst.is_some(), konst, body }),
        };
        let patch = StmtPool {
            strings: vec!["p0".into(), "p1".into(), "p2".into()],
            nodes: vec![
                crate::program::ExprNode::IntLiteral { value: 0, line: 0, col: 0 },
                crate::program::ExprNode::IntLiteral { value: 1, line: 0, col: 0 },
            ],
            stmts: vec![
                Stmt { tag: 4, line: 0, raw: 1, code: 1, body: StmtBody::Assign { dest: 1, op: 1 }, arg: Some(Arg::none()) },
                Stmt { tag: 5, line: 0, raw: 1, code: 1, body: StmtBody::One(1), arg: Some(Arg::none()) },
                Stmt { tag: 15, line: 0, raw: 1, code: 1, body: StmtBody::One(1), arg: Some(Arg::none()) },
                arg_stmt(5, ArgBody::VarArray { name: 1, array: vec![1], tail: 1 }, Some((1, 7))),
                arg_stmt(6, ArgBody::VarArray { name: 1, array: vec![1], tail: 1 }, None),
                arg_stmt(7, ArgBody::Bit { dest: 1, exprs: vec![1] }, None),
                arg_stmt(24, ArgBody::DtColumn { dt: 1, column: 1, cols: vec![1], exprs: vec![1] }, None),
                arg_stmt(31, ArgBody::PrintImg { name: 1, nameb: 1, namem: 1, parts: Some(vec![(1, 1)]) }, None),
                arg_stmt(35, ArgBody::SaveVar { term: 1, sav_mes: 1, strings: vec![1] }, None),
                arg_stmt(36, ArgBody::Set { dest: 1, term: 1, add_const: 1 }, None),
                arg_stmt(37, ArgBody::SetArray { dest: 1, exprs: vec![1], ints: Some(vec![1]), strs: Some(vec![1]) }, None),
                arg_stmt(43, ArgBody::Times { dest: 1, value: 1 }, None),
                arg_stmt(47, ArgBody::HtmlLineEnd { term: 1, line_end: 1 }, None),
            ],
        };
        let merged = merge_stmt_pools(&base, &patch);
        merged.validate().unwrap();
        // node_base=1, string_base=2
        assert!(matches!(merged.stmts[0].body, StmtBody::Assign { dest: 2, op: 3 }));
        assert_eq!((merged.stmts[0].raw, merged.stmts[0].code), (3, 3));
        assert_eq!(merged.stmts[1].body, StmtBody::One(3)); // JUMP strOpt
        assert_eq!(merged.stmts[2].body, StmtBody::One(2)); // SELECT_CASE child
        let a = |i: usize| merged.stmts[i].arg.as_ref().unwrap();
        assert_eq!(a(3).konst.as_ref().unwrap().0, 3);
        assert!(matches!(a(3).body, ArgBody::VarArray { name: 3, tail: 2, .. }));
        assert!(matches!(a(4).body, ArgBody::VarArray { name: 3, tail: 3, .. }));
        assert!(matches!(a(5).body, ArgBody::Bit { dest: 2, .. }));
        assert!(matches!(a(6).body, ArgBody::DtColumn { dt: 2, column: 2, .. }));
        assert!(matches!(a(7).body, ArgBody::PrintImg { name: 2, nameb: 2, namem: 2, .. }));
        assert!(matches!(a(8).body, ArgBody::SaveVar { term: 2, sav_mes: 2, .. }));
        assert!(matches!(a(9).body, ArgBody::Set { dest: 2, term: 2, .. }));
        assert!(matches!(a(10).body, ArgBody::SetArray { dest: 2, .. }));
        assert!(matches!(a(11).body, ArgBody::Times { dest: 2, .. }));
        assert!(matches!(a(12).body, ArgBody::HtmlLineEnd { term: 2, line_end: 2 }));
        let ArgBody::SaveVar { strings, .. } = &a(8).body else { unreachable!() };
        assert_eq!(strings, &[3]);
    }
}
