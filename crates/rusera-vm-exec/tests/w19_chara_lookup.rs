//! W19 收口回归：GETCHARA / GETSPCHARA 引擎侧接管（store 角色表按 NO 扫描）。
//!
//! 语义锚：
//! - C# `FunctionMethodCreator.cs:3133-3152`（GETCHARA：SP 关 → `GetChara`；SP 开 →
//!   第 2 参非 0 先 `GetChara_UseSp(no,false)` 再 `GetChara_UseSp(no,true)`，否则 `getSp:false`）、
//!   `:3155-3172`（GETSPCHARA：SP 关 → CodeEE `SPCharacterFeatureDisabled`，SP 开 →
//!   `GetChara_UseSp(no,true)`）；
//! - `VariableEvaluator.cs:1551-1573`（`GetChara` 纯 NO 首命中；`GetChara_UseSp` 多一条
//!   `CFlag[0] != 0 == getSp`）；Kotlin `VarMethods.kt:322-344`。
//!
//! 角色表在系统 store（`NO` / `CFLAG` 为角色 1D 整数变量），`FsCharacterPort` 只持 CSV 模板，
//! 故本行为落在 exec（`vm.rs::eval_chara_lookup` / `scan_chara_by_no`），由 expr 与 AST 两条
//! 内建调用路径共用。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    VarRef, YieldKind, OP_ASSIGN, OP_RETURN,
};
use rusera_vm_host::HostBundle;
use rusera_vm_ports::host_state::CharacterPort;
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

fn write_int(store: &mut VariableStore, name: &str, idx: &[i64], value: i64) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store.write_int_def(id, idx, value).expect("write int def");
}

/// 3 个激活角色槽：NO = [10, 5, 7]；CFLAG[0] = [0, 1, 0]（槽 1 为 SP 角色）。
fn chara_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for _ in 0..3 {
        store.add_chara_slot().expect("activate chara slot");
    }
    for (slot, no) in [(0i64, 10i64), (1, 5), (2, 7)] {
        write_int(&mut store, "NO", &[slot], no);
    }
    write_int(&mut store, "CFLAG", &[1, 0], 1);
    store
}

/// SP 开关测试替身：只回答 `sp_chara_enabled`，其余走 trait 默认 Unsupported。
struct SpPort(bool);

impl CharacterPort for SpPort {
    fn sp_chara_enabled(&mut self) -> bool {
        self.0
    }
}

fn build_call(name: &str, int_args: &[i64]) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let args: Vec<_> = int_args.iter().map(|v| b.int_const(*v)).collect();
    let call = b.add_func_call(name, &args);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    b.finish().expect("valid image")
}

fn run(store: VariableStore, sp_enabled: Option<bool>, name: &str, args: &[i64]) -> Result<i64, String> {
    let img = build_call(name, args);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    if let Some(sp) = sp_enabled {
        let mut host = HostBundle::new();
        host.set_character_port(Some(Box::new(SpPort(sp))));
        exec.set_host(host);
    }
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn getchara_sp_off_scans_no_and_returns_minus_one_on_miss() {
    // C# GetChara（VariableEvaluator.cs:1551-1561）：NO 线性首命中；无命中 -1。
    assert_eq!(run(chara_store(), Some(false), "GETCHARA", &[5]).unwrap(), 1);
    assert_eq!(run(chara_store(), Some(false), "GETCHARA", &[10]).unwrap(), 0);
    assert_eq!(run(chara_store(), Some(false), "GETCHARA", &[99]).unwrap(), -1);
    // SP 关时第 2 参被忽略（C# :3136-3139 只看 !CompatiSPChara 即走 GetChara）。
    assert_eq!(run(chara_store(), Some(false), "GETCHARA", &[5, 1]).unwrap(), 1);
}

#[test]
fn getchara_sp_on_uses_use_sp_predicate() {
    // 第 2 参为 0 / 缺省：GetChara_UseSp(no, getSp:false) → 只命中非 SP 槽。
    assert_eq!(run(chara_store(), Some(true), "GETCHARA", &[5, 0]).unwrap(), -1);
    assert_eq!(run(chara_store(), Some(true), "GETCHARA", &[10]).unwrap(), 0);
    // 第 2 参非 0：先非 SP 再 SP。槽 1 是 SP 角色 → GETCHARA(5,1) = 1。
    assert_eq!(run(chara_store(), Some(true), "GETCHARA", &[5, 1]).unwrap(), 1);
    // 非 SP 槽直接命中，不再回退 SP。
    assert_eq!(run(chara_store(), Some(true), "GETCHARA", &[10, 1]).unwrap(), 0);
}

#[test]
fn getpalamlv_and_getexplv_scan_level_tables_from_one() {
    // C# VariableEvaluator.cs:245-262：`for i in 0..maxlv { if value < table[i+1] { return i } } return maxlv`。
    let level_store = || {
        let mut store = chara_store();
        for (i, v) in [(1i64, 10i64), (2, 30), (3, 60)] {
            write_int(&mut store, "PALAMLV", &[i], v);
            write_int(&mut store, "EXPLV", &[i], v * 10);
        }
        store
    };
    assert_eq!(run(level_store(), None, "GETPALAMLV", &[5, 3]).unwrap(), 0);
    assert_eq!(run(level_store(), None, "GETPALAMLV", &[10, 3]).unwrap(), 1);
    assert_eq!(run(level_store(), None, "GETPALAMLV", &[100, 3]).unwrap(), 3);
    assert_eq!(run(level_store(), None, "GETEXPLV", &[150, 3]).unwrap(), 1);
    assert_eq!(run(level_store(), None, "GETEXPLV", &[600, 3]).unwrap(), 3);
}

#[test]
fn getspchara_sp_on_scans_only_sp_slots_and_sp_off_is_codeee() {
    assert_eq!(run(chara_store(), Some(true), "GETSPCHARA", &[5]).unwrap(), 1);
    assert_eq!(run(chara_store(), Some(true), "GETSPCHARA", &[10]).unwrap(), -1);
    let err = run(chara_store(), Some(false), "GETSPCHARA", &[5]).unwrap_err();
    assert!(
        err.contains("不能在标准设置下使用SP角色相关功能"),
        "unexpected message: {err}"
    );
}