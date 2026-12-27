//! `BlockBuilder`：把语句池的一段记录（`program::Stmt`）织成块内扁平 IR。
//!
//! 粒度 = `block_stmts` 语句/块（`ProgramImage::build_block` 切段）。语句的类字段与
//! 参数记录逐词扁平化到 `Block.payload`，映射规则见各 `push_*` 函数注释；`Copy` 记录
//! `FlatStmt` 里的 `a/b/c` 存放最高频标量（取字段序前三个），其余顺序进 payload，保证
//! 解码端可按形状码逐词还原（见 `crates/rusera-vm-exec` 侧读取器；本 crate 另提供
//! `body_extra`/`arg_extra` 原样切片）。

use crate::block::*;
use crate::program::{Arg, ArgBody, CaseItem, Stmt, StmtBody};

/// 语句类字段标量解码辅助（供单测与 exec 读取）。
pub fn push_u64_words(out: &mut Vec<u32>, v: i64) {
    out.push(v as u32);
    out.push((v >> 32) as u32);
}

pub fn read_u64_words(w: &[u32], i: &mut usize) -> Option<i64> {
    let lo = *w.get(*i)?;
    let hi = *w.get(*i + 1)?;
    *i += 2;
    Some(((hi as u64) << 32 | lo as u64) as i64)
}

fn push_cases(out: &mut Vec<u32>, items: &[CaseItem]) {
    out.push(items.len() as u32);
    for c in items {
        out.push(c.kind as u32);
        out.push(c.left);
        out.push(c.right);
        out.push(c.op);
    }
}

fn encode_body(stmt: &Stmt, v: &mut Vec<u32>) -> (u8, u32, u32, u32) {
    match &stmt.body {
        StmtBody::NoFields => (body_kind::NO_FIELDS, 0, 0, 0),
        StmtBody::Print { arg_type, bits, flag } => {
            (body_kind::PRINT, *arg_type, *bits as u32, *flag as u32)
        }
        StmtBody::Assign { dest, op } => (body_kind::ASSIGN, *dest, *op, 0),
        StmtBody::One(x) => (body_kind::ONE, *x, 0, 0),
        StmtBody::If { cond, single } => (body_kind::IF, *cond, *single as u32, 0),
        StmtBody::Case(items) => {
                    push_cases(v, items);
            (body_kind::CASE, items.len() as u32, 0, 0)
        }
        StmtBody::Returns(list) => {
            v.reserve(list.len() + 1);
            v.push(list.len() as u32);
            v.extend_from_slice(list);
            (body_kind::RETURNS, list.len() as u32, 0, 0)
        }
        StmtBody::FuncLabel { name, strings, none } => {
            v.reserve(strings.len() + 2);
            v.push(strings.len() as u32);
            v.extend_from_slice(strings);
            v.push(*none as u32);
            (body_kind::FUNC_LABEL, *name, *none as u32, strings.len() as u32)
        }
        StmtBody::GotoLabel { name, none } => {
            (body_kind::GOTO_LABEL, *name, *none as u32, 0)
        }
        StmtBody::Sharp { keyword, values, name, is_string, none } => {
            v.reserve(values.len() * 2 + 4);
            v.push(values.len() as u32);
            for val in values {
                push_u64_words(v, *val);
            }
            v.push(*name);
            v.push(*is_string as u32);
            v.push(*none as u32);
            (body_kind::SHARP, *keyword, *name, *none as u32)
        }
    }
}

fn encode_arg(arg: Option<&Arg>, v: &mut Vec<u32>) -> (u8, u8, u8) {
    let Some(arg) = arg else {
        return (0, arg_body_kind::NONE, 0);
    };
    let mut flags = 0u8;
    if arg.is_const {
        flags |= 1;
    }
    if arg.konst.is_some() {
        flags |= 2;
    }
    if let Some((const_str, const_int)) = arg.konst {
        v.push(const_str);
        push_u64_words(v, const_int);
    }
    let body = match &arg.body {
        ArgBody::Void => {
            arg_body_kind::VOID
        }
        ArgBody::One(x) => {
            v.push(*x);
            arg_body_kind::ONE
        }
        ArgBody::ExprList(list) => {
            v.push(list.len() as u32);
            v.extend_from_slice(list);
            arg_body_kind::EXPR_LIST
        }
        ArgBody::Types(list) => {
            v.push(list.len() as u32);
            for (t, x) in list {
                v.push(*t as u32);
                v.push(*x);
            }
            arg_body_kind::TYPES
        }
        ArgBody::VarArray { name, array, tail } => {
            v.push(*name);
            v.push(array.len() as u32);
            v.extend(array.iter().map(|x| *x as u32));
            v.push(*tail);
            arg_body_kind::VAR_ARRAY
        }
        ArgBody::Bit { dest, exprs } => {
            v.push(*dest);
            v.push(exprs.len() as u32);
            v.extend_from_slice(exprs);
            arg_body_kind::BIT
        }
        ArgBody::Cases(items) => {
            push_cases(v, items);
            arg_body_kind::CASES
        }
        ArgBody::Ref { ref_name, src_name, src_term, by_name } => {
            v.push(*ref_name);
            v.push(*src_name);
            v.push(*src_term);
            v.push(*by_name as u32);
            arg_body_kind::REF
        }
        ArgBody::ArraySort { dest, sort, a, b } => {
            v.push(*dest);
            v.push(*sort as u32);
            v.push(*a);
            v.push(*b);
            arg_body_kind::ARRAY_SORT
        }
        ArgBody::Call { name, args, params } => {
            v.push(*name);
            v.push(args.len() as u32);
            v.extend_from_slice(args);
            v.push(params.len() as u32);
            v.extend_from_slice(params);
            arg_body_kind::CALL
        }
        ArgBody::DtColumn { dt, column, cols, exprs } => {
            v.push(*dt);
            v.push(*column);
            v.push(cols.len() as u32);
            v.extend(cols.iter().map(|c| *c as u32));
            v.push(exprs.len() as u32);
            v.extend_from_slice(exprs);
            arg_body_kind::DT_COLUMN
        }
        ArgBody::PrintImg { name, nameb, namem, parts } => {
            v.push(*name);
            v.push(*nameb);
            v.push(*namem);
            match parts {
                None => v.push(0),
                Some(list) => {
                    v.push(1);
                    v.push(list.len() as u32);
                    for (x, t) in list {
                        v.push(*x);
                        v.push(*t as u32);
                    }
                }
            }
            arg_body_kind::PRINT_IMG
        }
        ArgBody::Shape(list) => {
            v.push(list.len() as u32);
            for (x, t) in list {
                v.push(*x);
                v.push(*t as u32);
            }
            arg_body_kind::SHAPE
        }
        ArgBody::SaveVar { term, sav_mes, strings } => {
            v.push(*term);
            v.push(*sav_mes);
            v.push(strings.len() as u32);
            v.extend_from_slice(strings);
            arg_body_kind::SAVE_VAR
        }
        ArgBody::Set { dest, term, add_const } => {
            v.push(*dest);
            v.push(*term);
            v.push(*add_const as u32);
            arg_body_kind::SET
        }
        ArgBody::SetArray { dest, exprs, ints, strs } => {
            v.push(*dest);
            v.push(exprs.len() as u32);
            v.extend_from_slice(exprs);
            match ints {
                None => v.push(0),
                Some(list) => {
                    v.push(1);
                    v.push(list.len() as u32);
                    for x in list {
                        push_u64_words(v, *x);
                    }
                }
            }
            match strs {
                None => v.push(0),
                Some(list) => {
                    v.push(1);
                    v.push(list.len() as u32);
                    v.extend_from_slice(list);
                }
            }
            arg_body_kind::SET_ARRAY
        }
        ArgBody::SortChara { key, order } => {
            v.push(*key);
            v.push(*order as u32);
            arg_body_kind::SORT_CHARA
        }
        ArgBody::Times { dest, value } => {
            v.push(*dest);
            push_u64_words(v, *value);
            arg_body_kind::TIMES
        }
        ArgBody::HtmlLineEnd { term, line_end } => {
            v.push(*term);
            v.push(*line_end);
            arg_body_kind::HTML_LINE_END
        }
        ArgBody::U32x2(a) => {
            v.extend_from_slice(a);
            arg_body_kind::U32X2
        }
        ArgBody::U32x3(a) => {
            v.extend_from_slice(a);
            arg_body_kind::U32X3
        }
        ArgBody::U32x4(a) => {
            v.extend_from_slice(a);
            arg_body_kind::U32X4
        }
        ArgBody::U32x5(a) => {
            v.extend_from_slice(a);
            arg_body_kind::U32X5
        }
        ArgBody::U32x6(a) => {
            v.extend_from_slice(a);
            arg_body_kind::U32X6
        }
    };
    (arg.tag, body, flags)
}

/// 块构建器（无状态）。
pub struct BlockBuilder;

impl BlockBuilder {
    /// 构建 `block_id`，语句为 `stmts[i]` 对应全局 pc `first_pc + i`。
    pub fn build(block_id: u32, first_pc: u32, stmts: &[Stmt]) -> Block {
        let mut block = Block {
            block_id,
            first_pc,
            count: stmts.len() as u32,
            stmts: Vec::with_capacity(stmts.len()),
            payload: Vec::new(),
            nodes: Vec::new(),
            jumps: Vec::new(),
            bytes: 0,
        };
        for (i, st) in stmts.iter().enumerate() {
            let pc = first_pc + i as u32;
            let body_extra_start = block.payload.len() as u32;
            let (bk, a, b, c) = encode_body(st, &mut block.payload);
            let body_extra_len = (block.payload.len() as u32).saturating_sub(body_extra_start);
            let arg_extra_start = block.payload.len() as u32;
            let (arg_tag, arg_body, arg_flags) = encode_arg(st.arg.as_ref(), &mut block.payload);
            let arg_extra_len = (block.payload.len() as u32).saturating_sub(arg_extra_start);
            block.stmts.push(FlatStmt {
                pc,
                line: st.line,
                raw: st.raw,
                code: st.code,
                tag: st.tag,
                body_kind: bk,
                arg_tag,
                arg_body,
                arg_flags,
                a,
                b,
                c,
                body_extra_start,
                body_extra_len,
                arg_extra_start,
                arg_extra_len,
            });
        }
        block.jumps = pair_jumps(&block.stmts);
        block.refresh_bytes();
        block
    }
}

/// 块内结构性配对（M0 近似，逐 `StmtTag` 括号法）。
///
/// 支持：`IF(11)…ELSE_IF(12)…ELSE(13)…END_IF(14)`、`WHILE(23)…WEND(24)`、
/// `FOR(19)…NEXT(20)`、`REPEAT(21)…REND(22)`、`SELECT_CASE(15)…CASE(16)/CASE_ELSE(17)…END_SELECT(18)`。
/// 跨块未闭合的起括号记 `to_pc = NO_TARGET`（由更高层按函数范围配对；本构建器只做块内
/// 逐 StmtTag 配对，函数级跨块配对属装载/反编译层，不在此纯 IR 构建器内）。
/// 单行 `IF`（`StmtBody::If.single != 0`）不入栈。
#[derive(Clone, Copy)]
struct Frame {
    kind: u8,
    start: u32,
    last: u32,
}

fn close(stack: &mut Vec<Frame>, out: &mut Vec<JumpEntry>, kind: u8, close_pc: u32) {
    if matches!(stack.last(), Some(f) if f.kind == kind) {
        let f = stack.pop().unwrap();
        out.push(JumpEntry { from_pc: f.start, to_pc: close_pc, kind });
    }
}

fn pair_jumps(stmts: &[FlatStmt]) -> Vec<JumpEntry> {
    let mut stack: Vec<Frame> = Vec::new();
    let mut out: Vec<JumpEntry> = Vec::new();
    for s in stmts {
        use crate::tags::stmt as t;
        match s.tag {
            // IF / ELSE_IF / ELSE / END_IF
            t::IF => {
                if s.b == 0 {
                    stack.push(Frame { kind: jump_kind::IF_CHAIN, start: s.pc, last: s.pc });
                }
            }
            t::ELSE_IF | t::ELSE => {
                if let Some(top) = stack.last_mut() {
                    if top.kind == jump_kind::IF_CHAIN {
                        out.push(JumpEntry {
                            from_pc: top.last,
                            to_pc: s.pc,
                            kind: jump_kind::IF_CHAIN,
                        });
                        top.last = s.pc;
                    }
                }
            }
            t::END_IF => {
                if matches!(stack.last(), Some(f) if f.kind == jump_kind::IF_CHAIN) {
                    let f = stack.pop().unwrap();
                    out.push(JumpEntry { from_pc: f.last, to_pc: s.pc, kind: jump_kind::IF_CHAIN });
                }
            }
            t::WHILE => stack.push(Frame { kind: jump_kind::WHILE_WEND, start: s.pc, last: s.pc }),
            t::WEND => close(&mut stack, &mut out, jump_kind::WHILE_WEND, s.pc),
            t::FOR => stack.push(Frame { kind: jump_kind::FOR_NEXT, start: s.pc, last: s.pc }),
            t::NEXT => close(&mut stack, &mut out, jump_kind::FOR_NEXT, s.pc),
            t::REPEAT => stack.push(Frame { kind: jump_kind::REPEAT_REND, start: s.pc, last: s.pc }),
            t::REND => close(&mut stack, &mut out, jump_kind::REPEAT_REND, s.pc),
            t::SELECT_CASE => stack.push(Frame { kind: jump_kind::SWITCH_END, start: s.pc, last: s.pc }),
            t::CASE | t::CASE_ELSE => {
                if let Some(top) = stack.last_mut() {
                    if top.kind == jump_kind::SWITCH_END {
                        top.last = s.pc;
                    }
                }
            }
            t::END_SELECT => close(&mut stack, &mut out, jump_kind::SWITCH_END, s.pc),
            _ => {}
        }
    }
    for f in stack {
        out.push(JumpEntry { from_pc: f.last, to_pc: NO_TARGET, kind: f.kind });
    }
    out
}
