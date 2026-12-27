//! W19-L2 定向单测：INPUT/TINPUT 超时默认值回写（任务 P0-3「顺带补 INPUT 超时默认值 TODO」）。
//!
//! 语义权威（C# 超时计时器到点 → `endTimer` 停表并 `RunEmueraProgram("")`）：
//! - 整数 `InputType.IntValue`：空串 + `HasDefValue` + 计时器已停 ⇒ 提交 `DefIntValue`
//!   （`EmueraConsole.cs:1119-1136`）；无默认时空串 `long.TryParse` 失败 `return false`，
//!   留在等待（`EmueraConsole.cs:1125-1128`）。
//! - 文本 `InputType.StrValue`：空串 + `HasDefValue` ⇒ `str = DefStrValue`，随后 `InputString(str)`
//!   （`EmueraConsole.cs:1190-1203`）；无显式缺省即空串。
//!
//! 本文件走 `Site::Input` 端到端（h_wait_input 求值 time/def 并置 `wait_default_*`），
//! 而非直接构造 `WaitSpec`，以覆盖 `wait_default_int_present` 的置位与超时回写。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    Awaiting, ExecConfig, ExtendedYield, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder,
    Site, StepOutcome, VarRef, YieldKind, NO_EXPR, OP_PRINTV, OP_RETURN, OP_WAIT_INPUT,
    INPUT_KIND_TNUMBER, INPUT_KIND_TTEXT,
};
use rusera_vm_input::wait::WaitValue;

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

fn return_int(ext: ExtendedYield) -> i64 {
    match ext {
        ExtendedYield::Yield(StepOutcome {
            kind: YieldKind::Returned {
                has_value: true,
                int,
                ..
            },
            ..
        }) => int,
        other => panic!("expected Yield(Returned int), got {other:?}"),
    }
}

fn console_text(exec: &mut KernelExec<FlatImage>) -> String {
    let mut out = String::new();
    for chunk in exec.console_delta(0).chunks {
        match chunk.kind {
            PrintKind::Text => out.push_str(&chunk.text.to_string()),
            PrintKind::Newline => out.push('\n'),
        }
    }
    out
}

fn enter_wait(img: FlatImage) -> KernelExec<FlatImage> {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let _ = exec.call_function("MAIN", 100, 0).expect("MAIN to wait");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    exec
}

/// 程序：`TINPUT time, def`（数值，超时毫秒 time、缺省 def）→ `RETURN GlobalInt(0)`。
fn build_number_input(time_ms: i64, def: Option<i64>) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let t = b.int_const(time_ms);
    let d = match def {
        Some(v) => b.int_const(v),
        None => NO_EXPR,
    };
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_TNUMBER,
            time: t,
            def: d,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

/// 程序：`TINPUTS time, def`（文本）→ `PRINTV GlobalStr(0)` → `RETURN`。
fn build_text_input(time_ms: i64, def: &str) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 1);
    let t = b.int_const(time_ms);
    let d = b.str_const(def);
    b.add_func(meta("MAIN", 0, 3));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_TTEXT,
            time: t,
            def: d,
        },
    );
    let g = b.var_expr(VarRef::GlobalStr(0));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: g,
            newline: false,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

#[test]
fn number_timeout_with_explicit_default_writes_and_resumes() {
    // TINPUT 100ms、缺省 7：到点提交 DefIntValue=7 并续跑，RETURN 回 7。
    let mut exec = enter_wait(build_number_input(100, Some(7)));
    let ext = exec.resume_timeout(100, 100).expect("timeout");
    assert_eq!(return_int(ext), 7);
    assert_eq!(exec.wait_spec(), None);
}

#[test]
fn number_timeout_without_default_stays_waiting_then_accepts_input() {
    // 无显式缺省：超时不写 RESULT、留在等待（C# TryParse("") 失败）；随后按键提交 4 续跑。
    let mut exec = enter_wait(build_number_input(100, None));
    let ext = exec.resume_timeout(100, 100).expect("timeout");
    assert_eq!(ext, ExtendedYield::AwaitingInput { executed: 0 });
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    let ext = exec
        .resume_with(WaitValue::Number(4), 100, 100)
        .expect("resume");
    assert_eq!(return_int(ext), 4);
}

#[test]
fn text_timeout_with_default_writes_default_string() {
    // TINPUTS 100ms、缺省 "abc"：到点提交 DefStrValue="abc"，PRINTV 打印 abc。
    let mut exec = enter_wait(build_text_input(100, "abc"));
    let ext = exec.resume_timeout(100, 100).expect("timeout");
    assert!(matches!(
        ext,
        ExtendedYield::Yield(StepOutcome {
            kind: YieldKind::Returned { has_value: false, .. },
            ..
        })
    ));
    // W21 lead：超时交付缺省串先落一行键入回显 "abc\n"（Kotlin echoTextFor 的 VALUE+STR 超时行：hasDef ⇒ defStr），随后 PRINTV 打印 "abc"。
    assert_eq!(console_text(&mut exec), "abc\nabc");
    assert_eq!(exec.wait_spec(), None);
}
