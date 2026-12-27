//! W28-L2 r14 goal① 定向集成测试：XML inline 写族首参为**局部标量字符串**时，
//! `StoreVariablePort` 经 rank0 标量帧槽通道把 `inline_outer` 写回当前帧，
//! 不再落 store 而 `resolve_id` 失败。
//!
//! 锚：Kotlin `XmlMethods.kt` XML_SET inline 文档写回（core `xpath_methods.rs:1204-1215`
//! 产 `inline_outer`）；exec 侧 `variable_slots.rs` XML arm 登记 arg0 帧目标、
//! `write_str_var_at` 标量空下标→槽 0。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ProgramBuilder, Site, VarRef, OP_ASSIGN, OP_RETURN, VAR_LOCAL_STR,
};
use rusera_vm_host::HostBundle;

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 1,
        local_str: 1,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

#[test]
fn xml_set_writes_inline_outer_into_local_str_scalar_frame_slot() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 1); // 全局 STR 槽 0：调用后回读帧写回结果
    // 局部 STR 槽 0：DOC 初始文档。
    let init = b.str_const("<r><a>1</a></r>");
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign { dst: VarRef::LocalStr(0), expr: init },
    );
    // XML_SET(DOC, "/r/a", "2", method=0, style=1)：arg0 必须是 VarRef 表达式以保留身份。
    let doc = b.var_expr(VarRef::LocalStr(0));
    let path = b.str_const("/r/a");
    let value = b.str_const("2");
    let method = b.int_const(0);
    let style = b.int_const(1);
    let call = b.add_func_call("XML_SET", &[doc, path, value, method, style]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(0), expr: call });

    // 把被写回的局部标量拷贝到全局 STR 槽 0 供调用后回读（帧随调用返回弹出）。
    let readback = b.var_expr(VarRef::LocalStr(0));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign { dst: VarRef::GlobalStr(0), expr: readback },
    );
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });

    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(
        0,
        "DOC",
        NamedVarLookup::Found(NamedVar {
            kind: VAR_LOCAL_STR,
            base: 0,
            len: 1,
            rank: 0,
            dims: [0, 0, 0],
            is_str: true,
        }),
    );
    b.set_named_vars(named);
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "XML_SET 局部标量写回应成功：{out:?}");

    let got = exec
        .global_str(0)
        .expect("全局 STR 槽 0 应有拷贝结果");
    let text = String::from_utf16_lossy(got.units());
    assert!(
        text.contains("<a>2</a>"),
        "XML_SET inline_outer 应写回局部标量帧槽，实际：{text}"
    );
}
