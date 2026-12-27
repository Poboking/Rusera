//! W28-L2 (5) UPDATECHECK / DOTRAIN·CALLTRAIN / DUMPRAND 端口接线定向测试。
//!
//! - UPDATECHECK：注入 `UpdateCheckPort` 时写宿主返回码；无宿主端口时抛明确 CodeEE，
//!   不写 RESULT、不伪造检查成功。
//! - CALLTRAIN/STOPCALLTRAIN/DOTRAIN：注入 `TrainPort` 时按方法派发，事件台账保留。
//! - DUMPRAND：SFMT 状态写回 RANDDATA 系统数组（Kotlin `StatementExecutor.kt:547-557`）。
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    TrainKind, YieldKind, NO_EXPR, OP_RETURN, OP_W19_LONG,
};
use rusera_vm_host::HostBundle;
use rusera_vm_ports::system_ops::{TrainPort, UpdateCheckPort};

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
    b.globals(8, 8);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome {
            kind: YieldKind::Returned { .. },
            ..
        }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

fn w19(kind: u8, a: u32) -> Site {
    Site::W19Long {
        kind,
        a,
        b: NO_EXPR,
        c: NO_EXPR,
    }
}

#[derive(Default)]
struct FakeUpdate {
    code: i64,
}
impl UpdateCheckPort for FakeUpdate {
    fn update_check(&mut self) -> Result<i64, String> {
        Ok(self.code)
    }
}

#[derive(Default)]
struct FakeTrain {
    calls: Arc<Mutex<Vec<String>>>,
}
impl TrainPort for FakeTrain {
    fn call_train(&mut self, no: i64) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("call:{no}"));
        Ok(())
    }
    fn stop_call_train(&mut self) -> Result<(), String> {
        self.calls.lock().unwrap().push("stop".to_string());
        Ok(())
    }
    fn do_train(&mut self, no: i64) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("do:{no}"));
        Ok(())
    }
}

#[test]
fn updatecheck_uses_host_port_result() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(56, NO_EXPR)); // UPDATECHECK
    });
    let mut host = HostBundle::new();
    host.set_update_check_port(Some(Box::new(FakeUpdate { code: 3 })));
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);

    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(3), "宿主返回码写 RESULT");
}

#[test]
fn updatecheck_without_host_reports_explicit_code_error() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(56, NO_EXPR));
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    let err = out.expect_err("无宿主端口必须报错，不得伪造检查成功");
    match err.erb() {
        Some(rusera_vm_types::ErbError::Code { message, .. }) => {
            assert!(message.to_string().contains("需要宿主提供网络能力"), "got: {message}");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

#[test]
fn train_family_dispatches_to_host_port_and_keeps_event_log() {
    let img = build_main(|b| {
        let call_arg = b.int_const(7);
        b.add_stmt(OP_W19_LONG, w19(57, call_arg)); // CALLTRAIN
        b.add_stmt(OP_W19_LONG, w19(58, NO_EXPR)); // STOPCALLTRAIN
        let do_arg = b.int_const(3);
        b.add_stmt(OP_W19_LONG, w19(5, do_arg)); // DOTRAIN（kind5）
    });
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut host = HostBundle::new();
    host.set_train_port(Some(Box::new(FakeTrain {
        calls: calls.clone(),
    })));
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);

    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["call:7".to_string(), "stop".to_string(), "do:3".to_string()],
        "训练端口按方法名派发"
    );
    let events = exec.train_events();
    assert_eq!(events.len(), 3, "headless 事件台账保留");
    assert_eq!(events[0].kind, TrainKind::Call);
    assert_eq!(events[1].kind, TrainKind::Stop);
    assert_eq!(events[2].kind, TrainKind::Do);
}

#[test]
fn dumprand_writes_state_into_randdata_array() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19(9, NO_EXPR)); // DUMPRAND（kind9）
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);

    let snapshot = exec.last_rand_dump().expect("DUMPRAND 快照");
    let rand_id = exec
        .system_store()
        .def_id("RANDDATA")
        .expect("RANDDATA 系统数组已注册");
    let cap = exec.system_store().def_by_id(rand_id).unwrap().dims[0] as usize;
    let n = snapshot.len().min(cap);
    for i in 0..n {
        let got = exec.system_store().read_int_def(rand_id, &[i as i64]).unwrap();
        assert_eq!(got, snapshot[i] as i64, "RANDDATA[{i}] 应等于 SFMT 状态字");
    }
    assert!(n > 0, "RANDDATA 容量应非零");
}
