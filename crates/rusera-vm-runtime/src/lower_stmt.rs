//! Lowering 语句域：`Lower::lower_stmt` 负责族分派，具体 NoFields 语句按
//! 变量、控制流、渲染、角色、运行态、宿主与持久化职责拆入子模块。

use crate::invalid;
use crate::unsupported;
use crate::AdapterError;
use crate::Arena;
use crate::ArgBody;
use crate::ExprIdx;
use crate::ExprNode;
use crate::ExprSlotKind;
use crate::HashMap;
use crate::Lower;
use crate::LowerSink;
use crate::PendingSite;
use crate::PendingStmt;
use crate::PrivateSlot;
use crate::SetArrayRec;
use crate::StmtBody;
use crate::StmtLookup;
use crate::VarRef;
use crate::EXPR_ADD;
use crate::NO_EXPR;
use crate::OP_ASSIGN;
use crate::OP_DATA;
use crate::OP_NOP;
use crate::OP_RETURN;
use crate::OP_STRDATA;

mod character;
mod control;
mod host;
mod persistence;
mod render;
mod runtime_state;
#[cfg(test)]
mod structure_tests;
mod variable_ops;

/// 命名系统变量定义缓存：`named_system_defs()` 只构建一次；大小写统一按 ASCII 大写键查。
static NAMED_SYSTEM_DEFS_BY_UPPER: std::sync::LazyLock<
    HashMap<String, rusera_vm_store::layout::NamedVarDef>,
> = std::sync::LazyLock::new(|| {
    let mut map = HashMap::new();
    for d in rusera_vm_store::named_system_defs() {
        map.entry(d.name.to_ascii_uppercase()).or_insert(d);
    }
    map
});

/// 保守判定固定下标表达式是否可能产生副作用。CVARSET 目前不携带固定下标表达式
/// 给 exec；纯读取可安全丢弃，函数调用/自增减必须显式 Unsupported 而非静默漏执行。
fn expr_may_have_side_effect(nodes: crate::ExprLookup<'_>, idx: u32, depth: usize) -> bool {
    if depth > 1024 {
        return true;
    }
    let Some(node) = nodes.get(idx as usize) else {
        return true;
    };
    match node {
        ExprNode::IntLiteral { .. }
        | ExprNode::StrLiteral { .. }
        | ExprNode::FloatLiteral { .. }
        | ExprNode::NullTerm { .. } => false,
        ExprNode::FuncCall { .. } | ExprNode::UnaryAfter { .. } => true,
        ExprNode::Unary { op, .. } => {
            super::lower_expr::incdec_kind(op).is_some()
                || node
                    .child_indices()
                    .into_iter()
                    .any(|child| expr_may_have_side_effect(nodes, child, depth + 1))
        }
        _ => node
            .child_indices()
            .into_iter()
            .any(|child| expr_may_have_side_effect(nodes, child, depth + 1)),
    }
}
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    pub(super) fn lower_stmt(
        &mut self,
        stmt_idx: u32,
        pc: u32,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        if matches!(self.code.stmts, StmtLookup::Absent) {
            return invalid(
                pc,
                "statement marker requires the statement pool segment (absent)",
            );
        }
        let Some(st) = self.code.stmts.get(stmt_idx) else {
            return invalid(
                pc,
                format!(
                    "statement index {stmt_idx} out of range ({})",
                    self.code.stmts.total_len()
                ),
            );
        };
        let sstr = self.code.sstr;
        let mut out: Vec<PendingStmt> = Vec::new();

        match &st.body {
            StmtBody::Assign { dest, op } => {
                let dest = *dest;
                let op_name = sstr
                    .get(*op as usize)
                    .ok_or_else(|| AdapterError::Invalid {
                        pc,
                        what: format!("operator string index {op} out of range"),
                    })?;
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "ASSIGN statement without argument record");
                };
                if let ArgBody::SetArray {
                    dest: arg_dest,
                    exprs,
                    ints,
                    strs,
                } = &arg.body
                {
                    if *arg_dest != dest {
                        return invalid(
                            pc,
                            format!("ASSIGN dest mismatch body={dest} arg={arg_dest}"),
                        );
                    }
                    // 字符串变量的 `'=`（ASSIGNMENT_STR）多右值时同样产出 SP_SET_ARRAY
                    // （Kotlin ArgBuilders.kt:1931-1957：`ASSIGNMENT_STR, MULT, PLUS` 共用分支，
                    // 多右值 → SpSetArrayArgument）；整数变量的 `'=` 编译期即被拒
                    // （ArgBuilders.kt:1784），故这里只允许字符串左值。
                    if op_name != "ASSIGNMENT" && op_name != "ASSIGNMENT_STR" {
                        return unsupported(
                            pc,
                            format!("SP_SET_ARRAY with operator `{op_name}` not mapped"),
                        );
                    }
                    let dst = self.var_ref(Arena::Stmt, dest, pc)?;
                    let is_str_dst = matches!(
                        dst,
                        VarRef::LocalStr(_)
                            | VarRef::ArgStr(_)
                            | VarRef::GlobalStr(_)
                            | VarRef::SysStr(_)
                            | VarRef::DynStr(_)
                    );
                    if op_name == "ASSIGNMENT_STR" && !is_str_dst {
                        return invalid(pc, "ASSIGNMENT_STR ('=) on non-string destination");
                    }
                    let room = if matches!(dst, VarRef::SysInt(_) | VarRef::SysStr(_)) {
                        u32::MAX
                    } else {
                        self.array_room(Arena::Stmt, dest, pc)
                    };
                    let val_start = self.emit.b.set_array_val_count();
                    let mut val_len: u32 = 0;
                    if is_str_dst {
                        if let Some(list) = strs {
                            for &sid in list {
                                let s = sstr.get(sid as usize).ok_or_else(|| {
                                    AdapterError::Invalid {
                                        pc,
                                        what: format!(
                                            "SP_SET_ARRAY const string index {sid} out of range"
                                        ),
                                    }
                                })?;
                                let e = self.emit.b.str_const(s);
                                self.emit.b.push_set_array_val(e);
                                val_len += 1;
                            }
                        } else {
                            for &t in exprs {
                                if t == u32::MAX {
                                    return unsupported(
                                        pc,
                                        "SP_SET_ARRAY omitted string term not mapped",
                                    );
                                }
                                let e = self.lower_expr(Arena::Stmt, t, pc)?;
                                self.emit.b.push_set_array_val(e);
                                val_len += 1;
                            }
                        }
                    } else if let Some(list) = ints {
                        for &v in list {
                            let e = self.emit.b.int_const(v);
                            self.emit.b.push_set_array_val(e);
                            val_len += 1;
                        }
                    } else {
                        for &t in exprs {
                            if t == u32::MAX {
                                return unsupported(pc, "SP_SET_ARRAY omitted int term not mapped");
                            }
                            let e = self.lower_expr(Arena::Stmt, t, pc)?;
                            self.emit.b.push_set_array_val(e);
                            val_len += 1;
                        }
                    }
                    let rec = self.emit.b.add_set_array_rec(SetArrayRec {
                        dst,
                        room,
                        val_start,
                        val_len,
                    });
                    out.push(PendingStmt {
                        op: OP_ASSIGN,
                        site: PendingSite::SetArray { rec },
                    });
                    return Ok(out);
                }
                let ArgBody::Set {
                    dest: arg_dest,
                    term,
                    add_const,
                } = &arg.body
                else {
                    return unsupported(
                        pc,
                        format!("ASSIGN argument shape not supported: {:?}", arg.tag),
                    );
                };
                if *arg_dest != dest {
                    return invalid(
                        pc,
                        format!("ASSIGN dest mismatch body={dest} arg={arg_dest}"),
                    );
                }
                let dst = self.var_ref(Arena::Stmt, dest, pc)?;
                let is_str_dst = matches!(
                    dst,
                    VarRef::LocalStr(_)
                        | VarRef::ArgStr(_)
                        | VarRef::GlobalStr(_)
                        | VarRef::SysStr(_)
                        | VarRef::DynStr(_)
                );
                let value: ExprIdx = if arg.is_const {
                    let Some((ks, ki)) = arg.konst else {
                        return invalid(pc, "const argument lacks konst payload");
                    };
                    if is_str_dst {
                        let s = sstr.get(ks as usize).ok_or_else(|| AdapterError::Invalid {
                            pc,
                            what: format!("konst string index {ks} out of range"),
                        })?;
                        self.emit.b.str_const(s)
                    } else {
                        self.emit.b.int_const(ki)
                    }
                } else {
                    match *term {
                        u32::MAX => {
                            if is_str_dst {
                                self.emit.b.str_const("")
                            } else {
                                self.emit.b.int_const(0)
                            }
                        }
                        t => self.lower_expr(Arena::Stmt, t, pc)?,
                    }
                };
                // 赋值运算符名只做合法性校验；运算本身已折进 Term（见上），不得再套一次。
                match op_name {
                    "ASSIGNMENT" | "PLUS" | "MINUS" | "MULT" | "DIV" | "MOD" | "BIT_AND"
                    | "BIT_OR" | "BIT_XOR" | "LEFT_SHIFT" | "RIGHT_SHIFT" | "INCREMENT"
                    | "DECREMENT" => {}
                    // 4.981 字符串代入 `'=`（Operator.kt:46 ASSIGNMENT_STR）：对字符串变量就是
                    // 普通赋值（ArgBuilders.kt:1931-1948；整数/浮点左值编译期被拒 1784/1868）。
                    "ASSIGNMENT_STR" => {
                        if !is_str_dst {
                            return invalid(pc, "ASSIGNMENT_STR ('=) on non-string destination");
                        }
                    }
                    other => {
                        return unsupported(
                            pc,
                            format!("assignment operator `{other}` not mapped in M0 runtime"),
                        );
                    }
                }
                if *add_const != 0 {
                    if is_str_dst {
                        return invalid(pc, "add_const applied to string destination");
                    }
                    let dst_expr = self.emit.b.var_expr(dst.clone());
                    let sum = self.emit.b.binary(EXPR_ADD, dst_expr, value);
                    out.push(PendingStmt {
                        op: OP_ASSIGN,
                        site: PendingSite::Assign { dst, expr: sum },
                    });
                } else {
                    // 复合赋值的 `Term` 在解析期已折成整式 `dest op rhs`
                    // （ArgBuilders.kt:1964 `reduceBinary(op, dest, rhs)`；整数支 1833-1845、
                    // 浮点支 1901-1904 同形）。执行层不按 `AssignStmt.op` 再运算一次
                    // （StatementExecutor.kt:1650-1676 `execSetFlat` 直接取 Term 落库）。
                    // 这里直接取 value 写目标；若再包一层 `dst op value`，`+=` 会变成
                    // `dest op (dest op rhs)`，字符串 `+=` 每次都自我翻倍（真实 erbc 见
                    // QOL_RECIPE_DATA_REGISTER 的 `ING_STR += "/"` → 156M→313M→626M→OOM）。
                    out.push(PendingStmt {
                        op: OP_ASSIGN,
                        site: PendingSite::Assign { dst, expr: value },
                    });
                }
            }
            StmtBody::Print { .. } => {
                // A3：整臂归 stmt_print 模块（模板/EXPR_FORM 两形态映射见其模块文档）。
                let lowered = self.lower_print_stmt(st, pc)?;
                out.extend(lowered);
            }
            StmtBody::Returns(list) => {
                let mut values: Vec<ExprIdx> = Vec::with_capacity(list.len().max(1));
                if list.is_empty() {
                    values.push(self.emit.b.int_const(0));
                } else {
                    for &id in list {
                        if id == u32::MAX {
                            values.push(self.emit.b.int_const(0));
                        } else {
                            let e = self.lower_expr(Arena::Stmt, id, pc)?;
                            values.push(e);
                        }
                    }
                }
                for (i, e) in values.iter().enumerate() {
                    let di = u32::try_from(i).map_err(|_| AdapterError::Invalid {
                        pc,
                        what: "RETURN arity overflow".into(),
                    })?;
                    if di >= self.plan.result_slots {
                        return invalid(
                            pc,
                            format!(
                                "RETURN arity {} exceeds reserved result slots {}",
                                values.len(),
                                self.plan.result_slots
                            ),
                        );
                    }
                    out.push(PendingStmt {
                        op: OP_ASSIGN,
                        site: PendingSite::Assign {
                            dst: VarRef::GlobalInt(di),
                            expr: *e,
                        },
                    });
                }
                let r0 = self.emit.b.var_expr(VarRef::GlobalInt(0));
                out.push(PendingStmt {
                    op: OP_RETURN,
                    site: PendingSite::Return { expr: r0 },
                });
            }
            StmtBody::NoFields => {
                let name = sstr
                    .get(st.code as usize)
                    .ok_or_else(|| AdapterError::Invalid {
                        pc,
                        what: format!("statement name index {} out of range", st.code),
                    })?;
                if self.lower_w21_no_fields(name, st, pc, &mut out)? {
                    return Ok(out);
                }
                if Self::handles_variable_ops(name) {
                    return self.lower_variable_ops(name, st, pc, sstr, out);
                }
                if Self::handles_render(name) {
                    return self.lower_render(name, st, pc, sstr, out);
                }
                if Self::handles_control(name) {
                    return self.lower_control(name, st, pc, sstr, out);
                }
                if Self::handles_character(name) {
                    return self.lower_character(name, st, pc, sstr, out);
                }
                if Self::handles_runtime_state(name) {
                    return self.lower_runtime_state(name, st, pc, sstr, out);
                }
                if Self::handles_host(name) {
                    return self.lower_host(name, st, pc, sstr, out);
                }
                if Self::handles_persistence(name) {
                    return self.lower_persistence(name, st, pc, sstr, out);
                }
                return unsupported(
                    pc,
                    format!(
                        "statement `{name}` (tag {}) not mapped in M0 runtime: no-fields",
                        st.tag
                    ),
                );
            }
            // A3：METHOD（Kotlin StatementExecutor.kt:880-899；C# FunctionIdentifier.cs:584-604）：
            // 整型项写 RESULT[0]，字符串项写 RESULTS[0]，浮点项（4.981 fork 的 RESULTF）暂显式不支持；
            // 空项（NONE）是无操作。
            StmtBody::One(_method_name) if sstr.get(st.code as usize) == Some("METHOD") => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "METHOD statement without argument record");
                };
                if arg.tag != 9 {
                    return invalid(pc, format!("METHOD argument tag {} (expected 9)", arg.tag));
                }
                let term = match &arg.body {
                    ArgBody::One(n) => *n,
                    other => {
                        return invalid(pc, format!("METHOD argument shape is not One: {other:?}"));
                    }
                };
                if term == u32::MAX {
                    out.push(PendingStmt {
                        op: OP_NOP,
                        site: PendingSite::None,
                    });
                } else {
                    let kind = self.expr_slot_kind(Arena::Stmt, term, pc)?;
                    let expr = self.lower_expr(Arena::Stmt, term, pc)?;
                    let dst = match kind {
                        ExprSlotKind::Int => VarRef::GlobalInt(0),
                        ExprSlotKind::Str => {
                            let zero = self.emit.b.int_const(0);
                            let rec = self.emit.b.add_sys_ref("RESULTS", &[zero]);
                            VarRef::SysStr(rec)
                        }
                        ExprSlotKind::Float => {
                            return unsupported(
                                pc,
                                "METHOD float result (RESULTF) not mapped in M0 runtime"
                                    .to_string(),
                            );
                        }
                    };
                    out.push(PendingStmt {
                        op: OP_ASSIGN,
                        site: PendingSite::Assign { dst, expr },
                    });
                }
            }
            // W15-B DATA / DATAFORM（tag37；C# ErbLoader.cs:1432-1451 数据登记；
            // Kotlin StatementExecutor.kt:1833-1879）。
            // 线格式（Kotlin ErbcWriter.kt:1257 `o.u32(str(s.text))` + stmtHead:1274 追加 args）：
            // 类字段 StmtBody::One 是**段3串池下标**（原文文本），不是表达式节点；真正的
            // 表达式节点在 arg tag2 EXPRESSION 的 ArgBody::One（DATAFORM 可为 FormString）。
            // 旧实现把类字段当 Arena::Stmt 节点查，小下标偶然命中节点池，KOJO 大函数串下标
            // （如 1116001 > seg3 节点 1063325）硬失败，281 个函数 prepare failed（W19-L5⑤）。
            StmtBody::One(text_node)
                if matches!(sstr.get(st.code as usize), Some("DATA" | "DATAFORM")) =>
            {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(
                        pc,
                        format!("DATA/DATAFORM missing argument record (text_node={text_node})"),
                    );
                };
                if arg.tag != 2 {
                    return invalid(
                        pc,
                        format!("DATA/DATAFORM argument tag {} (expected 2)", arg.tag),
                    );
                }
                let expr_node = match &arg.body {
                    ArgBody::One(n) => *n,
                    other => {
                        return invalid(
                            pc,
                            format!("DATA/DATAFORM argument shape not One: {other:?}"),
                        );
                    }
                };
                let expr = if expr_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, expr_node, pc)?
                };
                out.push(PendingStmt {
                    op: OP_DATA,
                    site: PendingSite::Data { expr },
                });
            }

            // B1 STRDATA 外层 StmtBody::One 形态（真实 4.981 语料 pc 52757
            // BAKUTO_TALK_STRINGS：opcode 名 STRDATA，stmt tag37=DATA 体类；类字段 One 是
            // 原文串池下标（Kotlin ErbcWriter.kt:1257 `o.u32(str(s.text))`），目标变量在
            // arg tag12 STR_DATA 的 ArgBody::One（ErbcReader.kt:1197 StrDataArgument）。
            // 与 DATA/DATAFORM 同线格式，故不能把外层 One 当 Arena::Stmt 节点查。
            // 语义：C# Process.cs:1801-1829（随机选组、组内 '\n' 连接写回目标串变量）；
            // Kotlin StatementExecutor.kt:1881-1892 execStrDataFlat。exec 侧 h_strdata 已实现。
            StmtBody::One(_text_node) if sstr.get(st.code as usize) == Some("STRDATA") => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "STRDATA(One) statement without argument record");
                };
                let n = match &arg.body {
                    ArgBody::One(n) => *n,
                    other => {
                        return unsupported(
                            pc,
                            format!("STRDATA(One) argument shape not One: {other:?}"),
                        );
                    }
                };
                if n == u32::MAX {
                    return invalid(pc, "STRDATA(One) missing destination variable");
                }
                let dst = self.var_ref(Arena::Stmt, n, pc)?;
                out.push(PendingStmt {
                    op: OP_STRDATA,
                    site: PendingSite::StrData { dst },
                });
            }
            other => {
                return unsupported(
                    pc,
                    format!(
                        "statement `{}` (tag {}) not mapped in M0 runtime: {other:?}",
                        sstr.get(st.code as usize).unwrap_or("<bad-name>"),
                        st.tag
                    ),
                );
            }
        }
        Ok(out)
    }

    /// ARRAYSHIFT/ARRAYREMOVE/ARRAYSORT 的目标与元数据必须同源：`dst` 由 `var_ref`
    /// 解析一次，长度/字符串标志从同一私有或全局绑定投影；仅接受 exec 可逐槽读写的
    /// 静态 Local/Global INT/STR 数组。动态索引、系统数组、FLOAT/REAL 与长度未知在装载期
    /// 显式拒绝，避免“长度/类型是 A、dst 是 B”或装载成功运行期才 fault。
    fn array_op_target(
        &mut self,
        dest_node: u32,
        pc: u32,
    ) -> Result<(VarRef, u32, bool), AdapterError> {
        let (name, has_indices) = match self.code.sarena.get(dest_node as usize) {
            Some(ExprNode::VarRef { name, indices, .. }) => (name.clone(), !indices.is_empty()),
            _ => return invalid(pc, "array operation target is not a variable reference"),
        };
        if has_indices {
            return unsupported(
                pc,
                format!("array operation on subscripted variable `{name}` is not represented by a base+len site"),
            );
        }
        let dst = self.var_ref(Arena::Stmt, dest_node, pc)?;
        let is_str = match dst {
            VarRef::LocalStr(_) | VarRef::GlobalStr(_) => true,
            VarRef::LocalInt(_) | VarRef::GlobalInt(_) => false,
            VarRef::LocalFloat(_) | VarRef::GlobalReal(_) => {
                return unsupported(
                    pc,
                    format!("array operation on FLOAT/REAL variable `{name}` is not integer/string array semantics"),
                )
            }
            other => {
                return unsupported(
                    pc,
                    format!("array operation on variable `{name}` resolved to unsupported storage {other:?}"),
                )
            }
        };
        let owner = self
            .code
            .pc_owner
            .get(pc as usize)
            .copied()
            .filter(|&o| o != u32::MAX);
        let (len, binding_is_str) = if let Some(b) =
            owner.and_then(|o| self.private_binding(o as usize, &name))
        {
            let b_str = matches!(b.slot, Some(PrivateSlot::LocalStr | PrivateSlot::GlobalStr));
            (b.len, b_str)
        } else if let Some(b) = self.plan.globals.lookup(&name) {
            (b.len, b.is_str)
        } else {
            return unsupported(
                pc,
                format!("array operation target `{name}` has no binding metadata (system/chara/dynamic array)"),
            );
        };
        if binding_is_str != is_str {
            return invalid(
                pc,
                format!("array operation target `{name}` metadata type mismatches resolved dst"),
            );
        }
        if len == 0 {
            return unsupported(
                pc,
                format!("array operation target `{name}` has zero/unknown length"),
            );
        }
        Ok((dst, len, is_str))
    }

    /// W28-L1：从单表达式参数（tag2 `One`，或 `ExprList`/`U32xN` 首项）降级一个表达式；
    /// 缺参 / `NONE_REF`(u32::MAX) 落 `NO_EXPR`。用于 PRINT_ABL/PALAM、SETBGMVOLUME、
    /// SKIPLOG、FORCEKANA、CALLTRAIN、REMOVEBGIMAGE、RETURNF/FORM 等单操作数族。
    fn lower_w19_one(&mut self, st: &Stmt, pc: u32) -> Result<ExprIdx, AdapterError> {
        let Some(arg) = st.arg.as_ref() else {
            return invalid(pc, "W19 single-operand statement missing argument record");
        };
        let node = match &arg.body {
            ArgBody::One(n) => *n,
            ArgBody::ExprList(v) => *v.first().ok_or_else(|| AdapterError::Invalid {
                pc,
                what: "W19 ExprList argument is empty".into(),
            })?,
            ArgBody::U32x2([n, _]) | ArgBody::U32x3([n, _, _]) => *n,
            other => {
                return invalid(
                    pc,
                    format!("W19 single-operand argument shape is invalid: {other:?}"),
                )
            }
        };
        if node == u32::MAX {
            Ok(NO_EXPR)
        } else {
            self.lower_expr(Arena::Stmt, node, pc)
        }
    }

    /// W28-L1：从 `ExprList`(tag3) / `U32x3`(tag16) / `U32x2`(tag27) / `One` 取前 `max` 个
    /// 表达式节点降级为 W19Long 的 a/b/c；缺项与 `NONE_REF` 落 `NO_EXPR`。
    /// 用于 BAR/BARL（U32x3）、SETBGIMAGE（ExprList 三参）。
    fn lower_w19_terms(
        &mut self,
        st: &Stmt,
        pc: u32,
        max: usize,
    ) -> Result<[ExprIdx; 3], AdapterError> {
        let mut out = [NO_EXPR; 3];
        let Some(arg) = st.arg.as_ref() else {
            return invalid(pc, "W19 multi-operand statement missing argument record");
        };
        let nodes: &[u32] = match &arg.body {
            ArgBody::ExprList(v) => v,
            ArgBody::U32x3(v) => v,
            ArgBody::U32x2(v) => v,
            ArgBody::One(n) => std::slice::from_ref(n),
            other => {
                return invalid(
                    pc,
                    format!("W19 multi-operand argument shape is invalid: {other:?}"),
                )
            }
        };
        if nodes.len() < max {
            return invalid(
                pc,
                format!(
                    "W19 multi-operand argument has {} nodes, needs {max}",
                    nodes.len()
                ),
            );
        }
        for (i, &n) in nodes.iter().take(max).enumerate() {
            if n != u32::MAX {
                out[i] = self.lower_expr(Arena::Stmt, n, pc)?;
            }
        }
        Ok(out)
    }

    /// PRINT_RECT / PRINT_SPACE 的 tag32 `Shape(Vec<(node,isPx)>)` 无损降级。
    ///
    /// 权威（Kotlin `ArgBuilders.kt:1583-1608`、`StatementExecutor.kt:3392-3406`）：
    /// - 语法槽位计 1 或 4；空槽位只参与计数、不进 `param`（故 `ArgBody::Shape` 只含实际项）；
    /// - 每项 `(num: Expr?, isPx: Boolean)`；执行时逐项 `(num?.getIntValue(ctx.eval) ?: 0L) to isPx`，
    ///   顺序与 `isPx` 原样转给 `graphics.printRect/printSpace`，**没有**「只取前三项」限制；
    /// - `NONE_REF` 项（手工/畸形 IR 可达）按 Kotlin 可空口径折成 0 值并保留 `isPx`。
    ///
    /// 载体复用 `Site::PrintImg`（`OP_W19_LONG` 既有分支）：三名字槽全 `NO_EXPR`，`parts` 首项
    /// 为 kind tag（`px` 位：0=RECT / 1=SPACE，低 31 位为任一条目 ExprIdx 以保证过
    /// `source.rs` 的 packed 校验；exec 不再次求值该 low 域），其余逐项 `(ExprIdx, isPx)`
    /// 经 `site_build` 压进共享 `w21l4_args` 侧表。正常 1/4 项形态仅多 1 个 u32 侧表槽，
    /// 不新增每语句 `Vec` 字段、不放大 `Site`（保持紧凑内联）。
    /// 空 `param`（如 `PRINT_RECT ,,,,` 四个空槽）仍写 tag 一条，保证与真实 `PRINT_IMG`
    /// （首 name 必选，无参时 parts 为空）可区分。
    fn lower_print_shape(
        &mut self,
        st: &Stmt,
        pc: u32,
        rect: bool,
    ) -> Result<PendingSite, AdapterError> {
        let Some(arg) = st.arg.as_ref() else {
            return invalid(pc, "PRINT shape statement missing argument record");
        };
        let ArgBody::Shape(terms) = &arg.body else {
            return invalid(
                pc,
                format!("shape argument is not ArgBody::Shape: {:?}", arg.body),
            );
        };
        // 侧表长度 Site::PrintImg.parts_len 是 u8；tag 占 1 槽。
        if terms.len() + 1 > u8::MAX as usize {
            return invalid(
                pc,
                format!(
                    "PRINT shape has {} terms; exceeds packed side-table capacity 254",
                    terms.len()
                ),
            );
        }
        let mut params: Vec<(ExprIdx, bool)> = Vec::with_capacity(terms.len());
        for &(node, is_px) in terms {
            let expr = if node == u32::MAX {
                // Kotlin `it.num?.getIntValue(ctx.eval) ?: 0L`：缺省项是 0 值参数，不是丢项。
                self.emit.b.int_const(0)
            } else {
                self.lower_expr(Arena::Stmt, node, pc)?
            };
            params.push((expr, is_px != 0));
        }
        // kind tag：RECT 走 px=0，SPACE 走 px=1；low31 借首项表达式下标（合法、免额外常量分配），
        // 空 param 时才落一个 int_const(0) 作合法占位下标（exec 只读高位）。
        let tag_expr = match params.first() {
            Some(&(expr, _)) => expr,
            None => self.emit.b.int_const(0),
        };
        let mut parts: Vec<(ExprIdx, bool)> = Vec::with_capacity(params.len() + 1);
        parts.push((tag_expr, !rect));
        parts.extend(params);
        Ok(PendingSite::PrintImg {
            name: NO_EXPR,
            name_b: NO_EXPR,
            name_m: NO_EXPR,
            parts,
        })
    }
}
