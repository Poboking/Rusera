//! W27-L4 定向单测：Input 族 + WAIT/WAITANYKEY + INPUTANY + INPUTMOUSEKEY 超时 +
//! INITRAND + SAVEGAME/LOADGAME/SAVELOADGAME  dispatch 真实挂槽。
//!
//! 语义锚：
//! - INPUTANY 整数/字符串互斥写回：Kotlin StatementExecutor.kt:781-792。
//! - INPUTMOUSEKEY 超时组 RESULT:0..5=4,0,0,0,0,0：C# EmueraConsole.cs:1044-1048。
//! - INITRAND=SetRand(RANDDATA)：C# VariableEvaluator.cs:222-225；Kotlin :559-568。
//! - WAIT/WAITANYKEY：C# FunctionIdentifier.cs:762-798；Kotlin :700-725。
//! - SAVEGAME/LOADGAME/SAVELOADGAME：exec save_statements::h_save_load_game → GameSave 钩子。
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::rc::Rc;

use rusera_vm_exec::{
    Awaiting, ExecConfig, ExtendedYield, FlatImage, FuncMeta, GameSave, GameSaveError, KernelExec,
    PrintKind, ProgramBuilder, Site, StepOutcome, VarRef, WaitSpec, YieldKind, NO_EXPR, OP_PRINTV,
    OP_RETURN, OP_SAVE_LOAD_GAME, OP_WAIT_INPUT, OP_W19_LONG, INPUT_KIND_ANYVALUE,
    INPUT_KIND_MOUSEKEY,
};
use rusera_vm_input::keymap::VirtualKey;
use rusera_vm_input::wait::WaitValue;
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

fn return_int(ext: ExtendedYield) -> i64 {
    match ext {
        ExtendedYield::Yield(StepOutcome {
            kind: YieldKind::Returned {
                has_value: true,
                int,
                ..
            },
            ..
        }) => int,
        other => panic!("expected Yield(Returned int), got {other:?}"),
    }
}

fn console_text(exec: &mut KernelExec<FlatImage>) -> String {
    let mut out = String::new();
    for chunk in exec.console_delta(0).chunks {
        match chunk.kind {
            PrintKind::Text => out.push_str(&chunk.text.to_string()),
            PrintKind::Newline => out.push('\n'),
        }
    }
    out
}

fn enter_wait(img: FlatImage) -> KernelExec<FlatImage> {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let _ = exec.call_function("MAIN", 100, 0).expect("MAIN to wait");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    exec
}

// ---------- WAIT / WAITANYKEY（Site::WaitInput → OP_WAIT_INPUT） ----------

fn build_wait(spec: Option<WaitSpec>) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("MAIN", 0, 2));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    if let Some(s) = spec {
        b.set_wait_spec(pc, s);
    }
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

#[test]
fn wait_anykey_spec_flows_through_await_and_ack_resumes() {
    // WAITANYKEY：runtime lowering 显式登记 WaitSpec::AnyKey；Ack 提交续跑。
    let mut exec = enter_wait(build_wait(Some(WaitSpec::AnyKey)));
    assert_eq!(exec.wait_spec(), Some(&WaitSpec::AnyKey));
    let ext = exec
        .resume_with(WaitValue::Ack, 100, 100)
        .expect("resume");
    assert_eq!(return_int(ext), 0);
}

#[test]
fn wait_without_explicit_spec_defaults_to_anykey_confirmation() {
    // WAIT（EnterKey 形态）headless 复用 AnyKey 确认面；无 spec 时 vm 默认 AnyKey。
    let mut exec = enter_wait(build_wait(None));
    assert_eq!(exec.wait_spec(), Some(&WaitSpec::AnyKey));
    let ext = exec
        .resume_with(WaitValue::Ack, 100, 100)
        .expect("resume");
    assert_eq!(return_int(ext), 0);
}

// ---------- INPUTANY（整数 / 字符串互斥写回） ----------

fn build_anyvalue_int() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_ANYVALUE,
            time: NO_EXPR,
            def: NO_EXPR,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

fn build_anyvalue_text() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 1);
    b.add_func(meta("MAIN", 0, 3));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_ANYVALUE,
            time: NO_EXPR,
            def: NO_EXPR,
        },
    );
    let g = b.var_expr(VarRef::GlobalStr(0));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: g,
            newline: false,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

#[test]
fn inputany_numeric_submit_writes_result_zero() {
    let mut exec = enter_wait(build_anyvalue_int());
    let units: Vec<u16> = "42".encode_utf16().collect();
    let ext = exec
        .resume_with(WaitValue::Text(units), 100, 100)
        .expect("resume");
    assert_eq!(return_int(ext), 42);
}

#[test]
fn inputany_non_numeric_submit_writes_results_zero() {
    let mut exec = enter_wait(build_anyvalue_text());
    let units: Vec<u16> = "abc".encode_utf16().collect();
    let ext = exec
        .resume_with(WaitValue::Text(units), 100, 100)
        .expect("resume");
    assert!(matches!(
        ext,
        ExtendedYield::Yield(StepOutcome {
            kind: YieldKind::Returned { has_value: false, .. },
            ..
        })
    ));
    assert!(console_text(&mut exec).contains("abc"));
}

// ---------- INPUTMOUSEKEY（键码提交 + 超时整组） ----------

fn build_mousekey(time_ms: Option<i64>) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(8, 0);
    let t = match time_ms {
        Some(ms) => b.int_const(ms),
        None => NO_EXPR,
    };
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_MOUSEKEY,
            time: t,
            def: NO_EXPR,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

#[test]
fn inputmousekey_key_submit_writes_key_code() {
    let mut exec = enter_wait(build_mousekey(None));
    let ext = exec
        .resume_with(WaitValue::Key(VirtualKey::from_u8(0x41)), 100, 100)
        .expect("resume");
    assert_eq!(return_int(ext), 0x41);
}

#[test]
fn inputmousekey_timeout_writes_result_group_four_then_zeros() {
    // 超时：RESULT:0=4（C# EmueraConsole.cs:1044-1048），RETURN GlobalInt(0) 读到 4。
    let mut exec = enter_wait(build_mousekey(Some(100)));
    for i in 1..6 {
        exec.write_global_int(i, 77).unwrap();
    }
    let ext = exec.resume_timeout(100, 100).expect("timeout");
    assert_eq!(return_int(ext), 4);
    assert_eq!(exec.global_int(0), Some(4));
    for i in 1..6 {
        assert_eq!(exec.global_int(i), Some(0), "lowered RESULT:{i} must mirror timeout group");
    }
}

// ---------- INITRAND（SetRand(RANDDATA) 状态装载） ----------

fn build_initrand() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_W19_LONG,
        Site::W19Long {
            kind: 8, // long_kind::INIT_RAND
            a: NO_EXPR,
            b: NO_EXPR,
            c: NO_EXPR,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

#[test]
fn initrand_loads_randdata_state_into_sfmt() {
    let mut exec = KernelExec::new(build_initrand(), ExecConfig::default());
    // 预置 RANDDATA：[0]=0x12345678、[623]=0xdeadbeef、[624]=-1（idx 符号扩展）。
    let mut words = [0u64; rusera_vm_rng::RANDDATA_LEN];
    words[0] = 0x1234_5678;
    words[623] = 0xdead_beef;
    words[624] = (-1i64) as u64;
    for (i, w) in words.iter().enumerate() {
        exec.system_store_mut()
            .write_int("RANDDATA", &[i as i64], *w as i64)
            .expect("write RANDDATA");
    }
    let outcome = exec.call_function("MAIN", 100, 0).expect("MAIN");
    assert!(matches!(outcome.kind, YieldKind::Returned { .. }));
    let loaded = exec.rng_state_words();
    assert_eq!(loaded[0], 0x1234_5678);
    assert_eq!(loaded[623], 0xdead_beef);
    assert_eq!(loaded[624], u64::MAX); // idx=-1 符号扩展
}

// ---------- SAVEGAME / LOADGAME / SAVELOADGAME → GameSave 钩子 ----------

#[derive(Default)]
struct RecordingGameSave {
    save_calls: Rc<Cell<u32>>,
    load_calls: Rc<Cell<u32>>,
}

impl GameSave for RecordingGameSave {
    fn save_slot(
        &mut self,
        _slot: i64,
        _save_text: &str,
        _store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        Ok(())
    }
    fn load_slot(&mut self, _slot: i64, _store: &mut VariableStore) -> Result<(), GameSaveError> {
        Ok(())
    }
    fn delete_slot(&mut self, _slot: i64) -> Result<(), GameSaveError> {
        Ok(())
    }
    fn save_chara(
        &mut self,
        _name: &str,
        _mes: &str,
        _charas: &[i64],
        _store: &VariableStore,
    ) -> i64 {
        1
    }
    fn load_chara(&mut self, _name: &str, _store: &mut VariableStore) -> i64 {
        1
    }
    fn save_var(
        &mut self,
        _name: &str,
        _mes: &str,
        _var_names: &[String],
        _store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        Ok(())
    }
    fn load_var(&mut self, _name: &str, _store: &mut VariableStore) -> i64 {
        1
    }
    fn reset_global(&mut self, _store: &mut VariableStore) {}
    fn save_game(&mut self, _store: &VariableStore) -> Result<(), GameSaveError> {
        self.save_calls.set(self.save_calls.get() + 1);
        Ok(())
    }
    fn load_game(&mut self, _store: &mut VariableStore) -> Result<(), GameSaveError> {
        self.load_calls.set(self.load_calls.get() + 1);
        Ok(())
    }
}

fn build_save_load_game(save: bool) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_SAVE_LOAD_GAME,
        Site::SaveLoadGame { save },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

fn run_game_slot(save: bool) -> (Rc<Cell<u32>>, Rc<Cell<u32>>) {
    let save_calls = Rc::new(Cell::new(0));
    let load_calls = Rc::new(Cell::new(0));
    let hook = RecordingGameSave {
        save_calls: save_calls.clone(),
        load_calls: load_calls.clone(),
    };
    let mut exec = KernelExec::new(build_save_load_game(save), ExecConfig::default());
    exec.set_game_save(Some(Box::new(hook)));
    let outcome = exec.call_function("MAIN", 100, 0).expect("MAIN");
    assert!(matches!(outcome.kind, YieldKind::Returned { .. }));
    (save_calls, load_calls)
}

#[test]
fn savegame_and_saveloadgame_save_branch_dispatch_to_hook() {
    let (save_calls, load_calls) = run_game_slot(true);
    assert_eq!(save_calls.get(), 1);
    assert_eq!(load_calls.get(), 0);
}

#[test]
fn loadgame_and_saveloadgame_load_branch_dispatch_to_hook() {
    let (save_calls, load_calls) = run_game_slot(false);
    assert_eq!(save_calls.get(), 0);
    assert_eq!(load_calls.get(), 1);
}
