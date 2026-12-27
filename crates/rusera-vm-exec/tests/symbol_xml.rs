//! W28-L4 定向回归：MacroTable 符号查询数据面 + ISDEFINED 宏表 + XML_GET VarRef 写回。
//!
//! - ENUMFUNCWITH：exec ref 通道从 image 函数表收集真实函数名（不再恒空）；
//! - EXISTFUNCTION/EXISTMETH：image 存在 → 普通位 1；store 注入 #FUNCTION 种类后精确位；
//! - ISDEFINED：查 store 注入的 #DEFINE 宏名表（SymbolQueryMethods.kt:54-60）；
//! - XML_GET_BYNAME：第 3 参字符串数组 VarRef 经 ref 通道保留身份，命中文本写回 RESULTS。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    VarRef, YieldKind, OP_ASSIGN, OP_RETURN,
};
use rusera_vm_host::HostBundle;
use rusera_vm_store::VariableStore;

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

/// 构造含额外用户函数的最小 MAIN，执行一次 `name(args)` 调用并返回 exec（可读全局/store）。
fn run_int<F>(
    store: VariableStore,
    extra_funcs: &[&str],
    name: &str,
    build_args: F,
) -> Result<KernelExec, CallError>
where
    F: FnOnce(&mut ProgramBuilder) -> Vec<rusera_vm_exec::ExprIdx>,
{
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    for f in extra_funcs {
        b.add_func(meta(f, 0, 0));
    }
    let argv = build_args(&mut b);
    let call = b.add_func_call(name, &argv);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img: FlatImage = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    exec.call_function("MAIN", 100_000, 0)?;
    Ok(exec)
}

#[test]
fn enumfunc_and_existfunction_use_image_and_store_kinds() {
    // ENUMFUNCWITH 命中 image 中的 FUNC_A（MAIN 前缀不符），返回命中数 1。
    let exec = run_int(
        VariableStore::new_system(1),
        &["FUNC_A"],
        "ENUMFUNCWITH",
        |b| vec![b.str_const("FUNC")],
    )
    .expect("ENUMFUNCWITH");
    assert_eq!(exec.global_int(0), Some(1));

    // EXISTFUNCTION：image 存在即普通函数位 1（无方法旗标时不臆造 2/3）。
    let exec = run_int(
        VariableStore::new_system(1),
        &["FUNC_A"],
        "EXISTFUNCTION",
        |b| vec![b.str_const("FUNC_A")],
    )
    .expect("EXISTFUNCTION");
    assert_eq!(exec.global_int(0), Some(1));

    // EXISTMETH：未注入方法种类 → 0。
    let exec = run_int(
        VariableStore::new_system(1),
        &["FUNC_A"],
        "EXISTMETH",
        |b| vec![b.str_const("FUNC_A")],
    )
    .expect("EXISTMETH");
    assert_eq!(exec.global_int(0), Some(0));

    // 装配侧注入 #FUNCTION 种类 2：EXISTFUNCTION=2、EXISTMETH=1。
    let mut store = VariableStore::new_system(1);
    store.set_user_function_kind("FUNC_A", 2);
    let exec = run_int(store, &["FUNC_A"], "EXISTFUNCTION", |b| {
        vec![b.str_const("FUNC_A")]
    })
    .expect("EXISTFUNCTION injected");
    assert_eq!(exec.global_int(0), Some(2));

    let mut store = VariableStore::new_system(1);
    store.set_user_function_kind("FUNC_A", 2);
    let exec = run_int(store, &["FUNC_A"], "EXISTMETH", |b| {
        vec![b.str_const("FUNC_A")]
    })
    .expect("EXISTMETH injected");
    assert_eq!(exec.global_int(0), Some(1));
}

#[test]
fn enumfunc_injected_function_names_have_deterministic_sorted_tail() {
    let mut store = VariableStore::new_system(1);
    for name in ["FUNC_Z", "FUNC_A", "FUNC_M", "FUNC_A"] {
        store.set_user_function_kind(name, 2);
    }
    let exec = run_int(store, &[], "ENUMFUNCWITH", |b| {
        vec![b.str_const("FUNC")]
    })
    .expect("ENUMFUNCWITH injected");
    assert_eq!(exec.global_int(0), Some(3));
    for (i, want) in ["FUNC_A", "FUNC_M", "FUNC_Z"].iter().enumerate() {
        assert_eq!(
            exec.system_store()
                .read_str("RESULTS", &[i as i64])
                .expect("RESULT name")
                .to_string(),
            *want
        );
    }
}

#[test]
fn isdefined_queries_injected_macro_table() {
    let mut store = VariableStore::new_system(1);
    store.set_macro_names(vec!["MYMACRO".to_string()]);
    let exec = run_int(store, &[], "ISDEFINED", |b| {
        vec![b.str_const("MYMACRO")]
    })
    .expect("ISDEFINED hit");
    assert_eq!(exec.global_int(0), Some(1));

    let exec = run_int(VariableStore::new_system(1), &[], "ISDEFINED", |b| {
        vec![b.str_const("NOPE")]
    })
    .expect("ISDEFINED miss");
    assert_eq!(exec.global_int(0), Some(0));
}

#[test]
fn xml_get_ref_target_writes_string_array() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let key = b.str_const("d");
    let xml = b.str_const("<r><a>x</a><a>y</a></r>");
    let doc = b.add_func_call("XML_DOCUMENT", &[key, xml]);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: doc,
        },
    );
    // 第 3 参为 RESULTS 字符串数组 VarRef（ref 通道保留身份，不按值求值）。
    let results_rec = b.add_sys_ref("RESULTS", &[]);
    let results_expr = b.var_expr(VarRef::SysStr(results_rec));
    let key2 = b.str_const("d");
    let path = b.str_const("/r/a");
    // 第 4 参 style=1（InnerText）：缺省 0=Value，元素节点取空串（XmlMethods.kt:310,346-351）。
    let style = b.int_const(1);
    let get = b.add_func_call("XML_GET_BYNAME", &[key2, path, results_expr, style]);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: get,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(2), "XML_GET 命中 2 节点");

    let id = exec
        .system_store()
        .def_id("RESULTS")
        .expect("RESULTS system string array");
    let r0 = exec.system_store().read_str_def(id, &[0]).unwrap();
    let r1 = exec.system_store().read_str_def(id, &[1]).unwrap();
    assert_eq!(r0.to_string(), "x");
    assert_eq!(r1.to_string(), "y");
}
