//! `变量与数组语句族`。
//!
//! 从 `Lower::lower_stmt` 的 `StmtBody::NoFields` 分派按职责机械迁出；
//! 每个臂的校验、错误文案、输出顺序与原实现逐字一致。helper 按值接管
//! `Vec<PendingStmt>`，仅移动三字头，不克隆、不装箱、不引入新分配。

use super::{expr_may_have_side_effect, NAMED_SYSTEM_DEFS_BY_UPPER};
use crate::checked_slot_add;
use crate::invalid;
use crate::unsupported;
use crate::AdapterError;
use crate::Arena;
use crate::ArgBody;
use crate::ExprIdx;
use crate::ExprNode;
use crate::Lower;
use crate::LowerSink;
use crate::PendingSite;
use crate::PendingStmt;
use crate::PrivateSlot;
use crate::SplitRec;
use crate::StrLookup;
use crate::VarRef;
use crate::VarSetRec;
use crate::VarType;
use crate::EXPR_MUL;
use crate::NO_EXPR;
use crate::OP_ARRAY_COPY;
use crate::OP_ARRAY_REMOVE;
use crate::OP_ARRAY_SHIFT;
use crate::OP_ARRAY_SORT;
use crate::OP_ASSIGN;
use crate::OP_BIT;
use crate::OP_CVARSET;
use crate::OP_SPLIT;
use crate::OP_SWAP;
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    #[inline]
    pub(super) fn handles_variable_ops(name: &str) -> bool {
        matches!(
            name,
            "TIMES"
                | "CVARSET"
                | "VARSET"
                | "SETBIT"
                | "CLEARBIT"
                | "INVERTBIT"
                | "SPLIT"
                | "ARRAYCOPY"
                | "ARRAYSHIFT"
                | "ARRAYREMOVE"
                | "SWAP"
                | "ARRAYSORT"
                | "VARI"
                | "VARS"
        )
    }

    /// `变量与数组语句族` 的唯一入口；调用方已用 `handles_variable_ops` 判定归属。
    #[inline]
    pub(super) fn lower_variable_ops(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        sstr: StrLookup<'_>,
        mut out: Vec<PendingStmt>,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        match name {
            // TIMES var, multiplier：整数变量乘双精度倍率，向零截断（C# `Instraction.Child.cs:1435-1460`；
            // Kotlin `StatementExecutor.kt:2371-2434` 默认 decimal 路；IR `ArgBody::Times`）。
            "TIMES" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "TIMES statement without argument record");
                };
                let ArgBody::Times { dest, value } = &arg.body else {
                    return unsupported(
                        pc,
                        format!("TIMES argument shape not supported: {:?}", arg.tag),
                    );
                };
                let dst = self.var_ref(Arena::Stmt, *dest, pc)?;
                let cur = self.lower_expr(Arena::Stmt, *dest, pc)?;
                let m = self.emit.b.float_const(f64::from_bits(*value as u64));
                let expr = self.emit.b.binary(EXPR_MUL, cur, m);
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            // CVARSET（Kotlin StatementExecutor.kt:2259-2333；C# FunctionIdentifier.cs:1671-1732）：
            // SP_CVAR_SET（tag 18，U32x5）= [dest 变量节点, 元素下标项, 写入值项, start 项, end 项]。
            // 载荷复用 VarSetRec：Sys 引用（一维时携带元素下标表达式）、rank=0/1、
            // term=值、start/end=角色区间、len=标量目标时求值并丢弃的下标项。
            "CVARSET" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "CVARSET statement without argument record");
                };
                if arg.tag != 18 {
                    return invalid(
                        pc,
                        format!("CVARSET argument tag {} (expected 18)", arg.tag),
                    );
                }
                let ArgBody::U32x5([dest, index, term, start, end]) = &arg.body else {
                    return unsupported(pc, "CVARSET argument shape is not U32x5");
                };
                let nodes: &'a [ExprNode] = self.code.sarena;
                let Some(ExprNode::VarRef {
                    name,
                    sub_key,
                    indices,
                    ..
                }) = nodes.get(*dest as usize)
                else {
                    return invalid(
                        pc,
                        format!("CVARSET destination node {dest} is not a variable reference"),
                    );
                };
                if let Some(sk) = sub_key {
                    return unsupported(
                        pc,
                        format!(
                            "CVARSET variable `{name}` sub-key `{sk}` not mapped in M0 runtime"
                        ),
                    );
                }
                let name = name.clone();
                let fixed_indices = indices.clone();
                // 原版 GetFixedVariableTerm 会求值固定下标；当前 Site 不携带该下标表达式，
                // 含潜在副作用的形态显式 Unsupported，纯读取才可安全不求值。
                if fixed_indices
                    .iter()
                    .any(|&fixed| expr_may_have_side_effect(self.code.sarena, fixed, 0))
                {
                    return unsupported(
                                pc,
                                "CVARSET fixed-index expression has side effects not represented by Site::CVarSet",
                            );
                }
                // 纯下标读取无副作用，可安全不求值。
                let _ = fixed_indices;
                // 常见大写系统名零分配命中；仅混合/小写拼写走大写键回退。
                let sys_def = NAMED_SYSTEM_DEFS_BY_UPPER
                    .get(&name)
                    .or_else(|| NAMED_SYSTEM_DEFS_BY_UPPER.get(&name.to_ascii_uppercase()));
                let Some(def) = sys_def else {
                    // ② 用户 CHARADATA 全局变量（`#DIM CHARADATA X[,n]`，如 EI_BASE /
                    // M_CFLAG / Setting_CFLAG / cMorningGreeting / 初期貞操）：系统变量表
                    // 没有，改查用户全局绑定。运行期批量写角色槽的 exec 分支见交付
                    // 「需组长接线」（expr.rs cvar_set 需补 GlobalInt/Str + 角色步长）。
                    let Some(b) = self.plan.globals.lookup(&name) else {
                        return unsupported(
                            pc,
                            format!(
                                "CVARSET target variable `{name}` cannot be resolved at pc {pc}"
                            ),
                        );
                    };
                    if !b.is_chara || b.unsupported.is_some() {
                        return unsupported(pc, format!("CVARSET target `{name}` is not a supported user CHARADATA global at pc {pc}"));
                    }
                    let has_element = !b.dims.is_empty();
                    let index_x = if *index == u32::MAX {
                        self.emit.b.int_const(0)
                    } else {
                        self.lower_expr(Arena::Stmt, *index, pc)?
                    };
                    let is_str = b.is_str;
                    let term_x = if *term == u32::MAX {
                        if is_str {
                            self.emit.b.str_const("")
                        } else {
                            self.emit.b.int_const(0)
                        }
                    } else {
                        self.lower_expr(Arena::Stmt, *term, pc)?
                    };
                    let start_x = if *start == u32::MAX {
                        NO_EXPR
                    } else {
                        self.lower_expr(Arena::Stmt, *start, pc)?
                    };
                    let end_x = if *end == u32::MAX {
                        NO_EXPR
                    } else {
                        self.lower_expr(Arena::Stmt, *end, pc)?
                    };
                    let slot_base = if is_str {
                        self.plan.global_str_base
                    } else {
                        self.plan.global_int_base
                    };
                    let base = checked_slot_add(slot_base, b.base, pc, "CVARSET global")?;
                    let dst = if is_str {
                        VarRef::GlobalStr(base)
                    } else {
                        VarRef::GlobalInt(base)
                    };
                    let name_sid = self.emit.b.push_string(&name);
                    let rec = self.emit.b.add_varset_rec(VarSetRec {
                        dst,
                        len: index_x,
                        rank: u8::from(has_element),
                        is_str,
                        term: term_x,
                        start: start_x,
                        end: end_x,
                        name_sid,
                    });
                    out.push(PendingStmt {
                        op: OP_CVARSET,
                        site: PendingSite::CVarSet { rec },
                    });
                    return Ok(out);
                };
                if !def.storage.is_chara() {
                    return invalid(
                        pc,
                        format!("CVARSET variable `{name}` is not a character variable"),
                    );
                }
                if def.rank > 1 {
                    return invalid(
                        pc,
                        format!(
                            "CVARSET variable `{name}` has rank {} (only 0/1 supported)",
                            def.rank
                        ),
                    );
                }
                let has_element = def.rank == 1;
                let index_x = if *index == u32::MAX {
                    self.emit.b.int_const(0)
                } else {
                    self.lower_expr(Arena::Stmt, *index, pc)?
                };
                let is_str = matches!(def.typ, VarType::Str);
                let term_x = if *term == u32::MAX {
                    if is_str {
                        self.emit.b.str_const("")
                    } else {
                        self.emit.b.int_const(0)
                    }
                } else {
                    self.lower_expr(Arena::Stmt, *term, pc)?
                };
                let start_x = if *start == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *start, pc)?
                };
                let end_x = if *end == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *end, pc)?
                };
                let sys_args: Vec<ExprIdx> = if has_element {
                    vec![index_x]
                } else {
                    Vec::new()
                };
                let sys_rec = self.emit.b.add_sys_ref(&name, &sys_args);
                let dst = if is_str {
                    VarRef::SysStr(sys_rec)
                } else {
                    VarRef::SysInt(sys_rec)
                };
                let name_sid = self.emit.b.push_string(&name);
                let rec = self.emit.b.add_varset_rec(VarSetRec {
                    dst,
                    len: if has_element { NO_EXPR } else { index_x },
                    rank: u8::from(has_element),
                    is_str,
                    term: term_x,
                    start: start_x,
                    end: end_x,
                    name_sid,
                });
                out.push(PendingStmt {
                    op: OP_CVARSET,
                    site: PendingSite::CVarSet { rec },
                });
            }
            // VARSET（Kotlin StatementExecutor.kt:2195-2240；C# FunctionIdentifier.cs:1625-1669）：
            // ArgTag::SP_VAR_SET（44，U32x4）= [dest 变量节点, 值项, start 项, end 项]，
            // 后三项可为 NONE_REF（u32::MAX）= 缺省（0/"" 与 0/长度）。
            "VARSET" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "VARSET statement without argument record");
                };
                let ArgBody::U32x4(idx) = &arg.body else {
                    return unsupported(
                        pc,
                        format!("VARSET argument shape not supported: {:?}", arg.tag),
                    );
                };
                let ps = self.varset_lower(Arena::Stmt, idx[0], idx[1], idx[2], idx[3], pc)?;
                out.push(ps);
            }
            // SETBIT/CLEARBIT/INVERTBIT（Kotlin StatementExecutor.kt:4516-4541；C# FunctionIdentifier.cs:731-760）：
            // ArgTag::BIT（7）= 目标变量引用节点 + 位号表达式列。erbc 语句池按源命令名各占一条
            // （st.code 指向串池里的 "SETBIT"/"CLEARBIT"/"INVERTBIT"）；st.tag 是 StmtTag 语句类标签
            // （INSTRUCTION=1，见 rusera-vm-ir/src/program.rs:613-620），并非 Kotlin OpcodeTable.kt:1220-1222
            // 里 StatementAlias 的 0/1/2 variant——那是 Kotlin 侧同 opcode(122) 别名表，不序列化进 erbc Stmt。
            // 故按命令名分派操作（Kotlin StatementExecutor.kt:4522-4526；C# FunctionIdentifier.cs:756）：
            // SETBIT→1 置位、CLEARBIT→0 清位、INVERTBIT→2 取反；每个位项拆成一条 OP_BIT 顺序执行。
            "SETBIT" | "CLEARBIT" | "INVERTBIT" => {
                let op = match name {
                    "SETBIT" => 1u8,
                    "CLEARBIT" => 0u8,
                    "INVERTBIT" => 2u8,
                    _ => unreachable!("outer arm guards the three BIT command names"),
                };
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "SETBIT statement without argument record");
                };
                if arg.tag != 7 {
                    return invalid(pc, format!("SETBIT argument tag {} (expected 7)", arg.tag));
                }
                let ArgBody::Bit { dest, exprs } = &arg.body else {
                    return invalid(pc, "SETBIT argument shape is not Bit");
                };
                if *dest == u32::MAX {
                    return unsupported(pc, "SETBIT target is NONE_REF");
                }
                let dst = self.var_ref(Arena::Stmt, *dest, pc)?;
                if exprs.is_empty() {
                    return unsupported(pc, "SETBIT has no bit terms");
                }
                for (i, &t) in exprs.iter().enumerate() {
                    if t == u32::MAX {
                        return unsupported(pc, "SETBIT bit term is NONE_REF");
                    }
                    let arg_no = u8::try_from(i + 2).map_err(|_| AdapterError::Invalid {
                        pc,
                        what: "SETBIT argument count overflow".into(),
                    })?;
                    let expr = self.lower_expr(Arena::Stmt, t, pc)?;
                    out.push(PendingStmt {
                        op: OP_BIT,
                        site: PendingSite::Bit {
                            dst,
                            op,
                            arg_no,
                            expr,
                        },
                    });
                }
            }
            // SPLIT（Kotlin StatementExecutor.kt:2471-2491 / :4764-4780；C# Process.cs:1561-1576）：
            // ArgTag::SP_SPLIT（39）= 目标串表达式 + 分隔串表达式 + 目标变量名（语句串池）
            // + 可选段数目标变量引用。目标名在装载期解析为帧/全局字符串数组起始槽。
            "SPLIT" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "SPLIT statement without argument record");
                };
                if arg.tag != 39 {
                    return invalid(pc, format!("SPLIT argument tag {} (expected 39)", arg.tag));
                }
                let ArgBody::U32x4([target, split, name_sid, num]) = &arg.body else {
                    return invalid(pc, "SPLIT argument shape is not U32x4");
                };
                if *target == u32::MAX || *split == u32::MAX {
                    return unsupported(pc, "SPLIT target/split string is omitted");
                }
                let target_expr = self.lower_expr(Arena::Stmt, *target, pc)?;
                let split_expr = self.lower_expr(Arena::Stmt, *split, pc)?;
                let dest_name =
                    sstr.get(*name_sid as usize)
                        .ok_or_else(|| AdapterError::Invalid {
                            pc,
                            what: format!("SPLIT dest name string index {name_sid} out of range"),
                        })?;
                let (num_kind, num_index) = if *num == u32::MAX {
                    (0xFFu8, 0u32)
                } else {
                    let nv = self.var_ref(Arena::Stmt, *num, pc)?;
                    (nv.kind(), nv.index())
                };
                let mut resolved: Option<(VarRef, u32)> = None;
                if dest_name.eq_ignore_ascii_case("LOCALS") {
                    resolved = Some((VarRef::LocalStr(0), u32::MAX));
                } else if dest_name.eq_ignore_ascii_case("ARGS") {
                    resolved = Some((VarRef::ArgStr(0), u32::MAX));
                } else if dest_name.eq_ignore_ascii_case("RESULTS") {
                    // RESULTS 是 SPLIT/STRDATA 的内置系统字符串数组
                    // （named_system_defs: Str / GStr1 / rank1；Kotlin
                    // StatementExecutor.kt:2471-2491 execSplitFlat）。
                    // SPLIT 把切分段顺序写入 RESULTS[0..n]；运行期槽容量由
                    // `str_slot_cap(SysStr)` 给出。exec h_split 需补 SysStr 臂
                    // （见交付「需组长接线」dispatch.rs hunk）。
                    let idx0 = self.emit.b.int_const(0);
                    let rec = self.emit.b.add_sys_ref("RESULTS", &[idx0]);
                    resolved = Some((VarRef::SysStr(rec), u32::MAX));
                }
                if resolved.is_none() {
                    let fi = self
                        .code
                        .pc_owner
                        .get(pc as usize)
                        .copied()
                        .filter(|&o| o != u32::MAX);
                    if let Some(f) = fi {
                        if let Some(m) = self.plan.private.by_func.get(f as usize) {
                            if let Some(b) = m.get(&dest_name.to_ascii_uppercase()) {
                                if let Some(reason) = &b.unsupported {
                                    return unsupported(
                                        pc,
                                        format!("SPLIT target `{dest_name}`: {reason}"),
                                    );
                                }
                                // W24-L1：REF 形参（`#DIMS REF`，无静态维，
                                // `dynamic_ref`）的实际容量由调用点绑定数组决定；
                                // 烤 u32::MAX 让 exec 运行期经 REF 别名取
                                // target_len。语义锚：C# Process.cs:1561-1574
                                // （SPLIT 按目标数组运行期 GetLength(0) 截断）、
                                // Kotlin StatementExecutor.kt:2483-2486
                                // （cap=ctx.variables.getLength(destVarName)）。
                                let cap = if b.dynamic_ref {
                                    u32::MAX
                                } else {
                                    // C# Process.cs:1561-1574 GetLength(0)：多维数组按第一维限长。
                                    b.dims.first().copied().unwrap_or(b.len).max(1)
                                };
                                match b.slot {
                                    Some(PrivateSlot::LocalStr) => {
                                        resolved = Some((VarRef::LocalStr(b.base), cap));
                                    }
                                    Some(PrivateSlot::GlobalStr) => {
                                        resolved = Some((VarRef::GlobalStr(b.base), cap));
                                    }
                                    _ => {
                                        return invalid(
                                                    pc,
                                                    format!("SPLIT target `{dest_name}` is not a string variable"),
                                                );
                                    }
                                }
                            }
                        }
                    }
                }
                if resolved.is_none() {
                    if let Some(b) = self.plan.globals.lookup(dest_name) {
                        if let Some(reason) = &b.unsupported {
                            return unsupported(
                                pc,
                                format!("SPLIT target `{dest_name}`: {reason}"),
                            );
                        }
                        if !b.is_str {
                            return invalid(
                                pc,
                                format!("SPLIT target `{dest_name}` is not a string variable"),
                            );
                        }
                        let base =
                            self.plan
                                .global_str_base
                                .checked_add(b.base)
                                .ok_or_else(|| AdapterError::Invalid {
                                    pc,
                                    what: "SPLIT target global slot overflow".into(),
                                })?;
                        let cap = b.dims.first().copied().unwrap_or(b.len).max(1);
                        resolved = Some((VarRef::GlobalStr(base), cap));
                    }
                }
                let Some((dst, cap)) = resolved else {
                    return unsupported(
                        pc,
                        format!("SPLIT target variable `{dest_name}` cannot be resolved"),
                    );
                };
                let rec = self.emit.b.add_split_rec(SplitRec {
                    target: target_expr,
                    split: split_expr,
                    num_kind,
                    num_index,
                    dst_kind: dst.kind(),
                    dst_index: dst.index(),
                    cap,
                });
                out.push(PendingStmt {
                    op: OP_SPLIT,
                    site: PendingSite::Split { rec },
                });
            }
            // ===== P0-4 数组语句族（C# Process.cs:1371-1395,1614-1772；Kotlin
            // StatementExecutor.kt:2177-2193,2494-2728）=====
            "ARRAYCOPY" => {
                // tag23 SP_COPY_ARRAY：[源名节点, 目标名节点]，均为表达式（StrLit/动态名）。
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "ARRAYCOPY statement without argument record");
                };
                let ArgBody::U32x2([src_node, dst_node]) = &arg.body else {
                    return unsupported(
                        pc,
                        format!("ARRAYCOPY argument shape not U32x2: {:?}", arg.body),
                    );
                };
                let src = self.lower_expr(Arena::Stmt, *src_node, pc)?;
                let dst = self.lower_expr(Arena::Stmt, *dst_node, pc)?;
                out.push(PendingStmt {
                    op: OP_ARRAY_COPY,
                    site: PendingSite::ArrayCopy { src, dst },
                });
            }
            "ARRAYSHIFT" => {
                // tag14 SP_ARRAY_SHIFT：[目标 VarRef, shift, fill, start, end]；end 缺省=u32::MAX。
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "ARRAYSHIFT statement without argument record");
                };
                let ArgBody::U32x5([dest_node, shift_node, fill_node, start_node, end_node]) =
                    &arg.body
                else {
                    return unsupported(
                        pc,
                        format!("ARRAYSHIFT argument shape not U32x5: {:?}", arg.body),
                    );
                };
                let (dst, len, is_str) = self.array_op_target(*dest_node, pc)?;
                let shift = self.lower_expr(Arena::Stmt, *shift_node, pc)?;
                let fill = if *fill_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *fill_node, pc)?
                };
                let start = self.lower_expr(Arena::Stmt, *start_node, pc)?;
                let end = if *end_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *end_node, pc)?
                };
                out.push(PendingStmt {
                    op: OP_ARRAY_SHIFT,
                    site: PendingSite::ArrayShift {
                        dst,
                        len,
                        is_str,
                        shift,
                        fill,
                        start,
                        end,
                    },
                });
            }
            "ARRAYREMOVE" => {
                // tag13 SP_ARRAY_CONTROL：[目标 VarRef, start, count]。
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "ARRAYREMOVE statement without argument record");
                };
                let ArgBody::U32x3([dest_node, start_node, count_node]) = &arg.body else {
                    return unsupported(
                        pc,
                        format!("ARRAYREMOVE argument shape not U32x3: {:?}", arg.body),
                    );
                };
                let (dst, len, is_str) = self.array_op_target(*dest_node, pc)?;
                let start = self.lower_expr(Arena::Stmt, *start_node, pc)?;
                let count = self.lower_expr(Arena::Stmt, *count_node, pc)?;
                out.push(PendingStmt {
                    op: OP_ARRAY_REMOVE,
                    site: PendingSite::ArrayRemove {
                        dst,
                        len,
                        is_str,
                        start,
                        count,
                    },
                });
            }
            "SWAP" => {
                // tag41 SP_SWAP_VAR：[a 元素 VarRef, b 元素 VarRef]。
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "SWAP statement without argument record");
                };
                let ArgBody::U32x2([a_node, b_node]) = &arg.body else {
                    return unsupported(
                        pc,
                        format!("SWAP argument shape not U32x2: {:?}", arg.body),
                    );
                };
                let a = self.var_ref(Arena::Stmt, *a_node, pc)?;
                let b = self.var_ref(Arena::Stmt, *b_node, pc)?;
                out.push(PendingStmt {
                    op: OP_SWAP,
                    site: PendingSite::Swap { a, b },
                });
            }
            "ARRAYSORT" => {
                // tag15 SP_ARRAY_SORT：{dest, sort(u8 1=升 2=降), a=start, b=end(缺省 NONE)}。
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "ARRAYSORT statement without argument record");
                };
                let ArgBody::ArraySort {
                    dest: dest_node,
                    sort,
                    a: start_node,
                    b: end_node,
                } = &arg.body
                else {
                    return unsupported(
                        pc,
                        format!("ARRAYSORT argument shape not ArraySort: {:?}", arg.body),
                    );
                };
                let (dst, len, is_str) = self.array_op_target(*dest_node, pc)?;
                let start = self.lower_expr(Arena::Stmt, *start_node, pc)?;
                let end = if *end_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *end_node, pc)?
                };
                out.push(PendingStmt {
                    op: OP_ARRAY_SORT,
                    site: PendingSite::ArraySort {
                        dst,
                        len,
                        is_str,
                        order: *sort,
                        start,
                        end,
                    },
                });
            }
            "VARI" | "VARS" => {
                // tag5/6 INT_ASIGN/STR_ASIGN：name 在语句串池；array 为长度列（执行层不消费）；
                // tail 为标量初值。C# FunctionIdentifier.cs:33-71 / Kotlin StatementExecutor.kt:1898-1936：
                // 仅标量私有变量（totalSize==1）写初值，数组/未绑定跳过（private_scalar 守卫）。
                let is_str = name == "VARS";
                if let Some(arg) = st.arg.as_ref() {
                    if let ArgBody::VarArray {
                        name: name_sid,
                        tail,
                        ..
                    } = &arg.body
                    {
                        if let Some(var_name) = sstr.get(*name_sid as usize) {
                            if let Some(dst) = self.private_scalar(var_name, pc)? {
                                let value = if *tail == u32::MAX {
                                    if is_str {
                                        self.emit.b.str_const("")
                                    } else {
                                        self.emit.b.int_const(0)
                                    }
                                } else {
                                    self.lower_expr(Arena::Stmt, *tail, pc)?
                                };
                                out.push(PendingStmt {
                                    op: OP_ASSIGN,
                                    site: PendingSite::Assign { dst, expr: value },
                                });
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(out)
    }
}
