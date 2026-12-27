//! 块内扁平 IR（`Block`）与 `FlatStmtSource` 只读访问面。
//!
//! 约束（契约 §2.4.2 / §4.3）：
//! - `Block` 是 SoA：`stmts`（逐句 `FlatStmt`，**Copy 小记录**）+ `payload`（扁平 `u32`
//!   词流）+ `nodes`（表达式节点 arena，紧凑 `ExprRec`）+ `jumps`（控制流配对表）。
//!   语句用「全局 32 位 pc」（语句池下标）寻址。
//! - `FlatStmtSource` 的方法只返回 `Copy` 小记录或 `&` 借用，不产出堆对象。
//! - `Block` 不实现 `Clone`、不暴露到 FFI；生命周期归 `BlockWindow`/调用方。

/// 全局 32 位语句下标（= 语句池排序）。
pub type StmtPc = u32;

/// 未解析/跨块/悬空目标哨兵。
pub const NO_TARGET: u32 = u32::MAX;

/// 紧凑表达式节点（12 字节，`Copy`）。
///
/// M0 阶段 `nodes` arena 留空：表达式节点仍由 `ProgramImage` 的语句池节点区承载，
/// 由 exec 侧按 `FlatStmt` 的词项下标引用（见 `ProgramImage::stmt_node`）。
/// `ExprRec` 形状按契约预留给块内 arena 物化（`kind: u8 | a: u32 | b: u32`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(C)]
pub struct ExprRec {
    pub kind: u8,
    pub a: u32,
    pub b: u32,
}

impl ExprRec {
    pub const fn new(kind: u8, a: u32, b: u32) -> Self {
        ExprRec { kind, a, b }
    }
}

/// `StmtBody` 类字段形状码（与 `program::StmtBody` 变体一一对应）。
pub mod body_kind {
    pub const NO_FIELDS: u8 = 0;
    pub const PRINT: u8 = 1;
    pub const ASSIGN: u8 = 2;
    pub const ONE: u8 = 3;
    pub const IF: u8 = 4;
    pub const CASE: u8 = 5;
    pub const RETURNS: u8 = 6;
    pub const FUNC_LABEL: u8 = 7;
    pub const GOTO_LABEL: u8 = 8;
    pub const SHARP: u8 = 9;
}

/// `ArgBody` 类字段形状码（与 `program::ArgBody` 变体一一对应）。
pub mod arg_body_kind {
    pub const VOID: u8 = 0;
    pub const ONE: u8 = 1;
    pub const EXPR_LIST: u8 = 2;
    pub const TYPES: u8 = 3;
    pub const VAR_ARRAY: u8 = 4;
    pub const BIT: u8 = 5;
    pub const CASES: u8 = 6;
    pub const REF: u8 = 7;
    pub const ARRAY_SORT: u8 = 8;
    pub const CALL: u8 = 9;
    pub const DT_COLUMN: u8 = 10;
    pub const PRINT_IMG: u8 = 11;
    pub const SHAPE: u8 = 12;
    pub const SAVE_VAR: u8 = 13;
    pub const SET: u8 = 14;
    pub const SET_ARRAY: u8 = 15;
    pub const SORT_CHARA: u8 = 16;
    pub const TIMES: u8 = 17;
    pub const HTML_LINE_END: u8 = 18;
    pub const U32X2: u8 = 19;
    pub const U32X3: u8 = 20;
    pub const U32X4: u8 = 21;
    pub const U32X5: u8 = 22;
    pub const U32X6: u8 = 23;
    /// 语句无参数记录（34/35/36 或 `arg: None`）。
    pub const NONE: u8 = 255;
}

/// 跳转配对种类（`jumps`）。
pub mod jump_kind {
    pub const IF_CHAIN: u8 = 0;
    pub const WHILE_WEND: u8 = 1;
    pub const FOR_NEXT: u8 = 2;
    pub const REPEAT_REND: u8 = 3;
    pub const SWITCH_END: u8 = 4;
}

/// 控制流配对项：`from_pc` → `to_pc`（全局 32 位 pc）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct JumpEntry {
    pub from_pc: u32,
    pub to_pc: u32,
    pub kind: u8,
}

/// 单条语句的扁平 `Copy` 记录（约 64 字节，无堆）。
///
/// - 头字段：`pc/tag/line/raw/code`（`code` = 语句池局部串池下标）。
/// - 类字段：前三个标量落 `a/b/c`；列表/浮点位进 `payload[..body_extra]`（`Start/Len`）。
/// - 参数记录：`arg_tag`（ArgTag，0 = NONE/无）、`arg_body`（形状码）、`arg_flags`
///   （bit0 `is_const`、bit1 `konst.is_some()`）；载荷进 `payload[..arg_extra]`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FlatStmt {
    pub pc: u32,
    pub line: i32,
    pub raw: u32,
    pub code: u32,
    pub tag: u8,
    pub body_kind: u8,
    pub arg_tag: u8,
    pub arg_body: u8,
    pub arg_flags: u8,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub body_extra_start: u32,
    pub body_extra_len: u32,
    pub arg_extra_start: u32,
    pub arg_extra_len: u32,
}

impl FlatStmt {
    pub fn has_arg(&self) -> bool {
        self.arg_body != arg_body_kind::NONE
    }
    pub fn arg_is_const(&self) -> bool {
        self.arg_flags & 1 != 0
    }
    pub fn arg_has_konst(&self) -> bool {
        self.arg_flags & 2 != 0
    }
}

/// 块内扁平 IR。SoA 视图：
/// - `stmts[i]`：第 `first_pc + i` 条语句的 `Copy` 记录；
/// - `payload`：所有语句的类字段/参数载荷词流（偏移见各 `FlatStmt`）；
/// - `nodes`：表达式节点 arena（M0 留空，见 `ExprRec`）；
/// - `jumps`：块内结构性配对表（跨块目标为 `NO_TARGET`）。
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Block {
    pub block_id: u32,
    pub first_pc: u32,
    pub count: u32,
    pub stmts: Vec<FlatStmt>,
    pub payload: Vec<u32>,
    pub nodes: Vec<ExprRec>,
    pub jumps: Vec<JumpEntry>,
    /// 估算常驻字节（供窗口/预算记账）。
    pub bytes: u64,
}

impl Block {
    pub fn last_pc_exclusive(&self) -> u32 {
        self.first_pc.saturating_add(self.count)
    }

    /// 取本块内某全局 pc 的记录。
    pub fn stmt(&self, pc: u32) -> Option<&FlatStmt> {
        if pc < self.first_pc || pc >= self.last_pc_exclusive() {
            return None;
        }
        self.stmts.get((pc - self.first_pc) as usize)
    }

    /// 取本块内某全局 pc 记录（`Copy` 小记录）。
    pub fn stmt_copy(&self, pc: u32) -> Option<FlatStmt> {
        self.stmt(pc).copied()
    }

    /// 类字段载荷：长度 0 返回 `Some(&[])`；越界、范围溢出或记录不属于本块返回 None。
    pub fn body_extra(&self, s: &FlatStmt) -> Option<&[u32]> {
        if !self.owns_layout(s) { return None; }
        let start = s.body_extra_start as usize;
        let len = s.body_extra_len as usize;
        let end = start.checked_add(len)?;
        self.payload.get(start..end)
    }

    pub fn arg_extra(&self, s: &FlatStmt) -> Option<&[u32]> {
        if !self.owns_layout(s) { return None; }
        let start = s.arg_extra_start as usize;
        let len = s.arg_extra_len as usize;
        let end = start.checked_add(len)?;
        self.payload.get(start..end)
    }

    pub fn stmt_body_extra(&self, pc: u32) -> Option<&[u32]> {
        self.body_extra(self.stmt(pc)?)
    }

    pub fn stmt_arg_extra(&self, pc: u32) -> Option<&[u32]> {
        self.arg_extra(self.stmt(pc)?)
    }

    fn owns_layout(&self, s: &FlatStmt) -> bool {
        self.stmt(s.pc).is_some_and(|o| {
            o.body_extra_start == s.body_extra_start && o.body_extra_len == s.body_extra_len
                && o.arg_extra_start == s.arg_extra_start && o.arg_extra_len == s.arg_extra_len
        })
    }

    pub fn jumps_of(&self, from_pc: u32) -> impl Iterator<Item = &JumpEntry> {
        self.jumps.iter().filter(move |j| j.from_pc == from_pc)
    }

    pub fn refresh_bytes(&mut self) {
        let b = (self.stmts.capacity() * std::mem::size_of::<FlatStmt>())
            + (self.payload.capacity() * 4)
            + (self.nodes.capacity() * std::mem::size_of::<ExprRec>())
            + (self.jumps.capacity() * std::mem::size_of::<JumpEntry>());
        self.bytes = b as u64;
    }
}

/// 本 crate 的块/映像级扁平语句只读访问面（方法返回 `Copy` 小记录或借用，不产出堆对象）。
///
/// **不要与 `rusera_vm_exec::source::FlatStmtSource` 混用**：两者同名但方法集完全不同。
/// 本 trait 只暴露 `stmt`/`body_extra`/`arg_extra`/`node` 与语句数；exec 执行器消费的是
/// 后者（op/site/expr/form/函数/变量等整份降级镜像接口）。`Block` 通过固有方法提供同类
/// 载荷访问，`ProgramImage` 实现本 trait 并按块惰性缓存。`pc` 恒为**全局 32 位语句下标**。
pub trait FlatStmtSource {
    fn stmt_count(&self) -> u32;
    /// 取全局 pc 的扁平记录（`Copy`）。
    fn stmt(&self, pc: u32) -> Option<FlatStmt>;
    /// 取全局 pc 的类字段载荷词。
    fn body_extra(&self, pc: u32) -> &[u32];
    /// 取全局 pc 的参数载荷词。
    fn arg_extra(&self, pc: u32) -> &[u32];
    /// 取该语句引用的表达式节点（语句池局部节点，只读借用）。
    fn node(&self, node_idx: u32) -> Option<&crate::program::ExprNode>;
}

/// 块窗的预算钩子：由 exec/ports 的 `HeapBudget` 实现（`BudgetClass::BlockWindow`）。
///
/// 语义照契约 §2.6：块新入窗前 `try_charge(bytes)`；逐出时 `release(bytes)`；
/// 失败时窗口先逐出最冷块（当前块/正在使用的块不逐出）再重试一次，仍不足报
/// `LoadError::Budget`。
pub trait WindowBudget {
    /// 尝试占用 `bytes`；返回 `Ok(())` 或当前约定上限内的已占字节与上限（用于报错）。
    fn try_charge(&mut self, bytes: u64) -> Result<(), (u64, u64)>;
    /// 归还 `bytes`。
    fn release(&mut self, bytes: u64);
}

#[cfg(test)]
mod extra_range_tests {
    use super::*;

    #[test]
    fn extra_accessors_distinguish_empty_valid_from_invalid_range_or_foreign_record() {
        let mut b = Block::default();
        b.first_pc = 10;
        b.count = 1;
        b.payload = vec![7];
        let mut s = FlatStmt { pc: 10, arg_extra_start: 0, arg_extra_len: 0, ..Default::default() };
        b.stmts.push(s);
        assert_eq!(b.body_extra(&s), Some(&[][..]));
        assert_eq!(b.arg_extra(&s), Some(&[][..]));
        assert_eq!(b.stmt_body_extra(10), Some(&[][..]));
        // 合法单长度范围可读。
        s.body_extra_start = 0;
        s.body_extra_len = 1;
        assert_eq!(b.stmt_body_extra(10).is_some(), true, "记录来自块内原布局");
        b.stmts[0] = s;
        assert_eq!(b.body_extra(&s), Some(&[7][..]));
        // 越界、checked_add 溢出、错块 pc、局部伪造布局都返回 None，不伪装空载荷。
        let mut bad = s;
        bad.body_extra_start = 2;
        assert_eq!(b.body_extra(&bad), None);
        bad = s;
        b.stmts[0] = bad;
        bad.body_extra_len = u32::MAX;
        assert_eq!(b.body_extra(&bad), None);
        let mut foreign = FlatStmt { pc: 99, ..s };
        assert_eq!(b.arg_extra(&foreign), None);
        foreign.pc = 10;
        foreign.body_extra_len = 0;
        assert_eq!(b.body_extra(&foreign), None);
        assert_eq!(b.stmt_arg_extra(10), Some(&[][..]));
        assert_eq!(b.stmt_body_extra(999), None);
    }
}
