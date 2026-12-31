//! 字节码反汇编器：指令流 → 规范文本（移植自 `core/code/Disassembler.kt:10-201`）。
//!
//! 与 Kotlin 版同口径：跳转一律显示为标签 `L<pc>`，函数入口显示为 `.func` 指示符，
//! 同一 entryPc 上的多条函数按声明序全打印，拖尾空函数在指令流之后补打。
//! 操作数形态逐条对齐 `Disassembler.format`（`code/Disassembler.kt:71-165`），
//! 新增栈码却忘了配形态时会落进 else 打成 `名字 a, b, c`，不静默丢操作数。

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use rusera_vm_ir::program::{FuncInfo, Program};
use rusera_vm_ir::slot_addr::SlotAddr;
use rusera_vm_tables::opcode;

/// `_CALL` b 操作数实参掩码（`OpcodeTable.kt:881-882`，去掉 try/jump/callf/strret/direct 位）。
const ARG_COUNT_MASK: u32 = 0x07FF_FFFF;
/// `_CALL` b bit28 = 字符串返回标志（`OpcodeTable.kt:859`）。
const STR_RET_FLAG: u32 = 0x1000_0000;
/// `_CALL` b bit30 = JUMP 尾跳标志（`OpcodeTable.kt:849`）。
const JUMP_FLAG: u32 = 0x4000_0000;
/// `_CALL` b bit31 = TRY 标志（`OpcodeTable.kt:846`）。
const TRY_FLAG: u32 = 0x8000_0000;

/// 反汇编整份程序。锚：`code/Disassembler.kt:12-57`。
pub fn disassemble(program: &Program<'_>) -> String {
    let count = program.instruction_count();
    let mut out = String::new();
    out.push_str("; disassembled, ");
    out.push_str(&count.to_string());
    out.push_str(" instructions\n");

    // 收集跳转目标（这些 pc 需要打标签）。锚：`code/Disassembler.kt:17-30`。
    let mut targets: HashSet<usize> = HashSet::new();
    for (pc, ins) in program.code.iter().enumerate() {
        let name = opcode_name(ins.op);
        let add = |off: i32| -> usize { (pc as i64 + 1 + off as i64) as usize };
        match name.as_ref() {
            "_JUMP" => {
                targets.insert(add(ins.a));
            }
            "_JUMP_IF_FALSE" | "_JUMP_IF_TRUE" => {
                targets.insert(add(ins.b));
            }
            // 条件位融合超指令：跳转偏移在 c，与 `_JUMP_IF_FALSE` 同口径。
            "_EVAL_INT_JZ" | "_LT_JZ" | "_GT_JZ" => {
                targets.insert(add(ins.c));
            }
            // 栈码组三条跳转：a 与 `_JUMP` 同口径（相对下一条指令的偏移）。
            "_STK_JZ_POP" | "_STK_JNZ_POP" | "_STK_JZ_KEEP" => {
                targets.insert(add(ins.a));
            }
            _ => {}
        }
    }

    // 同一 entryPc 上可挂多条函数：groupBy 保声明序，全打印（旧 HashMap 覆写会丢函数）。
    // 锚：`code/Disassembler.kt:40`。
    let mut funcs_at: HashMap<usize, Vec<&FuncInfo<'_>>> = HashMap::new();
    for f in &program.functions {
        funcs_at.entry(f.entry_pc as usize).or_default().push(f);
    }

    for pc in 0..count {
        if let Some(funcs) = funcs_at.get(&pc) {
            for f in funcs {
                append_func_header(&mut out, f);
            }
        }
        if targets.contains(&pc) {
            out.push('L');
            out.push_str(&pc.to_string());
            out.push_str(":\n");
        }
        out.push_str("    ");
        out.push_str(&format_instruction(program, pc));
        out.push('\n');
    }

    // 跳转目标恰为指令流末尾时没有 pc 命中它，补打在指令流之后；超过 count 的跳转
    // （VM 取指即越界）无法用标签表示，保持显式失败，不静默改写偏移。
    // 锚：`code/Disassembler.kt:51-55`。
    if targets.contains(&count) {
        out.push('L');
        out.push_str(&count.to_string());
        out.push_str(":\n");
    }
    for f in &program.functions {
        if f.entry_pc as usize >= count {
            append_func_header(&mut out, f);
        }
    }
    out
}

/// 函数头 + 函数内 `$标签` 表。锚：`code/Disassembler.kt:59-69`。
fn append_func_header(out: &mut String, f: &FuncInfo<'_>) {
    out.push_str("\n.func ");
    out.push_str(&f.name);
    out.push_str(" arity=");
    out.push_str(&f.arity.to_string());
    out.push_str(" slots=");
    out.push_str(&f.slot_count.to_string());
    out.push('\n');
    // `_JUMP_DYN` 的 a 是这张表的下标；不打印等于回编后跳到空表。
    for (name, pc) in &f.labels {
        out.push_str(".label ");
        out.push_str(&quote(name));
        out.push(' ');
        out.push_str(&pc.to_string());
        out.push('\n');
    }
}

/// 单条指令的规范文本。锚：`code/Disassembler.kt:71-165`。
fn format_instruction(program: &Program<'_>, pc: usize) -> String {
    let ins = &program.code[pc];
    let a = ins.a;
    let b = ins.b;
    let c = ins.c;
    let name = opcode_name(ins.op);
    let jump = |off: i32| format!("L{}", pc as i64 + 1 + off as i64);

    match name.as_ref() {
        "_NOP" | "_HALT" => name.into_owned(),

        "_SET_INT" => format!("{name} {}, {}", SlotAddr::format(a), const_at(program, b)),
        "_SET_STR" => format!("{name} {}, {}", SlotAddr::format(a), string_at(program, b)),

        "_MOV_INT" | "_MOV_STR" | "_NEG" | "_NOT" => {
            format!("{name} {}, {}", SlotAddr::format(a), SlotAddr::format(b))
        }

        "_ADD" | "_SUB" | "_MUL" | "_DIV" | "_MOD" | "_EQ" | "_NE" | "_LT" | "_LE" | "_GT"
        | "_GE" => format!(
            "{name} {}, {}, {}",
            SlotAddr::format(a),
            SlotAddr::format(b),
            SlotAddr::format(c)
        ),

        "_JUMP" => format!("{name} {}", jump(a)),

        "_JUMP_IF_FALSE" | "_JUMP_IF_TRUE" => {
            format!("{name} {}, {}", SlotAddr::format(a), jump(b))
        }

        "_CALL" => format_call(program, a, b, c),

        "_RET" => {
            if SlotAddr::is_none(a) {
                "_RET".to_string()
            } else {
                format!("_RET {}", SlotAddr::format(a))
            }
        }

        "_PRINT_INT" | "_PRINT_STR" => {
            let mut s = format!("{name} {}", SlotAddr::format(a));
            if b != 0 {
                s.push_str(&format!(", {b}"));
            }
            s
        }

        "_PRINT_LITERAL" => {
            let mut s = format!("{name} {}", string_at(program, a));
            if b != 0 {
                s.push_str(&format!(", {b}"));
            }
            s
        }

        "_EVAL_INT" | "_EVAL_STR" | "_EVAL_FLOAT" => {
            format!("{name} ${a}, {}", SlotAddr::format(b))
        }

        // 条件位融合超指令（MODERN-T1）：表达式 + 目标槽 + 跳转标签。
        "_EVAL_INT_JZ" => format!("{name} ${a}, {}, {}", SlotAddr::format(b), jump(c)),

        // 循环条件融合（247/248）：左槽、右槽、跳转标签。
        "_LT_JZ" | "_GT_JZ" => {
            format!(
                "{name} {}, {}, {}",
                SlotAddr::format(a),
                SlotAddr::format(b),
                jump(c)
            )
        }

        // 编译器扩展指令（198..201）：形态与 Assembler.emitExtension 逐字对应。
        "_CALL_BY_NAME" => format!(
            "{name} {}, {b}, {}",
            SlotAddr::format(a),
            SlotAddr::format(c)
        ),

        // 运行期字符串调用（245）：整串槽 + 标志位 + 返回/命中槽。
        "_CALL_STR" => format!(
            "{name} {}, {b}, {}",
            SlotAddr::format(a),
            SlotAddr::format(c)
        ),

        "_JUMP_BY_NAME" => {
            let mut s = format!("{name} {}, {b}", SlotAddr::format(a));
            if !SlotAddr::is_none(c) {
                s.push_str(&format!(", {}", SlotAddr::format(c)));
            }
            s
        }

        "_JUMP_DYN" => format!("{name} {a}"),

        "_RETS" => {
            if SlotAddr::is_none(a) {
                "_RETS".to_string()
            } else {
                format!("_RETS {}", SlotAddr::format(a))
            }
        }

        // 浮点返回追加段（244）：a = 表达式池下标，none = 无返回值（0.0）。
        "_RETF" => {
            if SlotAddr::is_none(a) {
                "_RETF".to_string()
            } else {
                format!("_RETF ${a}")
            }
        }

        // 栈码组（202..243）：形态与 Assembler.emitStack 逐字对应。
        "_STK_PUSH_IMM" => format!("{name} {}", const_at(program, a)),
        "_STK_PUSH_STR" => format!("{name} {}", string_at(program, a)),

        "_STK_PUSH_VAR_I" | "_STK_PUSH_VAR_S" | "_STK_STORE_VAR_I" | "_STK_STORE_VAR_S" => {
            format!("{name} {}, {b}", string_at(program, a))
        }

        "_STK_PLUS_VAR_I" => format!("{name} {}, {b}, {c}", string_at(program, a)),

        "_STK_JZ_POP" | "_STK_JNZ_POP" | "_STK_JZ_KEEP" => format!("{name} {}", jump(a)),

        "_STK_POP_SLOT_I" | "_STK_POP_SLOT_S" => format!("{name} {}", SlotAddr::format(a)),

        "_STK_DUP_I" | "_STK_DROP" | "_STK_DROP_S" | "_STK_ADD" | "_STK_SUB" | "_STK_MUL"
        | "_STK_DIV" | "_STK_MOD" | "_STK_NEG" | "_STK_BITAND" | "_STK_BITOR" | "_STK_BITXOR"
        | "_STK_SHL" | "_STK_SHR" | "_STK_BITNOT" | "_STK_EQ" | "_STK_NE" | "_STK_LT"
        | "_STK_LE" | "_STK_GT" | "_STK_GE" | "_STK_SEQ" | "_STK_SNE" | "_STK_SLT" | "_STK_SLE"
        | "_STK_SGT" | "_STK_SGE" | "_STK_CONCAT" | "_STK_SREPEAT" | "_STK_I2S" => {
            name.into_owned()
        }

        // ERB 语句：操作数语义未定（M2 第二批），原样打印三个字保证往返一致。
        _ => format!("{name} {a}, {b}, {c}"),
    }
}

/// 越界常量池下标在反汇编文本中保留为 `#<idx>`，不让畸形容器触发索引 panic。
fn const_at(program: &Program<'_>, idx: i32) -> String {
    usize::try_from(idx)
        .ok()
        .and_then(|i| program.constants.get(i))
        .map(i64::to_string)
        .unwrap_or_else(|| format!("#{idx}"))
}

/// 越界串池下标在反汇编文本中保留为 `#<idx>`，不让畸形容器触发索引 panic。
fn string_at(program: &Program<'_>, idx: i32) -> String {
    usize::try_from(idx)
        .ok()
        .and_then(|i| program.strings.get(i))
        .map(|s| quote(s))
        .unwrap_or_else(|| format!("#{idx}"))
}

/// `_CALL` 回印：b = 实参数 | 旗标位（strret/jump/try），实参拆出印、旗标按关键字后缀回印。
/// 锚：`code/Disassembler.kt:174-183`。
fn format_call(program: &Program<'_>, a: i32, b: i32, c: i32) -> String {
    // 函数表缺失时 Kotlin 打 `#a`（`code/Disassembler.kt:175`）。
    let fname = program
        .functions
        .get(a as usize)
        .map(|f| f.name.as_ref().to_string())
        .unwrap_or_else(|| format!("#{a}"));
    let argc = (b as u32 & ARG_COUNT_MASK) as i32;
    let mut suffix = String::new();
    if b as u32 & STR_RET_FLAG != 0 {
        suffix.push_str(", strret");
    }
    if b as u32 & JUMP_FLAG != 0 {
        suffix.push_str(", jump");
    }
    if b as u32 & TRY_FLAG != 0 {
        suffix.push_str(", try");
    }
    format!("_CALL {fname}, {argc}, {}{suffix}", SlotAddr::format(c))
}

/// 操作码名（表外回退 `<op:N>`，对齐 `Opcode.nameOf` 的 `"<op:$op>"`）。
/// 已知操作码借用静态表零分配；仅未知 opcode 才构造 owned 回退文本。
fn opcode_name(op: i32) -> Cow<'static, str> {
    opcode(op as u16)
        .map(|r| Cow::Borrowed(r.name))
        .unwrap_or_else(|| Cow::Owned(format!("<op:{op}>")))
}

/// 字符串字面量转义（`code/Disassembler.kt:185-200`）。
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_pool_indices_disassemble_without_panicking() {
        let imm = rusera_vm_tables::opcode_by_name("_STK_PUSH_IMM").expect("opcode");
        let prog = Program {
            version: 1,
            strings: Vec::new(),
            constants: Vec::new(),
            exprs: None,
            stmts: None,
            functions: Vec::new(),
            entry_function: 0,
            global_slots: 0,
            code: vec![rusera_vm_ir::program::Inst::new(imm as i32, -1, 0, 0)].into(),
            lines: None,
            call_args: Vec::new(),
        };
        let text = disassemble(&prog);
        assert!(text.contains("#-1"), "{text}");
        assert_eq!(const_at(&prog, 99), "#99");
        assert_eq!(string_at(&prog, -3), "#-3");
    }

    #[test]
    fn known_opcode_name_borrows_without_allocation_and_unknown_falls_back() {
        let imm = rusera_vm_tables::opcode_by_name("_STK_PUSH_IMM").expect("opcode");
        let known = opcode_name(imm as i32);
        assert!(
            matches!(known, Cow::Borrowed(_)),
            "known opcode must borrow static table"
        );
        assert_eq!(known.as_ref(), "_STK_PUSH_IMM");
        let unknown = opcode_name(-1);
        assert!(matches!(unknown, Cow::Owned(_)));
        assert_eq!(unknown.as_ref(), "<op:-1>");
    }
}
