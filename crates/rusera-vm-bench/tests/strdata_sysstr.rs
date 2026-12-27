//! [W21-L3] 回归：STRDATA 目标可为命名系统字符串数组（如 `RESULTS` → `VarRef::SysStr`）。
//!
//! 根因：`ProgramBuilder::finish` 的 `validate_site` 旧校验只放行
//! LocalStr/ArgStr/GlobalStr/DynStr，漏了 `SysStr`；而 runtime adapter 把
//! `STRDATA RESULTS` 合法降级为 `VarRef::SysStr`（lower_expr.rs 命名系统串表），
//! 执行臂 `h_strdata → strdata_select → write_str_var` 也已支持 SysStr。
//! 真实 erbc eager 全量降级在首个 `STRDATA→RESULTS`（pc 2166824）处被误拒。
//! 本测试锁定：SysStr 放行；整数目标仍拒绝（不得借修复吞掉真正的类型错误）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{FuncMeta, OP_STRDATA, ProgramBuilder, Site, VarRef};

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

fn build_with_dst(dst: VarRef) -> Result<(), String> {
    let mut b = ProgramBuilder::new();
    b.add_func(meta("MAIN", 0, 1));
    b.add_stmt(OP_STRDATA, Site::StrData { dst });
    b.finish().map(|_| ())
}

#[test]
fn strdata_accepts_sys_str_results() {
    // RESULTS 等命名系统字符串数组：adapter 降为 SysStr，必须通过 finish 校验。
    build_with_dst(VarRef::SysStr(379738)).expect("SysStr destination must be accepted");
}

#[test]
fn strdata_accepts_plain_string_slots() {
    build_with_dst(VarRef::LocalStr(0)).expect("LocalStr accepted");
    build_with_dst(VarRef::GlobalStr(0)).expect("GlobalStr accepted");
    build_with_dst(VarRef::ArgStr(0)).expect("ArgStr accepted");
    build_with_dst(VarRef::DynStr(0)).expect("DynStr accepted");
}

#[test]
fn strdata_still_rejects_int_destination() {
    let err = build_with_dst(VarRef::GlobalInt(0))
        .expect_err("integer destination must still be rejected");
    assert!(
        err.contains("strdata dst must be a string variable"),
        "unexpected error: {err}"
    );
}
