//! W26-L2 ARRAYMSORT / ARRAYMSORTEX 端到端冒烟（Kotlin fn/VarWriteMethods.kt:194-232,506-715）。
//!
//! 经编译表达式活分派（expr.rs `eval_func_call` → `eval_array_msort_call`），
//! 夹具镜像 tests/array_fold.rs（ProgramBuilder + VariableStore + KernelExec）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, OP_RETURN,
};
use rusera_vm_store::{Storage, VarDef, VarType, VariableStore};
use rusera_vm_types::{ErbError, ErbStr};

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

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

fn code_message(e: &CallError) -> String {
    match e.erb() {
        Some(ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn write_int(store: &mut VariableStore, name: &str, idx: &[i64], value: i64) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store.write_int_def(id, idx, value).expect("write int def");
}

fn write_str(store: &mut VariableStore, name: &str, idx: &[i64], value: &str) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store
        .write_str_def(id, idx, &ErbStr::from_str(value))
        .expect("write str def");
}

fn read_int(store: &VariableStore, name: &str, idx: &[i64]) -> i64 {
    let id = store.def_id(name).unwrap();
    store.read_int_def(id, idx).expect("read int def")
}

fn read_str(store: &VariableStore, name: &str, idx: &[i64]) -> String {
    let id = store.def_id(name).unwrap();
    String::from_utf16_lossy(store.read_str_def(id, idx).unwrap().units())
}

enum Arg {
    SysRef { name: &'static str, is_str: bool, idx: Vec<i64> },
    Int(i64),
    Str(&'static str),
}

fn run_call(
    store: VariableStore,
    fn_name: &str,
    args: &[Arg],
) -> Result<(i64, KernelExec), String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let mut exprs = Vec::new();
    for a in args {
        match a {
            Arg::SysRef { name, is_str, idx } => {
                let zero = b.int_const(0);
                let ref_exprs: Vec<_> = idx.iter().map(|_| zero).collect();
                let sys_rec = b.add_sys_ref(name, &ref_exprs);
                exprs.push(if *is_str {
                    b.var_expr(VarRef::SysStr(sys_rec))
                } else {
                    b.var_expr(VarRef::SysInt(sys_rec))
                });
            }
            Arg::Int(n) => exprs.push(b.int_const(*n)),
            Arg::Str(s) => exprs.push(b.str_const(s)),
        }
    }
    let call = b.add_func_call(fn_name, &exprs);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    let out = exec.call_function("MAIN", 100, 0).map_err(|e| code_message(&e))?;
    Ok((return_int(&out), exec))
}

fn flag_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for (i, v) in [3i64, 1, 4, 1].into_iter().enumerate() {
        write_int(&mut store, "FLAG", &[i as i64], v);
    }
    for (i, v) in ["c", "a", "d", "b"].into_iter().enumerate() {
        write_str(&mut store, "STR", &[i as i64], v);
    }
    store
}

/// ARRAYMSORTEX 夹具：FLAG 整型键 + 紧容量用户字符串数组 NAMES（每项是待重排变量名）。
fn ex_store(flag_vals: &[i64], names: &[&str]) -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for (i, v) in flag_vals.iter().enumerate() {
        write_int(&mut store, "FLAG", &[i as i64], *v);
    }
    let next_idx = store
        .defs()
        .iter()
        .filter(|d| d.storage == Storage::GStr1)
        .map(|d| d.index)
        .max()
        .unwrap_or(0)
        + 1;
    let id = store.define(VarDef {
        name: "NAMES".to_string(),
        storage: Storage::GStr1,
        index: next_idx,
        dims: [names.len() as u32, 0, 0],
        rank: 1,
        typ: VarType::Str,
        is_forbid: false,
        writable: true,
        is_const: false,
        is_global: true,
        private_of: None,
        is_user: true,
        row_len: names.len() as u64,
    });
    for (i, n) in names.iter().enumerate() {
        store
            .write_str_def(id, &[i as i64], &ErbStr::from_str(n))
            .expect("write NAMES");
    }
    store
}

#[test]
fn arraymsort_int_key_reorders_all_views() {
    // FLAG=[3,1,4,1] 升序序 [1,3,0,2]；STR=["c","a","d","b"] 同步重排。
    let (ret, exec) = run_call(
        flag_store(),
        "ARRAYMSORT",
        &[
            Arg::SysRef { name: "FLAG", is_str: false, idx: vec![0] },
            Arg::SysRef { name: "STR", is_str: true, idx: vec![0] },
        ],
    )
    .unwrap();
    assert_eq!(ret, 1);
    let s = exec.system_store();
    assert_eq!([0, 1, 2, 3].map(|i| read_int(s, "FLAG", &[i])), [1, 1, 3, 4]);
    assert_eq!(
        [0, 1, 2, 3].map(|i| read_str(s, "STR", &[i])),
        ["a", "b", "c", "d"]
    );
}

#[test]
fn arraymsort_str_key_reorders_int_view() {
    // 字符串键 STR=["c","a","d","b"] 升序序 [1,3,0,2]；FLAG 同步重排。
    let (ret, exec) = run_call(
        flag_store(),
        "ARRAYMSORT",
        &[
            Arg::SysRef { name: "STR", is_str: true, idx: vec![0] },
            Arg::SysRef { name: "FLAG", is_str: false, idx: vec![0] },
        ],
    )
    .unwrap();
    assert_eq!(ret, 1);
    let s = exec.system_store();
    assert_eq!([0, 1, 2, 3].map(|i| read_int(s, "FLAG", &[i])), [1, 1, 3, 4]);
    assert_eq!(
        [0, 1, 2, 3].map(|i| read_str(s, "STR", &[i])),
        ["a", "b", "c", "d"]
    );
}

#[test]
fn arraymsortex_descending_and_num_limit() {
    // 降序：FLAG=[3,1,4,1] → [4,3,1,1]；名字数组 NAMES=["FLAG"]。
    let (ret, exec) = run_call(
        ex_store(&[3, 1, 4, 1], &["FLAG"]),
        "ARRAYMSORTEX",
        &[
            Arg::SysRef { name: "FLAG", is_str: false, idx: vec![0] },
            Arg::SysRef { name: "NAMES", is_str: true, idx: vec![0] },
            Arg::Int(0),
            Arg::Int(-1),
        ],
    )
    .unwrap();
    assert_eq!(ret, 1);
    let s = exec.system_store();
    assert_eq!([0, 1, 2, 3].map(|i| read_int(s, "FLAG", &[i])), [4, 3, 1, 1]);

    // num=2 只排前 2 个：[3,1] 升序 → FLAG=[1,3,4,1]。
    let (ret2, exec2) = run_call(
        ex_store(&[3, 1, 4, 1], &["FLAG"]),
        "ARRAYMSORTEX",
        &[
            Arg::SysRef { name: "FLAG", is_str: false, idx: vec![0] },
            Arg::SysRef { name: "NAMES", is_str: true, idx: vec![0] },
            Arg::Int(1),
            Arg::Int(2),
        ],
    )
    .unwrap();
    assert_eq!(ret2, 1);
    let s2 = exec2.system_store();
    assert_eq!([0, 1, 2, 3].map(|i| read_int(s2, "FLAG", &[i])), [1, 3, 4, 1]);
}

#[test]
fn arraymsortex_string_name_arg0() {
    // 第 1 参为变量名字符串字面量 "FLAG"（Kotlin convertKey 字符串分支）。
    let (ret, exec) = run_call(
        ex_store(&[3, 1, 4, 1], &["FLAG"]),
        "ARRAYMSORTEX",
        &[
            Arg::Str("FLAG"),
            Arg::SysRef { name: "NAMES", is_str: true, idx: vec![0] },
            Arg::Int(1),
            Arg::Int(-1),
        ],
    )
    .unwrap();
    assert_eq!(ret, 1);
    let s = exec.system_store();
    assert_eq!([0, 1, 2, 3].map(|i| read_int(s, "FLAG", &[i])), [1, 1, 3, 4]);
}
