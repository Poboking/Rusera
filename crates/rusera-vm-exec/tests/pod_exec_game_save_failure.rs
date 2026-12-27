//! L31-P4-5：GameSave 1/0 方法失败原因的 exec 侧通道回归。
//!
//! 覆盖：SAVECHARA/LOADCHARA/LOADVAR 的 RESULT 1/0 语义不变；`game_save_failure()`
//! 记录宿主 detail/op、缺 detail 与无 hook 兜底、下一次成功调用清空旧诊断。
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, GameSave, GameSaveError, GameSaveFailure,
    KernelExec, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, NO_EXPR, OP_ASSIGN,
    OP_LOADCHARA, OP_LOAD_VAR, OP_RETURN, OP_SAVECHARA,
};
use rusera_vm_store::VariableStore;

#[derive(Clone)]
struct Entry {
    code: i64,
    failure: Option<GameSaveFailure>,
}

impl Entry {
    fn fail(op: &str, detail: &str) -> Self {
        Self {
            code: 0,
            failure: Some(GameSaveFailure::new(op, detail)),
        }
    }
    fn fail_no_detail() -> Self {
        Self { code: 0, failure: None }
    }
    fn ok() -> Self {
        Self { code: 1, failure: None }
    }
}

struct FakeState {
    save_chara: VecDeque<Entry>,
    load_chara: VecDeque<Entry>,
    load_var: VecDeque<Entry>,
    pending: Option<GameSaveFailure>,
    calls: Vec<String>,
}

impl FakeState {
    fn new() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            save_chara: VecDeque::new(),
            load_chara: VecDeque::new(),
            load_var: VecDeque::new(),
            pending: None,
            calls: Vec::new(),
        }))
    }
}

struct FakeSave(Rc<RefCell<FakeState>>);

impl FakeSave {
    fn pop(queue: &mut VecDeque<Entry>) -> Entry {
        queue.pop_front().unwrap_or_else(Entry::ok)
    }
}

impl GameSave for FakeSave {
    fn save_slot(&mut self, _slot: i64, _text: &str, _store: &VariableStore) -> Result<(), GameSaveError> {
        Ok(())
    }
    fn load_slot(&mut self, _slot: i64, _store: &mut VariableStore) -> Result<(), GameSaveError> {
        Ok(())
    }
    fn delete_slot(&mut self, _slot: i64) -> Result<(), GameSaveError> {
        Ok(())
    }
    fn save_chara(&mut self, name: &str, _mes: &str, _charas: &[i64], _store: &VariableStore) -> i64 {
        let mut s = self.0.borrow_mut();
        s.calls.push(format!("save_chara:{name}"));
        let e = Self::pop(&mut s.save_chara);
        s.pending = e.failure;
        e.code
    }
    fn load_chara(&mut self, name: &str, _store: &mut VariableStore) -> i64 {
        let mut s = self.0.borrow_mut();
        s.calls.push(format!("load_chara:{name}"));
        let e = Self::pop(&mut s.load_chara);
        s.pending = e.failure;
        e.code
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
    fn load_var(&mut self, name: &str, _store: &mut VariableStore) -> i64 {
        let mut s = self.0.borrow_mut();
        s.calls.push(format!("load_var:{name}"));
        let e = Self::pop(&mut s.load_var);
        s.pending = e.failure;
        e.code
    }
    fn reset_global(&mut self, _store: &mut VariableStore) {}
    fn take_last_failure(&mut self) -> Option<GameSaveFailure> {
        self.0.borrow_mut().pending.take()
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
    let r = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: r });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn emit_load_chara(b: &mut ProgramBuilder, name: &str) {
    let expr = b.str_const(name);
    b.add_stmt(
        OP_LOADCHARA,
        Site::W19Long { kind: 2, a: expr, b: NO_EXPR, c: NO_EXPR },
    );
}

fn emit_save_chara(b: &mut ProgramBuilder, name: &str) {
    let name = b.str_const(name);
    let mes = b.str_const("desc");
    b.add_stmt(
        OP_SAVECHARA,
        Site::W19Long { kind: 3, a: name, b: mes, c: NO_EXPR },
    );
}

fn run_with_hook(
    img: FlatImage,
    state: Rc<RefCell<FakeState>>,
) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_game_save(Some(Box::new(FakeSave(Rc::clone(&state)))));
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

#[test]
fn loadchara_failure_keeps_result_zero_and_exposes_op_detail() {
    let state = FakeState::new();
    state.borrow_mut().load_chara.push_back(Entry::fail("LOADCHARA", "disk read denied"));
    let img = build_main(|b| emit_load_chara(b, "bad_chara"));
    let (exec, out) = run_with_hook(img, Rc::clone(&state));
    assert_eq!(returned_int(out), 0, "LOADCHARA failure must keep RESULT=0");
    let failure = exec.game_save_failure().expect("detail must be recorded");
    assert_eq!(failure.op, "LOADCHARA");
    assert_eq!(failure.detail, "disk read denied");
    assert_eq!(state.borrow().calls, vec!["load_chara:bad_chara".to_string()]);
}

#[test]
fn loadchara_success_clears_previous_failure_and_keeps_result_one() {
    let state = FakeState::new();
    {
        let mut s = state.borrow_mut();
        s.load_chara.push_back(Entry::fail("LOADCHARA", "first failure"));
        s.load_chara.push_back(Entry::ok());
    }
    let img = build_main(|b| {
        emit_load_chara(b, "bad_chara");
        emit_load_chara(b, "good_chara");
    });
    let (exec, out) = run_with_hook(img, Rc::clone(&state));
    assert_eq!(returned_int(out), 1, "last LOADCHARA success must write RESULT=1");
    assert!(exec.game_save_failure().is_none(), "successful 1/0 call must clear old failure");
    assert_eq!(
        state.borrow().calls,
        vec!["load_chara:bad_chara".to_string(), "load_chara:good_chara".to_string()]
    );
}

#[test]
fn savechara_failure_records_detail_without_overwriting_result_and_success_clears() {
    let failed = FakeState::new();
    failed.borrow_mut().save_chara.push_back(Entry::fail("SAVECHARA", "write denied"));
    let img = build_main(|b| {
        let value = b.int_const(77);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: value });
        emit_save_chara(b, "chara_x");
    });
    let (exec, out) = run_with_hook(img, Rc::clone(&failed));
    assert_eq!(returned_int(out), 77, "SAVECHARA is void and must not overwrite RESULT slot");
    let failure = exec.game_save_failure().expect("SAVECHARA failure detail");
    assert_eq!(failure.op, "SAVECHARA");
    assert_eq!(failure.detail, "write denied");

    let cleared = FakeState::new();
    {
        let mut s = cleared.borrow_mut();
        s.save_chara.push_back(Entry::fail("SAVECHARA", "first failure"));
        s.save_chara.push_back(Entry::ok());
    }
    let img = build_main(|b| {
        emit_save_chara(b, "bad");
        emit_save_chara(b, "good");
    });
    let (exec, out) = run_with_hook(img, Rc::clone(&cleared));
    assert_eq!(returned_int(out), 0);
    assert!(exec.game_save_failure().is_none(), "SAVECHARA success must clear old failure");
    assert_eq!(
        cleared.borrow().calls,
        vec!["save_chara:bad".to_string(), "save_chara:good".to_string()]
    );
}

#[test]
fn loadvar_failure_fallbacks_and_success_result_semantics() {
    // hook 返回 0 但未给 detail → 兜底文案；RESULT 仍 0。
    let state = FakeState::new();
    state.borrow_mut().load_var.push_back(Entry::fail_no_detail());
    let img = build_main(|b| {
        let name = b.str_const("vars_a");
        b.add_stmt(OP_LOAD_VAR, Site::LoadVar { name });
    });
    let (exec, out) = run_with_hook(img, Rc::clone(&state));
    assert_eq!(returned_int(out), 0);
    let failure = exec.game_save_failure().expect("fallback detail must be recorded");
    assert_eq!(failure.op, "LOADVAR");
    assert_eq!(failure.detail, "hook returned 0 without detail");

    // hook 成功（即使还残留一个未取的 failure）→ RESULT 1，getter 清空。
    let state = FakeState::new();
    {
        let mut s = state.borrow_mut();
        s.load_var.push_back(Entry { code: 1, failure: Some(GameSaveFailure::new("LOADVAR", "stale")) });
    }
    let img = build_main(|b| {
        let name = b.str_const("vars_ok");
        b.add_stmt(OP_LOAD_VAR, Site::LoadVar { name });
    });
    let (exec, out) = run_with_hook(img, Rc::clone(&state));
    assert_eq!(returned_int(out), 1);
    assert!(exec.game_save_failure().is_none(), "code != 0 success must clear diagnostics");
}

#[test]
fn missing_hook_uses_installed_fallback_for_all_three_statements() {
    // SAVECHARA：不写 RESULT，但记录 op + 无钩子兜底。
    let img = build_main(|b| emit_save_chara(b, "chara_a"));
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    let _ = returned_int(out);
    let failure = exec.game_save_failure().expect("SAVECHARA no-hook fallback");
    assert_eq!(failure.op, "SAVECHARA");
    assert_eq!(failure.detail, "game save host not installed");

    // LOADCHARA / LOADVAR：RESULT 写 0 且记录对应 op + 同一兜底。
    for op in ["LOADCHARA", "LOADVAR"] {
        let img = build_main(|b| match op {
            "LOADCHARA" => emit_load_chara(b, "chara_a"),
            "LOADVAR" => {
                let name = b.str_const("vars_a");
                b.add_stmt(OP_LOAD_VAR, Site::LoadVar { name });
            }
            _ => unreachable!(),
        });
        let mut exec = KernelExec::new(img, ExecConfig::default());
        let out = exec.call_function("MAIN", 100_000, 0);
        assert_eq!(returned_int(out), 0, "{op} without hook must yield RESULT=0");
        let failure = exec.game_save_failure().expect("no-hook fallback must be recorded");
        assert_eq!(failure.op, op);
        assert_eq!(failure.detail, "game save host not installed");
    }
}
