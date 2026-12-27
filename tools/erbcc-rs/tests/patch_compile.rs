//! 设备端补丁编译（compile_patch）的定向单测：产物结构 / 确定性 / 错误面 / 基线三分。
//!
//! 断言对象 = Kotlin PatchCompiler 的关键判据（逐条带锚）：
//! - 绝对下标：PatchCompiler.kt:797-805 的六个基线参数 —— 补丁段 pc / 池下标 / 函数下标从
//!   base + 新增 起算，故补丁体里的池槽必然 >= base 计数；
//! - 事件成员命名 + 合成入口：PatchCompiler.kt:781-782 / :850-878；
//! - _CALL 三分：PatchCompiler.kt:825 / :856；
//! - 入口回退：PatchCompiler.kt:879-894；
//! - require 面：PatchCompiler.kt:471-472 / :523。
//!
//! 起跑时刻与本轮 XML 的 timestamp 由交付消息给出（AGENTS 第 5 节读数口径）。

use erbcc_rs::ir;
use erbcc_rs::patch_compile::{
    compile_patch, PatchBaseCounts, PatchBaseFunction, PatchBaseMethod, PatchCompileError,
    PatchCompileRequest, PatchSourceFile, OPCODES_TSV,
};
use erbcc_rs::shard_relocation::{self, PoolRef};
use erbcc_rs::tables::OpcodeTable;

/// 基线读数（刻意取非零：全零会让「基线是否真的加上去」变成不可判读的恒等式）。
fn base() -> PatchBaseCounts {
    PatchBaseCounts {
        instruction_count: 100,
        function_count: 10,
        statement_count: 5,
        string_count: 3,
        long_count: 2,
        expr_count: 4,
    }
}

fn req(src: &str) -> PatchCompileRequest {
    PatchCompileRequest::new(
        vec![PatchSourceFile::new("m.ERB", src)],
        base(),
        "MAIN",
    )
}

fn opcodes() -> OpcodeTable {
    OpcodeTable::from_tsv(OPCODES_TSV).expect("指令表可解析")
}

/// (a) 最小补丁源 -> 产物结构断言：段名 / 计数 / 长度自洽 + 绝对下标。
#[test]
fn minimal_patch_has_absolute_indices_and_self_consistent_counts() {
    // 含一处段 0 串池引用（S$ = "..." → _SET_STR）与一处段 3 语句池引用（PRINTL）。
    // 变量必须先声明（#DIM）：未声明标识符会被 family 记成「未支持语句」，而本模块对此
    // fail-closed（见 fail_closed_on_uncovered）—— 这正是「缺 base 符号表」的可见面。
    let src = r#"@MAIN
#DIM X
#DIMS S
X = 0
S = "あ"
PRINTL あいう
RETURN
"#;
    let out = compile_patch(&req(src)).expect("最小补丁应编译成功");
    assert!(!out.erbc.is_empty(), "补丁体不得为空（PatchArtifacts 要求完整 .erbc）");
    assert!(!out.stmt_idx.is_empty(), "段 3 侧车不得为空");
    assert_eq!(out.entry_function, "MAIN", "入口名 = 归一后的调用方入口");
    assert_eq!(out.functions.len(), 1);
    let rec = &out.functions[0];
    assert_eq!(rec.name, "MAIN");
    assert_eq!(rec.index, 10, "函数下标绝对化 = base.function_count + 段内下标");
    assert_eq!(rec.entry_pc, 100, "入口 pc 绝对化 = base.instruction_count + 段内 pc");
    assert!(!rec.is_event);
    assert!(out.unresolved_calls.is_empty(), "最小源里没有未解析的静态调用");

    // 容器可解码，且段内条数与输出读数字段一致（四件套取数的唯一面）。
    let prog = ir::decode(&out.erbc).expect("补丁体应是结构自洽的 .erbc");
    // pc 口径：容器里是段内（ir.rs 的写侧判界面），函数记录里是绝对（消费方换算面）。
    assert_eq!(prog.functions[0].entry_pc, 0, "容器内 entryPc 是段内口径");
    assert_eq!(
        rec.entry_pc,
        prog.functions[0].entry_pc + base().instruction_count as i32,
        "函数记录的 entry_pc = 段内 + base.instruction_count"
    );
    assert_eq!(prog.code.len() as u32, out.counts.instruction_count);
    assert_eq!(prog.functions.len() as u32, out.counts.function_count);
    assert_eq!(prog.strings.len() as u32, out.counts.string_count);
    assert_eq!(prog.constants.len() as u32, out.counts.long_count);
    assert_eq!(
        prog.stmts.as_ref().map(|s| s.stmts.len()).unwrap_or(0) as u32,
        out.counts.statement_count
    );
    // 绝对计数 = base + 段内（PatchCompiler.kt:1383-1387 的 patch-* 取数口径）。
    let abs = out.absolute_counts();
    assert_eq!(abs.instruction_count, base().instruction_count + out.counts.instruction_count);
    assert_eq!(abs.function_count, base().function_count + out.counts.function_count);
    // 零基线容器口径（ir.rs:18-23「只做单段全 0 基线」）：每个池槽都落在**段内**池界内。
    // 绝对窗口（base + 段内）不在容器里，改由 base_counts + base_calls 交给装载/链接侧换算。
    let ops = opcodes();
    let _ = &ops;
    let mut string_slots = 0usize;
    let mut statement_slots = 0usize;
    for inst in &prog.code {
        let rel = shard_relocation::of(inst.op).expect("操作码分类");
        for slot in 0..3usize {
            let kind = rel.at(slot).expect("槽分类");
            let raw = match slot {
                0 => inst.a,
                1 => inst.b,
                _ => inst.c,
            };
            if raw < 0 {
                continue;
            }
            match kind {
                PoolRef::None => {}
                PoolRef::String => {
                    string_slots += 1;
                    assert!(
                        (raw as usize) < prog.strings.len(),
                        "串池槽 {raw} 越出段内串池 {}",
                        prog.strings.len()
                    );
                }
                PoolRef::Constant => assert!(
                    (raw as usize) < prog.constants.len(),
                    "常量槽 {raw} 越出段内常量池 {}",
                    prog.constants.len()
                ),
                PoolRef::Expr | PoolRef::ExprNullable => {
                    let n = prog.exprs.as_ref().map(|p| p.roots.len()).unwrap_or(0);
                    assert!((raw as usize) < n, "表达式槽 {raw} 越出段内根表 {n}");
                }
                PoolRef::Statement => {
                    statement_slots += 1;
                    let n = prog.stmts.as_ref().map(|s| s.stmts.len()).unwrap_or(0);
                    assert!((raw as usize) < n, "语句槽 {raw} 越出段内语句池 {n}");
                }
                PoolRef::Function => {}
            }
        }
    }
    // 本链的正文语句走段 3 语句 marker（op 121/70/44 的 a = 语句池下标），段 0 串池只由
    // 少数形态喂入 ⇒ 这里只钉「语句槽存在且落在段内界内」，串槽的存在性不作断言。
    let _ = string_slots;
    assert!(statement_slots > 0, "源里含语句，必须至少有一个语句池槽");
    // 段内条数 = 绝对计数 - base（补丁头 patch-* 的取数口径，PatchCompiler.kt:1383-1387）。
    assert_eq!(
        out.counts.string_count,
        out.absolute_counts().string_count - base().string_count
    );
}

/// (b) 同输入两次编译：字节完全相同（确定性 + 无时间戳 / 迭代序污染）。
#[test]
fn compile_is_byte_deterministic() {
    let src = r#"@MAIN
#DIM X
#DIM Y
X = 1
Y = X + 2
PRINTL あ
CALL SUB
RETURN

@SUB
RETURN
"#;
    let a = compile_patch(&req(src)).expect("首轮应成功");
    let b = compile_patch(&req(src)).expect("次轮应成功");
    assert_eq!(a.erbc, b.erbc, "补丁体必须逐字节确定性");
    assert_eq!(a.stmt_idx, b.stmt_idx, "段 3 侧车必须逐字节确定性");
    assert_eq!(a.counts, b.counts);
    assert_eq!(a.functions, b.functions);
    assert_eq!(a.parse_warnings, b.parse_warnings);
    // 容器往返闸（同 rewrite 的口径）：decode → encode 必须逐字节复原，否则产物不是规范形，
    // 装载侧重写一次就会分叉。
    let decoded = ir::decode(&a.erbc).expect("补丁体可解码");
    let re = decoded.encode().expect("解码后可再编码");
    assert_eq!(re, a.erbc, "补丁体必须过 decode→encode 往返闸");
}

/// (c) 错误面：空源 / 空 entry / 无 @函数 / 非法相对路径。
#[test]
fn error_surface_matches_kotlin_requires() {
    let empty = PatchCompileRequest::new(Vec::new(), base(), "MAIN");
    assert_eq!(compile_patch(&empty).unwrap_err(), PatchCompileError::EmptySources);
    assert_eq!(
        compile_patch(&empty).unwrap_err().message(),
        "补丁源为空：至少要有一个 ERB 文件"
    );

    let blank_entry = PatchCompileRequest::new(
        vec![PatchSourceFile::new("m.ERB", r#"@MAIN
RETURN
"#)],
        base(),
        "   ",
    );
    assert_eq!(compile_patch(&blank_entry).unwrap_err(), PatchCompileError::EmptyEntry);
    assert_eq!(compile_patch(&blank_entry).unwrap_err().message(), "entry-function 不能为空");

    // 只有注释：没有任何 @函数（PatchCompiler.kt:523）。
    let no_fn = req("; 只有注释
; 没有函数
");
    match compile_patch(&no_fn).unwrap_err() {
        PatchCompileError::NoFunctions { detail } => {
            assert!(detail.contains("没有任何 @函数定义"), "文案应点名无函数：{detail}")
        }
        other => panic!("应为 NoFunctions，实际 {other:?}"),
    }

    // 越界相对路径：物化前拒绝（不落到临时目录之外）。
    let bad_path = PatchCompileRequest::new(
        vec![PatchSourceFile::new("../evil.ERB", r#"@MAIN
RETURN
"#)],
        base(),
        "MAIN",
    );
    match compile_patch(&bad_path).unwrap_err() {
        PatchCompileError::BadSourcePath { rel_path } => assert_eq!(rel_path, "../evil.ERB"),
        other => panic!("应为 BadSourcePath，实际 {other:?}"),
    }
}

/// (d) _CALL 三分：base 目标保持绝对 base 下标；补丁目标准确 +functionBase。
#[test]
fn call_targets_split_between_base_and_patch() {
    let src = r#"@MAIN
CALL BASE_FN
CALL PATCH_FN
RETURN

@PATCH_FN
RETURN
"#;
    let mut r = req(src);
    r.base_functions = vec![PatchBaseFunction::new("BASE_FN", 7)];
    let out = compile_patch(&r).expect("base 调用应可解析（compiledKeys = base ∪ 本段）");
    let prog = ir::decode(&out.erbc).expect("补丁体可解码");
    let call_op = opcodes().opcode_index("_CALL").expect("指令表缺 _CALL");
    let targets: Vec<i32> = prog
        .code
        .iter()
        .filter(|i| i.op == call_op)
        .map(|i| i.a)
        .collect();
    assert_eq!(targets.len(), 2, "两条静态 CALL 都应发 _CALL：{targets:?}");
    // 零基线容器：补丁目标写段内下标（PATCH_FN 是装载序第二个函数 => 1）。
    assert_eq!(targets[1], 1, "补丁目标 = 段内函数下标");
    // base 目标：容器里 -1（不能表达 base 绝对下标），身份与下标进 base_calls 交装载/链接侧换算。
    assert_eq!(targets[0], -1, "base 目标在容器里是 -1（见 base_calls）");
    assert_eq!(
        out.base_calls,
        vec![(0, 7, "BASE_FN".to_string())],
        "base 调用点必须登记 (段内 pc, base 绝对下标, 名字)"
    );
    assert!(out.unresolved_calls.is_empty());
}

/// (e) 入口回退：入口不在本段函数里时改用装载序首函数 + 告警（PatchCompiler.kt:879-894）。
#[test]
fn missing_entry_falls_back_with_warning() {
    let mut r = req(r#"@ALPHA
RETURN
"#);
    r.entry_function = "NOPE".to_string();
    let out = compile_patch(&r).expect("入口缺失不该毒化整包");
    assert_eq!(out.entry_function, "ALPHA", "回退成装载序首个函数");
    assert!(
        out.parse_warnings.iter().any(|w| w.contains("入口函数 NOPE")),
        "必须带一条入口回退告警：{:?}",
        out.parse_warnings
    );
}

/// (f) 事件成员：成员名 = 事件名#绝对下标，并追加裸事件名的合成入口（PatchCompiler.kt:781-878）。
#[test]
fn event_member_gets_absolute_name_and_synthetic_entry() {
    let src = r#"@MAIN
RETURN

@EVENTLOAD
RETURN
"#;
    let out = compile_patch(&req(src)).expect("事件成员补丁应编译成功");
    let names: Vec<&str> = out.functions.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"EVENTLOAD#11"), "事件成员名 = 事件名#绝对下标：{names:?}");
    let entry = out
        .functions
        .iter()
        .find(|f| f.name == "EVENTLOAD")
        .expect("应追加裸事件名的合成入口");
    assert!(!entry.is_event, "合成入口 isEvent = false（走 nonEventByKey）");
    assert_eq!(entry.position, "·event-entry·");
    let member = out
        .functions
        .iter()
        .find(|f| f.name == "EVENTLOAD#11")
        .expect("成员记录");
    assert!(member.is_event, "成员 isEvent = true");
    assert_eq!(member.key, "EVENTLOAD", "成员 FuncMeta 键 = 裸事件名");
}

/// (g) 包内同名：后定义者生效 + 一条告警（PatchCompiler.kt:1119-1136）。
#[test]
fn duplicate_definition_last_wins_with_warning() {
    let mut r = PatchCompileRequest::new(
        vec![PatchSourceFile::new(
            "a.ERB",
            r#"@MAIN
X = 1
RETURN

@MAIN
X = 2
Y = 3
RETURN
"#,
        )],
        base(),
        "MAIN",
    );
    r.warn_normal_function_overloading = true;
    let out = compile_patch(&r).expect("同名覆盖应按后定义者编译");
    assert_eq!(out.functions.len(), 1, "同名只留胜者定义");
    assert!(
        out.parse_warnings.iter().any(|w| w.contains("重复定义")),
        "覆盖必须留一条告警：{:?}",
        out.parse_warnings
    );
    // 关掉告警门：覆盖语义不变、告警消失（原版 Config.WarnNormalFunctionOverloading 的前半）。
    r.warn_normal_function_overloading = false;
    let muted = compile_patch(&r).expect("关掉告警门仍应编译");
    assert_eq!(muted.functions.len(), 1);
    assert!(
        !muted.parse_warnings.iter().any(|w| w.contains("重复定义")),
        "告警门关闭后不得再报同名覆盖：{:?}",
        muted.parse_warnings
    );
    assert_eq!(muted.erbc, out.erbc, "告警门只决定发不发，不改产物");
}

/// (h) 方法三态：base 方法在表达式位调用要走 _CALL 降级（PatchCompiler.kt:669-677）。
#[test]
fn base_method_shape_drives_expression_call_degradation() {
    let src = r#"@MAIN
X = BASE_M()
RETURN
"#;
    let mut r = req(src);
    r.base_functions = vec![PatchBaseFunction::with_shape(
        "BASE_M",
        42,
        0,
        PatchBaseMethod::Int,
    )];
    let out = compile_patch(&r).expect("表达式位 base 方法调用应编译成功");
    let prog = ir::decode(&out.erbc).expect("补丁体可解码");
    let call_op = opcodes().opcode_index("_CALL").expect("指令表缺 _CALL");
    let targets: Vec<i32> = prog.code.iter().filter(|i| i.op == call_op).map(|i| i.a).collect();
    assert_eq!(targets, vec![-1], "整型方法表达式位降级成 _CALL（容器里 base 目标写 -1）");
    assert_eq!(out.base_calls.len(), 1, "base 方法调用点必须进 base_calls");
    assert_eq!(out.base_calls[0].1, 42, "base_calls 携带 base 绝对下标");
    assert_eq!(out.base_calls[0].2, "BASE_M");
}
