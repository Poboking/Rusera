//! `FormString` 表达式（`EXPR_FORM` / `FormExprPiece`）执行层定向单测。
//!
//! 语义锚：
//! - Kotlin `core-vm/src/jvmMain/kotlin/com/rusera/port/core/expr/FormStringTerm.kt:58-142`
//!   （`getStrValue` 顺序拼接、`formatCurlyBrace:107-119`、`formatPercent:126-134`、
//!   `formatYenAt:136-138`）；
//! - C# `reference/emuera-cs/.../StrForm.cs:45-60`（Curly）、`:62-84`（Percent）、`:86-96`（YenAt）；
//! - 4.981 fork Curly 浮点支：`StrForm.cs:231-248`；
//! - 宽度渲染原语 `render_conv_i64` 见 `rusera-vm-exec/src/form_render.rs`（既有 `form_render.rs` 已钉）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FormExprPiece, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site,
    VarRef, EXPR_DIV, FORM_PIECE_CURLY, FORM_PIECE_PERCENT, FORM_PIECE_TEXT, FORM_PIECE_YEN_AT,
    NO_EXPR, OP_ASSIGN, OP_PRINTV, OP_RETURN,
};
use rusera_vm_types::{ErbError, ExecErrorKind};

fn meta(local_str: u32) -> FuncMeta {
    FuncMeta {
        name: "MAIN".to_string(),
        entry: 0,
        end: 3,
        local_int: 0,
        local_str,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

/// TEXT 片段：`expr` 字段是串池下标（不是表达式下标）。
fn text_piece(b: &mut ProgramBuilder, s: &str) -> FormExprPiece {
    FormExprPiece {
        kind: FORM_PIECE_TEXT,
        align_left: false,
        expr: b.push_string(s),
        width: NO_EXPR,
        truthy: NO_EXPR,
        falsy: NO_EXPR,
    }
}

fn curly_piece(value: u32, width: u32, align_left: bool) -> FormExprPiece {
    FormExprPiece {
        kind: FORM_PIECE_CURLY,
        align_left,
        expr: value,
        width,
        truthy: NO_EXPR,
        falsy: NO_EXPR,
    }
}

fn percent_piece(value: u32, width: u32, align_left: bool) -> FormExprPiece {
    FormExprPiece {
        kind: FORM_PIECE_PERCENT,
        align_left,
        expr: value,
        width,
        truthy: NO_EXPR,
        falsy: NO_EXPR,
    }
}

fn yen_at_piece(cond: u32, truthy: u32, falsy: u32) -> FormExprPiece {
    FormExprPiece {
        kind: FORM_PIECE_YEN_AT,
        align_left: false,
        expr: cond,
        width: NO_EXPR,
        truthy,
        falsy,
    }
}

/// MAIN：`LOCALS:0 = form` → `PRINTV LOCALS:0` → `RETURN 0`；返回控制台文本。
fn run_form(build: impl FnOnce(&mut ProgramBuilder) -> Vec<FormExprPiece>) -> Result<String, CallError> {
    let mut b = ProgramBuilder::new();
    let pieces = build(&mut b);
    let form = b.add_form_expr(&pieces);
    b.globals(1, 0);
    b.add_func(meta(1));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign { dst: VarRef::LocalStr(0), expr: form },
    );
    let v = b.var_expr(VarRef::LocalStr(0));
    b.add_stmt(OP_PRINTV, Site::PrintValue { expr: v, newline: false, wait: false });
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.call_function("MAIN", 10_000, 0)?;
    let d = exec.console_delta(0);
    let mut out = String::new();
    for c in &d.chunks {
        if let PrintKind::Text = c.kind {
            out.push_str(&String::from_utf16(c.text.units()).expect("utf16 chunk"));
        }
    }
    Ok(out)
}

#[test]
fn form_expr_renders_text_curly_percent_and_yenat_in_order() {
    let out = run_form(|b| {
        let text = text_piece(b, "n=");
        let n42 = b.int_const(42);
        let w5 = b.int_const(5);
        let slash = text_piece(b, "/");
        let s = b.str_const("あ");
        let w5b = b.int_const(5);
        let yen_f = yen_at_piece(b.int_const(0), b.str_const("T"), b.str_const("F"));
        let yen_t = yen_at_piece(b.int_const(2), b.str_const("Y"), b.str_const("N"));
        vec![
            text,
            curly_piece(n42, w5, false),
            slash,
            percent_piece(s, w5b, true),
            yen_f,
            yen_t,
        ]
    })
    .expect("MAIN run");
    // `{42,5}` → "   42"；`%あ,5,LEFT%` → "あ   "（CP932 2 字节补偿 1）；
    // `\@0?T:F\@` → "F"；`\@2?Y:N\@` → "Y"。Kotlin FormStringTerm.kt:112-138。
    assert_eq!(out, "n=   42/あ   FY");
}

#[test]
fn form_expr_curly_real_uses_fork_float_format() {
    // 4.981 fork StrForm.cs:236-237：`{float}` → DotNetDoubleFormat（1e-5 → "1E-05"）。
    let out = run_form(|b| {
        let f = b.float_const(1e-5);
        let w = b.int_const(8);
        vec![curly_piece(f, w, true)]
    })
    .expect("MAIN run");
    assert_eq!(out, "1E-05   ");
}

#[test]
fn form_expr_curly_width_from_float_truncates_and_negative_errors() {
    // 宽度 Float 经 `getIntValue` 截断（longFromScaledDouble 口径）；负宽走 render_conv_i64 负宽闸。
    let out = run_form(|b| {
        let v = b.int_const(7);
        let w = b.float_const(4.9);
        vec![curly_piece(v, w, false)]
    })
    .expect("MAIN run");
    assert_eq!(out, "   7");

    let err = run_form(|b| {
        let v = b.int_const(7);
        let w = b.int_const(-1);
        vec![curly_piece(v, w, false)]
    })
    .expect_err("negative width must error");
    match err.erb() {
        Some(ErbError::Exec { kind, .. }) => assert_eq!(*kind, ExecErrorKind::InvalidOperand),
        other => panic!("expected Exec/InvalidOperand, got {other:?}"),
    }
}

#[test]
fn form_expr_yen_at_evaluates_only_selected_branch() {
    // Kotlin FormStringTerm.kt:136-138 只对选中支调 getStrValue；
    // 未选中支若是「必炸」表达式（未定义函数调用）也不得被求值。
    let out = run_form(|b| {
        let cond = b.int_const(0);
        let boom = b.add_func_call("NO_SUCH_FUNCTION_FOR_W5_FORM", &[]);
        let real = b.str_const("false-branch");
        vec![text_piece(b, "["), yen_at_piece(cond, boom, real), text_piece(b, "]")]
    })
    .expect("unselected truthy branch must not be evaluated");
    assert_eq!(out, "[false-branch]");

    let out = run_form(|b| {
        let cond = b.int_const(-5);
        let real = b.str_const("truthy-branch");
        let boom = b.add_func_call("NO_SUCH_FUNCTION_FOR_W5_FORM", &[]);
        vec![text_piece(b, "["), yen_at_piece(cond, real, boom), text_piece(b, "]")]
    })
    .expect("unselected falsy branch must not be evaluated");
    assert_eq!(out, "[truthy-branch]");
}

#[test]
fn form_expr_type_errors_are_semantic_not_panic() {
    // Curly 值非数值（Str）→ InvalidOperand（Kotlin getIntValue 类型闸同源语义）。
    let e = run_form(|b| {
        let s = b.str_const("x");
        vec![curly_piece(s, NO_EXPR, false)]
    })
    .expect_err("curly with Str value must error");
    match e.erb() {
        Some(ErbError::Exec { kind, message, .. }) => {
            assert_eq!(*kind, ExecErrorKind::InvalidOperand);
            assert!(message.to_string().contains("curly conversion"), "{message}");
        }
        other => panic!("expected Exec/InvalidOperand, got {other:?}"),
    }

    // Percent 值非 Str（Int）→ InvalidOperand。
    let e = run_form(|b| {
        let n = b.int_const(3);
        vec![percent_piece(n, NO_EXPR, false)]
    })
    .expect_err("percent with Int value must error");
    match e.erb() {
        Some(ErbError::Exec { kind, .. }) => assert_eq!(*kind, ExecErrorKind::InvalidOperand),
        other => panic!("expected Exec/InvalidOperand, got {other:?}"),
    }

    // 宽度非数值（Str）→ InvalidOperand。
    let e = run_form(|b| {
        let v = b.int_const(3);
        let w = b.str_const("5");
        vec![curly_piece(v, w, false)]
    })
    .expect_err("string width must error");
    match e.erb() {
        Some(ErbError::Exec { kind, .. }) => assert_eq!(*kind, ExecErrorKind::InvalidOperand),
        other => panic!("expected Exec/InvalidOperand, got {other:?}"),
    }

    // YenAt 条件非数值（Str）→ InvalidOperand。
    let e = run_form(|b| {
        let c = b.str_const("1");
        let t = b.str_const("T");
        let f = b.str_const("F");
        vec![yen_at_piece(c, t, f)]
    })
    .expect_err("string yen-at condition must error");
    match e.erb() {
        Some(ErbError::Exec { kind, .. }) => assert_eq!(*kind, ExecErrorKind::InvalidOperand),
        other => panic!("expected Exec/InvalidOperand, got {other:?}"),
    }

    // YenAt 分支值非 Str（Int）→ InvalidOperand。
    let e = run_form(|b| {
        let c = b.int_const(1);
        let t = b.int_const(9);
        let f = b.str_const("F");
        vec![yen_at_piece(c, t, f)]
    })
    .expect_err("non-str yen-at branch must error");
    match e.erb() {
        Some(ErbError::Exec { kind, .. }) => assert_eq!(*kind, ExecErrorKind::InvalidOperand),
        other => panic!("expected Exec/InvalidOperand, got {other:?}"),
    }
}

#[test]
fn form_expr_nested_form_in_branch_renders() {
    // YenAt 选中支本身是 FormString（递归降级/求值）：`\@1?{2+3}:x\@` → "5"。
    let out = run_form(|b| {
        let cond = b.int_const(1);
        let two = b.int_const(2);
        let three = b.int_const(3);
        let sum = b.binary(rusera_vm_exec::EXPR_ADD, two, three);
        let inner_pieces = vec![curly_piece(sum, NO_EXPR, false)];
        let inner = b.add_form_expr(&inner_pieces);
        let f = b.str_const("x");
        vec![yen_at_piece(cond, inner, f)]
    })
    .expect("MAIN run");
    assert_eq!(out, "5");
}

#[test]
fn form_expr_piece_with_unknown_kind_is_rejected_at_finish() {
    // 未知 kind 由 `validate_form_exprs` 在构建期拒绝（非 panic）。
    let mut b = ProgramBuilder::new();
    let pieces = vec![FormExprPiece {
        kind: 9,
        align_left: false,
        expr: b.push_string("z"),
        width: NO_EXPR,
        truthy: NO_EXPR,
        falsy: NO_EXPR,
    }];
    let form = b.add_form_expr(&pieces);
    b.globals(1, 0);
    let mut m = meta(0);
    m.end = 2;
    b.add_func(m);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(0), expr: form });
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    let err = b.finish().expect_err("unknown piece kind must be rejected");
    assert!(err.contains("bad form expr piece kind"), "err={err}");
}

#[test]
fn form_expr_div_by_zero_in_unselected_branch_not_evaluated_control() {
    // 对照：把除零表达放在**选中**支会报错（证明上一条 YenAt 短路不是巧合）。
    let e = run_form(|b| {
        let cond = b.int_const(1);
        let one = b.int_const(1);
        let zero = b.int_const(0);
        let boom = b.binary(EXPR_DIV, one, zero);
        let ok = b.str_const("ok");
        vec![yen_at_piece(cond, boom, ok)]
    })
    .expect_err("selected non-str branch must error");
    match e.erb() {
        Some(ErbError::Exec { .. }) => {}
        other => panic!("expected Exec error, got {other:?}"),
    }
}
