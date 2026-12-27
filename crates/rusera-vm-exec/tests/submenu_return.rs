//! W28-L5 定向单测：系统 CALL 帧（USERSHOP）子菜单 RETURN 落干净 Returned，不抛 Abort。
//!
//! 配合会话层 `submenu_return`：子菜单脚本 `WAIT_INPUT` 提交 999 后逐层 RETURN，
//! 内核这一帧排空必须是普通 `Returned`（供 BeginFlow 重入重建宿主菜单），不能被改写成
//! `Aborted`（Aborted 会强制会话落 Finished，看一眼道具列表就被踢出游戏）。
//!
//! 语义锚：SHOP.ERB `@USERSHOP` 分派 → 各列表函数 `RETURN RESULT`；C# `Function/CALL`
//! 返回语义。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    Awaiting, ExecConfig, ExtendedYield, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site,
    StepOutcome, YieldKind, NO_EXPR, OP_RETURN, OP_WAIT_INPUT,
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

/// USERSHOP 子菜单：挂一次输入等待，随后 RETURN（无返回值）。
fn build_submenu() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("USERSHOP", 0, 2));
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

#[test]
fn submenu_return_is_clean_returned_not_aborted() {
    let mut exec = KernelExec::new(build_submenu(), ExecConfig::default());

    // 进入子菜单 → 内核挂在输入等待（等待态下 step 返回 BudgetExhausted，等待面在 awaiting）。
    let _pending = exec
        .call_function("USERSHOP", 100, 0)
        .expect("USERSHOP enters submenu");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));

    // 提交 999 返回：子菜单 RETURN 排空帧，必须落普通 Returned，等待态清空，不得 Aborted。
    let ext = exec
        .resume_with(WaitValue::Ack, 100, 100)
        .expect("resume after submenu input");
    match &ext {
        ExtendedYield::Yield(StepOutcome { kind, .. }) => {
            assert!(
                matches!(kind, YieldKind::Returned { has_value: false, .. }),
                "子菜单 RETURN 应为 Returned(无返回值)，实际: {kind:?}"
            );
        }
        other => panic!("期望 Yield(Returned)，实际: {other:?}"),
    }
    assert_eq!(exec.awaiting(), None, "RETURN 后不再保留输入等待");
    assert!(
        !matches!(
            ext,
            ExtendedYield::Yield(StepOutcome {
                kind: YieldKind::Aborted,
                ..
            })
        ),
        "子菜单 RETURN 不得被改写成 Aborted"
    );
}
