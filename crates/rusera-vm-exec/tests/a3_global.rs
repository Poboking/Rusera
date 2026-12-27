//! W2-CORE2 A3 全局存档语句定向单测（exec 侧）：`LOADGLOBAL` / `SAVEGLOBAL`。
//!
//! 语义锚：
//! - `LOADGLOBAL`：C# `FunctionIdentifier.cs:1815-1834`（`LoadGlobal()` 真 → `RESULT[0]=1`，
//!   否则 0）；`VariableEvaluator.cs:2513-2589`（无档 / 文件类型不符 / 唯一码不符 /
//!   版本不符 / 读异常一律 `false`，不抛错）；Kotlin `StatementExecutor.kt:1318-1321`、
//!   `:4032-4035`（`ctx.variables.writeInt(RESULT, longArrayOf(0), if (ok) 1L else 0L)`）。
//! - `SAVEGLOBAL`：C# `FunctionIdentifier.cs:1801-1813`；`VariableEvaluator.cs:2474-2511`
//!   （任何 `SystemException` → `CodeEE(Lang.Error.ErrorSavingGlobalData)`，文案见
//!   `Lang.cs:1502`）；Kotlin `StatementExecutor.kt:1315-1316` / `:4029-4030`。
//!
//! 钩子注入语义（本仓约定，见 `crate::global_save`）：钩子 `None` 等价「无宿主」：
//! `LOADGLOBAL` 写 0；`SAVEGLOBAL` 报 `CodeEE(ErrorSavingGlobalData)`（不 panic）。
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FlatStmtSource, FuncMeta, GlobalSave, KernelExec, ProgramBuilder, Site,
    StepOutcome, VarRef, YieldKind, NO_EXPR, OP_ASSIGN, OP_LOAD_GLOBAL, OP_RETURN, OP_SAVE_GLOBAL,
    SAVE_GLOBAL_ERROR_TEXT,
};
use rusera_vm_store::VariableStore;
use rusera_vm_types::{CodeErrorKind, ErbError};

#[derive(Default)]
struct FakeState {
    load_result: bool,
    load_calls: u32,
    save_result: Option<Result<(), String>>,
    save_calls: u32,
}

/// 测试钩子：共享同一份 `FakeState`，测试体在注入后还能观测调用次数。
struct SharedHook(Rc<RefCell<FakeState>>);

impl GlobalSave for SharedHook {
    fn save_global(&mut self, _store: &VariableStore) -> Result<(), String> {
        let mut s = self.0.borrow_mut();
        s.save_calls += 1;
        s.save_result.clone().unwrap_or(Ok(()))
    }

    fn load_global(&mut self, _store: &mut VariableStore) -> bool {
        let mut s = self.0.borrow_mut();
        s.load_calls += 1;
        s.load_result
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

/// 构造单函数 MAIN 的镜像（1 个全局 int 槽 0 = `RESULT[0]`）；闭包塞语句后自动补 `RETURN`。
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

#[test]
fn loadglobal_without_hook_writes_zero_and_does_not_fail() {
    // 先写 RESULT[0]=7，LOADGLOBAL 无钩子 → 落 0；再把 RESULT[0] 作为返回值带出。
    let img = build_main(|b| {
        let seven = b.int_const(7);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalInt(0),
                expr: seven,
            },
        );
        b.add_stmt(
            OP_LOAD_GLOBAL,
            Site::LoadGlobal {
                dst: VarRef::GlobalInt(0),
            },
        );
        let result = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: result });
    });
    let (exec, out) = run(img);
    assert_eq!(returned_int(out), 0);
    assert!(exec.latched_error().is_none());
    assert!(!exec.has_global_save());
}

#[test]
fn loadglobal_with_hook_true_writes_one() {
    let state = Rc::new(RefCell::new(FakeState {
        load_result: true,
        ..Default::default()
    }));
    let img = build_main(|b| {
        b.add_stmt(
            OP_LOAD_GLOBAL,
            Site::LoadGlobal {
                dst: VarRef::GlobalInt(0),
            },
        );
        let result = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: result });
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_global_save(Some(Box::new(SharedHook(Rc::clone(&state)))));
    assert!(exec.has_global_save());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_eq!(returned_int(out), 1);
    assert_eq!(state.borrow().load_calls, 1);
}

#[test]
fn loadglobal_with_hook_false_writes_zero() {
    let state = Rc::new(RefCell::new(FakeState {
        load_result: false,
        ..Default::default()
    }));
    let img = build_main(|b| {
        let seven = b.int_const(7);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalInt(0),
                expr: seven,
            },
        );
        b.add_stmt(
            OP_LOAD_GLOBAL,
            Site::LoadGlobal {
                dst: VarRef::GlobalInt(0),
            },
        );
        let result = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: result });
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_global_save(Some(Box::new(SharedHook(Rc::clone(&state)))));
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_eq!(returned_int(out), 0);
    assert_eq!(state.borrow().load_calls, 1);
}

#[test]
fn saveglobal_without_hook_is_code_error_with_lang_text() {
    let img = build_main(|b| {
        b.add_stmt(OP_SAVE_GLOBAL, Site::SaveGlobal);
    });
    let (exec, out) = run(img);
    match out {
        Err(CallError::Erb(ErbError::Code {
            kind,
            message,
            line,
        })) => {
            assert_eq!(kind, CodeErrorKind::Other);
            assert_eq!(message.to_string(), SAVE_GLOBAL_ERROR_TEXT);
            assert_eq!(line, -1);
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
    // 失败进入 Failed 且锁存同一条错误（后续 step 返回同一错误）。
    assert!(exec.latched_error().is_some());
}

#[test]
fn saveglobal_with_failing_hook_maps_to_lang_text() {
    let state = Rc::new(RefCell::new(FakeState {
        save_result: Some(Err("disk full".to_string())),
        ..Default::default()
    }));
    let img = build_main(|b| {
        b.add_stmt(OP_SAVE_GLOBAL, Site::SaveGlobal);
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_global_save(Some(Box::new(SharedHook(Rc::clone(&state)))));
    let out = exec.call_function("MAIN", 100_000, 0);
    match out {
        Err(CallError::Erb(ErbError::Code { message, .. })) => {
            // 细节（detail）不进 message：C# 只抛固定 Lang.Error.ErrorSavingGlobalData.Text。
            assert_eq!(message.to_string(), SAVE_GLOBAL_ERROR_TEXT);
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
    assert_eq!(state.borrow().save_calls, 1);
}

#[test]
fn saveglobal_with_ok_hook_returns_normally() {
    let state = Rc::new(RefCell::new(FakeState {
        save_result: Some(Ok(())),
        ..Default::default()
    }));
    let img = build_main(|b| {
        b.add_stmt(OP_SAVE_GLOBAL, Site::SaveGlobal);
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_global_save(Some(Box::new(SharedHook(Rc::clone(&state)))));
    let out = exec.call_function("MAIN", 100_000, 0).expect("returns");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    assert_eq!(state.borrow().save_calls, 1);
    assert!(exec.latched_error().is_none());
}

#[test]
fn loadglobal_saveglobal_sites_roundtrip_through_binary_image() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_stmt(
        OP_LOAD_GLOBAL,
        Site::LoadGlobal {
            dst: VarRef::GlobalInt(0),
        },
    );
    b.add_stmt(OP_SAVE_GLOBAL, Site::SaveGlobal);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let bytes = b.encode().expect("encode");
    let img = ProgramBuilder::decode(&bytes).expect("decode");
    assert!(matches!(
        img.site(0),
        Site::LoadGlobal {
            dst: VarRef::GlobalInt(0)
        }
    ));
    assert!(matches!(img.site(1), Site::SaveGlobal));
}

#[test]
fn loadglobal_site_kind_rejects_string_destination() {
    // validate_site：LOADGLOBAL 的 dst 必须是 int 变量（C# RESULT 是 Int1D），字符串 dst 拒载。
    let mut b = ProgramBuilder::new();
    b.globals(0, 1);
    b.add_stmt(
        OP_LOAD_GLOBAL,
        Site::LoadGlobal {
            dst: VarRef::GlobalStr(0),
        },
    );
    let err = b.finish().expect_err("string dst must be rejected");
    assert!(err.contains("loadglobal dst must be an int variable"), "{err}");
}
