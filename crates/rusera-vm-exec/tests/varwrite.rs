//! W25-L2 `fn/VarWriteMethods.kt` 动态变量写/查 exec 端到端冒烟：
//! - `EXISTVAR` mode=0 位掩码（1=int/2=str/4=const/8=2D/16=3D，Kotlin :489-498）；mode!=0 表达式可解析→1。
//! - `VARSETEX` 区间写（Kotlin :94-164,362-470）：dim1 整段、dim2 固定前导行、str 目标。
//! 写后经 `exec.system_store()` 读回，证明接的是活写通道而非仅返回 1。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, YieldKind,
    OP_RETURN,
};
use rusera_vm_store::VariableStore;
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

enum Arg {
    Str(&'static str),
    Int(i64),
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
            Arg::Str(s) => exprs.push(b.str_const(s)),
            Arg::Int(n) => exprs.push(b.int_const(*n)),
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

#[test]
fn existvar_flags_and_parse_mode() {
    // FLAG：rank1 整型 → 1；DA：rank2 整型 → 1|8=9；TA：rank3 → 1|16=17；STR：rank1 字符串 → 2。
    assert_eq!(
        run_call(VariableStore::new_system(3), "EXISTVAR", &[Arg::Str("FLAG")]).unwrap().0,
        1
    );
    assert_eq!(
        run_call(VariableStore::new_system(3), "EXISTVAR", &[Arg::Str("DA")]).unwrap().0,
        9
    );
    assert_eq!(
        run_call(VariableStore::new_system(3), "EXISTVAR", &[Arg::Str("TA")]).unwrap().0,
        17
    );
    assert_eq!(
        run_call(VariableStore::new_system(3), "EXISTVAR", &[Arg::Str("STR")]).unwrap().0,
        2
    );
    // 不存在 → 0。
    assert_eq!(
        run_call(VariableStore::new_system(3), "EXISTVAR", &[Arg::Str("NO_SUCH_VAR_XYZ")]).unwrap().0,
        0
    );
    // mode!=0：可解析表达式 → 1；不可解析 → 0。
    assert_eq!(
        run_call(
            VariableStore::new_system(3),
            "EXISTVAR",
            &[Arg::Str("1+2"), Arg::Int(1)]
        )
        .unwrap()
        .0,
        1
    );
    assert_eq!(
        run_call(
            VariableStore::new_system(3),
            "EXISTVAR",
            &[Arg::Str("NO_SUCH_VAR_XYZ"), Arg::Int(1)]
        )
        .unwrap()
        .0,
        0
    );
}

#[test]
fn varsetex_dim1_int_range() {
    // VARSETEX("FLAG[0]", 7, all=1, start=0, end=3) → FLAG[0..3]=7。
    let (ret, exec) = run_call(
        VariableStore::new_system(3),
        "VARSETEX",
        &[Arg::Str("FLAG:0"), Arg::Int(7), Arg::Int(1), Arg::Int(0), Arg::Int(3)],
    )
    .unwrap();
    assert_eq!(ret, 1);
    let id = exec.system_store().def_id("FLAG").unwrap();
    for i in 0..3 {
        assert_eq!(exec.system_store().read_int_def(id, &[i]).unwrap(), 7, "FLAG[{i}]");
    }
    // 区间外保持 0。
    assert_eq!(exec.system_store().read_int_def(id, &[3]).unwrap(), 0);
}

#[test]
fn varsetex_dim2_fixed_row() {
    // all=0：固定前缀行 DA[1,*]，末维扫 0..3 → DA[1,0..3]=42；其它行/越界位不动。
    let (ret, exec) = run_call(
        VariableStore::new_system(3),
        "VARSETEX",
        &[Arg::Str("DA:1:0"), Arg::Int(42), Arg::Int(0), Arg::Int(0), Arg::Int(3)],
    )
    .unwrap();
    assert_eq!(ret, 1);
    let id = exec.system_store().def_id("DA").unwrap();
    for j in 0..3 {
        assert_eq!(exec.system_store().read_int_def(id, &[1, j]).unwrap(), 42, "DA[1,{j}]");
    }
    assert_eq!(exec.system_store().read_int_def(id, &[0, 0]).unwrap(), 0);
    assert_eq!(exec.system_store().read_int_def(id, &[1, 3]).unwrap(), 0);
}

#[test]
fn varsetex_dim1_str_range() {
    // 字符串目标：STR[0..3] 逐格写同一值。
    let (ret, exec) = run_call(
        VariableStore::new_system(3),
        "VARSETEX",
        &[Arg::Str("STR:0"), Arg::Str("HELLO"), Arg::Int(1), Arg::Int(0), Arg::Int(3)],
    )
    .unwrap();
    assert_eq!(ret, 1);
    let id = exec.system_store().def_id("STR").unwrap();
    for i in 0..3 {
        let s = exec.system_store().read_str_def(id, &[i]).unwrap();
        assert_eq!(String::from_utf16_lossy(s.units()), "HELLO", "STR[{i}]");
    }
}
