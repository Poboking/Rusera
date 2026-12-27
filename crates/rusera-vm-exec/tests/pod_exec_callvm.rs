//! pod-exec-callvm 定向回归：调用/VM/派发簇剩余审查项（L30 + L33）。
//!
//! 只覆盖本簇拥有文件内可观测的行为契约：
//! - push_callee 实参绑定失败回收 Variables 预算；
//! - SKIPDISP / 等待态在失败或续跑边界上的状态复位；
//! - FONTSTYLE/REDRAW 非窄化与核心 call 入口不抹活帧；
//! - MesSkip 跳过 WAIT 扣预算、BEGIN 出口归还帧预算；
//! - 控制台块 CLEARLINE 归还记账、输入回显走同一记账+宿主转发漏斗；
//! - load_user_globals 越界计数、try_new_with_limit 构造期 OOM 报错、SAVEGLOBAL detail 留存；
//! - 未绑定 REF 走脚本级 CodeEE（非 Exec/InvalidOperand）。
#![forbid(unsafe_code)]

use std::sync::atomic::Ordering;

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FuncMeta, GlobalSave, KernelExec, ParamSlot, ParamTarget,
    ProgramBuilder, Site, WaitSpec, YieldKind, EXPR_AND, EXPR_EQ, NO_EXPR, OP_ASSERT, OP_ASSIGN,
    OP_BEGIN, OP_CALL, OP_CALL_BY_NAME, OP_CALL_TYPED, OP_CLEARLINE, OP_FONT_STYLE, OP_NOP,
    OP_PRINT, OP_REDRAW, OP_RETURN, OP_SAVE_GLOBAL, OP_SKIP_DISP, OP_WAIT_INPUT,
    SAVE_GLOBAL_ERROR_TEXT,
};
use rusera_vm_host::HostBundle;
use rusera_vm_ports::BudgetClass;
use rusera_vm_store::VariableStore;
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn simple_image() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(1, 1);
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(meta("MAIN", 0, 1));
    b
}

fn console_texts(exec: &mut KernelExec) -> Vec<String> {
    exec.console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == rusera_vm_exec::PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect()
}

/// L30-P2-1：push_callee 绑定失败（实参类型不符）不得泄漏已记的 Variables 预算。
#[test]
fn push_callee_bind_failure_releases_variables_budget() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let mut callee = meta("CALLEE", 0, 1);
    callee.local_int = 4;
    callee.arg_int = 1;
    callee.int_required = 1;
    b.add_func(callee);
    b.set_func_params(
        0,
        vec![ParamSlot {
            target: ParamTarget::ArgInt(0),
            is_str: false,
            is_ref: false,
            ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(0, vec![None]);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let variables = BudgetClass::Variables.index();
    assert_eq!(exec.stats().class_committed[variables], 0);

    let err = exec
        .call_with_args(
            "CALLEE",
            &[Value::Str(ErbStr::from_str("not-an-int"))],
            1_000,
            0,
        )
        .expect_err("str actual for int formal must fail binding");
    assert!(
        matches!(err, CallError::Erb(ErbError::Exec { kind: ExecErrorKind::InvalidOperand, .. })),
        "binding type error should surface as InvalidOperand, got {err:?}"
    );
    assert_eq!(
        exec.stats().class_committed[variables],
        0,
        "failed bind must release Variables charge (8*(local_int+arg_int)=40B) — no frame may be orphaned"
    );
    assert_eq!(exec.call_depth(), 0, "fail() must clear every frame");
}

/// L30-P2-3：SKIPDISP 段中出错后，下一次顶层调用不得继承 skip_print 而吞掉输出。
#[test]
fn skip_print_resets_after_failed_call() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let one = b.int_const(1);
    b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
    let zero = b.int_const(0);
    b.add_stmt(OP_ASSERT, Site::Assert { cond: zero });
    let none = NO_EXPR;
    b.add_stmt(OP_RETURN, Site::Return { expr: none });
    let second_entry = b.stmt_count();
    let form = b.literal_form("after-failure");
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    let none2 = NO_EXPR;
    b.add_stmt(OP_RETURN, Site::Return { expr: none2 });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, second_entry));
    b.add_func(meta("SECOND", second_entry, end));

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 1_000, 0)
        .expect_err("ASSERT 0 inside SKIPDISP must fail");
    assert!(matches!(err, CallError::Erb(ErbError::Code { .. })), "got {err:?}");
    assert!(!exec.skip_print_state(), "fail() must reset skip_print");

    exec.call_function("SECOND", 1_000, 0)
        .expect("next call after failure must run");
    assert_eq!(
        console_texts(&mut exec),
        vec!["ASSERT的参数为0".to_string(), "after-failure".to_string()],
        "next call output must not be swallowed by stale SKIPDISP"
    );
}

/// L30-P2-6：call_function 解析失败（NoSuchFunction）不得清掉刚被 Abort 保留的活动帧。
#[test]
fn no_such_function_preserves_aborted_call_state() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_stmt(OP_NOP, Site::None);
    let seven = b.int_const(7);
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());

    // max=0 只压帧不执行，运行态仍持有 MAIN 帧；再 Abort 保留调用栈。
    let out = exec.call_function("MAIN", 0, 0).expect("zero budget call");
    assert!(matches!(out.kind, YieldKind::BudgetExhausted { .. }));
    exec.abort_flag().store(true, Ordering::Relaxed);
    let aborted = exec.step(10, 0).expect("abort is a yield, not call failure");
    assert_eq!(aborted.kind, YieldKind::Aborted);
    assert_eq!(exec.call_depth(), 1, "abort preserves stack");

    let err = exec
        .call_function("NO_SUCH_FN", 10, 0)
        .expect_err("unknown function must return NoSuchFunction");
    assert!(matches!(err, CallError::NoSuchFunction(_)), "got {err:?}");
    assert_eq!(
        exec.call_depth(),
        1,
        "NoSuchFunction must not reset/clear the preserved call frame"
    );

    // 复位 abort 标志后仍可继续执行被保留的帧并拿到 RETURN 值。
    exec.abort_flag().store(false, Ordering::Relaxed);
    exec.reset_call_state();
    let out = exec.call_function("MAIN", 10, 0).expect("replay clean image");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
}

/// L30-P2-4：FONTSTYLE mode 0 对 i32 越界显式报错；REDRAW 原样保存 i64 不窄化。
#[test]
fn redraw_keeps_i64_and_fontstyle_rejects_i32_overflow() {
    let big = i64::from(i32::MAX) + 1;

    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let expr = b.int_const(big);
    b.add_stmt(OP_REDRAW, Site::Redraw { expr });
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid redraw image"), ExecConfig::default());
    exec.call_function("MAIN", 100, 0).expect("REDRAW accepts full i64");
    assert_eq!(exec.console_redraw(), big, "REDRAW must not truncate through i32");

    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let expr = b.int_const(big);
    b.add_stmt(OP_FONT_STYLE, Site::FontStyle { mode: 0, expr });
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid fontstyle image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 100, 0)
        .expect_err("FONTSTYLE out of i32 range must fail explicitly");
    assert!(
        matches!(err.erb(), Some(ErbError::Exec { kind: ExecErrorKind::InvalidOperand, .. })),
        "got {err:?}"
    );
    assert_eq!(exec.console_font_style(), 0, "failed assignment keeps prior style");
}

/// L33-P2-5：MesSkip 跳过 WAIT_INPUT 的分支仍扣预算；step(1) 只执行 1 条语句。
#[test]
fn mes_skip_wait_still_consumes_statement_budget() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, WaitSpec::EnterKey { stop_mes_skip: false });
    let seven = b.int_const(7);
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_mes_skip(true);

    let first = exec.call_function("MAIN", 1, 0).expect("budget step");
    match first.kind {
        YieldKind::BudgetExhausted { executed } => {
            assert_eq!(executed, 1, "skipped WAIT must consume the single budget unit");
        }
        other => panic!("expected BudgetExhausted after one skipped WAIT, got {other:?}"),
    }
    let second = exec.step(10, 0).expect("resume next statement");
    assert!(
        matches!(second.kind, YieldKind::Returned { has_value: true, int: 7, .. }),
        "RETURN must execute on the next budget slice, got {:?}",
        second.kind
    );
}

/// L33-P2-6：BEGIN 出口清帧前释放帧 charged_vars，Variables 预算归零。
#[test]
fn begin_exit_releases_frame_variables_budget() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let name = b.str_const("FIRST");
    b.add_stmt(OP_BEGIN, Site::Begin { expr: name });
    let none = NO_EXPR;
    b.add_stmt(OP_RETURN, Site::Return { expr: none });
    let mut main = meta("MAIN", 0, 2);
    main.local_int = 8;
    b.add_func(main);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let variables = BudgetClass::Variables.index();
    let baseline = exec.stats().class_committed[variables];
    assert_eq!(baseline, 8, "baseline Variables charge is the one global INT slot");

    let out = exec.call_function("MAIN", 100, 0).expect("BEGIN exits cleanly");
    assert!(matches!(out.kind, YieldKind::Returned { has_value: false, .. }), "{:?}", out.kind);
    assert_eq!(
        exec.take_begin_request().map(|s| s.to_string()),
        Some("FIRST".to_string())
    );
    assert_eq!(
        exec.stats().class_committed[variables],
        baseline,
        "BEGIN must release the caller frame's 8*8=64B Variables charge (leaving only globals)"
    );
    assert_eq!(exec.call_depth(), 0);
}

/// L33-P2-7：CLEARLINE 删除控制台块时归还 Console 类记账。
#[test]
fn clearline_releases_console_chunk_budget() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    for text in ["a", "b"] {
        let form = b.literal_form(text);
        b.add_stmt(
            OP_PRINT,
            Site::Print {
                form,
                newline: true,
                wait: false,
            },
        );
    }
    let one = b.int_const(1);
    b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: one });
    let none = NO_EXPR;
    b.add_stmt(OP_RETURN, Site::Return { expr: none });
    b.add_func(meta("MAIN", 0, 4));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let console = BudgetClass::Console.index();
    let chunk = std::mem::size_of::<rusera_vm_exec::ConsoleChunk>() as u64;

    exec.call_function("MAIN", 1_000, 0).expect("print + clearline");
    let delta = exec.console_delta(0);
    assert_eq!(delta.chunks.len(), 2, "CLEARLINE 1 leaves only line a (Text+Newline)");
    assert_eq!(
        exec.stats().class_committed[console],
        2 * chunk,
        "four charged chunks minus cleared two chunks must leave 2*size_of::<ConsoleChunk>()"
    );
}

/// L33-P2-8：输入回显计 Console 预算并转发注入的 HostConsole 行缓冲。
#[test]
fn echo_input_line_is_charged_and_forwarded_to_host_console() {
    let img = simple_image().finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let console = BudgetClass::Console.index();
    let chunk = std::mem::size_of::<rusera_vm_exec::ConsoleChunk>() as u64;

    exec.echo_host_input_line("echo-line");
    let delta = exec.console_delta(0);
    assert_eq!(delta.chunks.len(), 2, "echo emits Text + Newline chunks");
    assert_eq!(exec.stats().class_committed[console], 2 * chunk, "echo chunks are budgeted");
    let host = exec.host().expect("host injected");
    let texts = host.console().line_sink().tail_text(16);
    assert!(
        texts.iter().any(|t| t.contains("echo-line")),
        "host LineBufferConsole must receive echo, got {texts:?}"
    );
}

/// L33-P2-11：load_user_globals / _units 对越界槽返回跳过计数而非静默丢弃。
#[test]
fn load_user_globals_reports_out_of_range_slots() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 2);
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(meta("MAIN", 0, 1));
    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());

    let (skipped_i, skipped_s) = exec.load_user_globals(
        &[(0, 11), (5, 99)],
        &[(1, "kept".to_string()), (7, "dropped".to_string())],
    );
    assert_eq!((skipped_i, skipped_s), (1, 1));
    assert_eq!(exec.global_int(0), Some(11));
    assert_eq!(exec.global_str(1).map(|s| s.to_string()).as_deref(), Some("kept"));

    let (skipped_i, skipped_s) =
        exec.load_user_globals_units(&[(1, 22), (9, 1)], &[(0, "ok".encode_utf16().collect())]);
    assert_eq!((skipped_i, skipped_s), (1, 0));
    assert_eq!(exec.global_int(1), Some(22));
    assert_eq!(exec.global_str(0).map(|s| s.to_string()).as_deref(), Some("ok"));
}

/// L33-P2-16：构造期全局变量记账 OOM 有显式错误通道 try_new_with_limit。
#[test]
fn try_new_with_limit_reports_construction_oom() {
    let build = || {
        let mut b = ProgramBuilder::new();
        b.globals(8, 0); // gbytes = 64
        let zero = b.int_const(0);
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        b.add_func(meta("MAIN", 0, 1));
        b.finish().expect("valid image")
    };
    let err = match KernelExec::try_new_with_limit(build(), ExecConfig::default(), 8) {
        Ok(_) => panic!("64B globals with 8B heap limit must fail construction"),
        Err(e) => e,
    };
    assert!(
        matches!(err, ErbError::Exec { kind: ExecErrorKind::OutOfMemory, .. }),
        "expected OutOfMemory error, got {err:?}"
    );
    let ok = KernelExec::try_new_with_limit(build(), ExecConfig::default(), 1_024);
    assert!(ok.is_ok(), "sufficient heap limit constructs cleanly: {:?}", ok.err());
}

struct FailingGlobalSave;
impl GlobalSave for FailingGlobalSave {
    fn save_global(&mut self, _store: &VariableStore) -> Result<(), String> {
        Err("disk full".to_string())
    }
    fn load_global(&mut self, _store: &mut VariableStore) -> bool {
        false
    }
}

/// L33-P2-10：SAVEGLOBAL 保留 C# 固定文案，同时宿主 detail 不吞（可查询）。
#[test]
fn saveglobal_keeps_lang_text_and_surfaces_hook_detail() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_stmt(OP_SAVE_GLOBAL, Site::SaveGlobal);
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_global_save(Some(Box::new(FailingGlobalSave)));

    let err = exec.call_function("MAIN", 100, 0).expect_err("SAVEGLOBAL must fail");
    match err.erb() {
        Some(ErbError::Code { message, .. }) => {
            assert_eq!(message.to_string(), SAVE_GLOBAL_ERROR_TEXT)
        }
        other => panic!("expected CodeEE(Lang), got {other:?}"),
    }
    assert_eq!(exec.global_save_error_detail(), Some("disk full"));
}

/// L33-P3-8：输入等待态调用 resume 被拒绝，不静默丢弃输入等待。
#[test]
fn resume_rejects_pending_input_wait() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, WaitSpec::AnyKey);
    let none = NO_EXPR;
    b.add_stmt(OP_RETURN, Site::Return { expr: none });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("enters wait");
    assert!(matches!(out.kind, YieldKind::BudgetExhausted { .. }), "{:?}", out.kind);
    assert_eq!(exec.awaiting(), Some(rusera_vm_exec::Awaiting::Input));

    // L30-P4-6：运行中且正在等待输入时，入口给出可区分的错误提示（不是泛化 InCall）。
    let entry_err = exec
        .call_function("MAIN", 100, 0)
        .expect_err("call entry while awaiting input must be rejected");
    let entry_text = entry_err.to_string();
    assert!(
        entry_text.contains("awaiting input"),
        "call entry error must distinguish awaiting-input: {entry_text}"
    );

    let err = exec.resume(100, 0).expect_err("resume must not discard input wait");
    let text = err.to_string();
    assert!(text.contains("resume cannot discard pending input wait"), "got {text}");
    assert_eq!(exec.awaiting(), Some(rusera_vm_exec::Awaiting::Input));
}

/// L33-P3-9：未绑定 REF 读写走脚本级 CodeEE + 单语中文文案（不再拼日文）。
#[test]
fn unbound_ref_read_is_code_error_with_single_language_message() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let e = b.var_expr(rusera_vm_exec::VarRef::UnboundRef);
    b.add_stmt(OP_RETURN, Site::Return { expr: e });
    b.add_func(meta("MAIN", 0, 1));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 100, 0)
        .expect_err("unbound REF read must fault");
    match err.erb() {
        Some(ErbError::Code { message, .. }) => {
            let text = message.to_string();
            assert!(text.contains("EmptyRefVar"), "got {text}");
            assert!(text.contains("未绑定"), "got {text}");
            assert!(!text.contains("参照型変数"), "message must be single-language: {text}");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
    let named = rusera_vm_exec::format_empty_ref_message(Some("MAIN"), Some("飞头"));
    assert!(named.contains("引用类型变量\"飞头\"缺少引用对象（EmptyRefVar）"), "{named}");
    assert!(!named.contains("参照型変数"), "{named}");
}

/// L30-P3-4：普通 `OP_CALL`（push_callee 按值通路）与 typed 通路共用形参目标校验/转换，
/// 具名私有 int/str 槽按位落值，int→str 自动 TOSTR（"99"），返回值回写 dst。
#[test]
fn plain_call_opcode_binds_private_params_via_shared_path() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let arg0 = b.int_const(41);
    let arg1 = b.int_const(99);
    assert_eq!(arg1, arg0 + 1, "eval_args 要求实参表达式连续");
    b.add_stmt(
        OP_CALL,
        Site::Call {
            callee: 1,
            arg_start: arg0 as u16,
            arg_len: 2,
            dst: 0,
        },
    );
    let main_l0 = b.var_expr(rusera_vm_exec::VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_l0 });

    let local_i = b.var_expr(rusera_vm_exec::VarRef::LocalInt(0));
    let expect_i = b.int_const(41);
    let int_ok = b.binary(EXPR_EQ, local_i, expect_i);
    let local_s = b.var_expr(rusera_vm_exec::VarRef::LocalStr(0));
    let expect_s = b.str_const("99");
    let str_ok = b.binary(EXPR_EQ, local_s, expect_s);
    let both = b.binary(EXPR_AND, int_ok, str_ok);
    b.add_stmt(OP_RETURN, Site::Return { expr: both });

    let mut main = meta("MAIN", 0, 2);
    main.local_int = 1;
    b.add_func(main);
    let mut callee = meta("CALLEE", 2, 3);
    callee.local_int = 1;
    callee.local_str = 1;
    b.add_func(callee);
    b.set_func_params(
        1,
        vec![
            ParamSlot {
                target: ParamTarget::Var(rusera_vm_exec::VarRef::LocalInt(0)),
                is_str: false,
                is_ref: false,
                ref_scalar: false,
            },
            ParamSlot {
                target: ParamTarget::Var(rusera_vm_exec::VarRef::LocalStr(0)),
                is_str: true,
                is_ref: false,
                ref_scalar: false,
            },
        ],
    );
    b.set_func_param_defaults(1, vec![None, None]);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("plain CALL with params");
    match out.kind {
        YieldKind::Returned { has_value: true, int: 1 } => {}
        other => panic!("plain CALL param binding mismatch: {other:?}"),
    }
    assert_eq!(exec.stats().calls, 2);
    assert_eq!(exec.stats().returns, 2);
}

/// L30-P3-4：嵌套无值 RETURN（`write_return_value(None)`）不得覆盖已写入的调用者
/// 返回槽；调用者 local[0] 预置 7，经 void callee 后仍为 7。
#[test]
fn void_nested_return_preserves_caller_result_slot() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let seven = b.int_const(7);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: rusera_vm_exec::VarRef::LocalInt(0),
            expr: seven,
        },
    );
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: NO_EXPR,
        present: false,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 0,
            dst: 0,
            ret_str: false,
        },
    );
    let main_l0 = b.var_expr(rusera_vm_exec::VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_l0 });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

    let mut main = meta("MAIN", 0, 3);
    main.local_int = 1;
    b.add_func(main);
    b.add_func(meta("VOIDERC", 3, 4));

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("void nested call");
    match out.kind {
        YieldKind::Returned { has_value: true, int: 7 } => {}
        other => panic!("void return must leave caller dst untouched: {other:?}"),
    }
}

/// L30-P3-4：`OP_CALL_TYPED` 与 `_CALL_BY_NAME` 共用唯一 `eval_call_arg_bindings`
/// 规格求值器——同一形态的一个实参分别按 17/23 绑定到 callee 私有形参并回传。
#[test]
fn call_typed_and_call_by_name_share_arg_spec_reads() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let v17 = b.int_const(17);
    let v23 = b.int_const(23);
    let spec_typed = b.add_call_arg_spec(CallArgSpec {
        expr: v17,
        present: true,
    });
    let spec_by_name = b.add_call_arg_spec(CallArgSpec {
        expr: v23,
        present: true,
    });
    let name_expr = b.str_const("CALLEE");
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec_typed,
            spec_len: 1,
            dst: 0,
            ret_str: false,
        },
    );
    b.add_stmt(
        OP_CALL_BY_NAME,
        Site::CallByName {
            name: name_expr,
            spec_start: spec_by_name,
            spec_len: 1,
            dst: 1,
            ret_str: false,
            is_try: false,
            is_callf: false,
            is_jump: false,
        },
    );
    let r0 = b.var_expr(rusera_vm_exec::VarRef::LocalInt(0));
    let lit17 = b.int_const(17);
    let r1 = b.var_expr(rusera_vm_exec::VarRef::LocalInt(1));
    let lit23 = b.int_const(23);
    let eq0 = b.binary(EXPR_EQ, r0, lit17);
    let eq1 = b.binary(EXPR_EQ, r1, lit23);
    let both = b.binary(EXPR_AND, eq0, eq1);
    b.add_stmt(OP_RETURN, Site::Return { expr: both });

    let callee_arg = b.var_expr(rusera_vm_exec::VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: callee_arg });

    let mut main = meta("MAIN", 0, 3);
    main.local_int = 2;
    b.add_func(main);
    let mut callee = meta("CALLEE", 3, 4);
    callee.local_int = 1;
    b.add_func(callee);
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(rusera_vm_exec::VarRef::LocalInt(0)),
            is_str: false,
            is_ref: false,
            ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 100, 0)
        .expect("typed + call-by-name arg specs");
    match out.kind {
        YieldKind::Returned { has_value: true, int: 1 } => {}
        other => panic!("typed/by-name arg spec bindings differ: {other:?}"),
    }
    assert_eq!(exec.stats().calls, 3, "MAIN + two CALLEE invocations");
    assert_eq!(exec.stats().returns, 3);
}
