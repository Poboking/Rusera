//! 共享 lowering 支撑：静态下标/预扫描、待发射 Site 类型、私有变量布局投影、
//! 全局复位表与 `program.meta` 函数索引。
//!
//! `PendingSite` 是 runtime 内部发射前表示：普通语句保持紧凑；变参 W21L4 的
//! 大载荷单独装箱，实参按实际长度保存，旧 exec 侧表在发射点再补齐固定容量。

use crate::invalid;
use crate::private_owner;
use crate::split_param_name;
use crate::AdapterError;
use crate::BootMeta;
use crate::ExprIdx;
use crate::ExprNode;
use crate::FnId;
use crate::FormConv;
use crate::FormIdx;
use crate::FormPart;
use crate::GlobalPlan;
use crate::HashMap;
use crate::LowerSink;
use crate::Program;
use crate::VarDims;
use crate::VarRef;
use crate::MAX_STATIC_INDEX;
use crate::OP_PRINT;
use crate::OP_PRINTV;
use crate::OP_THROW;
use rusera_vm_ir::program::{ArgBody, Stmt, StmtBody};

/// 表达式节点只读视图：owned/内存路径直接借用节点切片；磁盘惰性路径按函数局部解码
/// 为稀疏 `StmtNodeArena`（全局节点下标空间不变，子节点下标仍指向同一下标）。
#[derive(Clone, Copy)]
pub(crate) enum ExprLookup<'a> {
    Slice(&'a [ExprNode]),
    Local(&'a StmtNodeArena),
    /// 段 3 节点挂在 MappedStmtPool 上按函数局部解码；未构建局部 arena 时拒绝访问。
    Absent,
}

impl<'a> ExprLookup<'a> {
    #[inline]
    pub(crate) fn get(self, idx: usize) -> Option<&'a ExprNode> {
        match self {
            ExprLookup::Slice(s) => s.get(idx),
            ExprLookup::Local(a) => a.get(idx),
            ExprLookup::Absent => None,
        }
    }

    #[inline]
    pub(crate) fn len(self) -> usize {
        match self {
            ExprLookup::Slice(s) => s.len(),
            ExprLookup::Local(a) => a.len(),
            ExprLookup::Absent => 0,
        }
    }
}

/// 表达式节点访问的统一抽象（切片 / 局部稀疏 arena）。
pub(crate) trait ExprNodeLookup {
    fn node_at(&self, idx: usize) -> Option<&ExprNode>;
}

impl ExprNodeLookup for [ExprNode] {
    #[inline]
    fn node_at(&self, idx: usize) -> Option<&ExprNode> {
        self.get(idx)
    }
}

impl ExprNodeLookup for Vec<ExprNode> {
    #[inline]
    fn node_at(&self, idx: usize) -> Option<&ExprNode> {
        self.get(idx)
    }
}

impl<'a> ExprNodeLookup for ExprLookup<'a> {
    #[inline]
    fn node_at(&self, idx: usize) -> Option<&ExprNode> {
        self.get(idx)
    }
}

/// 单函数局部表达式节点 arena（仅保留本函数语句可达的段 3 节点）。
///
/// mmap 惰性路径不再把段 3 全量 `Vec<ExprNode>`（~200 MB）常驻；每个函数首次降级时
/// 从 `MappedStmtPool` 按需解码其语句引用的节点及其子节点，降级结束即释放。
pub(crate) struct StmtNodeArena {
    sorted: Vec<(u32, ExprNode)>,
    /// 开放寻址定位表：槽存 `sorted` 下标 + 1（0=空），容量为节点数两倍以上，查询 O(1)。
    lookup: Vec<u32>,
}

thread_local! {
    /// 节点去重位图（按全局节点下标直接置位）：避免每函数建 SipHash `HashSet`。
    static ARENA_VISITED_BITS: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl StmtNodeArena {
    fn build_inner(
        node_count: u32,
        roots: &[u32],
        decode: &mut dyn FnMut(u32) -> Result<ExprNode, String>,
    ) -> Result<Self, String> {
        let words = (node_count as usize + 63) / 64;
        let mut sorted: Vec<(u32, ExprNode)> = Vec::with_capacity(roots.len());
        let mut stack: Vec<u32> = Vec::with_capacity(roots.len());
        let mut touched: Vec<u32> = Vec::new();
        let build_res: Result<(), String> = {
            ARENA_VISITED_BITS.with(|cell| {
                let mut bits = cell.borrow_mut();
                if bits.len() < words {
                    bits.resize(words, 0);
                }
                let mut mark = |idx: u32| -> bool {
                    let w = (idx >> 6) as usize;
                    let mask = 1u64 << (idx & 63);
                    let word = &mut bits[w];
                    if *word & mask != 0 {
                        return false;
                    }
                    if *word == 0 {
                        touched.push(w as u32);
                    }
                    *word |= mask;
                    true
                };
                for &r in roots {
                    if r < node_count && mark(r) {
                        stack.push(r);
                    }
                }
                let mut err: Option<String> = None;
                let mut children: Vec<u32> = Vec::with_capacity(8);
                while let Some(idx) = stack.pop() {
                    let node = match decode(idx) {
                        Ok(n) => n,
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    };
                    node.child_indices_into(&mut children);
                    for &child in &children {
                        if child < node_count && mark(child) {
                            stack.push(child);
                        }
                    }
                    sorted.push((idx, node));
                }
                // 立即清掉本轮置过的字，位图保持全零供下一函数复用。
                for &w in &touched {
                    bits[w as usize] = 0;
                }
                match err {
                    Some(e) => Err(e),
                    None => Ok(()),
                }
            })
        };
        build_res?;
        sorted.sort_by_key(|(k, _)| *k);
        let n = sorted.len();
        let mut lookup: Vec<u32> = Vec::new();
        if n > 8 {
            let cap = (n * 2).next_power_of_two().max(16);
            lookup = vec![0u32; cap];
            let mask = cap - 1;
            for (pos, (k, _)) in sorted.iter().enumerate() {
                let mut slot = ((*k).wrapping_mul(0x9E37_79B1) as usize) & mask;
                while lookup[slot] != 0 {
                    slot = (slot + 1) & mask;
                }
                lookup[slot] = pos as u32 + 1;
            }
        }
        Ok(Self { sorted, lookup })
    }

    pub(crate) fn build(
        pool: &rusera_vm_ir::MappedStmtPool,
        stmts: &[(u32, Stmt)],
    ) -> Result<Self, String> {
        let node_count = pool.node_count();
        let mut roots: Vec<u32> = Vec::new();
        for (_, st) in stmts {
            collect_stmt_node_roots(st, node_count, &mut roots);
        }
        let mut decode = |idx: u32| pool.decode_node(idx);
        Self::build_inner(node_count, &roots, &mut decode)
    }

    pub(crate) fn build_expr(
        pool: &rusera_vm_ir::MappedExprPool,
        roots: &[u32],
    ) -> Result<Self, String> {
        let node_count = pool.node_count();
        let mut decode = |idx: u32| pool.decode_node(idx);
        Self::build_inner(node_count, roots, &mut decode)
    }

    #[inline]
    pub(crate) fn get(&self, idx: usize) -> Option<&ExprNode> {
        let key = u32::try_from(idx).ok()?;
        if self.lookup.is_empty() {
            return self
                .sorted
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, n)| n);
        }
        let mask = self.lookup.len() - 1;
        let mut slot = (key.wrapping_mul(0x9E37_79B1) as usize) & mask;
        loop {
            let v = self.lookup[slot];
            if v == 0 {
                return None;
            }
            let pos = (v - 1) as usize;
            let (k, node) = &self.sorted[pos];
            if *k == key {
                return Some(node);
            }
            slot = (slot + 1) & mask;
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.sorted.len()
    }
}

fn push_node_root(out: &mut Vec<u32>, idx: u32, node_count: u32) {
    if idx != u32::MAX && idx < node_count {
        out.push(idx);
    }
}

/// 收集一条语句引用的段 3 表达式根下标（字段归属与 `private_owner::collect_stmt` 同口径）。
fn collect_stmt_node_roots(stmt: &Stmt, node_count: u32, out: &mut Vec<u32>) {
    match &stmt.body {
        StmtBody::Assign { dest, .. } => push_node_root(out, *dest, node_count),
        StmtBody::One(v) => {
            // 12 ELSE_IF / 15 SELECT_CASE / 23 WHILE / 26 LOOP / 33 RETURN_F 的 One 是表达式；
            // 5 JUMP / 6 CALL / 7 CALL_F / 9 METHOD / 37 DATA 是名/标签串下标。
            if matches!(stmt.tag, 12 | 15 | 23 | 26 | 33) {
                push_node_root(out, *v, node_count);
            }
        }
        StmtBody::If { cond, .. } => push_node_root(out, *cond, node_count),
        StmtBody::Case(items) => {
            for it in items {
                push_node_root(out, it.left, node_count);
                push_node_root(out, it.right, node_count);
            }
        }
        StmtBody::Returns(vs) => {
            for v in vs {
                push_node_root(out, *v, node_count);
            }
        }
        StmtBody::FuncLabel { .. }
        | StmtBody::GotoLabel { .. }
        | StmtBody::Sharp { .. }
        | StmtBody::Print { .. }
        | StmtBody::NoFields => {}
    }
    if let Some(arg) = &stmt.arg {
        collect_arg_node_roots(&arg.body, node_count, out);
    }
}

fn collect_arg_node_roots(body: &ArgBody, node_count: u32, out: &mut Vec<u32>) {
    let mut push = |v: u32| push_node_root(out, v, node_count);
    match body {
        ArgBody::Void => {}
        ArgBody::One(v) => push(*v),
        ArgBody::ExprList(vs) => vs.iter().for_each(|v| push(*v)),
        ArgBody::Types(vs) => vs.iter().for_each(|(_, v)| push(*v)),
        ArgBody::VarArray { tail, .. } => push(*tail),
        ArgBody::Bit { dest, exprs } => {
            push(*dest);
            exprs.iter().for_each(|v| push(*v));
        }
        ArgBody::Cases(items) => {
            for it in items {
                push(it.left);
                push(it.right);
            }
        }
        ArgBody::Ref { src_term, .. } => push(*src_term),
        ArgBody::ArraySort { dest, .. } => push(*dest),
        ArgBody::Call { name, args, params } => {
            // `callTriple`（ErbcWriter.kt:1144-1150）三列全是段 3 节点下标（name 是方法名
            // 表达式节点、params 是实参表达式节点，SP_CALL/CALLF/CALL_SHARP 同形）。
            push(*name);
            args.iter().for_each(|v| push(*v));
            params.iter().for_each(|v| push(*v));
        }
        ArgBody::DtColumn { exprs, .. } => exprs.iter().for_each(|v| push(*v)),
        ArgBody::PrintImg {
            name,
            nameb,
            namem,
            parts,
        } => {
            // 三名与 `parts` 都是段 3 节点下标（ErbcWriter.kt:1046-1053 `internOpt(a.name)`；
            // 缺省为 NONE_REF = u32::MAX，由 push 过滤）。
            push(*name);
            push(*nameb);
            push(*namem);
            if let Some(parts) = parts {
                for (v, _) in parts {
                    push(*v);
                }
            }
        }
        ArgBody::Shape(vs) => vs.iter().for_each(|(v, _)| push(*v)),
        ArgBody::SaveVar { term, .. } => push(*term),
        ArgBody::Set { dest, term, .. } => {
            push(*dest);
            push(*term);
        }
        ArgBody::SetArray { dest, exprs, .. } => {
            push(*dest);
            exprs.iter().for_each(|v| push(*v));
        }
        ArgBody::SortChara { key, .. } => push(*key),
        ArgBody::Times { dest, .. } => push(*dest),
        ArgBody::HtmlLineEnd { term, .. } => push(*term),
        ArgBody::U32x2(vs) => vs.iter().for_each(|v| push(*v)),
        ArgBody::U32x3(vs) => vs.iter().for_each(|v| push(*v)),
        ArgBody::U32x4(vs) => vs.iter().for_each(|v| push(*v)),
        ArgBody::U32x5(vs) => vs.iter().for_each(|v| push(*v)),
        ArgBody::U32x6(vs) => vs.iter().for_each(|v| push(*v)),
    }
}

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) max_local: u32,
    pub(crate) any_local: bool,
    pub(crate) max_result: u32,
    pub(crate) max_count: u32,
    pub(crate) any_count: bool,
    pub(crate) max_return: u32,
}

pub(crate) fn static_index<L: ExprNodeLookup + ?Sized>(
    nodes: &L,
    indices: &[u32],
) -> Result<u32, String> {
    match indices.len() {
        0 => Ok(0),
        1 => match nodes.node_at(indices[0] as usize) {
            Some(ExprNode::IntLiteral { value, .. })
                if *value >= 0 && *value <= MAX_STATIC_INDEX as i64 =>
            {
                Ok(*value as u32)
            }
            Some(ExprNode::IntLiteral { .. }) => Err(format!(
                "variable index out of supported range 0..={MAX_STATIC_INDEX}"
            )),
            _ => Err("variable index is not an integer literal".into()),
        },
        n => Err(format!(
            "multi-dimensional variable index (rank {n}) not supported in M0"
        )),
    }
}

#[derive(Debug)]
pub(crate) enum IndexError {
    /// 可延迟到运行时显式报错的未映射形态（动态下标、未知维度）。
    Unsupported(String),
    /// 程序结构非法（下标越界/负数/维度数不符）。
    Invalid(String),
}

/// 行主序展平失败的统一形状；`Index` 保留调用方各自的字面量/类型诊断。
pub(crate) enum RowMajorError<E> {
    Index(E),
    OutOfBounds {
        dimension: usize,
        index: u64,
        size: u32,
    },
}

/// 多维下标共用行主序展平：缺失的尾部维按 0，每维先原位校验上界再累加。
/// `index_at` 返回 `Ok(None)` 表示该维未给出（缺省 0），域特定错误原样透传。
pub(crate) fn flatten_row_major<E>(
    dims: &[u32],
    mut index_at: impl FnMut(usize) -> Result<Option<u64>, E>,
) -> Result<u64, RowMajorError<E>> {
    let mut flat = 0u64;
    for (dimension, &dim) in dims.iter().enumerate() {
        let index = index_at(dimension)
            .map_err(RowMajorError::Index)?
            .unwrap_or(0);
        if index >= dim as u64 {
            return Err(RowMajorError::OutOfBounds {
                dimension,
                index,
                size: dim,
            });
        }
        flat = flat * dim as u64 + index;
    }
    Ok(flat)
}

/// 多维变量引用的静态下标 → 行主序展平下标。
///
/// `dims` 为空表示一维（单下标，上限 `MAX_STATIC_INDEX`）；非空时按声明维度逐维校验并
/// 以行主序展平（C# 多维数组 `[,,]` 的行主序布局）。非整数字面量下标属于运行期求值，
/// 由 exec 的计算型寻址支持，当前显式 `Unsupported`。
pub(crate) fn static_flat_index<L: ExprNodeLookup + ?Sized>(
    nodes: &L,
    indices: &[u32],
    dims: &[u32],
) -> Result<u32, IndexError> {
    if indices.len() > dims.len().max(1) {
        return Err(IndexError::Unsupported(format!(
            "variable index rank {} exceeds declared rank {}",
            indices.len(),
            dims.len()
        )));
    }
    if dims.is_empty() {
        return match indices.first() {
            None => Ok(0),
            Some(&n) => match nodes.node_at(n as usize) {
                Some(ExprNode::IntLiteral { value, .. })
                    if *value >= 0 && *value <= MAX_STATIC_INDEX as i64 =>
                {
                    Ok(*value as u32)
                }
                Some(ExprNode::IntLiteral { .. }) => Err(IndexError::Invalid(format!(
                    "variable index out of supported range 0..={MAX_STATIC_INDEX}"
                ))),
                _ => Err(IndexError::Unsupported(
                    "variable index is not an integer literal".into(),
                )),
            },
        };
    }
    let flat = match flatten_row_major(dims, |d| match indices.get(d) {
        Some(&n) => match nodes.node_at(n as usize) {
            Some(ExprNode::IntLiteral { value, .. }) if *value >= 0 => Ok(Some(*value as u64)),
            Some(ExprNode::IntLiteral { .. }) => Err(IndexError::Invalid(format!(
                "negative variable index at dimension {d}"
            ))),
            _ => Err(IndexError::Unsupported(
                "variable index is not an integer literal".into(),
            )),
        },
        None => Ok(None),
    }) {
        Ok(flat) => flat,
        Err(RowMajorError::Index(e)) => return Err(e),
        Err(RowMajorError::OutOfBounds {
            dimension: d,
            index: i,
            size: dim,
        }) => {
            return Err(IndexError::Invalid(format!(
                "variable index {i} out of bounds for dimension {d} (size {dim})"
            )));
        }
    };
    if flat > MAX_STATIC_INDEX as u64 {
        return Err(IndexError::Invalid(format!(
            "flattened variable index {flat} exceeds {MAX_STATIC_INDEX}"
        )));
    }
    Ok(flat as u32)
}

pub(crate) fn scan_nodes(nodes: &[ExprNode], scan: &mut Scan) {
    for node in nodes {
        if let ExprNode::VarRef { name, indices, .. } = node {
            let ok = static_index(nodes, indices);
            let Ok(idx) = ok else { continue };
            match name.as_str() {
                "LOCAL" | "LOCALS" => {
                    scan.any_local = true;
                    scan.max_local = scan.max_local.max(idx);
                }
                "RESULT" => scan.max_result = scan.max_result.max(idx),
                "COUNT" => {
                    scan.any_count = true;
                    scan.max_count = scan.max_count.max(idx);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod pending_layout_tests {
    use super::*;

    /// 旧布局（W21L4 内联 `[ExprIdx; 16]`）为 PendingSite=120 / PendingStmt=128。
    /// 稀有 W21L4 移入 Box 专用 payload 后，热点路径上的普通语句不再承担 64B
    /// 变参容量；任何重新把大数组塞回 PendingSite 的改动会在此显式失败。
    #[test]
    fn pending_site_stays_compact_without_inline_w21_argument_capacity() {
        assert_eq!(std::mem::size_of::<PendingSite>(), 40);
        assert_eq!(std::mem::size_of::<PendingStmt>(), 48);
        assert_eq!(
            std::mem::size_of::<PendingSite>(),
            std::mem::size_of::<Option<VarRef>>().max(40)
        );
        assert!(std::mem::size_of::<W21L4Payload>() <= 96);
        assert!(std::mem::size_of::<Box<W21L4Payload>>() <= std::mem::size_of::<usize>() * 2);
    }
}

// ============================== 降级 ==============================

#[derive(Clone, Copy)]
pub(crate) enum Arena {
    Expr,
    Stmt,
}

impl<'a> crate::LowerCode<'a> {
    #[inline]
    pub(crate) fn expr_nodes(&self, arena: Arena) -> ExprLookup<'a> {
        match arena {
            Arena::Expr => self.epool,
            Arena::Stmt => self.sarena,
        }
    }
}

/// 表达式结果类型（线值 0=INT、1=STR、2=FLOAT；`ErbcFormat.kt:355-362`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExprSlotKind {
    Int,
    Str,
    Float,
}

#[derive(Clone, Debug)]
pub(crate) struct W21L4Payload {
    pub(crate) kind: u8,
    pub(crate) a: ExprIdx,
    pub(crate) b: ExprIdx,
    pub(crate) c: ExprIdx,
    pub(crate) d: u32,
    pub(crate) dst: VarRef,
    pub(crate) dst2: VarRef,
    /// 仅保存实际提供的实参；旧 exec 侧表协议仍要求固定 16 槽，
    /// `materialize_site` 发射时再补 NO_EXPR 到 16，产物与旧基线逐项一致。
    pub(crate) args: Box<[ExprIdx]>,
    pub(crate) arg_count: u8,
}

#[derive(Clone, Debug)]
pub(crate) enum PendingSite {
    None,
    Assign {
        dst: VarRef,
        expr: ExprIdx,
    },
    Jump {
        target: u32,
    },
    JumpIfFalse {
        expr: ExprIdx,
        target: u32,
    },
    CallTyped {
        callee: FnId,
        spec_start: u32,
        spec_len: u16,
        dst: u32,
        ret_str: bool,
    },
    CallByName {
        name: ExprIdx,
        spec_start: u32,
        spec_len: u16,
        dst: u32,
        ret_str: bool,
        is_try: bool,
        is_callf: bool,
        is_jump: bool,
    },
    Return {
        expr: ExprIdx,
    },
    /// `wait`：W/N 后缀（`flag & 0x200`），打印后等待任意键（C# `FunctionIdentifier.cs:146-151,309-315`）。
    Print {
        form: FormIdx,
        newline: bool,
        wait: bool,
    },
    PrintValue {
        expr: ExprIdx,
        newline: bool,
        wait: bool,
    },
    /// PRINT*D：本次输出的前景回落默认色，持久样式不改（C# `UseSetColorStyle=false`）。
    PrintDefaultFore {
        form: FormIdx,
        newline: bool,
        wait: bool,
    },
    PrintValueDefaultFore {
        expr: ExprIdx,
        newline: bool,
        wait: bool,
    },
    /// 4.981 调试输出 `DEBUGPRINT*`：模板求值后丢弃（不写控制台）。
    DebugPrint {
        form: FormIdx,
        newline: bool,
    },
    /// 动态 FORM 的 `DEBUGPRINTFORM*`：求值 `EXPR_FORM` 表达式后丢弃（不写控制台、不计 prints）。
    DebugPrintValue {
        expr: ExprIdx,
        newline: bool,
    },
    /// 等待输入；`spec` 为 `None` 时 exec 退化为 AnyKey（WAIT/WAITANYKEY/FORCEWAIT）。
    /// `INPUTMOUSEKEY` 挂 `WaitSpec::WaitKey`（C# `PrimitiveMouseKey`；可选 `time` 超时暂不降级，见 TODO(verify)）。
    WaitInput {
        spec: Option<rusera_vm_exec::WaitSpec>,
    },
    /// INPUT / INPUTS / TINPUT / TINPUTS：kind 见 INPUT_KIND_*，time/def 可 NO_EXPR。
    Input {
        kind: u8,
        time: ExprIdx,
        def: ExprIdx,
    },
    ResetData,
    AddChara {
        expr: ExprIdx,
    },
    /// BEGIN / FORCE_BEGIN：入口标签表达式。
    Begin {
        expr: ExprIdx,
    },
    ClearLine {
        lines: ExprIdx,
    },
    SetColor {
        back: bool,
        single: bool,
        r: ExprIdx,
        g: ExprIdx,
        b: ExprIdx,
    },
    ResetColor {
        back: bool,
    },
    /// 字体样式：mode 0=替换 expr（NO_EXPR=0），1=OR 粗体，2=OR 斜体，3=复位。
    FontStyle {
        mode: u8,
        expr: ExprIdx,
    },
    /// W15-A SETFONT：字体名表达式（字符串；NO_EXPR/空串=恢复默认字体）。
    SetFont {
        expr: ExprIdx,
    },
    /// W15-K STRLENFORM：字符串/Form 表达式；`unicode`=U 后缀取 UTF-16 码元数，否则码页字节数。
    StrlenForm {
        expr: ExprIdx,
        unicode: bool,
    },
    /// W15-B DATA/DATAFORM：文本项表达式（DATAFORM 经 EXPR_FORM 降级，消费时求值）。
    Data {
        expr: ExprIdx,
    },
    /// W15-B DATALIST：开多行数据组。
    DataList,
    /// W15-B ENDLIST：闭当前数据组。
    EndList,
    /// W15-B STRDATA：随机选组拼 `'\n'` 写目标字符串变量。
    StrData {
        dst: VarRef,
    },
    /// W15-B PRINTDATA*：随机选组逐行输出；dest 为可选选中下标回写。
    PrintData {
        dest: Option<VarRef>,
        newline: bool,
        wait: bool,
        is_d: bool,
        is_k: bool,
    },
    HtmlPrint {
        expr: ExprIdx,
        option: u8,
    },
    CustomDrawLine {
        expr: ExprIdx,
    },
    Throw {
        form: FormIdx,
    },
    /// 动态 FORM 的 `THROW`：求值 `EXPR_FORM` 表达式得消息文本后抛 CodeEE。
    ThrowValue {
        expr: ExprIdx,
    },
    Assert {
        cond: ExprIdx,
    },
    Alignment {
        expr: ExprIdx,
    },
    Redraw {
        expr: ExprIdx,
    },
    LoadGlobal {
        dst: VarRef,
    },
    SaveGlobal,
    StopBgm,
    StopSound,
    SetTextBg {
        rgb: ExprIdx,
        opacity: ExprIdx,
    },
    /// SP_SET_ARRAY（`ArgBody::SetArray`）：批量赋值记录号。
    SetArray {
        rec: u32,
    },
    /// VARSET：整变量/区间赋值记录号。
    VarSet {
        rec: u32,
    },
    /// CVARSET：角色变量批量写入（载荷复用 varset_recs）。
    CVarSet {
        rec: u32,
    },
    /// PRINTBUTTON / PRINTBUTTONC / PRINTBUTTONLC：文本表达式、按钮值表达式、对齐模式。
    PrintButton {
        text: ExprIdx,
        word: ExprIdx,
        align: u8,
    },
    /// SETBIT/CLEARBIT/INVERTBIT 的单个位项。
    Bit {
        dst: VarRef,
        op: u8,
        arg_no: u8,
        expr: ExprIdx,
    },
    /// SPLIT 语句：记录号指向 `split_recs`。
    Split {
        rec: u32,
    },
    /// SKIPDISP x：开关值表达式（exec 侧 `Site::SkipDisp`）。
    SkipDisp {
        expr: ExprIdx,
    },
    /// NOSKIP（无载荷，exec 侧 `Site::NoSkip`）。
    NoSkip,
    /// ENDNOSKIP（无载荷，exec 侧 `Site::EndNoSkip`）。
    EndNoSkip,
    /// PRINTPLAIN/PRINTPLAINFORM：字符串表达式（exec 侧 `Site::PrintPlain`）。
    PrintPlain {
        expr: ExprIdx,
    },
    /// REUSELASTLINE：临时行字符串表达式（exec 侧 `Site::ReuseLastLine`）。
    ReuseLastLine {
        expr: ExprIdx,
    },
    /// SETCOLORBYNAME：颜色名字符串表达式（exec 侧 `Site::SetColorByName`）。
    SetColorByName {
        expr: ExprIdx,
    },
    /// TWAIT(198)：`time`/`form` 两表达式（exec 侧先求值 time 再 form），转限时输入等待。
    TWait {
        time: ExprIdx,
        form: ExprIdx,
    },
    /// AWAIT(11)：可选毫秒表达式（`NO_EXPR`=缺省）；exec 侧转 `AwaitTime`。
    Await {
        expr: ExprIdx,
    },
    /// W19-L3 P0-5：`_CALL` flags 0x80000000（TRYCALL 族）静态调用；
    /// 惰性映射到 exec `Site::CallTypedTry`（lazy.rs / lower_driver.rs 各一臂）。
    CallTypedTry {
        callee: FnId,
        spec_start: u32,
        spec_len: u16,
        dst: u32,
        ret_str: bool,
        is_try: bool,
    },
    /// ARRAYCOPY（tag23）：两参为数组名表达式（求值为字符串）。
    ArrayCopy {
        src: ExprIdx,
        dst: ExprIdx,
    },
    /// ARRAYSHIFT（tag14）：一维数组区间平移。
    ArrayShift {
        dst: VarRef,
        len: u32,
        is_str: bool,
        shift: ExprIdx,
        fill: ExprIdx,
        start: ExprIdx,
        end: ExprIdx,
    },
    /// ARRAYREMOVE（tag13）：一维数组删除区间。
    ArrayRemove {
        dst: VarRef,
        len: u32,
        is_str: bool,
        start: ExprIdx,
        count: ExprIdx,
    },
    /// SWAP（tag41）：交换两个变量引用。
    Swap {
        a: VarRef,
        b: VarRef,
    },
    /// ARRAYSORT（tag15）：一维数组区间排序。
    ArraySort {
        dst: VarRef,
        len: u32,
        is_str: bool,
        order: u8,
        start: ExprIdx,
        end: ExprIdx,
    },
    /// P0-7 长尾合并站点（kind 见 `rusera_vm_exec::w19_l4::long_kind`）。
    W19Long {
        kind: u8,
        a: ExprIdx,
        b: ExprIdx,
        c: ExprIdx,
    },
    /// PRINT_IMG 专用：三名 + 全部 `(layout/scaling 表达式, isPx)`。
    PrintImg {
        name: ExprIdx,
        name_b: ExprIdx,
        name_m: ExprIdx,
        parts: Vec<(ExprIdx, bool)>,
    },
    /// SAVEDATA(slot, saveText)。
    SaveData {
        slot: ExprIdx,
        text: ExprIdx,
    },
    /// LOADDATA(slot)。
    LoadData {
        slot: ExprIdx,
    },
    /// SAVEGAME/LOADGAME/SAVELOADGAME；`save=true` 存、`false` 读。
    SaveLoadGame {
        save: bool,
    },
    /// RESETGLOBAL（无载荷）。
    ResetGlobal,
    /// SAVEVAR(name, mes, vars)。
    SaveVar {
        name: ExprIdx,
        mes: ExprIdx,
        vars: ExprIdx,
    },
    /// SAVEVAR 带变量名子集：名字串已写入镜像 `savevar_names` 侧表 `[names_start, +names_len)`。
    SaveVarList {
        name: ExprIdx,
        mes: ExprIdx,
        names_start: u32,
        names_len: u32,
    },
    /// LOADVAR(name)。
    LoadVar {
        name: ExprIdx,
    },
    /// DELDATA(slot)。
    DelData {
        slot: ExprIdx,
    },
    /// W21-L4 Golden：12 条 no-fields 长尾语句 + opcode245 `_CALL_STR` 统一待降站点。
    /// `kind` 见 exec 侧 `rusera_vm_exec::w21_l4::kind`（runtime 用同值字面量，沿 W19 先例）。
    W21L4(Box<W21L4Payload>),
}

#[derive(Clone, Debug)]
pub(crate) struct PendingStmt {
    pub(crate) op: u8,
    pub(crate) site: PendingSite,
}
/// 语句级 FormString 降级落点（见 [`Lower::lower_stmt_form`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoweredStmtForm {
    Template(FormIdx),
    Expr(ExprIdx),
}

impl LoweredStmtForm {
    /// PRINT/PRINTFORM/PRINTS：模板走 `OP_PRINT` + `Site::Print`；表达式走 `OP_PRINTV` + `Site::PrintValue`。
    pub(crate) fn into_print(self, newline: bool, wait: bool, default_fore: bool) -> PendingStmt {
        match (self, default_fore) {
            (LoweredStmtForm::Template(form), false) => PendingStmt {
                op: OP_PRINT,
                site: PendingSite::Print {
                    form,
                    newline,
                    wait,
                },
            },
            (LoweredStmtForm::Template(form), true) => PendingStmt {
                op: OP_PRINT,
                site: PendingSite::PrintDefaultFore {
                    form,
                    newline,
                    wait,
                },
            },
            (LoweredStmtForm::Expr(expr), false) => PendingStmt {
                op: OP_PRINTV,
                site: PendingSite::PrintValue {
                    expr,
                    newline,
                    wait,
                },
            },
            (LoweredStmtForm::Expr(expr), true) => PendingStmt {
                op: OP_PRINTV,
                site: PendingSite::PrintValueDefaultFore {
                    expr,
                    newline,
                    wait,
                },
            },
        }
    }
    /// THROW：模板走 `Site::Throw`；表达式走 `Site::ThrowValue`。
    pub(crate) fn into_throw(self) -> PendingStmt {
        match self {
            LoweredStmtForm::Template(form) => PendingStmt {
                op: OP_THROW,
                site: PendingSite::Throw { form },
            },
            LoweredStmtForm::Expr(expr) => PendingStmt {
                op: OP_THROW,
                site: PendingSite::ThrowValue { expr },
            },
        }
    }
    /// DEBUGPRINTFORM*：模板走 `Site::DebugPrint`；表达式走 `Site::DebugPrintValue`。
    pub(crate) fn into_debug_print(self, newline: bool) -> PendingStmt {
        match self {
            LoweredStmtForm::Template(form) => PendingStmt {
                op: OP_PRINT,
                site: PendingSite::DebugPrint { form, newline },
            },
            LoweredStmtForm::Expr(expr) => PendingStmt {
                op: OP_PRINT,
                site: PendingSite::DebugPrintValue { expr, newline },
            },
        }
    }
}

/// 语句级 `FormString` 是否必须走 `EXPR_FORM`：文本含字面 `{`/`}`（`template_form` 占位扫描承载不了）、
/// 任一带宽（`width: Some`）的 `Curly`/`Percent`、或任一 `YenAt`（动态条件与分支统一交给 exec
/// `eval_form` 求值；常量条件折叠只是模板子集，不再单设规则）。
pub(crate) fn stmt_form_needs_expr(parts: &[FormPart]) -> bool {
    parts.iter().any(|part| match part {
        FormPart::Text(t) => t.contains('{') || t.contains('}'),
        FormPart::Embedded { conv, .. } => match conv {
            FormConv::Curly { width, .. } | FormConv::Percent { width, .. } => width.is_some(),
            FormConv::YenAt { .. } => true,
        },
    })
}

/// 私有变量的落点。动态私有量按函数帧分配，静态私有量按全局槽分配。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrivateSlot {
    LocalInt,
    LocalStr,
    GlobalInt,
    GlobalStr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PrivateBinding {
    pub(crate) slot: Option<PrivateSlot>,
    pub(crate) base: u32,
    pub(crate) len: u32,
    /// W20-L2 B5：私有 FLOAT（4.981 第三型）标记；`slot` 仍为 None（FLOAT 走 exec
    /// `locals_float` 独立桶，不占 INT/STR 槽枚举），lower_expr 据此发射 `VarRef::LocalFloat`。
    pub(crate) is_float: bool,
    /// 声明维度（行主序展平：`i0 * d1 * d2 + i1 * d2 + i2`）。空 = 标量。
    pub(crate) dims: Vec<u32>,
    /// `#DIM CONST` 私有量：写保护标记（装载/帧初始化允许落初值，赋值路径须拒绝覆写）。
    pub(crate) is_const: bool,
    /// REF 形参且声明维度为无尺寸/`[0]`：实际长度由调用点别名决定，
    /// 所有访问都走运行期 `VarRef::Dyn*`（下标直接落到别名区间内）。
    pub(crate) dynamic_ref: bool,
    /// 私有 INT 数组初值（按下标；缺省/标量无值为空）。
    pub(crate) defaults_int: Vec<i64>,
    /// 私有 STR 数组初值（按下标；缺省/标量无值为空）。
    pub(crate) defaults_str: Vec<String>,
    /// [W21-L5] 函数体内未绑定 REF（非形参、无 `REF X=Y` 绑定）：lower_expr 发射
    /// `VarRef::UnboundRef`，exec 读写即 EmptyRefVar（C# VariableToken.cs:3635-3656）。
    /// 与 `is_float` 互斥（unbound 不占 FLOAT 帧桶）。
    pub(crate) unbound_ref: bool,
    /// [W21-L5] 静态私有 FLOAT（`spec.is_float && spec.is_static`）：进程级 REAL 全局槽，
    /// `slot=None`（不占 INT/STR `PrivateSlot` 枚举，避免迫使 lazy/lower_driver/lower_stmt
    /// 的穷尽 match 加臂）；lower_expr 据此发射 `VarRef::GlobalReal(base)`，exec 走 W17
    /// `globals_real` 进程桶。与帧 FLOAT（`is_float`）互斥。
    pub(crate) is_static_real: bool,
    pub(crate) unsupported: Option<String>,
}

/// 由 `program.meta` 的 `private-dims` 生成的私有变量布局。
///
/// C# 依据：`VariableData.cs:3311-3344` 按 `Static` 分派到 `Private*VariableToken` 或
/// `Static*VariableToken`；动态私有数组由 `PrivateInt1DVariableToken.ScopeIn/ScopeOut`
/// （`VariableData.cs:1820-1901`）和字符串版（`VariableData.cs:2131-2154`）在调用边界
/// 压栈/弹栈。适配层把动态量落到该函数帧的局部槽，把静态量落到进程级全局槽。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrivatePlan {
    pub(crate) by_func: Vec<HashMap<String, PrivateBinding>>,
    pub(crate) dyn_int: Vec<u32>,
    pub(crate) dyn_str: Vec<u32>,
    pub(crate) static_int: u32,
    pub(crate) static_str: u32,
    /// 进程级 `globals_real` 桶中用户 REAL 槽总数（静态私有 REAL 的显式起点）。
    pub(crate) static_real_base: u32,
    /// 静态私有 REAL 已分配槽数（位于 `static_real_base` 之后连续段）。
    pub(crate) static_real_count: u32,
}

/// W20-L2 B5：汇总某函数私有 FLOAT 槽总数（`PrivateBinding.is_float` 标记，独立 `locals_float` 桶）。
/// 不放进 `PrivatePlan` 结构体字段，以免迫使非归属文件（lazy.rs / L3 的 stmt_print.rs）的
/// 显式结构体字面量同步加字段；eager 降载（lower_driver）与 lower_expr 经此汇总取数。
pub(crate) fn private_float_count(plan: &PrivatePlan, fn_id: u32) -> u32 {
    plan.by_func
        .get(fn_id as usize)
        .map(|m| m.values().filter(|b| b.is_float).map(|b| b.len).sum())
        .unwrap_or(0)
}

/// 从私有布局投影 RESETDATA 的静态私有复位表（绝对槽位）。
/// 仅登记已成功分配且 `slot == GlobalInt/GlobalStr` 的绑定；用户 `GLOBAL` 不在这些区间内。
/// 区间与默认值按槽位排序，消除 HashMap 函数遍历顺序对镜像布局的影响。
pub(crate) fn global_static_reset_layout(
    private: &PrivatePlan,
) -> (
    Vec<(u32, u32)>,
    Vec<(u32, i64)>,
    Vec<(u32, u32)>,
    Vec<(u32, String)>,
) {
    let mut int_slots = Vec::new();
    let mut int_defaults = Vec::new();
    let mut str_slots = Vec::new();
    let mut str_defaults = Vec::new();
    for bindings in &private.by_func {
        for b in bindings.values() {
            if b.unsupported.is_some() {
                continue;
            }
            match b.slot {
                Some(PrivateSlot::GlobalInt) => {
                    int_slots.push((b.base, b.len));
                    for (i, v) in b.defaults_int.iter().enumerate() {
                        int_defaults.push((b.base + i as u32, *v));
                    }
                }
                Some(PrivateSlot::GlobalStr) => {
                    str_slots.push((b.base, b.len));
                    for (i, s) in b.defaults_str.iter().enumerate() {
                        str_defaults.push((b.base + i as u32, s.clone()));
                    }
                }
                _ => {}
            }
        }
    }
    int_slots.sort_unstable();
    int_defaults.sort_unstable_by_key(|&(slot, _)| slot);
    str_slots.sort_unstable();
    str_defaults.sort_unstable_by_key(|(slot, _)| *slot);
    (int_slots, int_defaults, str_slots, str_defaults)
}

/// [W21-L5] 汇总全部函数的静态私有 FLOAT 进程级 REAL 槽总数（`is_static_real` 标记）。
/// 不放进 `PrivatePlan` 字段（同 `private_float_count` 先例，避免迫使 lazy/lower_driver/
/// stmt_print 的显式字面量同步）。eager/lazy 装配据此在 exec 镜像预留 `globals_real` 桶
/// （组长接线 hunk：lazy.rs / lower_driver.rs 的 `builder.globals(...)` 旁补
/// `builder.globals_real(private_static_real_count(&private))`；当前真实资产静态 FLOAT=0，
/// 故该预留为休眠路径）。
pub(crate) fn private_static_real_count(plan: &PrivatePlan) -> u32 {
    plan.by_func
        .iter()
        .flat_map(|m| m.values())
        .filter(|b| b.is_static_real)
        .map(|b| b.len)
        .sum()
}

/// 校验私有 REAL 分配记录与绑定逐项计数一致，并返回整个进程 REAL 桶大小
/// （用户保留 base + 私有连续段）；装配 builder.globals_real 前统一过此闸。
pub(crate) fn checked_private_real_globals(plan: &PrivatePlan) -> Result<u32, AdapterError> {
    let counted = private_static_real_count(plan);
    if counted != plan.static_real_count {
        return Err(AdapterError::Invalid {
            pc: 0,
            what: format!(
                "static REAL plan count mismatch: recorded {} vs bindings {counted}",
                plan.static_real_count
            ),
        });
    }
    plan.static_real_base
        .checked_add(plan.static_real_count)
        .ok_or_else(|| AdapterError::Invalid {
            pc: 0,
            what: "process REAL global slot count overflow (user base + private)".into(),
        })
}

/// `VARSIZE` 名字→声明尺寸台账（大写名索引）。`private[fi]` 是该函数私有变量，
/// `globals` 是 ERH `#DIM`/`#DIMS` 全局用户变量（Kotlin `VariableStore.getLength`：
/// `userVar(name)` 先于系统 registry）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct VarDimsTable {
    pub(crate) globals: HashMap<String, VarDims>,
    pub(crate) private: Vec<HashMap<String, VarDims>>,
}

impl VarDimsTable {
    pub(crate) fn of(dims: &[u32]) -> VarDims {
        let mut out = [0u32; 3];
        let n = dims.len().min(3);
        out[..n].copy_from_slice(&dims[..n]);
        VarDims {
            rank: n as u8,
            dims: out,
        }
    }

    pub(crate) fn from_plans(private: &PrivatePlan, globals: &GlobalPlan) -> Self {
        let private = private
            .by_func
            .iter()
            .map(|m| {
                m.iter()
                    .filter(|(_, b)| b.unsupported.is_none())
                    .map(|(name, b)| (name.to_ascii_uppercase(), Self::of(&b.dims)))
                    .collect()
            })
            .collect();
        let globals = globals
            .entries()
            .filter(|(_, b)| b.unsupported.is_none())
            .map(|(name, b)| (name.to_ascii_uppercase(), Self::of(&b.dims)))
            .collect();
        Self { globals, private }
    }

    pub(crate) fn lookup(&self, name: &str, fn_id: u32) -> Option<VarDims> {
        let up = name.to_ascii_uppercase();
        if let Some(m) = self.private.get(fn_id as usize) {
            if let Some(d) = m.get(&up) {
                return Some(*d);
            }
        }
        self.globals.get(&up).copied()
    }
}

/// 私有量初值表：动态局部在 `push_callee` 帧分配后落槽，静态局部在装载期落到静态全局槽
/// （镜像全局 dims 装载初值口径）；CONST 区间在赋值路径拒绝覆写。REF/GLOBAL/SAVEDATA/
/// CHARA_DATA/FLOAT 形态仍由 plan 判 Unsupported，不进此表。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PrivateInitTable {
    pub(crate) int: Vec<Vec<(u32, i64)>>,
    pub(crate) str: Vec<Vec<(u32, String)>>,
    /// 静态私有 INT 槽装载初值 `(绝对槽位, 值)`。
    pub(crate) g_int: Vec<(u32, i64)>,
    /// 静态私有 STR 槽装载初值 `(绝对槽位, UTF-8 文本)`。
    pub(crate) g_str: Vec<(u32, String)>,
    /// `(base, len, is_str)`：CONST 私有区间（局部/静态全局），赋值路径据此写保护。
    pub(crate) const_locals: Vec<Vec<(u32, u32, bool)>>,
    /// [W22-L5] 每个函数体内「未绑定函数体 REF」的变量名（去重、大写原名）。
    /// 供 exec `EmptyRefVar` 故障文案按当前函数回填变量名；函数有多个候选时不强行消歧。
    pub(crate) unbound_ref_names: Vec<Vec<String>>,
}

impl PrivateInitTable {
    pub(crate) fn from_plan(plan: &PrivatePlan, func_count: usize) -> Self {
        let mut int = vec![Vec::new(); func_count];
        let mut str = vec![Vec::new(); func_count];
        let mut g_int = Vec::new();
        let mut g_str = Vec::new();
        let mut const_locals = vec![Vec::new(); func_count];
        let mut unbound_ref_names = vec![Vec::new(); func_count];
        for (fi, table) in plan.by_func.iter().enumerate() {
            let mut names: Vec<&String> = table.keys().collect();
            names.sort_unstable();
            for name in names {
                let b = table.get(name).expect("iterated key must exist in table");
                // [W22-L5] 未绑定函数体 REF 无槽（slot=None），必须在 `continue` 前登记名字。
                if b.unbound_ref && !unbound_ref_names[fi].iter().any(|n| n == name) {
                    unbound_ref_names[fi].push(name.clone());
                }
                let Some(slot) = b.slot else { continue };
                let is_str = matches!(slot, PrivateSlot::LocalStr | PrivateSlot::GlobalStr);
                match slot {
                    PrivateSlot::LocalInt => {
                        for (i, v) in b.defaults_int.iter().enumerate() {
                            if *v != 0 {
                                int[fi].push((b.base + i as u32, *v));
                            }
                        }
                    }
                    PrivateSlot::LocalStr => {
                        for (i, v) in b.defaults_str.iter().enumerate() {
                            if !v.is_empty() {
                                str[fi].push((b.base + i as u32, v.clone()));
                            }
                        }
                    }
                    PrivateSlot::GlobalInt => {
                        for (i, v) in b.defaults_int.iter().enumerate() {
                            if *v != 0 {
                                g_int.push((b.base + i as u32, *v));
                            }
                        }
                    }
                    PrivateSlot::GlobalStr => {
                        for (i, v) in b.defaults_str.iter().enumerate() {
                            if !v.is_empty() {
                                g_str.push((b.base + i as u32, v.clone()));
                            }
                        }
                    }
                }
                if b.is_const {
                    const_locals[fi].push((b.base, b.len, is_str));
                }
            }
        }
        Self {
            int,
            str,
            g_int,
            g_str,
            const_locals,
            unbound_ref_names,
        }
    }

    /// [W22-L5] 该函数仅有一个未绑定函数体 REF 时返回其名（exec 故障文案定名）；
    /// 多个候选无法仅凭函数级表按语句消歧，返回 `None`（文案退化为通用占位，fail-closed 不变）。
    pub(crate) fn unbound_ref_name(&self, fn_id: u32) -> Option<String> {
        let names = self.unbound_ref_names.get(fn_id as usize)?;
        if names.len() == 1 {
            Some(names[0].clone())
        } else {
            None
        }
    }

    pub(crate) fn int_slots(&self, fn_id: usize) -> Result<&[(u32, i64)], String> {
        self.int.get(fn_id).map(Vec::as_slice).ok_or_else(|| {
            format!(
                "private int init: fn_id {fn_id} out of range (functions {})",
                self.int.len()
            )
        })
    }
    pub(crate) fn str_slots(&self, fn_id: usize) -> Result<&[(u32, String)], String> {
        self.str.get(fn_id).map(Vec::as_slice).ok_or_else(|| {
            format!(
                "private str init: fn_id {fn_id} out of range (functions {})",
                self.str.len()
            )
        })
    }
    pub(crate) fn const_locals(&self, fn_id: usize) -> Result<&[(u32, u32, bool)], String> {
        self.const_locals
            .get(fn_id)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                format!(
                    "private const locals: fn_id {fn_id} out of range (functions {})",
                    self.const_locals.len()
                )
            })
    }
    pub(crate) fn g_int_slots(&self) -> &[(u32, i64)] {
        &self.g_int
    }
    pub(crate) fn g_str_slots(&self) -> &[(u32, String)] {
        &self.g_str
    }
}

/// 函数名 ASCII 大写紧凑索引：开放寻址 + FNV-1a（按大写字节就地哈希，零 String 分配），
/// 槽位只存 `fi+1`，直接拿原函数名 `eq_ignore_ascii_case` 复核。重复大写名保留声明序首个，
/// 与旧 `HashMap<大写名, usize>` 的 `or_insert` 语义一致。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct FnUpperIndex {
    slots: Vec<u32>,
    mask: usize,
}

impl FnUpperIndex {
    #[inline]
    fn upper_fnv1a(name: &str) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in name.as_bytes() {
            h ^= b.to_ascii_uppercase() as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    pub(crate) fn build(prog: &Program<'_>) -> Self {
        let n = prog.functions.len();
        if n == 0 {
            return Self::default();
        }
        let cap = n.saturating_mul(2).next_power_of_two().max(16);
        let mask = cap - 1;
        let mut slots = vec![0u32; cap];
        for (fi, f) in prog.functions.iter().enumerate() {
            let mut idx = (Self::upper_fnv1a(f.name.as_ref()) as usize) & mask;
            loop {
                let cur = slots[idx];
                if cur == 0 {
                    slots[idx] = (fi as u32) + 1;
                    break;
                }
                let prev = (cur - 1) as usize;
                if prog.functions[prev]
                    .name
                    .eq_ignore_ascii_case(f.name.as_ref())
                {
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
        Self { slots, mask }
    }

    #[inline]
    pub(crate) fn get(&self, name: &str, prog: &Program<'_>) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let mut idx = (Self::upper_fnv1a(name) as usize) & self.mask;
        loop {
            let cur = self.slots[idx];
            if cur == 0 {
                return None;
            }
            let fi = (cur - 1) as usize;
            if prog.functions[fi].name.eq_ignore_ascii_case(name) {
                return Some(fi);
            }
            idx = (idx + 1) & self.mask;
        }
    }
}

/// `program.meta` 函数表的一次性索引：替代 `private-dims`/函数循环里的线性函数查找，
/// 口径与旧 `meta.functions.iter().find_map(...).or_else(...)` 完全一致。
///
/// 同名字/同 key 可能重复：`by_query` 按 `meta.functions` 原始顺序保存候选，
/// `by_prog_name` 只保留首次出现，`by_index` 只保留首个同 `index` 项。
/// 全部采用排序紧凑切片 + 二分，避免 13 万条小 `Vec`/`HashMap` 桶的堆分配与启动开销。
pub(crate) struct FunctionLookup<'p, 'm> {
    pub(crate) meta: &'m BootMeta,
    /// 按 (query, mi) 升序；同一 query 的候选即连续切片且保持 mi 原始顺序。
    by_query: Vec<(&'m str, u32)>,
    /// 按 (prog_name, fi) 升序；重复名首个即最小 fi。
    by_prog_name: Vec<(&'p str, u32)>,
    /// 按 (meta index, mi) 升序；重复 index 首个即最小 mi。
    by_index: Vec<(u32, u32)>,
}

impl<'p, 'm> FunctionLookup<'p, 'm> {
    pub(crate) fn new(prog: &'p Program<'_>, meta: &'m BootMeta) -> Self {
        let (by_prog_name, by_query, by_index) = std::thread::scope(|scope| {
            let h_meta = scope.spawn(|| {
                let mut by_query: Vec<(&'m str, u32)> = Vec::with_capacity(meta.functions.len() * 2);
                let mut by_index: Vec<(u32, u32)> = Vec::with_capacity(meta.functions.len());
                for (mi, fm) in meta.functions.iter().enumerate() {
                    let mi = mi as u32;
                    by_query.push((fm.key.as_ref(), mi));
                    if fm.name.as_ref() != fm.key.as_ref() {
                        by_query.push((fm.name.as_ref(), mi));
                    }
                    by_index.push((fm.index, mi));
                }
                by_query.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
                by_index.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                (by_query, by_index)
            });
            let mut by_prog_name: Vec<(&'p str, u32)> = Vec::with_capacity(prog.functions.len());
            for (fi, f) in prog.functions.iter().enumerate() {
                by_prog_name.push((f.name.as_ref(), fi as u32));
            }
            by_prog_name.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
            let (by_query, by_index) = h_meta.join().expect("function lookup meta worker panicked");
            (by_prog_name, by_query, by_index)
        });
        Self {
            meta,
            by_query,
            by_prog_name,
            by_index,
        }
    }

    /// 该查询键的 meta 候选切片（按 mi 升序）；无候选为空切片。
    #[inline]
    pub(crate) fn candidates(&self, query: &str) -> &[(&'m str, u32)] {
        let lo = self.by_query.partition_point(|(k, _)| *k < query);
        if lo >= self.by_query.len() || self.by_query[lo].0 != query {
            return &[];
        }
        let hi = self.by_query[lo..].partition_point(|(k, _)| *k == query) + lo;
        &self.by_query[lo..hi]
    }

    #[inline]
    fn prog_by_name(&self, query: &str) -> Option<usize> {
        let lo = self.by_prog_name.partition_point(|(k, _)| *k < query);
        self.by_prog_name
            .get(lo)
            .filter(|(k, _)| *k == query)
            .map(|&(_, fi)| fi as usize)
    }

    /// prog 函数名是否与 meta 记录直映：精确基名/规范名，或带 `#def_index` 标签后缀
    /// （W20-L2 B7：`EVENTEND#6241` 这类带 `#label` 的 prog 名与基名 meta `EVENTEND` 匹配）。
    pub(crate) fn prog_name_matches_meta(
        prog_name: &str,
        fm: &rusera_vm_ir::meta::FunctionMeta,
    ) -> bool {
        if prog_name == &*fm.name || prog_name == &*fm.key {
            return true;
        }
        let labeled_key = format!("{}#{}", fm.key, fm.def_index);
        if prog_name == labeled_key {
            return true;
        }
        if !fm.name.eq_ignore_ascii_case(&fm.key) {
            let labeled_name = format!("{}#{}", fm.name, fm.def_index);
            if prog_name == labeled_name {
                return true;
            }
        }
        false
    }

    pub(crate) fn resolve(&self, prog: &Program<'_>, query: &str) -> Option<usize> {
        let candidates = self.candidates(query);
        if !candidates.is_empty() {
            // 第一遍：meta 候选的 index 直映（含 `#label` 后缀）优先，避免被首个候选的
            // 按名兜底提前带到同名无标签函数（如 EVENTEND 基名 → fi122295 而非 EVENTEND#6241）。
            for &(_, mi) in candidates {
                let fm = &self.meta.functions[mi as usize];
                let idx = fm.index as usize;
                if idx < prog.functions.len()
                    && Self::prog_name_matches_meta(&prog.functions[idx].name, fm)
                {
                    return Some(idx);
                }
            }
            // 第二遍（旧行为兜底）：候选规范名/基名 → prog 名最小位置。
            for &(_, mi) in candidates {
                let fm = &self.meta.functions[mi as usize];
                let by_name = self.prog_by_name(fm.name.as_ref());
                let by_key = self.prog_by_name(fm.key.as_ref());
                if let Some(pos) = by_name.into_iter().chain(by_key).min() {
                    return Some(pos);
                }
            }
        }
        // 第三遍：query 本身就是 prog 函数名（含 `EVENTEND#6241` 带后缀名）。
        self.prog_by_name(query)
    }

    pub(crate) fn meta_function_by_index(
        &self,
        fi: usize,
    ) -> Option<&'m rusera_vm_ir::meta::FunctionMeta> {
        let key = u32::try_from(fi).ok()?;
        let lo = self.by_index.partition_point(|&(idx, _)| idx < key);
        let &(idx, mi) = self.by_index.get(lo)?;
        if idx != key {
            return None;
        }
        self.meta.functions.get(mi as usize)
    }
}

/// 每个函数的结束 pc 是「严格大于 entry_pc 的最小 entry，否则 code_len」。
/// 排序后二分（重复 entry 全部取同一后继），调用方随后按原顺序写 `pc_owner`，
/// 因此重叠函数的报错顺序与内容保持原语义。
pub(crate) fn compute_function_ends(entries: &[u32], code_len: u32) -> Vec<u32> {
    let mut sorted = entries.to_vec();
    sorted.sort_unstable();
    entries
        .iter()
        .map(|&ep| {
            let next = sorted.partition_point(|&e| e <= ep);
            sorted.get(next).copied().unwrap_or(code_len)
        })
        .collect()
}

pub(crate) fn build_private_plan(
    prog: &Program<'_>,
    meta: &BootMeta,
    lookup: &FunctionLookup<'_, '_>,
    tbase: u32,
    global_int_base: u32,
    global_str_base: u32,
    static_real_base: u32,
    mapped: Option<&rusera_vm_ir::MappedStmtPool>,
) -> Result<(PrivatePlan, Vec<usize>), AdapterError> {
    let mut plan = PrivatePlan {
        by_func: vec![HashMap::new(); prog.functions.len()],
        dyn_int: vec![0; prog.functions.len()],
        dyn_str: vec![0; prog.functions.len()],
        static_int: 0,
        static_str: 0,
        static_real_base,
        static_real_count: 0,
    };
    // W20-L2 B5：私有 FLOAT 帧内相对基址（独立 `locals_float` 桶，函数内从 0 起）。
    // 用局部 vec 而非 PrivatePlan 字段，避免迫使非归属文件的显式字面量同步。
    let mut float_base: Vec<u32> = vec![0; prog.functions.len()];
    // L06-P3-7：新侧车的每个 private-dim 自带权威 ownerDefIndex，归属只用 OwnerDefIndex 精确
    // 查表；函数体扫描只服务两件事：旧侧车（无 owner）的兼容归属，以及私有 REF 的
    // `REF X = Y` 绑定判定。全量权威且无 REF 时不扫描任何函数体。
    let owner_def_index = if meta
        .private_dims
        .iter()
        .any(|d| d.owner_def_index.is_some())
    {
        Some(private_owner::OwnerDefIndex::new(meta))
    } else {
        None
    };
    // 只为真正需要裁决的函数扫描函数体：多候选旧侧车 dim 候选集 + 私有 REF 的归属函数。
    let mut needed_body_fis: Vec<usize> = Vec::new();
    for dim in &meta.private_dims {
        if let Some(owner) = dim.owner_def_index {
            if dim.spec.is_ref {
                if let Some(idx) = &owner_def_index {
                    if let Ok(Some(fi)) = idx.resolve(prog, lookup, dim, owner) {
                        needed_body_fis.push(fi);
                    }
                }
            }
        } else {
            let cands = lookup.candidates(dim.function_key.as_str());
            if cands.len() > 1 {
                for &(_, mi) in cands {
                    let fm = &lookup.meta.functions[mi as usize];
                    let idx = fm.index as usize;
                    if idx < prog.functions.len()
                        && FunctionLookup::prog_name_matches_meta(&prog.functions[idx].name, fm)
                    {
                        needed_body_fis.push(idx);
                    }
                }
            }
            if dim.spec.is_ref {
                if let Some(fi) = lookup.resolve(prog, &dim.function_key) {
                    needed_body_fis.push(fi);
                }
            }
        }
    }
    let body_refs = if needed_body_fis.is_empty() {
        None
    } else {
        Some(
            private_owner::BodyRefIndex::build_with(prog, mapped, &needed_body_fis).map_err(
                |e| AdapterError::Invalid {
                    pc: 0,
                    what: format!("函数体引用扫描失败: {e}"),
                },
            )?,
        )
    };

    let mut dim_owners = vec![usize::MAX; meta.private_dims.len()];
    let empty_refs = private_owner::BodyRefIndex::default();
    for (dim_idx, dim) in meta.private_dims.iter().enumerate() {
        let fi = if let Some(owner) = dim.owner_def_index {
            owner_def_index
                .as_ref()
                .expect("owner_def_index present implies OwnerDefIndex built")
                .resolve(prog, lookup, dim, owner)
                .map_err(|what| AdapterError::Invalid { pc: 0, what })?
        } else {
            private_owner::resolve_private_owner(
                prog,
                lookup,
                body_refs.as_ref().unwrap_or(&empty_refs),
                &dim.function_key,
                &dim.name,
            )
        };
        let Some(fi) = fi else {
            // 元数据里有不属于本程序函数的声明时不污染当前程序；若真有引用，
            // 名字不会出现在该函数的私有表里，仍会在引用处显式报不支持。
            continue;
        };
        dim_owners[dim_idx] = fi;
        let spec = &dim.spec;
        let mut reasons: Vec<String> = Vec::new();
        if !spec.is_private {
            reasons.push("declaration is not private".into());
        }
        // W9-REF：REF 形参走帧级别名绑定（exec `bind_ref_param`），不是不支持的私有变量。
        let is_ref_formal = spec.is_ref
            && prog.functions[fi]
                .param_names
                .iter()
                .any(|p| split_param_name(p).0.eq_ignore_ascii_case(&dim.name));
        // [W21-L5] 函数体内 `#DIM REF X`/`#DIMS REF X`（非形参，如 K73_MAMING_HEAD /
        // NAME_HEAD_K73 的 `飞头的名字`）裁决：C# `ReferenceToken.ScopeIn`（ReferenceToken.cs:91-114）
        // 进函数把 array 置空；未绑定 ReferenceToken 读写抛 EmptyRefVar
        // （VariableToken.cs:3635-3656 STR、:3501-3502 INT、:3580-3581 FLOAT；蛇版 4.981 同形）。
        // 故非 formal 且函数体内无 `REF X = Y` 显式绑定者，标记 unbound_ref：不分配帧槽，
        // lower_expr 发射 `VarRef::UnboundRef`，exec 读写即故障。formal REF 形参仍走 W19
        // `ref_aliases` 帧级别名（is_ref_formal 分支），不受影响。
        let is_body_ref = spec.is_ref && !is_ref_formal;
        let unbound_ref = is_body_ref
            && !body_refs
                .as_ref()
                .map(|refs| refs.is_ref_bound(fi, &dim.name))
                .unwrap_or(false);
        if spec.is_global {
            reasons.push("GLOBAL private variable needs global namespace semantics".into());
        }
        if spec.is_savedata {
            reasons.push("SAVEDATA private variable needs save serialization".into());
        }
        if spec.is_chara_data {
            reasons.push("CHARA_DATA private variable needs character namespace".into());
        }
        // W20-L2 B5：私有 FLOAT（4.981 第三型）走 exec 帧 `locals_float` 独立桶
        // （`VarRef::LocalFloat` / `EXPR_LOCAL_REAL`，assign Real/Int 臂）；动态/标量帧私有
        // 在此放行。[W21-L5] 静态私有 FLOAT 改走进程级 REAL 全局槽（`is_static_real` →
        // `VarRef::GlobalReal`，复用 W17 `globals_real`），不再报 unsupported。
        // 注：真实 erbc.v1（261116）全量 meta 实测静态私有 FLOAT = 0 条（仅 2 条非静态
        // 帧 FLOAT：永恒回归_倍率更新.倍率 / 锻税_对还原整数.值，已由帧桶支持），故该路径
        // 在当前资产为休眠机制，由合成 exec 测试覆盖。
        // 纯私有局部/静态局部量（含 formal/body REF 的帧内锚点槽、动态/标量 FLOAT；
        // 排除全局/存档/角色/静态浮点）允许 `#DIM CONST` 写保护与非零/非空初值：动态局部在
        // 帧初始化落槽，静态局部在装载期落到静态全局槽（镜像全局 dims 装载初值口径）；写路径按
        // `is_const` 拒绝覆写。其余形态维持 Unsupported。body REF 无初值（REF 不得有初值），
        // const/init 校验对其为空操作。
        let plain_private = !spec.is_global
            && !spec.is_savedata
            && !spec.is_chara_data
            && !(spec.is_float && spec.is_static);
        if !plain_private {
            if spec.is_const {
                reasons.push("CONST private variable needs read-only enforcement".into());
            }
            if spec
                .defaults_int
                .as_ref()
                .is_some_and(|v| v.iter().any(|x| *x != 0))
            {
                reasons.push("non-zero INT initializer needs call/load initialization".into());
            }
            if spec
                .defaults_str
                .as_ref()
                .is_some_and(|v| v.iter().any(|x| !x.is_empty()))
            {
                reasons.push("non-empty STR initializer needs call/load initialization".into());
            }
        }
        let defaults_int = spec.defaults_int.clone().unwrap_or_default();
        let defaults_str = spec.defaults_str.clone().unwrap_or_default();

        let mut binding_dims: Vec<u32> = Vec::new();
        let len = match &spec.dims {
            None => 1u32,
            // `#DIM X`（标量）解析器记 [0] 占位：等价于无维标量，len=1、binding_dims 空。
            Some(dims) if dims.is_empty() || (dims.len() == 1 && dims[0] == 0) => 1u32,
            // B3：动态 REF 形参的零长声明（[0,0] rank2 / [0] rank1，如 SYUGOS_COST.集合、
            // BITE_THE_DUST_BACKUP.PREV_PANTSU）表示调用时按实参数组动态定长（exec
            // `bind_ref_param` 的 `dynamic_ref` 分支）。callee 帧不按元素数静态分配，
            // 但 REF 别名描述符本身占 1 个锚点槽（LocalInt/LocalStr base），否则锚点落在
            // 帧尾边界被 validate_param_tables 判越界；binding_dims 留空 → dynamic_ref。
            Some(dims) if spec.is_ref && is_ref_formal && dims.iter().any(|d| *d <= 0) => {
                binding_dims = Vec::new();
                1u32
            }
            Some(dims)
                if !dims.is_empty()
                    && dims
                        .iter()
                        .all(|d| *d >= 1 && *d <= (MAX_STATIC_INDEX as i64 + 1)) =>
            {
                let mut prod: i64 = 1;
                let mut ok = true;
                for d in dims {
                    match prod.checked_mul(*d) {
                        Some(p) if p <= MAX_STATIC_INDEX as i64 + 1 => prod = p,
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    binding_dims = dims.iter().map(|d| *d as u32).collect();
                    prod as u32
                } else {
                    reasons.push(format!(
                        "dimensions {dims:?} exceed flat array limit {}",
                        MAX_STATIC_INDEX + 1
                    ));
                    0
                }
            }
            Some(dims) => {
                reasons.push(format!(
                    "dimensions {dims:?} out of supported range 1..={}",
                    MAX_STATIC_INDEX + 1
                ));
                0
            }
        };

        let (slot, base) = if reasons.is_empty() {
            if unbound_ref {
                // [W21-L5] 未绑定函数体 REF：不分配任何帧/全局槽；lower_expr 发射
                // `VarRef::UnboundRef`，exec 读写即 EmptyRefVar。
                (None, 0)
            } else if spec.is_float && spec.is_static {
                // [W21-L5] 静态私有 FLOAT：进程级 REAL 全局槽（slot=None + is_static_real，
                // lower_expr 发射 VarRef::GlobalReal）。base 为 globals_real 桶内下标。
                let b = plan
                    .static_real_base
                    .checked_add(plan.static_real_count)
                    .ok_or_else(|| AdapterError::Invalid {
                        pc: 0,
                        what: format!("private variable `{}` static REAL size overflow", dim.name),
                    })?;
                plan.static_real_count =
                    plan.static_real_count.checked_add(len).ok_or_else(|| {
                        AdapterError::Invalid {
                            pc: 0,
                            what: format!(
                                "private variable `{}` static REAL size overflow",
                                dim.name
                            ),
                        }
                    })?;
                (None, b)
            } else if spec.is_float {
                // 到达此处的 FLOAT 均为动态/标量帧私有（静态已由上一分支处理）。
                // `slot=None`：FLOAT 走 exec `locals_float` 独立桶，由 `PrivateBinding.is_float`
                // 标记，不占 INT/STR 的 `PrivateSlot` 枚举（避免迫使非归属文件的穷尽 match 加臂）。
                let b = float_base[fi];
                float_base[fi] =
                    float_base[fi]
                        .checked_add(len)
                        .ok_or_else(|| AdapterError::Invalid {
                            pc: 0,
                            what: format!(
                                "private variable `{}` local FLOAT size overflow",
                                dim.name
                            ),
                        })?;
                (None, b)
            } else {
                let slot = match (spec.is_str, spec.is_static) {
                    (false, false) => PrivateSlot::LocalInt,
                    (true, false) => PrivateSlot::LocalStr,
                    (false, true) => PrivateSlot::GlobalInt,
                    (true, true) => PrivateSlot::GlobalStr,
                };
                let base = match slot {
                    PrivateSlot::LocalInt => {
                        let f = &prog.functions[fi];
                        if f.slot_count < 0 {
                            return invalid(
                                0,
                                format!(
                                    "function `{}` negative slot_count {}",
                                    f.name, f.slot_count
                                ),
                            );
                        }
                        let b = tbase
                            .checked_add(f.slot_count as u32)
                            .and_then(|x| x.checked_add(plan.dyn_int[fi]))
                            .ok_or_else(|| AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` local INT base overflow",
                                    dim.name
                                ),
                            })?;
                        plan.dyn_int[fi] = plan.dyn_int[fi].checked_add(len).ok_or_else(|| {
                            AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` local INT size overflow",
                                    dim.name
                                ),
                            }
                        })?;
                        b
                    }
                    PrivateSlot::LocalStr => {
                        let f = &prog.functions[fi];
                        if f.slot_count < 0 {
                            return invalid(
                                0,
                                format!(
                                    "function `{}` negative slot_count {}",
                                    f.name, f.slot_count
                                ),
                            );
                        }
                        let b = tbase
                            .checked_add(f.slot_count as u32)
                            .and_then(|x| x.checked_add(plan.dyn_str[fi]))
                            .ok_or_else(|| AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` local STR base overflow",
                                    dim.name
                                ),
                            })?;
                        plan.dyn_str[fi] = plan.dyn_str[fi].checked_add(len).ok_or_else(|| {
                            AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` local STR size overflow",
                                    dim.name
                                ),
                            }
                        })?;
                        b
                    }
                    PrivateSlot::GlobalInt => {
                        let b = global_int_base
                            .checked_add(plan.static_int)
                            .ok_or_else(|| AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` static INT base overflow",
                                    dim.name
                                ),
                            })?;
                        plan.static_int = plan.static_int.checked_add(len).ok_or_else(|| {
                            AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` static INT size overflow",
                                    dim.name
                                ),
                            }
                        })?;
                        b
                    }
                    PrivateSlot::GlobalStr => {
                        let b = global_str_base
                            .checked_add(plan.static_str)
                            .ok_or_else(|| AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` static STR base overflow",
                                    dim.name
                                ),
                            })?;
                        plan.static_str = plan.static_str.checked_add(len).ok_or_else(|| {
                            AdapterError::Invalid {
                                pc: 0,
                                what: format!(
                                    "private variable `{}` static STR size overflow",
                                    dim.name
                                ),
                            }
                        })?;
                        b
                    }
                };
                (Some(slot), base)
            }
        } else {
            (None, 0)
        };
        let dynamic_ref = is_ref_formal && binding_dims.is_empty();
        let binding = PrivateBinding {
            slot,
            base,
            len,
            is_float: spec.is_float && !spec.is_static && reasons.is_empty() && !unbound_ref,
            dims: binding_dims,
            is_const: spec.is_const,
            dynamic_ref,
            defaults_int,
            defaults_str,
            unbound_ref,
            is_static_real: spec.is_float && spec.is_static && reasons.is_empty(),
            unsupported: if reasons.is_empty() {
                None
            } else {
                Some(reasons.join("; "))
            },
        };
        let table = &mut plan.by_func[fi];
        // ERB 私有变量名 ASCII 大小写不敏感：建表即统一大写键，一次 O(1) 查表且
        // 同作用域仅大小写不同的重名确定性判 duplicate，不依赖 HashMap 遍历顺序。
        let binding_name = dim.name.to_ascii_uppercase();
        if table.contains_key(&binding_name) {
            table.insert(
                binding_name,
                PrivateBinding {
                    slot: None,
                    base: 0,
                    len: 0,
                    is_float: false,
                    dims: Vec::new(),
                    is_const: false,
                    dynamic_ref: false,
                    defaults_int: Vec::new(),
                    defaults_str: Vec::new(),
                    unbound_ref: false,
                    is_static_real: false,
                    unsupported: Some(format!(
                        "duplicate private variable `{}` in function `{}`",
                        dim.name, prog.functions[fi].name
                    )),
                },
            );
        } else {
            table.insert(binding_name, binding);
        }
    }
    Ok((plan, dim_owners))
}

/// 把私有变量声明的初值登记进镜像：动态私有量 → 帧压栈初值表；静态私有量 → 全局初值表。
/// 语义锚：Kotlin `UserVariables.kt:2045-2050`（`DynamicIntUserVar.scopeIn` 复制
/// `spec.defaultsInt`）、`:2069-2081`（`DynamicStrUserVar.scopeIn/newArray` 按
/// `spec.defaultsStr` 建新数组）、`:1966-1970`/`:1985-1989`（`Static*UserVar` 默认值）。
pub(crate) fn register_private_defaults<B: LowerSink>(b: &mut B, private: &PrivatePlan) {
    for (fi, plan) in private.by_func.iter().enumerate() {
        let mut names: Vec<&String> = plan.keys().collect();
        names.sort();
        for name in names {
            let p = &plan[name];
            if p.unsupported.is_some() {
                continue;
            }
            let Some(slot) = p.slot else { continue };
            match slot {
                PrivateSlot::LocalInt => {
                    for (i, v) in p.defaults_int.iter().enumerate() {
                        if *v != 0 {
                            b.push_func_local_int_init(fi as u32, p.base + i as u32, *v);
                        }
                    }
                }
                PrivateSlot::LocalStr => {
                    for (i, s) in p.defaults_str.iter().enumerate() {
                        if !s.is_empty() {
                            let sid = b.push_string(s);
                            b.push_func_local_str_init(fi as u32, p.base + i as u32, sid);
                        }
                    }
                }
                PrivateSlot::GlobalInt => {
                    for (i, v) in p.defaults_int.iter().enumerate() {
                        if *v != 0 {
                            b.push_global_int_init(p.base + i as u32, *v);
                        }
                    }
                }
                PrivateSlot::GlobalStr => {
                    for (i, s) in p.defaults_str.iter().enumerate() {
                        if !s.is_empty() {
                            b.push_global_str_init(p.base + i as u32, s.clone());
                        }
                    }
                }
            }
        }
    }
}
