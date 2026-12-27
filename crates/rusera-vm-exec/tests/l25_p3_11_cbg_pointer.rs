//! L25-P3-11：CBG 指针点击的 INPUTMOUSEKEY `RESULT:0..5` 整组回写与等待闸。
//!
//! 权威锚：
//! - Kotlin `QueueInputSink.kt:1216-1221,1754-1768`：左键缺省 `0x100000`，颜色值落
//!   `RESULT:4`，Y=`clientYFromTop-clientHeightPx`（底左原点）；
//! - C# `Process.cs:306-315`：`InputResult5` 整组写 `RESULT:0..5`；
//! - 只有 `INPUTMOUSEKEY`（`WaitSpec::WaitKey` / `TimedWaitKey`）消费 CBG 指针。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    Awaiting, ExecConfig, ExtendedYield, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site,
    StepOutcome, VarRef, WaitSpec, YieldKind, INPUT_KIND_MOUSEKEY, NO_EXPR, OP_RETURN,
    OP_WAIT_INPUT,
};

const LEFT: i64 = 0x10_0000;
const RIGHT: i64 = 0x20_0000;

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

fn build_mousekey(time_ms: Option<i64>) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(8, 0);
    let t = match time_ms {
        Some(ms) => b.int_const(ms),
        None => NO_EXPR,
    };
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_MOUSEKEY,
            time: t,
            def: NO_EXPR,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid mousekey image")
}

fn enter_wait(img: FlatImage) -> KernelExec<FlatImage> {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let _ = exec.call_function("MAIN", 100, 0).expect("MAIN to wait");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    exec
}

fn build_wait_with_spec(spec: WaitSpec) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(8, 0);
    b.add_func(meta("MAIN", 0, 2));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, spec);
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid wait-spec image")
}

fn result_slots(exec: &KernelExec<FlatImage>) -> [i64; 6] {
    std::array::from_fn(|i| exec.global_int(i as u32).expect("legacy RESULT mirror"))
}

fn returned_int(ext: ExtendedYield) -> i64 {
    match ext {
        ExtendedYield::Yield(StepOutcome {
            kind:
                YieldKind::Returned {
                    has_value: true,
                    int,
                    ..
                },
            ..
        }) => int,
        other => panic!("expected returned int, got {other:?}"),
    }
}

#[test]
fn cbg_left_click_writes_exact_six_slots_and_returns_type_one() {
    let color = 0x0012_3456;
    let mut exec = enter_wait(build_mousekey(None));
    let ext = exec
        .resume_cbg_button(color, 120, 300, 900, LEFT, 100)
        .expect("left CBG click consumed");
    assert_eq!(returned_int(ext), 1, "RESULT:0 is the mouse-down type");
    assert_eq!(
        result_slots(&exec),
        [1, LEFT, 120, -600, color, 0],
        "Kotlin InputMouseKeyResultSlotsTest: (type,bits,x,y_top-height,color,0)"
    );
    assert_ne!(exec.awaiting(), Some(Awaiting::Input));
}

#[test]
fn cbg_right_click_preserves_button_bits_and_signed_coordinates() {
    let color = 0x00FF_00A5;
    let mut exec = enter_wait(build_mousekey(None));
    let ext = exec
        .resume_cbg_button(color, -12, 40, 1080, RIGHT, 100)
        .expect("right CBG click consumed");
    assert_eq!(returned_int(ext), 1);
    assert_eq!(
        result_slots(&exec),
        [1, RIGHT, -12, -1040, color, 0],
        "right button and negative client X/top-origin conversion must survive verbatim"
    );
}

#[test]
fn cbg_pointer_is_consumed_before_timed_mousekey_deadline() {
    let color = 0x00AB_CDEF;
    let mut exec = enter_wait(build_mousekey(Some(500)));
    assert!(matches!(
        exec.wait_spec(),
        Some(WaitSpec::TimedWaitKey { timeout_ms: 500 })
    ));
    let ext = exec
        .resume_cbg_button(color, 7, 500, 800, LEFT, 100)
        .expect("pointer before timeout is accepted");
    assert_eq!(returned_int(ext), 1);
    assert_eq!(result_slots(&exec), [1, LEFT, 7, -300, color, 0]);
    // 超时分支未被触碰：awaiting 已清，再调用 timeout 不可能覆盖为 (4,0,...)。
    assert!(exec.resume_timeout(100, 100).is_err());
}

#[test]
fn legacy_primitive_without_pointer_only_writes_slot_zero() {
    let mut exec = enter_wait(build_mousekey(None));
    for i in 1..6 {
        exec.write_global_int(i, 77).unwrap();
    }
    let ext = exec.resume_primitive_int(4242, 100).expect("legacy value");
    assert_eq!(returned_int(ext), 4242);
    assert_eq!(result_slots(&exec), [4242, 77, 77, 77, 77, 77]);
}

#[test]
fn cbg_pointer_is_rejected_by_non_primitive_waits_without_side_effects() {
    for spec in [
        WaitSpec::AnyKey,
        WaitSpec::EnterKey {
            stop_mes_skip: false,
        },
        WaitSpec::Number {
            min: 0,
            max: 10,
            timeout_ms: 0,
        },
        WaitSpec::Text {
            max_len: 8,
            timeout_ms: 0,
        },
        WaitSpec::Click { regions: vec![] },
    ] {
        // 通过语句源显式登记非原语等待规格，精确验证 exec 自身的闸，而不只依赖 session 前置闸。
        let mut exec = enter_wait(build_wait_with_spec(spec.clone()));
        for i in 0..6 {
            exec.write_global_int(i, 77).unwrap();
        }
        let err = exec
            .resume_cbg_button(0x123456, 1, 2, 3, LEFT, 100)
            .expect_err("non-primitive wait must reject pointer");
        assert!(
            format!("{err:?}").contains("InvalidOperand"),
            "non-primitive wait must fail with InvalidOperand: {err:?}"
        );
        assert_eq!(exec.awaiting(), Some(Awaiting::Input));
        assert_eq!(exec.wait_spec(), Some(&spec));
        assert_eq!(
            result_slots(&exec),
            [77; 6],
            "rejected pointer writes no RESULT slot"
        );
    }
}
