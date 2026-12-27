//! W16-L1 回归：函数按名解析大小写规则（精确优先 + ASCII 大写回退）与动态 `@` 调用。
//!
//! 真实故障：`program.erbc` 函数表存 `MAP紹介_0`（大写），动态 `_CALL_BY_NAME`
//! 由运行期字符串拼出 `Map紹介_0`，旧 `resolve_function` 仅精确匹配导致
//! `UnknownFunction`。口径对齐 `rusera-vm-ir::ProgramImage::function`
//! （`rusera-vm-ir/src/image.rs:527-548`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatStmtSource, FuncMeta, KernelExec, NO_EXPR, OP_CALL_BY_NAME,
    OP_RETURN, ProgramBuilder, Site, VarRef, YieldKind,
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

#[test]
fn resolve_function_ascii_upper_fallback_matches_mixed_case_query() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("MAP紹介_0", 0, 1));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let img = b.finish().expect("valid image");

    assert_eq!(img.resolve_function("MAP紹介_0"), Some(0));
    // 动态调用拼出的混合大小写名：ASCII 大写回退命中。
    assert_eq!(img.resolve_function("Map紹介_0"), Some(0));
    assert_eq!(img.resolve_function("map紹介_0"), Some(0));
    // 非 ASCII 部分不被大小写转换影响；不存在的名字仍为 None。
    assert_eq!(img.resolve_function("MAP紹介_1"), None);
    assert_eq!(img.resolve_function(""), None);
}

#[test]
fn resolve_function_exact_match_takes_priority_over_upper_fallback() {
    // 大小写变体同时存在于低层镜像（真实 erbc 编译期会按大小写不敏感拒重名，
    // 这里只钉解析器的「精确原名优先」优先级，与 ProgramImage::function 同序）。
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("Map紹介_0", 0, 1));
    b.add_func(meta("MAP紹介_0", 1, 2));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR }); // pc0: id0 函数体
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR }); // pc1: id1 函数体
    let img = b.finish().expect("valid image");

    assert_eq!(img.resolve_function("Map紹介_0"), Some(0), "精确原名优先于大写回退");
    assert_eq!(img.resolve_function("MAP紹介_0"), Some(1), "精确大写名命中自身条目");
    assert_eq!(img.resolve_function("map紹介_0"), Some(1), "全小写查询走大写回退");
}

#[test]
fn call_by_name_dynamic_mixed_case_resolves_and_runs_callee() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    // id0 = MAIN（pc0 动态调用，pc1 返回局部槽 0）；id1 = MAP紹介_0（pc2 返回 42）。
    let mut main = meta("MAIN", 0, 2);
    main.local_int = 1;
    b.add_func(main);
    b.add_func(meta("MAP紹介_0", 2, 3));

    let name_expr = b.str_const("Map紹介_0");
    b.add_stmt(
        OP_CALL_BY_NAME,
        Site::CallByName {
            name: name_expr,
            spec_start: 0,
            spec_len: 0,
            dst: 0,
            ret_str: false,
            is_try: false,
            is_callf: false,
            is_jump: false,
        },
    ); // pc0
    let local0 = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: local0 }); // pc1
    let answer = b.int_const(42);
    b.add_stmt(OP_RETURN, Site::Return { expr: answer }); // pc2

    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("MAIN runs");
    assert_eq!(out.kind, YieldKind::Returned { has_value: true, int: 42 });
}
