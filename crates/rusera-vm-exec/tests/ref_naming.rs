//! [W22-L5] 未绑定函数体 REF（EmptyRefVar）精确定名与读/写 fail-closed 定向用例。
//!
//! 语义锚：`VariableToken.cs:3635-3656`（读 :3636 / 写 :3652 均
//! `throw new CodeEE(string.Format(trerror.EmptyRefVar.Text, varName))`）。
//! 本文件只覆盖 exec 侧文案形状与 fail-closed；真实 erbc 端到端定名由
//! `realturn-driver --entry K73_MAMING_HEAD / NAME_HEAD_K73` 只读探针取证（见交付证据）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    format_empty_ref_message, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, VarRef,
    OP_ASSIGN, OP_RETURN,
};
use rusera_vm_types::ErbError;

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

fn err_text(e: &rusera_vm_exec::CallError) -> String {
    match e.erb() {
        Some(ErbError::Exec { message, .. }) => message.to_string(),
        Some(other) => other.display_text(),
        None => format!("{e:?}"),
    }
}

/// 文案对齐 C# `EmptyRefVar`：带变量名时给出官方 zhs 单语形状（不拼 ja），并附引擎函数上下文。
#[test]
fn empty_ref_message_names_var_and_function() {
    let msg = format_empty_ref_message(Some("K73_MAMING_HEAD"), Some("飞头的名字"));
    assert!(msg.contains("引用类型变量\"飞头的名字\"缺少引用对象"), "msg={msg}");
    assert!(msg.contains("EmptyRefVar"), "msg={msg}");
    assert!(!msg.contains("参照型変数"), "内核无本地化配置，只输出简体中文一档：{msg}");
    assert!(msg.contains("[函数 K73_MAMING_HEAD]"), "msg={msg}");
}

/// 无变量名（合成镜像/旧镜像）时退化为通用占位，但保留 EmptyRefVar 标记与函数上下文。
#[test]
fn empty_ref_message_unnamed_keeps_marker_and_function() {
    let msg = format_empty_ref_message(Some("MAIN"), None);
    assert!(msg.contains("EmptyRefVar"), "msg={msg}");
    assert!(msg.contains("[函数 MAIN]"), "msg={msg}");
    assert!(!msg.contains("缺少引用对象\""), "无名时不应伪造变量名：{msg}");

    let bare = format_empty_ref_message(None, None);
    assert!(bare.contains("EmptyRefVar"), "bare={bare}");
    assert!(!bare.contains("[函数"), "无栈帧时不应附函数上下文：{bare}");

    // 空串视同缺失，不产生空引号。
    let empty = format_empty_ref_message(Some(""), Some(""));
    assert!(empty.contains("EmptyRefVar"));
    assert!(!empty.contains("[函数"), "空函数名应被忽略：{empty}");
}

/// 读路径：EXPR_UNBOUND_REF 求值即 fail-closed，错误带当前函数名（MAIN）。
#[test]
fn unbound_ref_read_fault_names_function() {
    let mut b = ProgramBuilder::new();
    let e = b.var_expr(VarRef::UnboundRef);
    b.add_stmt(OP_RETURN, Site::Return { expr: e });
    b.add_func(meta("MAIN", 0, 1));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 1000, 0)
        .expect_err("unbound REF read must fault");
    let msg = err_text(&err);
    assert!(msg.contains("EmptyRefVar"), "unexpected message: {msg}");
    assert!(msg.contains("[函数 MAIN]"), "读故障应带函数名：{msg}");
}

/// 写路径：OP_ASSIGN 目标为 UnboundRef 即 fail-closed（不分配槽、不兜底），错误带函数名。
#[test]
fn unbound_ref_write_fault_names_function() {
    let mut b = ProgramBuilder::new();
    let c = b.int_const(1);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::UnboundRef,
            expr: c,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 1000, 0)
        .expect_err("unbound REF write must fault");
    let msg = err_text(&err);
    assert!(msg.contains("EmptyRefVar"), "unexpected message: {msg}");
    assert!(msg.contains("[函数 MAIN]"), "写故障应带函数名：{msg}");
}
