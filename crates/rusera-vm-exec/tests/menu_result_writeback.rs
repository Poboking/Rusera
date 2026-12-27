//! W27-L1 定向单测：宿主菜单选择号回写内核 `RESULT:0` 的持久化落点。
//!
//! 背景：BeginFlow 端口影子标量（`result`/`system_result`）只在 BeginFlow 层持有，
//! ERB 脚本（`USERSHOP`/`USERCOM`/`USERABLUP`）分派读回的是内核 RESULT。真实 erbc
//! 经 runtime lowering 把 `RESULT:0` 烘焙成 `VarRef::GlobalInt(0)`
//! （`rusera-vm-runtime/src/lower_expr.rs` RESULT 臂），故分派前必须把选择号写进全局槽 0。
//!
//! 语义锚：C# `Process.cs:2634-2639`（商店选择 → RESULT → USERSHOP 分派）；
//! `Process.cs:2372-2374`（USERCOM）；`Process.cs:2504-2509`（USERABLUP）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, NO_EXPR, OP_RETURN, ProgramBuilder, Site,
};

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

fn build_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("MAIN", 0, 1));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

#[test]
fn write_int_result_persists_to_global_result_slot() {
    // 真实 erbc 的 RESULT:0 烘焙为 GlobalInt(0)：选择号必须落到该槽，分派表达式才读得到。
    let mut exec = KernelExec::new(build_image(), ExecConfig::default());
    exec.write_int_result(104).expect("write RESULT");
    assert_eq!(exec.global_int(0), Some(104));

    // 覆盖写：第二次选择号同样持久化，不会停留在上一次值。
    exec.write_int_result(106).expect("overwrite RESULT");
    assert_eq!(exec.global_int(0), Some(106));
}
