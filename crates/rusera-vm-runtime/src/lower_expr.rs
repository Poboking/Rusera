//! Lowering 表达式域：表达式、变量引用、语句级 FormString 与 lowering 辅助。
//!
//! 根模块类型在此显式导入；`Lower` 的代码视图、规划视图、发射目标与瞬态
//! 分别经 `code / plan / emit / state` 访问。

use crate::checked_slot_add;
use crate::global_dims;
use crate::invalid;
use crate::program;
use crate::static_flat_index;
use crate::stmt_form_needs_expr;
use crate::unsupported;
use crate::AdapterError;
use crate::Arena;
use crate::ArgBody;
use crate::ExprIdx;
use crate::ExprNode;
use crate::ExprSlotKind;
use crate::FormConv;
use crate::FormExprPiece;
use crate::FormPart;
use crate::IndexError;
use crate::Lower;
use crate::LowerSink;
use crate::LoweredStmtForm;
use crate::PendingSite;
use crate::PendingStmt;
use crate::PrivateBinding;
use crate::PrivateSlot;
use crate::VarRef;
use crate::VarSetRec;
use crate::VarType;
use crate::EXPR_ADD;
use crate::EXPR_AND;
use crate::EXPR_BIT_AND;
use crate::EXPR_BIT_NOT;
use crate::EXPR_BIT_OR;
use crate::EXPR_BIT_XOR;
use crate::EXPR_DEC_AFTER;
use crate::EXPR_DIV;
use crate::EXPR_EQ;
use crate::EXPR_GE;
use crate::EXPR_GT;
use crate::EXPR_INC_AFTER;
use crate::EXPR_LE;
use crate::EXPR_LT;
use crate::EXPR_MOD;
use crate::EXPR_MUL;
use crate::EXPR_NE;
use crate::EXPR_NEG;
use crate::EXPR_NOT;
use crate::EXPR_OR;
use crate::EXPR_SHL;
use crate::EXPR_SHR;
use crate::EXPR_STR_ADD;
use crate::EXPR_STR_MUL;
use crate::EXPR_SUB;
use crate::FORM_PIECE_CURLY;
use crate::FORM_PIECE_PERCENT;
use crate::FORM_PIECE_TEXT;
use crate::FORM_PIECE_YEN_AT;
use crate::NO_EXPR;
use crate::OP_VARSET;
use crate::VAR_ARG_INT;
use crate::VAR_ARG_STR;
use crate::VAR_GLOBAL_INT;
use crate::VAR_GLOBAL_STR;
use crate::VAR_LOCAL_INT;
use crate::VAR_LOCAL_STR;
// 前缀自增/自减操作码：lib.rs 的共享导入清单（L1 所有）未列这两个，本文件局部引入，
// 不改动 lib.rs。EXPR_INC/DEC 与 EXPR_INC_AFTER/DEC_AFTER 同源于 rusera-vm-exec。
use rusera_vm_exec::{EXPR_DEC, EXPR_INC};

fn binary_kind(op: &str) -> Option<u8> {
    Some(match op {
        "PLUS" => EXPR_ADD,
        "MINUS" => EXPR_SUB,
        "MULT" => EXPR_MUL,
        "DIV" => EXPR_DIV,
        "MOD" => EXPR_MOD,
        "EQUAL" => EXPR_EQ,
        "NOT_EQUAL" => EXPR_NE,
        "LESS" => EXPR_LT,
        "LESS_EQUAL" => EXPR_LE,
        "GREATER" => EXPR_GT,
        "GREATER_EQUAL" => EXPR_GE,
        "AND" => EXPR_AND,
        "OR" => EXPR_OR,
        // 位运算：erbc 二元运算符枚举名（core-vm `Operator.kt:36-38/41-42` 的
        // BIT_AND/BIT_OR/BIT_XOR/LEFT_SHIFT/RIGHT_SHIFT）。语义对齐
        // `Expr.kt:864-869`（i64 位运算；移位计数按 64 取模）与
        // `exec/expr.rs:229-246` 的 EXPR_BIT_*/EXPR_SHL/EXPR_SHR。
        "BIT_AND" => EXPR_BIT_AND,
        "BIT_OR" => EXPR_BIT_OR,
        "BIT_XOR" => EXPR_BIT_XOR,
        "LEFT_SHIFT" => EXPR_SHL,
        "RIGHT_SHIFT" => EXPR_SHR,
        _ => return None,
    })
}

fn expr_node_kind_name(node: &ExprNode) -> &'static str {
    match node {
        ExprNode::IntLiteral { .. } => "IntLiteral",
        ExprNode::StrLiteral { .. } => "StrLiteral",
        ExprNode::FloatLiteral { .. } => "FloatLiteral",
        ExprNode::NullTerm { .. } => "NullTerm",
        ExprNode::VarRef { .. } => "VarRef",
        ExprNode::KeywordIndexArg { .. } => "KeywordIndexArg",
        ExprNode::FuncCall { .. } => "FuncCall",
        ExprNode::Unary { .. } => "Unary",
        ExprNode::UnaryAfter { .. } => "UnaryAfter",
        ExprNode::Binary { .. } => "Binary",
        ExprNode::Ternary { .. } => "Ternary",
        ExprNode::FormString { .. } => "FormString",
    }
}

/// 前缀/后缀自增减的统一算子规范化（erbc 规范名为 INCREMENT/DECREMENT；兼容历史符号拼写）。
/// `Some(true)` = 自增，`Some(false)` = 自减，`None` = 非法算子（由调用方显式拒绝）。
pub(super) fn incdec_kind(op: &str) -> Option<bool> {
    match op.to_ascii_uppercase().as_str() {
        "INCREMENT" | "INC" | "++" => Some(true),
        "DECREMENT" | "DEC" | "--" => Some(false),
        _ => None,
    }
}

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    fn temp(&self, slot: i32, is_str: bool, pc: u32) -> Result<VarRef, AdapterError> {
        if slot < 0 {
            return invalid(pc, format!("negative temporary slot {slot}"));
        }
        let idx =
            self.plan
                .tbase
                .checked_add(slot as u32)
                .ok_or_else(|| AdapterError::Invalid {
                    pc,
                    what: format!("temporary slot overflow {slot}"),
                })?;
        Ok(if is_str {
            VarRef::LocalStr(idx)
        } else {
            VarRef::LocalInt(idx)
        })
    }

    pub(super) fn temp_int(&self, slot: i32, pc: u32) -> Result<VarRef, AdapterError> {
        self.temp(slot, false, pc)
    }

    pub(super) fn temp_str(&self, slot: i32, pc: u32) -> Result<VarRef, AdapterError> {
        self.temp(slot, true, pc)
    }

    /// 查找当前 pc 所属函数的 `private-dims` 绑定。
    ///
    /// 动态私有量写入该函数帧 `[tbase + slot_count, ...)`；静态私有量写入全局槽。
    /// 不稳定语义（非零初值、多维、REF/CONST/GLOBAL/FLOAT 等）在**实际引用处**报
    /// `Unsupported`，不因未被引用的元数据阻塞整份程序。
    /// 统一 ASCII 大小写不敏感查找私有绑定：计划表键统一大写，一次 O(1) 命中；
    /// 所有 lowering 路径必须走同一入口。
    pub(super) fn private_binding(&self, owner: usize, name: &str) -> Option<&PrivateBinding> {
        let table = self.plan.private.by_func.get(owner)?;
        table.get(&name.to_ascii_uppercase())
    }

    fn private_var(&self, name: &str, idx: u32, pc: u32) -> Result<Option<VarRef>, AdapterError> {
        let Some(&owner) = self.code.pc_owner.get(pc as usize) else {
            return Ok(None);
        };
        if owner == u32::MAX {
            return Ok(None);
        }
        let Some(binding) = self.private_binding(owner as usize, name) else {
            return Ok(None);
        };
        if let Some(reason) = &binding.unsupported {
            return unsupported(
                pc,
                format!(
                    "private variable `{name}` in function `{}`: {reason}",
                    self.code.prog.functions[owner as usize].name
                ),
            );
        }
        // [W21-L5] 未绑定函数体 REF：不分配槽，发射 exec 故障引用；读写在 exec 侧抛 EmptyRefVar。
        if binding.unbound_ref {
            return Ok(Some(VarRef::UnboundRef));
        }
        if idx >= binding.len {
            return invalid(
                pc,
                format!(
                    "private variable `{name}` index {idx} out of bounds (len {})",
                    binding.len
                ),
            );
        }
        let flat = binding
            .base
            .checked_add(idx)
            .ok_or_else(|| AdapterError::Invalid {
                pc,
                what: format!("private variable `{name}` flat slot overflow"),
            })?;
        // [W21-L5] 静态私有 FLOAT：进程级 REAL 全局槽（W17 globals_real），优先于帧 FLOAT。
        if binding.is_static_real {
            if flat < self.plan.private_static_real_base {
                return invalid(
                    pc,
                    "static REAL slot lies inside user-global REAL reservation",
                );
            }
            return Ok(Some(VarRef::GlobalReal(flat)));
        }
        // W20-L2 B5：私有 FLOAT 的 slot=None（独立 exec `locals_float` 桶），按 is_float 发射。
        if binding.is_float {
            return Ok(Some(VarRef::LocalFloat(flat)));
        }
        let slot = binding.slot.ok_or_else(|| AdapterError::Invalid {
            pc,
            what: format!("private variable `{name}` has no allocated slot"),
        })?;
        Ok(Some(match slot {
            PrivateSlot::LocalInt => VarRef::LocalInt(flat),
            PrivateSlot::LocalStr => VarRef::LocalStr(flat),
            PrivateSlot::GlobalInt => VarRef::GlobalInt(flat),
            PrivateSlot::GlobalStr => VarRef::GlobalStr(flat),
        }))
    }

    /// W27-L3 VARI/VARS：仅当私有绑定是**标量**（`binding.len == 1`，对应 C#
    /// `privateVariable.GetLength(0) == 1` 守卫，`FunctionIdentifier.cs:41/61`）时返回其
    /// `VarRef`；数组/多维/未绑定返回 `None`（原版跳过初值写，不报错）。
    pub(super) fn private_scalar(
        &self,
        name: &str,
        pc: u32,
    ) -> Result<Option<VarRef>, AdapterError> {
        let Some(&owner) = self.code.pc_owner.get(pc as usize) else {
            return Ok(None);
        };
        if owner == u32::MAX {
            return Ok(None);
        }
        let Some(binding) = self.private_binding(owner as usize, name) else {
            return Ok(None);
        };
        if binding.len != 1 {
            return Ok(None);
        }
        self.private_var(name, 0, pc)
    }

    /// 批量赋值起始槽在「最后一维一行」内还能连续写入的元素上限
    /// （Kotlin `VariableStore.setValues`：`lastDim = indices.size - 1; start = indices[lastDim]`，
    /// 随后逐项 `start + i` 递增；越行由 `checkFlat`/`checkElement` 报错）。
    ///
    /// - 标量/局部/实参/`RESULT`/`COUNT`：1；
    /// - 私有/全局数组：`dims.last() - 最后一维坐标`（未写下标按 0，非字面量保守取 1）；
    /// - 系统变量：`u32::MAX`（store 侧 `check_element` 逐项验界）。
    pub(super) fn array_room(&self, arena: Arena, node: u32, pc: u32) -> u32 {
        let nodes: &'a [ExprNode] = match arena {
            Arena::Expr => self.code.epool,
            Arena::Stmt => self.code.sarena,
        };
        let Some(ExprNode::VarRef {
            name,
            sub_key,
            indices,
            ..
        }) = nodes.get(node as usize)
        else {
            return 1;
        };
        if sub_key.is_some() {
            return 1;
        }
        let room_for = |dims: &[u32]| -> u32 {
            let Some(&last) = dims.last() else {
                return 1;
            };
            if indices.len() > dims.len() {
                return 1;
            }
            let coord = if indices.len() == dims.len() {
                match nodes.get(indices[dims.len() - 1] as usize) {
                    Some(ExprNode::IntLiteral { value, .. }) if *value >= 0 => *value as u32,
                    _ => return 1,
                }
            } else {
                0
            };
            last.saturating_sub(coord).max(1)
        };
        match name.as_str() {
            "LOCAL" | "LOCALS" | "LOCALF" | "ARG" | "ARGS" | "RESULT" | "COUNT" => 1,
            other => {
                let binding = self
                    .code
                    .pc_owner
                    .get(pc as usize)
                    .copied()
                    .filter(|&o| o != u32::MAX)
                    .and_then(|o| self.private_binding(o as usize, other));
                if let Some(b) = binding {
                    return room_for(&b.dims);
                }
                if let Some(b) = self.plan.globals.lookup(other) {
                    if b.is_chara {
                        let mut full = Vec::with_capacity(b.dims.len() + 1);
                        full.push(global_dims::CHARA_CAPACITY);
                        full.extend_from_slice(&b.dims);
                        return room_for(&full);
                    }
                    return room_for(&b.dims);
                }
                u32::MAX
            }
        }
    }

    /// 动态下标变量引用：把基址种类、静态维度与下标表达式降为一条 `dyn_vars` 记录。
    ///
    /// 锚：Kotlin `VariableStore`/`VariableEvaluator` 运行期逐维求值展平行主序（非字面量下标
    /// 不再被 `static_flat_index` 拒）；exec 侧由 `resolve_dyn_var` 解析为静态平铺槽。
    fn dyn_var_ref(
        &mut self,
        arena: Arena,
        pc: u32,
        indices: &[u32],
        base_kind: u8,
        base_slot: u32,
        dims: &[u32],
    ) -> Result<VarRef, AdapterError> {
        let mut lowered = Vec::with_capacity(indices.len());
        for &ix in indices {
            lowered.push(self.lower_expr(arena, ix, pc)?);
        }
        let rec = self
            .emit
            .b
            .add_dyn_var_ref(base_kind, base_slot, dims, &lowered);
        Ok(match base_kind {
            VAR_LOCAL_STR | VAR_ARG_STR | VAR_GLOBAL_STR => VarRef::DynStr(rec),
            _ => VarRef::DynInt(rec),
        })
    }

    pub(super) fn var_ref(
        &mut self,
        arena: Arena,
        node: u32,
        pc: u32,
    ) -> Result<VarRef, AdapterError> {
        let nodes: &'a [ExprNode] = match arena {
            Arena::Expr => self.code.epool,
            Arena::Stmt => self.code.sarena,
        };
        let Some(ExprNode::VarRef {
            name,
            sub_key,
            indices,
            ..
        }) = nodes.get(node as usize)
        else {
            return unsupported(pc, format!("node {node} is not a variable reference"));
        };
        if let Some(sk) = sub_key {
            return unsupported(
                pc,
                format!("variable `{name}` sub-key `{sk}` not mapped in M0 runtime"),
            );
        }
        let flat_index = |dims: &[u32]| -> Result<u32, AdapterError> {
            match static_flat_index(nodes, indices, dims) {
                Ok(i) => Ok(i),
                Err(IndexError::Unsupported(m)) => Err(AdapterError::Unsupported { pc, what: m }),
                Err(IndexError::Invalid(m)) => Err(AdapterError::Invalid { pc, what: m }),
            }
        };
        // 非字面量下标（如 `TALENT_CATEGORY_LIST:INDEX`）→ 运行期逐维求值（`dyn_vars` 表）；
        // 字面量下标维持装载期静态展平（保持既有越界报错形态）。
        let all_literal = indices
            .iter()
            .all(|&ix| matches!(nodes.get(ix as usize), Some(ExprNode::IntLiteral { .. })));
        match name.as_str() {
            // 系统名也可能带非字面量下标（真实 erbc SYSTEM_TITLE 启动期 pc 687942 的
            // `ARG:LOCAL`）：与私有/全局用户变量同径，非全字面量下标走 `dyn_vars`
            // 运行期求值展平（exec resolve_dyn_var 支持 VAR_LOCAL_*/VAR_ARG_*/VAR_GLOBAL_*）。
            // 动态 LOCAL/LOCALS 的声明维度传 `[tbase]`：命名局部槽窗口是 `[0,tbase)`，
            // 匿名 temp 从 `tbase` 起、私有量随后；exec 的 rank=1 界检据此拒绝越界别名。
            "LOCAL" => {
                if !all_literal {
                    return self.dyn_var_ref(
                        arena,
                        pc,
                        indices,
                        VAR_LOCAL_INT,
                        0,
                        &[self.plan.tbase],
                    );
                }
                Ok(VarRef::LocalInt(flat_index(&[])?))
            }
            "LOCALS" => {
                if !all_literal {
                    return self.dyn_var_ref(
                        arena,
                        pc,
                        indices,
                        VAR_LOCAL_STR,
                        0,
                        &[self.plan.tbase],
                    );
                }
                Ok(VarRef::LocalStr(flat_index(&[])?))
            }
            // W20-L2 B5：`LOCALF` 系统局部 FLOAT 数组（4.981 第三型；erbc `LOCALF,-1` 动态维）。
            // 与私有 `#DIMF` 共用 exec `locals_float` 帧桶，故下标偏移到本函数私有 FLOAT 计数之后，
            // 避免两个命名空间在同一帧桶内碰撞；exec 对超出预分配区的 LOCALF 槽惰性扩容/缺省 0。
            "LOCALF" => {
                if !all_literal {
                    return unsupported(
                        pc,
                        "LOCALF dynamic index not mapped in W20-L2 (literal indices only)",
                    );
                }
                let idx = flat_index(&[])?;
                let owner = self
                    .code
                    .pc_owner
                    .get(pc as usize)
                    .copied()
                    .filter(|&o| o != u32::MAX);
                let off = owner
                    .map(|o| crate::private_float_count(&self.plan.private, o))
                    .unwrap_or(0);
                let slot = checked_slot_add(off, idx, pc, "LOCALF")?;
                Ok(VarRef::LocalFloat(slot))
            }
            "ARG" => {
                if !all_literal {
                    return self.dyn_var_ref(arena, pc, indices, VAR_ARG_INT, 0, &[]);
                }
                Ok(VarRef::ArgInt(flat_index(&[])?))
            }
            "ARGS" => {
                if !all_literal {
                    return self.dyn_var_ref(arena, pc, indices, VAR_ARG_STR, 0, &[]);
                }
                Ok(VarRef::ArgStr(flat_index(&[])?))
            }
            "RESULT" => {
                if !all_literal {
                    let dims = [self.plan.result_slots];
                    return self.dyn_var_ref(arena, pc, indices, VAR_GLOBAL_INT, 0, &dims);
                }
                let idx = flat_index(&[])?;
                if idx >= self.plan.result_slots {
                    return invalid(
                        pc,
                        format!(
                            "RESULT:{idx} outside reserved result slots {}",
                            self.plan.result_slots
                        ),
                    );
                }
                Ok(VarRef::GlobalInt(idx))
            }
            "COUNT" => {
                if !all_literal {
                    let dims = [self.plan.count_slots];
                    return self.dyn_var_ref(
                        arena,
                        pc,
                        indices,
                        VAR_GLOBAL_INT,
                        self.plan.count_base,
                        &dims,
                    );
                }
                let idx = flat_index(&[])?;
                let g =
                    self.plan
                        .count_base
                        .checked_add(idx)
                        .ok_or_else(|| AdapterError::Invalid {
                            pc,
                            what: "COUNT global index overflow".into(),
                        })?;
                Ok(VarRef::GlobalInt(g))
            }
            other => {
                // 先查私有绑定（需要其声明维度展平多维下标）；查不到则明确报未映射。
                let binding = self
                    .code
                    .pc_owner
                    .get(pc as usize)
                    .copied()
                    .filter(|&o| o != u32::MAX)
                    .and_then(|o| self.private_binding(o as usize, other).map(|b| (o, b)));
                match binding {
                    Some((owner, b)) => {
                        if let Some(reason) = &b.unsupported {
                            return unsupported(
                                pc,
                                format!(
                                    "private variable `{other}` in function `{}`: {reason}",
                                    self.code.prog.functions[owner as usize].name
                                ),
                            );
                        }
                        // [W21-L5] 未绑定函数体 REF：读写均发射 exec 故障引用（无槽）。
                        if b.unbound_ref {
                            return Ok(VarRef::UnboundRef);
                        }
                        if !all_literal || b.dynamic_ref {
                            let dims = if b.dynamic_ref {
                                Vec::new()
                            } else {
                                b.dims.clone()
                            };
                            let base = b.base;
                            // W20-L2 B5：FLOAT 私有数组的动态下标未走 exec dyn 通道（当前语料
                            // 仅标量 FLOAT）；到达即显式 unsupported，不伪装成 int/str 下标。
                            if b.is_static_real {
                                return unsupported(
                                    pc,
                                    format!("private static REAL variable `{other}` dynamic indexing not mapped in W21-L5"),
                                );
                            }
                            if b.is_float {
                                return unsupported(
                                    pc,
                                    format!("private FLOAT variable `{other}` dynamic indexing not mapped in W20-L2"),
                                );
                            }
                            let base_kind = match &b.slot {
                                Some(PrivateSlot::LocalInt) => VAR_LOCAL_INT,
                                Some(PrivateSlot::LocalStr) => VAR_LOCAL_STR,
                                Some(PrivateSlot::GlobalInt) => VAR_GLOBAL_INT,
                                Some(PrivateSlot::GlobalStr) => VAR_GLOBAL_STR,
                                None => {
                                    return invalid(
                                        pc,
                                        format!("private variable `{other}` has no allocated slot"),
                                    )
                                }
                            };
                            return self.dyn_var_ref(arena, pc, indices, base_kind, base, &dims);
                        }
                        let idx = flat_index(&b.dims)?;
                        if idx >= b.len {
                            return invalid(
                                pc,
                                format!(
                                    "private variable `{other}` index {idx} out of bounds (len {})",
                                    b.len
                                ),
                            );
                        }
                        let flat =
                            b.base
                                .checked_add(idx)
                                .ok_or_else(|| AdapterError::Invalid {
                                    pc,
                                    what: format!("private variable `{other}` flat slot overflow"),
                                })?;
                        if b.is_static_real {
                            if flat < self.plan.private_static_real_base {
                                return invalid(
                                    pc,
                                    "static REAL slot lies inside user-global REAL reservation",
                                );
                            }
                            return Ok(VarRef::GlobalReal(flat));
                        }
                        if b.is_float {
                            return Ok(VarRef::LocalFloat(flat));
                        }
                        let slot = b.slot.ok_or_else(|| AdapterError::Invalid {
                            pc,
                            what: format!("private variable `{other}` has no allocated slot"),
                        })?;
                        Ok(match slot {
                            PrivateSlot::LocalInt => VarRef::LocalInt(flat),
                            PrivateSlot::LocalStr => VarRef::LocalStr(flat),
                            PrivateSlot::GlobalInt => VarRef::GlobalInt(flat),
                            PrivateSlot::GlobalStr => VarRef::GlobalStr(flat),
                        })
                    }
                    None => {
                        // 全局用户变量（ERH 的 `#DIM` / `#DIMS`）：Kotlin `SystemVariableBootstrap.kt:312-398`
                        // 装载期注册，`ErhLoader.cs:249-338` 在 ERB 之前先装。
                        if let Some(b) = self.plan.globals.lookup(other) {
                            if let Some(reason) = &b.unsupported {
                                return unsupported(
                                    pc,
                                    format!("global variable `{other}`: {reason}"),
                                );
                            }
                            // CHARADATA 用户变量：隐式首维 = 角色槽（Kotlin
                            // `UserVariables.kt:89-104` + `Parser.kt:619-647` 的 `[chara, 声明维…]`）。
                            let mut index_dims = b.dims.clone();
                            if b.is_chara {
                                let mut full = Vec::with_capacity(index_dims.len() + 1);
                                full.push(global_dims::CHARA_CAPACITY);
                                full.extend_from_slice(&index_dims);
                                // 标量 CHARADATA（声明无维）在源码里常带显式元素下标
                                // `X:CHARA:0`（如 `MAX_DIARY_PAGE:CHARA:0 = 100`，
                                // 灵梦-少女之梦 M_KOJO_K1_2_日記.ERB:15）：补一个长度 1 的占位维，
                                // 让 `[chara, 0]` 行主序展平为 chara；分配侧 build_global_plan 对
                                // 标量 chara 也按 decl.len=1 分配（CHARA_CAPACITY 槽），槽位一致。
                                if b.dims.is_empty() {
                                    while full.len() < indices.len() {
                                        full.push(1);
                                    }
                                }
                                index_dims = full;
                            }
                            if !all_literal {
                                let dims = index_dims;
                                let base = b.base;
                                let (kind, slot) = if b.is_str {
                                    (
                                        VAR_GLOBAL_STR,
                                        self.plan.global_str_base.checked_add(base).ok_or_else(
                                            || AdapterError::Invalid {
                                                pc,
                                                what: format!(
                                                    "global variable `{other}` slot overflow"
                                                ),
                                            },
                                        )?,
                                    )
                                } else {
                                    (
                                        VAR_GLOBAL_INT,
                                        self.plan.global_int_base.checked_add(base).ok_or_else(
                                            || AdapterError::Invalid {
                                                pc,
                                                what: format!(
                                                    "global variable `{other}` slot overflow"
                                                ),
                                            },
                                        )?,
                                    )
                                };
                                return self.dyn_var_ref(arena, pc, indices, kind, slot, &dims);
                            }
                            let idx = flat_index(&index_dims)?;
                            if idx >= b.len {
                                return invalid(
                                    pc,
                                    format!(
                                        "global variable `{other}` index {idx} out of bounds (len {})",
                                        b.len
                                    ),
                                );
                            }
                            let flat =
                                b.base
                                    .checked_add(idx)
                                    .ok_or_else(|| AdapterError::Invalid {
                                        pc,
                                        what: format!(
                                            "global variable `{other}` flat slot overflow"
                                        ),
                                    })?;
                            return if b.is_str {
                                Ok(VarRef::GlobalStr(
                                    self.plan.global_str_base.checked_add(flat).ok_or_else(
                                        || AdapterError::Invalid {
                                            pc,
                                            what: format!(
                                                "global variable `{other}` slot overflow"
                                            ),
                                        },
                                    )?,
                                ))
                            } else {
                                Ok(VarRef::GlobalInt(
                                    self.plan.global_int_base.checked_add(flat).ok_or_else(
                                        || AdapterError::Invalid {
                                            pc,
                                            what: format!(
                                                "global variable `{other}` slot overflow"
                                            ),
                                        },
                                    )?,
                                ))
                            };
                        }
                        // A2：命名系统变量（表来自 `rusera-vm-store::named_system_defs()`，不手抄）。
                        // 动态下标：每个下标表达式降为当前表达式池中的节点，运行时由
                        // `SysVars` 解析（`VariableStore.kt` 读路径 / C# `VariableEvaluator.cs`）。
                        let upper = other.to_ascii_uppercase();
                        let Some(&typ) = self.plan.sys_names.get(&upper) else {
                            return unsupported(
                                pc,
                                format!(
                                    "variable `{other}` cannot be resolved at pc {pc} (not a mapped system variable and no private-dim in the owning function)"
                                ),
                            );
                        };
                        let kind = match typ {
                            VarType::Int => 0u8,
                            VarType::Str => 1u8,
                            _ => {
                                return unsupported(
                                    pc,
                                    format!(
                                        "system variable `{other}` has type {typ:?} (only int/str system variables are mapped in M0 runtime)"
                                    ),
                                );
                            }
                        };
                        let mut lowered = Vec::with_capacity(indices.len());
                        for &ix in indices {
                            lowered.push(self.lower_expr(arena, ix, pc)?);
                        }
                        let rec = self.emit.b.add_sys_ref(other, &lowered);
                        Ok(if kind == 0 {
                            VarRef::SysInt(rec)
                        } else {
                            VarRef::SysStr(rec)
                        })
                    }
                }
            }
        }
    }

    /// VARSET 降级：目标为整变量（不允许逐元素下标），区间/值三参缺省 = `NO_EXPR`。
    ///
    /// 语义锚：Kotlin `StatementExecutor.kt:2195-2240` `execVarSetFlat` +
    /// `VariableStore.setAll/setAllStr`（`workspace-android` core-vm, 4.981 蛇版口径）；
    /// C# `FunctionIdentifier.cs:1625-1669` / `VariableEvaluator.cs:119,157,180` `SetValueAll`。
    /// 目标解析口径对齐 `Lower::var_ref`：私有（含局部/静态全局）→ 全局用户变量 → 命名系统变量。
    pub(super) fn varset_lower(
        &mut self,
        arena: Arena,
        dest: u32,
        term: u32,
        start: u32,
        end: u32,
        pc: u32,
    ) -> Result<PendingStmt, AdapterError> {
        let nodes: &'a [ExprNode] = match arena {
            Arena::Expr => self.code.epool,
            Arena::Stmt => self.code.sarena,
        };
        let Some(ExprNode::VarRef {
            name,
            sub_key,
            indices,
            ..
        }) = nodes.get(dest as usize)
        else {
            return invalid(
                pc,
                format!("VARSET destination node {dest} is not a variable reference"),
            );
        };
        if let Some(sk) = sub_key {
            return unsupported(
                pc,
                format!("VARSET variable `{name}` sub-key `{sk}` not mapped in M0 runtime"),
            );
        }
        let name = name.clone();
        let idx_nodes: Vec<u32> = indices.clone();
        let term_x = if term == u32::MAX {
            NO_EXPR
        } else {
            self.lower_expr(arena, term, pc)?
        };
        let start_x = if start == u32::MAX {
            NO_EXPR
        } else {
            self.lower_expr(arena, start, pc)?
        };
        let end_x = if end == u32::MAX {
            NO_EXPR
        } else {
            self.lower_expr(arena, end, pc)?
        };
        // Kotlin `StatementExecutor.kt:2195-2240`：`idx = resolveIndices(dest)` 之后只有
        // 角色数据（`info.isCharacterData`）用 `idx[0]` 作角色位；普通用户变量/局部/参数
        // 的逐元素下标被 `setAll` 忽略（1 维按 [start,end) 整段写、2/3 维整块覆盖）。
        // TODO(verify): 下标表达式的副作用求值（resolveIndices 会调 getIntValue）尚未在
        // 非字符用户变量上复现；常量/纯读下标无差异。
        let (dst, len, rank, is_str): (VarRef, u32, u8, bool) = match name.as_str() {
            "LOCAL" => (VarRef::LocalInt(0), u32::MAX, 1, false),
            "LOCALS" => (VarRef::LocalStr(0), u32::MAX, 1, true),
            // W20-L2 B5：LOCALF 系统局部 FLOAT 写目标（偏移私有 FLOAT 计数，见读路径注释）。
            "LOCALF" => {
                let owner = self
                    .code
                    .pc_owner
                    .get(pc as usize)
                    .copied()
                    .filter(|&o| o != u32::MAX);
                let off = owner
                    .map(|o| crate::private_float_count(&self.plan.private, o))
                    .unwrap_or(0);
                (VarRef::LocalFloat(off), u32::MAX, 1, false)
            }
            "ARG" => (VarRef::ArgInt(0), u32::MAX, 1, false),
            "ARGS" => (VarRef::ArgStr(0), u32::MAX, 1, true),
            "RESULT" => (VarRef::GlobalInt(0), self.plan.result_slots, 1, false),
            "COUNT" => (
                VarRef::GlobalInt(self.plan.count_base),
                self.plan.count_slots,
                1,
                false,
            ),
            other => {
                let binding = self
                    .code
                    .pc_owner
                    .get(pc as usize)
                    .copied()
                    .filter(|&o| o != u32::MAX)
                    .and_then(|o| self.private_binding(o as usize, other).map(|b| (o, b)));
                if let Some((owner, b)) = binding {
                    if let Some(reason) = &b.unsupported {
                        return unsupported(
                            pc,
                            format!(
                                "VARSET private variable `{other}` in function `{}`: {reason}",
                                self.code.prog.functions[owner as usize].name
                            ),
                        );
                    }
                    // [W21-L5] 未绑定函数体 REF：VARSET 目标发射故障引用（无槽）。
                    if b.unbound_ref {
                        (VarRef::UnboundRef, b.len, b.dims.len().max(1) as u8, false)
                    } else if b.is_static_real {
                        // [W21-L5] 静态私有 FLOAT → 进程级 REAL 槽。
                        if b.base < self.plan.private_static_real_base {
                            return invalid(
                                pc,
                                "static REAL slot lies inside user-global REAL reservation",
                            );
                        }
                        (
                            VarRef::GlobalReal(b.base),
                            b.len,
                            b.dims.len().max(1) as u8,
                            false,
                        )
                    } else if b.is_float {
                        // W20-L2 B5：私有 FLOAT 的 slot=None（独立 locals_float 桶）。
                        (
                            VarRef::LocalFloat(b.base),
                            b.len,
                            b.dims.len().max(1) as u8,
                            false,
                        )
                    } else {
                        let Some(slot) = b.slot else {
                            return invalid(
                                pc,
                                format!("private variable `{other}` has no allocated slot"),
                            );
                        };
                        let is_str = matches!(slot, PrivateSlot::LocalStr | PrivateSlot::GlobalStr);
                        let dst = match slot {
                            PrivateSlot::LocalInt => VarRef::LocalInt(b.base),
                            PrivateSlot::LocalStr => VarRef::LocalStr(b.base),
                            PrivateSlot::GlobalInt => VarRef::GlobalInt(b.base),
                            PrivateSlot::GlobalStr => VarRef::GlobalStr(b.base),
                        };
                        (dst, b.len, b.dims.len().max(1) as u8, is_str)
                    }
                } else if let Some(b) = self.plan.globals.lookup(other) {
                    if let Some(reason) = &b.unsupported {
                        return unsupported(
                            pc,
                            format!("VARSET global variable `{other}`: {reason}"),
                        );
                    }
                    let base = if b.is_str {
                        self.plan
                            .global_str_base
                            .checked_add(b.base)
                            .ok_or_else(|| AdapterError::Invalid {
                                pc,
                                what: format!("global variable `{other}` slot overflow"),
                            })?
                    } else {
                        self.plan
                            .global_int_base
                            .checked_add(b.base)
                            .ok_or_else(|| AdapterError::Invalid {
                                pc,
                                what: format!("global variable `{other}` slot overflow"),
                            })?
                    };
                    let dst = if b.is_str {
                        VarRef::GlobalStr(base)
                    } else {
                        VarRef::GlobalInt(base)
                    };
                    (dst, b.len, b.dims.len().max(1) as u8, b.is_str)
                } else {
                    let upper = other.to_ascii_uppercase();
                    let Some(&typ) = self.plan.sys_names.get(&upper) else {
                        return unsupported(
                            pc,
                            format!(
                                "VARSET target variable `{other}` cannot be resolved at pc {pc}"
                            ),
                        );
                    };
                    let is_str = match typ {
                        VarType::Int => false,
                        VarType::Str => true,
                        _ => {
                            return unsupported(
                                pc,
                                format!("VARSET target system variable `{other}` has type {typ:?}"),
                            )
                        }
                    };
                    let mut lowered = Vec::with_capacity(idx_nodes.len());
                    for &ix in &idx_nodes {
                        lowered.push(self.lower_expr(arena, ix, pc)?);
                    }
                    let rec = self.emit.b.add_sys_ref(other, &lowered);
                    let dst = if is_str {
                        VarRef::SysStr(rec)
                    } else {
                        VarRef::SysInt(rec)
                    };
                    (dst, 0, 0, is_str)
                }
            }
        };
        let name_sid = self.emit.b.push_string(&name);
        let rec = self.emit.b.add_varset_rec(VarSetRec {
            dst,
            len,
            rank,
            is_str,
            term: term_x,
            start: start_x,
            end: end_x,
            name_sid,
        });
        Ok(PendingStmt {
            op: OP_VARSET,
            site: PendingSite::VarSet { rec },
        })
    }

    /// 表达式的结果落点类型（`METHOD` 语句写 RESULT / RESULTS / RESULTF 的选择依据）。
    ///
    /// 锚点：Kotlin `StatementExecutor.kt:886-897` 按 `term.operandType` 三分支；
    /// 线值映射见 `ErbcFormat.kt:355-362`（0=INT、1=STR、2=FLOAT）。
    pub(super) fn expr_slot_kind(
        &self,
        arena: Arena,
        node: u32,
        pc: u32,
    ) -> Result<ExprSlotKind, AdapterError> {
        self.expr_slot_kind_at(arena, node, pc, 0)
    }

    fn expr_slot_kind_at(
        &self,
        arena: Arena,
        node: u32,
        pc: u32,
        depth: usize,
    ) -> Result<ExprSlotKind, AdapterError> {
        if depth >= 256 {
            return invalid(
                pc,
                format!("expression slot-kind nesting exceeds 256 levels at node {node}"),
            );
        }
        let nodes: &'a [ExprNode] = match arena {
            Arena::Expr => self.code.epool,
            Arena::Stmt => self.code.sarena,
        };
        let Some(n) = nodes.get(node as usize) else {
            return invalid(
                pc,
                format!(
                    "expression node {node} out of range (arena len {})",
                    nodes.len()
                ),
            );
        };
        let from_wire = |code: u8| -> Result<ExprSlotKind, AdapterError> {
            match code {
                0 => Ok(ExprSlotKind::Int),
                1 => Ok(ExprSlotKind::Str),
                2 => Ok(ExprSlotKind::Float),
                other => unsupported(
                    pc,
                    format!("operand type {other} is not mapped in M0 runtime"),
                ),
            }
        };
        match n {
            ExprNode::IntLiteral { .. } | ExprNode::KeywordIndexArg { .. } => Ok(ExprSlotKind::Int),
            ExprNode::StrLiteral { .. } | ExprNode::FormString { .. } => Ok(ExprSlotKind::Str),
            ExprNode::FloatLiteral { .. } => Ok(ExprSlotKind::Float),
            ExprNode::NullTerm { is_int, .. } => Ok(if *is_int {
                ExprSlotKind::Int
            } else {
                ExprSlotKind::Str
            }),
            ExprNode::VarRef { operand_type, .. }
            | ExprNode::FuncCall { operand_type, .. }
            | ExprNode::Binary { operand_type, .. }
            | ExprNode::Ternary { operand_type, .. } => from_wire(*operand_type),
            ExprNode::Unary { op, operand, .. } => {
                if op == "NOT" || op == "BIT_NOT" {
                    Ok(ExprSlotKind::Int)
                } else {
                    self.expr_slot_kind_at(arena, *operand, pc, depth + 1)
                }
            }
            ExprNode::UnaryAfter { operand, .. } => {
                self.expr_slot_kind_at(arena, *operand, pc, depth + 1)
            }
        }
    }

    pub(super) fn lower_expr(
        &mut self,
        arena: Arena,
        node: u32,
        pc: u32,
    ) -> Result<ExprIdx, AdapterError> {
        if self.state.expr_depth >= 256 {
            return invalid(
                pc,
                format!("expression nesting exceeds 256 levels at node {node}"),
            );
        }
        self.state.expr_depth += 1;
        let result = self.lower_expr_inner(arena, node, pc);
        self.state.expr_depth -= 1;
        result
    }

    fn lower_expr_inner(
        &mut self,
        arena: Arena,
        node: u32,
        pc: u32,
    ) -> Result<ExprIdx, AdapterError> {
        let nodes: &'a [ExprNode] = match arena {
            Arena::Expr => self.code.epool,
            Arena::Stmt => self.code.sarena,
        };
        let Some(n) = nodes.get(node as usize) else {
            return invalid(
                pc,
                format!(
                    "expression node {node} out of range (arena len {})",
                    nodes.len()
                ),
            );
        };
        match n {
            ExprNode::IntLiteral { value, .. } => Ok(self.emit.b.int_const(*value)),
            ExprNode::StrLiteral { value, .. } => Ok(self.emit.b.str_const(value)),
            ExprNode::VarRef { .. } => {
                let v = self.var_ref(arena, node, pc)?;
                Ok(self.emit.b.var_expr(v))
            }
            ExprNode::Binary {
                op,
                left,
                right,
                operand_type,
                ..
            } => {
                // 字符串语境（`operand_type` 线值 1 = STR）：`+` 拼接、`*` 重复
                // （Kotlin `Expr.kt:940-968` `Binary.getStrValue`；C# `OperatorMethodManager.cs:28-45`
                // / `:75-118`）。此前一律走数值 `binary_kind` → EXPR_ADD，运行期 str 操作数报
                // 「numeric operands expected」。
                let kind = if *operand_type == 1 {
                    match op.as_str() {
                        "PLUS" => EXPR_STR_ADD,
                        "MULT" => EXPR_STR_MUL,
                        _ => match binary_kind(op) {
                            Some(k) => k,
                            None => {
                                return unsupported(
                                    pc,
                                    format!("binary operator `{op}` not mapped in M0 runtime"),
                                );
                            }
                        },
                    }
                } else {
                    match binary_kind(op) {
                        Some(k) => k,
                        None => {
                            return unsupported(
                                pc,
                                format!("binary operator `{op}` not mapped in M0 runtime"),
                            );
                        }
                    }
                };
                let l = self.lower_expr(arena, *left, pc)?;
                let r = self.lower_expr(arena, *right, pc)?;
                Ok(self.emit.b.binary(kind, l, r))
            }
            ExprNode::Unary { op, operand, .. } => match op.as_str() {
                "PLUS" => self.lower_expr(arena, *operand, pc),
                "MINUS" => {
                    let e = self.lower_expr(arena, *operand, pc)?;
                    Ok(self.emit.b.unary(EXPR_NEG, e))
                }
                "NOT" => {
                    let e = self.lower_expr(arena, *operand, pc)?;
                    Ok(self.emit.b.unary(EXPR_NOT, e))
                }
                // 一元按位取反（`Expr.kt:680`：`operand.getIntValue(ctx).inv()`；
                // erbc 运算符名见 `Operator.kt:40`；exec `expr.rs:247-253`）。
                "BIT_NOT" => {
                    let e = self.lower_expr(arena, *operand, pc)?;
                    Ok(self.emit.b.unary(EXPR_BIT_NOT, e))
                }
                // 前缀自增/自减（Kotlin `Unary(INCREMENT/DECREMENT)`，`expr/Expr.kt:647-712`；
                // erbc 运算符名 `OperatorCode::INCREMENT/DECREMENT`（`enums.rs:392-393`）。
                // 操作数是左值变量（不是普通表达式），走 `var_ref` 取 VarRef；exec
                // `expr.rs:402-427` 的 EXPR_INC/DEC 读改写 ±1 并返回**新值**（前缀语义）。
                // 与下方后缀 `UnaryAfter` 同目标编码，仅操作码不同（EXPR_INC/DEC vs _AFTER）。
                op if incdec_kind(op).is_some() => {
                    // 操作数与本 Unary 同池：lower_expr 可能由 lower_expr_root 以 Arena::Expr
                    // （epool）进入（如 _EVAL_INT_JZ），硬编码 Arena::Stmt 会跨池误查
                    // （R2：node N is not a variable reference，pc=5390321）。
                    let var = self.var_ref(arena, *operand, pc)?;
                    let kind = if incdec_kind(op) == Some(true) {
                        EXPR_INC
                    } else {
                        EXPR_DEC
                    };
                    Ok(self.emit.b.add_expr(kind, var.kind() as u32, var.index()))
                }
                other => unsupported(
                    pc,
                    format!("unary operator `{other}` not mapped in M0 runtime"),
                ),
            },
            ExprNode::FloatLiteral { bits, .. } => {
                Ok(self.emit.b.float_const(f64::from_bits(*bits as u64)))
            }
            ExprNode::Ternary {
                cond,
                if_true,
                if_false,
                ..
            } => {
                let c = self.lower_expr(arena, *cond, pc)?;
                let t = self.lower_expr(arena, *if_true, pc)?;
                let f = self.lower_expr(arena, *if_false, pc)?;
                Ok(self.emit.b.ternary(c, t, f))
            }
            ExprNode::FormString { parts, .. } => self.lower_form_expr(arena, parts, pc),
            ExprNode::FuncCall { name, args, .. } => {
                // 编译器表达式位降级哨兵：`#EXPR_RETS#<k>` / `#EXPR_RET#<k>` 零参调用
                // 读调用方帧的匿名临时槽（ErbProgramCompiler.kt:3846,3867；
                // ProcessRuntime.kt:1355-1420 exprSentinelValue：先判哨兵、再查用户方法/内建）。
                // 哨兵 k 与 `_CALL` 的返回槽 c 同属匿名临时槽桶（同一 alloc() 产物），
                // 必须经与 `_CALL` 回写相同的 temp 解码（加 tbase 偏移），不得按裸局部槽直读；
                // 否则结果落在 `tbase+k`，哨兵却读 `k`，私有量被陈旧 0 覆盖。
                if let Some(rest) = name.strip_prefix("#EXPR_RETS#") {
                    let slot = rest.parse::<i32>().map_err(|_| AdapterError::Invalid {
                        pc,
                        what: format!("invalid #EXPR_RETS# sentinel slot `{rest}`"),
                    })?;
                    let vr = self.temp_str(slot, pc)?;
                    return Ok(self.emit.b.var_expr(vr));
                }
                if let Some(rest) = name.strip_prefix("#EXPR_RET#") {
                    let slot = rest.parse::<i32>().map_err(|_| AdapterError::Invalid {
                        pc,
                        what: format!("invalid #EXPR_RET# sentinel slot `{rest}`"),
                    })?;
                    let vr = self.temp_int(slot, pc)?;
                    return Ok(self.emit.b.var_expr(vr));
                }
                // 规范 ERB 函数名为大写：先零分配精确查，只有非规范大小写才生成大写键回退。
                let fi = self
                    .plan
                    .func_by_upper
                    .get(name.as_str())
                    .or_else(|| self.plan.func_by_upper.get(&name.to_ascii_uppercase()))
                    .copied();
                if let Some(fi) = fi {
                    if let Some(reason) = &self.plan.fn_params[fi].unsupported {
                        return unsupported(pc, format!("expression call rejected: {reason}"));
                    }
                }
                let mut lowered: Vec<ExprIdx> = Vec::with_capacity(args.len());
                for &a in args {
                    if a == program::NONE_REF {
                        lowered.push(NO_EXPR);
                    } else {
                        lowered.push(self.lower_expr(arena, a, pc)?);
                    }
                }
                Ok(self.emit.b.add_func_call(name, &lowered))
            }
            // W15-C 后缀自增/自减（Kotlin `UnaryAfter`，`expr/Expr.kt:647-782`；
            // exec `expr.rs:374-398` 已支持 EXPR_INC_AFTER/DEC_AFTER：目标 VarRef、
            // 写回 ±1、后缀返回旧值语义由 exec 按饱和边界处理）。
            ExprNode::UnaryAfter { op, operand, .. } => {
                // 同前缀：操作数与 UnaryAfter 同池，必须用 lower_expr 的 `arena` 形参，
                // 不能硬编码 Arena::Stmt（表达式根 epool 路径会跨池误查）。
                let var = self.var_ref(arena, *operand, pc)?;
                let kind = if incdec_kind(op) == Some(true) {
                    EXPR_INC_AFTER
                } else if incdec_kind(op) == Some(false) {
                    EXPR_DEC_AFTER
                } else {
                    return unsupported(
                        pc,
                        format!("UnaryAfter operator `{op}` not mapped in M0 runtime"),
                    );
                };
                Ok(self.emit.b.add_expr(kind, var.kind() as u32, var.index()))
            }
            ExprNode::KeywordIndexArg {
                expr,
                var_name,
                dim,
                ..
            } => {
                // W17-L4：`变量名:关键字` 字符串下标 → exec `EXPR_KEYWORD_INDEX`。
                // 关键字表达式节点先降级为 ExprIdx，再由 LowerSink 编码
                // （var_name 入 expr_str，dim/kw 入 expr_const；exec 求值见 expr.rs）。
                let keyword = self.lower_expr(arena, *expr, pc)?;
                Ok(self.emit.b.keyword_index_arg(var_name, *dim, keyword))
            }
            other => unsupported(
                pc,
                format!(
                    "expression node {} not mapped in M0 runtime",
                    expr_node_kind_name(other)
                ),
            ),
        }
    }

    /// `FormString`（`ExprNode::FormString`）→ exec `EXPR_FORM` 记录 + 片段表。
    /// 语义锚：Kotlin `FormStringTerm.kt:70-142`；C# `StrForm.cs:45-96`。
    fn lower_form_expr(
        &mut self,
        arena: Arena,
        parts: &'a [FormPart],
        pc: u32,
    ) -> Result<ExprIdx, AdapterError> {
        let mut pieces: Vec<FormExprPiece> = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                FormPart::Text(t) => {
                    let sid = self.emit.b.push_string(t);
                    pieces.push(FormExprPiece {
                        kind: FORM_PIECE_TEXT,
                        align_left: false,
                        expr: sid,
                        width: NO_EXPR,
                        truthy: NO_EXPR,
                        falsy: NO_EXPR,
                    });
                }
                FormPart::Embedded { ast, conv } => match conv {
                    FormConv::Curly { width, align_left } => {
                        let value = self.lower_expr(arena, *ast, pc)?;
                        let w = match width {
                            Some(w) => self.lower_expr(arena, *w, pc)?,
                            None => NO_EXPR,
                        };
                        pieces.push(FormExprPiece {
                            kind: FORM_PIECE_CURLY,
                            align_left: *align_left,
                            expr: value,
                            width: w,
                            truthy: NO_EXPR,
                            falsy: NO_EXPR,
                        });
                    }
                    FormConv::Percent { width, align_left } => {
                        let value = self.lower_expr(arena, *ast, pc)?;
                        let w = match width {
                            Some(w) => self.lower_expr(arena, *w, pc)?,
                            None => NO_EXPR,
                        };
                        pieces.push(FormExprPiece {
                            kind: FORM_PIECE_PERCENT,
                            align_left: *align_left,
                            expr: value,
                            width: w,
                            truthy: NO_EXPR,
                            falsy: NO_EXPR,
                        });
                    }
                    FormConv::YenAt { if_true, if_false } => {
                        let cond = self.lower_expr(arena, *ast, pc)?;
                        let t = self.lower_str_branch(arena, *if_true, pc)?;
                        let f = self.lower_str_branch(arena, *if_false, pc)?;
                        pieces.push(FormExprPiece {
                            kind: FORM_PIECE_YEN_AT,
                            align_left: false,
                            expr: cond,
                            width: NO_EXPR,
                            truthy: t,
                            falsy: f,
                        });
                    }
                },
            }
        }
        if pieces.is_empty() {
            // 空 FormString：Kotlin 循环零次 → `""`。稳定用 str_const 而非空片段表
            // （`validate_form_exprs` 拒绝 len=0 的 EXPR_FORM）。
            return Ok(self.emit.b.str_const(""));
        }
        Ok(self.emit.b.add_form_expr(&pieces))
    }

    /// `\@cond?真:假\@` 分支的字符串槽降级。Kotlin `FormStringTerm.kt:137-138` 对选中支调
    /// `getStrValue`：`Expr.getStrValue` 对数值/未覆写节点返回 `""`（如 `IntLiteral`），
    /// 只有 Str 槽表达式返回文本。这里按 `expr_slot_kind` 分派：
    /// - 缺省/`NONE_REF` → 空串；`StrLiteral` / `FormString` → 直接降级；
    /// - `IntLiteral` / `FloatLiteral` / `NullTerm` → 空串（`getStrValue` 基类）；
    /// - 其余 Str 槽 → `lower_expr`；非 Str 槽 → 空串。
    fn lower_str_branch(
        &mut self,
        arena: Arena,
        node: u32,
        pc: u32,
    ) -> Result<ExprIdx, AdapterError> {
        if node == program::NONE_REF {
            return Ok(self.emit.b.str_const(""));
        }
        let nodes: &'a [ExprNode] = match arena {
            Arena::Expr => self.code.epool,
            Arena::Stmt => self.code.sarena,
        };
        let Some(n) = nodes.get(node as usize) else {
            return invalid(
                pc,
                format!(
                    "expression node {node} out of range (arena len {})",
                    nodes.len()
                ),
            );
        };
        match n {
            ExprNode::StrLiteral { .. } | ExprNode::FormString { .. } => {
                self.lower_expr(arena, node, pc)
            }
            ExprNode::IntLiteral { .. }
            | ExprNode::FloatLiteral { .. }
            | ExprNode::NullTerm { .. } => Ok(self.emit.b.str_const("")),
            _ => match self.expr_slot_kind(arena, node, pc)? {
                ExprSlotKind::Str => self.lower_expr(arena, node, pc),
                _ => Ok(self.emit.b.str_const("")),
            },
        }
    }

    pub(super) fn lower_expr_root(&mut self, root: u32, pc: u32) -> Result<ExprIdx, AdapterError> {
        let prog = self.code.prog;
        let Some(exprs) = prog.exprs.as_ref() else {
            return invalid(
                pc,
                "_EVAL requires the expression pool segment (absent in erbc container)",
            );
        };
        let Some(node) = exprs.roots.get(root as usize).copied() else {
            return invalid(
                pc,
                format!(
                    "expression root {root} out of range ({} roots)",
                    exprs.roots.len()
                ),
            );
        };
        self.lower_expr(Arena::Expr, node, pc)
    }

    /// 语句级 `FormString` 降级（PRINT/PRINTFORM/PRINTS/THROW/DEBUGPRINTFORM 共用）。
    ///
    /// - [`LoweredStmtForm::Template`]：可无损压进 exec `Form` 占位模板的简单形态
    ///   （无宽度、无 `YenAt`、文本无字面花括号）→ `OP_PRINT`/`Site::Print` 等模板站点；
    /// - [`LoweredStmtForm::Expr`]：带宽度/对齐、动态 `YenAt`、字面花括号 → 走
    ///   [`Lower::lower_form_expr`] 产出的 `EXPR_FORM` 表达式，由 exec `eval_form` 统一求值
    ///   （`FormStringTerm.kt:58-142` / `StrForm.cs:45-96`），再经 `Site::PrintValue`
    ///   （`OP_PRINTV`）/`Site::ThrowValue`/`Site::DebugPrintValue` 消费。
    ///
    /// 语义只有一条规则源：渲染以 exec `eval_form` 为准；模板路径只承载同一语义下
    /// 「无宽度、无 YenAt、无字面花括号」的子集（exec `emit_form` 按值种类渲染，与 `%`/`{}`
    /// 无宽度形态同口径：Kotlin `FormStringTerm.kt:112-134`）。
    pub(super) fn lower_stmt_form(
        &mut self,
        arena: Arena,
        node: u32,
        pc: u32,
    ) -> Result<LoweredStmtForm, AdapterError> {
        let nodes: &'a [ExprNode] = match arena {
            Arena::Expr => self.code.epool,
            Arena::Stmt => self.code.sarena,
        };
        let Some(ExprNode::FormString { parts, .. }) = nodes.get(node as usize) else {
            return unsupported(
                pc,
                format!("node {node} is not a format string (FormString)"),
            );
        };
        if stmt_form_needs_expr(parts) {
            let e = self.lower_form_expr(arena, parts, pc)?;
            return Ok(LoweredStmtForm::Expr(e));
        }
        let mut template = String::new();
        let mut pool: Vec<ExprIdx> = Vec::new();
        for part in parts {
            match part {
                // `stmt_form_needs_expr` 已排除字面花括号：此处文本只含普通字符，可安全进模板。
                FormPart::Text(t) => template.push_str(t),
                FormPart::Embedded { ast, conv } => match conv {
                    // 宽度缺省时对齐位不参与语义（FormStringTerm.kt:112 / :128 先判宽度早退）。
                    FormConv::Curly { width: None, .. } | FormConv::Percent { width: None, .. } => {
                        template.push_str("{}");
                        let e = self.lower_expr(arena, *ast, pc)?;
                        pool.push(e);
                    }
                    other => {
                        return unsupported(
                            pc,
                            format!("format conversion {other:?} not mapped in M0 runtime"),
                        );
                    }
                },
            }
        }
        Ok(LoweredStmtForm::Template(
            self.emit.b.template_form(&template, &pool),
        ))
    }

    pub(super) fn single_node(&self, body: &ArgBody, pc: u32) -> Result<u32, AdapterError> {
        match body {
            ArgBody::One(n) => Ok(*n),
            ArgBody::ExprList(v) if v.len() == 1 => Ok(v[0]),
            _ => unsupported(pc, "unsupported argument shape for print"),
        }
    }
}
