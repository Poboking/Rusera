//! W28-L5 定向回归：XML 写族首参角色字符串变量 outerXml 写回。
//!
//! Kotlin `xmlWriteBack`（XmlMethods.kt:292-299）对 Inline 源按 `ref.indices` 运行期求值后
//! `store.writeStr(name, idx, outerXml)`；角色字符串坐标为 `[role, elem]`（rank1 角色串），
//! 系统 `NAME` 这类 rank0 角色串则只有 `[role]`。exec ref 通道提取动态下标并经
//! `VariableStorePort::write_str_var_at` 原样落 store（store 按 def.arg_count 校验）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    VarRef, YieldKind, OP_ASSIGN, OP_RETURN,
};
use rusera_vm_host::HostBundle;
use rusera_vm_store::{make_def, Storage, VariableStore};
use rusera_vm_types::ErbStr;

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

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome {
            kind: YieldKind::Returned { .. },
            ..
        }) => {}
        Err(CallError::Erb(rusera_vm_types::ErbError::Code { message, .. })) => {
            panic!("expected Returned, got Erb Code: {}", message.to_string())
        }
        other => panic!("expected Returned, got {other:?}"),
    }
}

/// 构造 `XML_SET(var[indices], "/r/a", "9", apply_all=0, style=1)` 并执行 MAIN；
/// 预置 `seed` 到同一坐标，返回 exec（调用方再读回 store 断言）。
fn run_xml_set_char(
    mut store: VariableStore,
    var: &str,
    indices: &[i64],
    seed: &str,
) -> KernelExec {
    let id = store.def_id(var).expect("target var def");
    store
        .write_str_def(id, indices, &ErbStr::from_str(seed))
        .expect("seed target");

    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let idx_exprs: Vec<_> = indices.iter().map(|v| b.int_const(*v)).collect();
    let rec = b.add_sys_ref(var, &idx_exprs);
    let name_expr = b.var_expr(VarRef::SysStr(rec));
    let path = b.str_const("/r/a");
    let value = b.str_const("9");
    let apply_all = b.int_const(0);
    let style = b.int_const(1); // InnerText：保留 <a> 元素节点，替换其文本子节点。
    let set = b.add_func_call("XML_SET", &[name_expr, path, value, apply_all, style]);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: set,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(1), "XML_SET 命中 1 个节点");
    exec
}

#[test]
fn xml_set_writes_back_to_char_2d_string_var() {
    // 自建 rank1 角色字符串 CHARSTR（CStr1，elem 维 100）：arg_count = rank(1)+chara(1)=2，
    // 坐标为 [role, elem]。
    let def = make_def("CHARSTR", Storage::CStr1, 0, &[100], true);
    let mut store = VariableStore::from_defs(vec![def], 1);
    store.add_chara_slot().expect("activate chara 0");

    let exec = run_xml_set_char(store, "CHARSTR", &[0, 0], "<r><a>1</a></r>");
    let id = exec.system_store().def_id("CHARSTR").expect("CHARSTR");
    let written = exec
        .system_store()
        .read_str_def(id, &[0, 0])
        .expect("read back CHARSTR[0,0]")
        .to_string();
    assert!(
        written.contains("<a>9</a>"),
        "CHARSTR[0,0] 应写回改后 outerXml，实际：{written}"
    );
    assert!(!written.contains(">1<"), "旧文本 1 应被替换，实际：{written}");
}

#[test]
fn xml_set_writes_back_to_system_char_string_name() {
    // 真实系统角色字符串 NAME（CStr1，rank0）：arg_count=1，坐标仅 [role]。
    let mut store = VariableStore::new_system(1);
    store.add_chara_slot().expect("activate chara 0");

    let exec = run_xml_set_char(store, "NAME", &[0], "<r><a>1</a></r>");
    let id = exec.system_store().def_id("NAME").expect("NAME");
    let written = exec
        .system_store()
        .read_str_def(id, &[0])
        .expect("read back NAME[0]")
        .to_string();
    assert!(
        written.contains("<a>9</a>"),
        "NAME[0] 应写回改后 outerXml，实际：{written}"
    );
}
