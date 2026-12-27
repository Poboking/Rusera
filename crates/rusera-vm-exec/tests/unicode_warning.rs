//! L17-P3-8 exec 接线回归：纯内建 UNICODE 的结构化警告经系统行出口上屏。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site,
    StepOutcome, VarRef, YieldKind, OP_ASSIGN, OP_RETURN,
};
use rusera_vm_host::HostBundle;
use rusera_vm_ports::host_state::ConsolePort;
use rusera_vm_types::{CodeErrorKind, ErbError};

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

fn assign_unicode(
    b: &mut ProgramBuilder,
    dst: u32,
    arg: i64,
    line: i32,
) {
    let code = b.int_const(arg);
    let call = b.add_func_call("UNICODE", &[code]);
    let pc = b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalStr(dst),
            expr: call,
        },
    );
    b.set_stmt_source_line(pc, line);
}

fn returned_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref other => panic!("expected Returned int, got {other:?}"),
    }
}

fn image(global_strs: u32, build: impl FnOnce(&mut ProgramBuilder), stmt_count: u32) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, global_strs);
    build(&mut b);
    let result = b.int_const(7);
    b.add_stmt(OP_RETURN, Site::Return { expr: result });
    b.add_func(meta("MAIN", 0, stmt_count));
    b.finish().expect("valid image")
}

#[test]
fn unicode_c0_and_c1_emit_one_system_warning_each_with_source_line() {
    let img = image(
        3,
        |b| {
            assign_unicode(b, 0, 1, 37); // U+0001: C0
            assign_unicode(b, 1, 159, 42); // U+009F: C1
            assign_unicode(b, 2, 65, 48); // 'A': normal, no warning
        },
        4,
    );
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100, 0).expect("MAIN runs");
    assert_eq!(returned_int(&out), 7);

    // 既有返回值：控制码返回空串，正常码保持原字符，不因告警改值或中断。
    assert_eq!(exec.global_str(0).expect("gstr0").to_string(), "");
    assert_eq!(exec.global_str(1).expect("gstr1").to_string(), "");
    assert_eq!(exec.global_str(2).expect("gstr2").to_string(), "A");

    let first = "注意: 第37行: UNICODE函数: 传入了控制字符对应的值(0x1)";
    let second = "注意: 第42行: UNICODE函数: 传入了控制字符对应的值(0x9F)";

    // 宿主系统行：走 ConsolePort::console_emit_chunk(Error) → print_plain_line。
    let console = exec.host_mut().expect("host injected").console_mut();
    assert_eq!(console.display_line_count(), 2, "only C0/C1 warn; normal 'A' is silent");
    assert_eq!(console.display_line(0).to_string(), first);
    assert_eq!(console.display_line(1).to_string(), second);

    // session/FFI 的 delta 同样只有两条未计费系统行（每条 Text+Newline），默认样式。
    let delta = exec.console_delta(0);
    assert_eq!(delta.chunks.len(), 4);
    for (pair, expected) in delta.chunks.chunks_exact(2).zip([first, second]) {
        assert_eq!(pair[0].kind, PrintKind::Text);
        assert_eq!(pair[0].text.to_string(), expected);
        assert_eq!(pair[1].kind, PrintKind::Newline);
        assert!(pair[1].text.is_empty());
        for chunk in pair {
            assert!(chunk.fore.is_none() && chunk.back.is_none() && chunk.text_bg.is_none());
            assert_eq!(chunk.font_style, 0);
            assert!(chunk.font_face.is_empty());
            assert_eq!(chunk.alignment, 0);
        }
    }
}

#[test]
fn unicode_normal_string_is_silent_and_preserves_value() {
    let img = image(
        2,
        |b| {
            assign_unicode(b, 0, 65, 11);
            assign_unicode(b, 1, 0x3042, 12);
        },
        3,
    );
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100, 0).expect("MAIN runs");
    assert_eq!(returned_int(&out), 7);
    assert_eq!(exec.global_str(0).expect("A").to_string(), "A");
    assert_eq!(exec.global_str(1).expect("あ").to_string(), "あ");
    let console = exec.host_mut().expect("host injected").console_mut();
    assert_eq!(console.display_line_count(), 0);
    assert!(exec.console_delta(0).chunks.is_empty(), "no warning chunks on fast path");
}

#[test]
fn unicode_out_of_range_keeps_codeee_and_emits_no_warning() {
    let img = image(1, |b| assign_unicode(b, 0, 65_536, 91), 2);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let err = exec
        .call_function("MAIN", 100, 0)
        .expect_err("65536 must remain CodeEE");
    match err {
        CallError::Erb(ErbError::Code {
            kind, message, ..
        }) => {
            assert_eq!(kind, CodeErrorKind::Other);
            assert_eq!(
                message.to_string(),
                "UNICODE函数: 第1个参数(65536)在从0到65535的范围外"
            );
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
    let console = exec.host_mut().expect("host injected").console_mut();
    assert_eq!(console.display_line_count(), 0, "CodeEE must not emit a warning line");
    // fail 路径仅落既有错误显示行（Text+Newline）；其中不含控制码警告正文。
    assert!(exec
        .console_delta(0)
        .chunks
        .iter()
        .all(|chunk| !chunk.text.to_string().contains("传入了控制字符对应的值")));
}

#[test]
fn unknown_source_line_falls_back_to_unprefixed_warning_body() {
    // 兼容手工镜像/未接线的旧口径：行号未知时不伪造行号，正文仍上屏一次。
    let mut b = ProgramBuilder::new();
    b.globals(1, 1);
    let code = b.int_const(1);
    let call = b.add_func_call("UNICODE", &[code]);
    let result = b.int_const(7);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalStr(0), expr: call });
    b.add_stmt(OP_RETURN, Site::Return { expr: result });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_host(HostBundle::new());
    exec.call_function("MAIN", 100, 0).expect("MAIN runs");
    let console = exec.host_mut().expect("host injected").console_mut();
    assert_eq!(console.display_line_count(), 1);
    assert_eq!(
        console.display_line(0).to_string(),
        "UNICODE函数: 传入了控制字符对应的值(0x1)"
    );
}
