//! W20-L1 存档/读档语句族 exec 定向单测（fake [`GameSave`] 钩子，走完整 dispatch 链）。
//!
//! 覆盖：SAVEDATA 三参校验（负数 / 超 int.Max / 含 '\n' → CodeEE，C# Process.cs:1327-1349）、
//! saveText 透传钩子、LOADDATA 缺档 Fault（VariableEvaluator.cs:2687-2730）、DELDATA、
//! RESETGLOBAL 清全局并调宿主、SAVECHARA/LOADCHARA（C# SaveChara void 不写 RESULT；
//! LoadChara 写 RESULT=1/0，VariableEvaluator.cs:2248-2309）、SAVEVAR/LOADVAR、无钩子不 panic。
//!
//! 真实 FS 字节口径在 `rusera-vm-save/tests/fs_game_save.rs`；lowering 在
//! `rusera-vm-runtime/tests/save_statements_lowering.rs`。
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, GameSave, GameSaveError, KernelExec, ProgramBuilder,
    Site, StepOutcome, VarRef, YieldKind, NO_EXPR, OP_ASSIGN, OP_DEL_DATA, OP_LOAD_DATA,
    OP_LOAD_VAR, OP_RESET_GLOBAL, OP_RETURN, OP_SAVE_DATA, OP_SAVE_LOAD_GAME, OP_SAVE_VAR,
    OP_W19_LONG, OP_LOADCHARA, OP_SAVECHARA,
};
use rusera_vm_store::VariableStore;
use rusera_vm_types::{CodeErrorKind, ErbError};

struct FakeState {
    save_slot_calls: Vec<(i64, String)>,
    load_slot_calls: Vec<i64>,
    delete_calls: Vec<i64>,
    save_chara_calls: Vec<(String, String, Vec<i64>)>,
    load_chara_calls: Vec<String>,
    save_var_calls: Vec<(String, String)>,
    save_var_names_calls: Vec<Vec<String>>,
    load_var_calls: Vec<String>,
    reset_calls: u32,
    save_slot_result: Result<(), GameSaveError>,
    load_slot_result: Result<(), GameSaveError>,
    delete_result: Result<(), GameSaveError>,
    save_chara_result: i64,
    load_chara_result: i64,
    save_var_result: Result<(), GameSaveError>,
    load_var_result: i64,
}

impl Default for FakeState {
    fn default() -> Self {
        Self {
            save_slot_calls: Vec::new(),
            load_slot_calls: Vec::new(),
            delete_calls: Vec::new(),
            save_chara_calls: Vec::new(),
            load_chara_calls: Vec::new(),
            save_var_calls: Vec::new(),
            save_var_names_calls: Vec::new(),
            load_var_calls: Vec::new(),
            reset_calls: 0,
            save_slot_result: Ok(()),
            load_slot_result: Ok(()),
            delete_result: Ok(()),
            save_chara_result: 1,
            load_chara_result: 1,
            save_var_result: Ok(()),
            load_var_result: 1,
        }
    }
}

struct SharedHook(Rc<RefCell<FakeState>>);

impl GameSave for SharedHook {
    fn save_slot(
        &mut self,
        slot: i64,
        save_text: &str,
        _store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        let mut s = self.0.borrow_mut();
        s.save_slot_calls.push((slot, save_text.to_string()));
        s.save_slot_result.clone()
    }

    fn load_slot(&mut self, slot: i64, _store: &mut VariableStore) -> Result<(), GameSaveError> {
        let mut s = self.0.borrow_mut();
        s.load_slot_calls.push(slot);
        s.load_slot_result.clone()
    }

    fn delete_slot(&mut self, slot: i64) -> Result<(), GameSaveError> {
        let mut s = self.0.borrow_mut();
        s.delete_calls.push(slot);
        s.delete_result.clone()
    }

    fn save_chara(
        &mut self,
        name: &str,
        mes: &str,
        charas: &[i64],
        _store: &VariableStore,
    ) -> i64 {
        let mut s = self.0.borrow_mut();
        s.save_chara_calls
            .push((name.to_string(), mes.to_string(), charas.to_vec()));
        s.save_chara_result
    }

    fn load_chara(&mut self, name: &str, _store: &mut VariableStore) -> i64 {
        let mut s = self.0.borrow_mut();
        s.load_chara_calls.push(name.to_string());
        s.load_chara_result
    }

    fn save_var(
        &mut self,
        name: &str,
        mes: &str,
        var_names: &[String],
        _store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        let mut s = self.0.borrow_mut();
        s.save_var_calls.push((name.to_string(), mes.to_string()));
        s.save_var_names_calls.push(var_names.to_vec());
        s.save_var_result.clone()
    }

    fn load_var(&mut self, name: &str, _store: &mut VariableStore) -> i64 {
        let mut s = self.0.borrow_mut();
        s.load_var_calls.push(name.to_string());
        s.load_var_result
    }

    fn reset_global(&mut self, _store: &mut VariableStore) {
        self.0.borrow_mut().reset_calls += 1;
    }
}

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

fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn returned_int(out: Result<StepOutcome, CallError>) -> i64 {
    match out.expect("MAIN returns").kind {
        YieldKind::Returned { has_value, int } => {
            assert!(has_value, "explicit RETURN value expected");
            int
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
}

fn assert_codeee(out: &Result<StepOutcome, CallError>) {
    match out {
        Err(CallError::Erb(ErbError::Code { kind, .. })) => {
            assert_eq!(*kind, CodeErrorKind::Other);
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

fn assert_exeefault(out: &Result<StepOutcome, CallError>) {
    match out {
        Err(CallError::Erb(ErbError::Exec { .. })) => {}
        other => panic!("expected ExeEE/Fault, got {other:?}"),
    }
}

fn with_hook(img: FlatImage, state: Rc<RefCell<FakeState>>) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_game_save(Some(Box::new(SharedHook(Rc::clone(&state)))));
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

#[test]
fn savedata_negative_and_too_large_and_newline_are_codeee() {
    // 负数 slot。
    let img = build_main(|b| {
        let slot = b.int_const(-1);
        let text = b.str_const("ok");
        b.add_stmt(OP_SAVE_DATA, Site::SaveData { slot, text });
    });
    let (_, out) = run(img);
    assert_codeee(&out);

    // 超 int.MaxValue。
    let img = build_main(|b| {
        let slot = b.int_const(2_147_483_648_i64);
        let text = b.str_const("ok");
        b.add_stmt(OP_SAVE_DATA, Site::SaveData { slot, text });
    });
    let (_, out) = run(img);
    assert_codeee(&out);

    // saveText 含 '\n'（C# Process.cs:1327-1349）。
    let img = build_main(|b| {
        let slot = b.int_const(3);
        let text = b.str_const("line1\nline2");
        b.add_stmt(OP_SAVE_DATA, Site::SaveData { slot, text });
    });
    let (_, out) = run(img);
    assert_codeee(&out);
}

#[test]
fn savedata_ok_passes_slot_and_save_text_to_hook() {
    let state = Rc::new(RefCell::new(FakeState::default()));
    let img = build_main(|b| {
        let slot = b.int_const(3);
        let text = b.str_const("存档提示");
        b.add_stmt(OP_SAVE_DATA, Site::SaveData { slot, text });
    });
    let (exec, out) = with_hook(img, Rc::clone(&state));
    assert!(out.is_ok(), "{out:?}");
    assert!(exec.latched_error().is_none());
    assert_eq!(state.borrow().save_slot_calls, vec![(3, "存档提示".to_string())]);
}

#[test]
fn savedata_without_hook_faults_without_panic() {
    let img = build_main(|b| {
        let slot = b.int_const(1);
        let text = b.str_const("x");
        b.add_stmt(OP_SAVE_DATA, Site::SaveData { slot, text });
    });
    let (exec, out) = run(img);
    assert_exeefault(&out);
    assert!(exec.latched_error().is_some());
    assert!(!exec.has_game_save());
}

#[test]
fn loaddata_missing_slot_fault_and_ok() {
    // 缺档：钩子返回 Fault → ExeEE（C# NotExistPath）。
    let state = Rc::new(RefCell::new(FakeState {
        load_slot_result: Err(GameSaveError::fault("slot not found")),
        ..Default::default()
    }));
    let img = build_main(|b| {
        let slot = b.int_const(7);
        b.add_stmt(OP_LOAD_DATA, Site::LoadData { slot });
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert_exeefault(&out);
    assert_eq!(state.borrow().load_slot_calls, vec![7]);

    // 成功：钩子 Ok，语句正常推进。
    let state = Rc::new(RefCell::new(FakeState::default()));
    let img = build_main(|b| {
        let slot = b.int_const(2);
        b.add_stmt(OP_LOAD_DATA, Site::LoadData { slot });
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(state.borrow().load_slot_calls, vec![2]);
}

#[test]
fn deldata_calls_hook_and_readonly_maps_codeee() {
    let state = Rc::new(RefCell::new(FakeState {
        delete_result: Err(GameSaveError::code("read-only save")),
        ..Default::default()
    }));
    let img = build_main(|b| {
        let slot = b.int_const(5);
        b.add_stmt(OP_DEL_DATA, Site::DelData { slot });
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert_codeee(&out);
    assert_eq!(state.borrow().delete_calls, vec![5]);

    let state = Rc::new(RefCell::new(FakeState::default()));
    let img = build_main(|b| {
        let slot = b.int_const(5);
        b.add_stmt(OP_DEL_DATA, Site::DelData { slot });
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(state.borrow().delete_calls, vec![5]);
}

#[test]
fn resetglobal_clears_flat_globals_and_calls_host() {
    let state = Rc::new(RefCell::new(FakeState::default()));
    let img = build_main(|b| {
        let seven = b.int_const(7);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalInt(0),
                expr: seven,
            },
        );
        b.add_stmt(OP_RESET_GLOBAL, Site::ResetGlobal);
        let result = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: result });
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert_eq!(returned_int(out), 0);
    assert_eq!(state.borrow().reset_calls, 1);
}

#[test]
fn savechara_invokes_hook_without_writing_result() {
    let state = Rc::new(RefCell::new(FakeState {
        save_chara_result: 1,
        ..Default::default()
    }));
    let img = build_main(|b| {
        let name = b.str_const("chara_a");
        let mes = b.str_const("描述");
        let chara = b.int_const(3);
        b.add_stmt(
            OP_W19_LONG,
            Site::W19Long {
                kind: 3,
                a: name,
                b: mes,
                c: chara,
            },
        );
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(
        state.borrow().save_chara_calls,
        vec![("chara_a".to_string(), "描述".to_string(), vec![3])]
    );
}

#[test]
fn loadchara_writes_result_one_or_zero() {
    for (result, expected) in [(1_i64, 1_i64), (0_i64, 0_i64)] {
        let state = Rc::new(RefCell::new(FakeState {
            load_chara_result: result,
            ..Default::default()
        }));
        let img = build_main(|b| {
            let name = b.str_const("chara_a");
            b.add_stmt(
                OP_W19_LONG,
                Site::W19Long {
                    kind: 2,
                    a: name,
                    b: NO_EXPR,
                    c: NO_EXPR,
                },
            );
            let r = b.var_expr(VarRef::GlobalInt(0));
            b.add_stmt(OP_RETURN, Site::Return { expr: r });
        });
        let (_, out) = with_hook(img, Rc::clone(&state));
        assert_eq!(returned_int(out), expected);
        assert_eq!(state.borrow().load_chara_calls, vec!["chara_a".to_string()]);
    }
}

#[test]
fn savevar_and_loadvar_result() {
    let state = Rc::new(RefCell::new(FakeState::default()));
    let img = build_main(|b| {
        let name = b.str_const("var_set");
        let mes = b.str_const("变量档");
        b.add_stmt(
            OP_SAVE_VAR,
            Site::SaveVar {
                name,
                mes,
                vars: NO_EXPR,
            },
        );
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(
        state.borrow().save_var_calls,
        vec![("var_set".to_string(), "变量档".to_string())]
    );

    for (result, expected) in [(1_i64, 1_i64), (0_i64, 0_i64)] {
        let state = Rc::new(RefCell::new(FakeState {
            load_var_result: result,
            ..Default::default()
        }));
        let img = build_main(|b| {
            let name = b.str_const("var_set");
            b.add_stmt(OP_LOAD_VAR, Site::LoadVar { name });
            let r = b.var_expr(VarRef::GlobalInt(0));
            b.add_stmt(OP_RETURN, Site::Return { expr: r });
        });
        let (_, out) = with_hook(img, Rc::clone(&state));
        assert_eq!(returned_int(out), expected);
        assert_eq!(state.borrow().load_var_calls, vec!["var_set".to_string()]);
    }
}

#[test]
fn saveloadgame_without_menu_host_faults_not_panic() {
    // headless 默认 trait 实现显式 Fault（C# 是交互菜单态）；语句链不 panic。
    let img = build_main(|b| {
        b.add_stmt(OP_SAVE_LOAD_GAME, Site::SaveLoadGame { save: true });
    });
    let (_, out) = run(img);
    assert_exeefault(&out);
}

#[test]
fn savevar_list_forwards_names_from_side_table_to_hook() {
    let state = Rc::new(RefCell::new(FakeState::default()));
    let img = build_main(|b| {
        let name = b.str_const("subset");
        let mes = b.str_const("subset message");
        let start = b.push_savevar_name("FLAG".to_string());
        assert_eq!(start, 0);
        assert_eq!(b.push_savevar_name("GLOBAL".to_string()), 1);
        b.add_stmt(
            OP_SAVE_VAR,
            Site::SaveVarList { name, mes, names_start: start, names_len: 2 },
        );
    });
    let (_, out) = with_hook(img, Rc::clone(&state));
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(state.borrow().save_var_names_calls, vec![vec!["FLAG".to_string(), "GLOBAL".to_string()]]);
}

#[test]
fn dedicated_load_save_chara_opcodes_bypass_w19long_wrappers() {
    let load_state = Rc::new(RefCell::new(FakeState { load_chara_result: 1, ..Default::default() }));
    let img = build_main(|b| {
        let name = b.str_const("load.dat");
        b.add_stmt(OP_LOADCHARA, Site::W19Long { kind: 2, a: name, b: NO_EXPR, c: NO_EXPR });
        let r = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: r });
    });
    let (_, out) = with_hook(img, Rc::clone(&load_state));
    assert_eq!(returned_int(out), 1);
    assert_eq!(load_state.borrow().load_chara_calls, vec!["load.dat".to_string()]);

    let save_state = Rc::new(RefCell::new(FakeState { save_chara_result: 1, ..Default::default() }));
    let img = build_main(|b| {
        let name = b.str_const("save.dat");
        let mes = b.str_const("saved");
        b.add_stmt(OP_SAVECHARA, Site::W19Long { kind: 3, a: name, b: mes, c: NO_EXPR });
    });
    let (_, out) = with_hook(img, Rc::clone(&save_state));
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(save_state.borrow().save_chara_calls, vec![("save.dat".to_string(), "saved".to_string(), Vec::new())]);
}
