//! W27-L5 Other/系统/调试族语句定向测试（19 槽中的 exec 落地部分）。
//!
//! 经 `OP_W19_LONG` 站点 + 扩展 kind（53..61）/既有 kind（5/9/10）进入 `system_statements` 包装器，
//! 验证真实 dispatch 执行路径（非纯函数）：QUIT 家族退出请求、SKIPLOG 状态同步、
//! FORCEKANA 参数校验、训练请求记录、DUMPRAND 快照、UPDATECHECK RESULT、SETBGMVOLUME 宿主音量，
//! 以及包装器不破坏 W25-L4 音频 kind（11/12/13）委托。
//!
//! 语义锚：Kotlin `StatementExecutor.kt:1059-1066,1233-1235,1338-1354,4179-4181`；
//! C# `Process.cs:1307-1320,1583-1586,1830-1833`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    TrainKind, YieldKind, NO_EXPR, OP_RETURN, OP_W19_LONG,
};
use rusera_vm_host::HostBundle;
use rusera_vm_ports::host_state::{AudioChannel, InputPort};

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
    b.globals(8, 4);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage, host: Option<HostBundle>) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    if let Some(host) = host {
        exec.set_host(host);
    }
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn w19_long(kind: u8, a: u32) -> Site {
    Site::W19Long {
        kind,
        a,
        b: NO_EXPR,
        c: NO_EXPR,
    }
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

#[test]
fn quit_family_records_restart_force_request() {
    // kind10=QUIT, 59=FORCE_QUIT, 60=QUIT_AND_RESTART, 61=FORCE_QUIT_AND_RESTART。
    let cases = [
        (10u8, false, false),
        (59, false, true),
        (60, true, false),
        (61, true, true),
    ];
    for (kind, restart, force) in cases {
        let img = build_main(|b| {
            b.add_stmt(OP_W19_LONG, w19_long(kind, NO_EXPR));
        });
        let (mut exec, out) = run(img, None);
        assert_returned(&out);
        let req = exec
            .take_quit_request()
            .unwrap_or_else(|| panic!("kind {kind} 应写 quit_request"));
        assert_eq!(req.restart, restart, "kind {kind} restart");
        assert_eq!(req.force, force, "kind {kind} force");
        assert!(exec.take_quit_request().is_none(), "quit_request 只取一次");
    }
}

#[test]
fn skiplog_sets_exec_and_host_mes_skip() {
    let img = build_main(|b| {
        let on = b.int_const(1);
        b.add_stmt(OP_W19_LONG, w19_long(54, on)); // SKIPLOG
    });
    let (mut exec, out) = run(img, Some(HostBundle::new()));
    assert_returned(&out);
    assert!(exec.mes_skip(), "SKIPLOG 非 0 → mesSkip=true");
    assert!(
        exec.host_mut().unwrap().input_mut().mes_skip(),
        "应同步宿主 InputPort.mes_skip"
    );

    let img = build_main(|b| {
        let off = b.int_const(0);
        b.add_stmt(OP_W19_LONG, w19_long(54, off));
    });
    let (exec, out) = run(img, Some(HostBundle::new()));
    assert_returned(&out);
    assert!(!exec.mes_skip(), "SKIPLOG 0 → mesSkip=false");
}

#[test]
fn forcekana_validates_range_0_to_3() {
    // 合法上界 3：通过。
    let img = build_main(|b| {
        let v = b.int_const(3);
        b.add_stmt(OP_W19_LONG, w19_long(55, v)); // FORCEKANA
    });
    let (_, out) = run(img, None);
    assert_returned(&out);

    // 下界 0 与缺省参数（Kotlin `argTerm(a)?.getIntValue() ?: 0L`）同样放行。
    let img = build_main(|b| {
        let v = b.int_const(0);
        b.add_stmt(OP_W19_LONG, w19_long(55, v));
    });
    assert_returned(&run(img, None).1);
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19_long(55, NO_EXPR));
    });
    assert_returned(&run(img, None).1);

    // 越界 4 / -1：CodeEE，文案与 Kotlin StatementExecutor.kt:1079 逐字一致（zhs）。
    for bad in [4i64, -1] {
        let img = build_main(|b| {
            let v = b.int_const(bad);
            b.add_stmt(OP_W19_LONG, w19_long(55, v));
        });
        let (_, out) = run(img, None);
        let err = out.expect_err("FORCEKANA 越界应报错");
        match &err {
            CallError::Erb(rusera_vm_types::ErbError::Code { message, .. }) => {
                let msg = String::from_utf16_lossy(message.units());
                assert!(
                    msg.starts_with("命令FORCEKANA的参数超过可指定范围(0～3)"),
                    "文案须与 Kotlin 一致: {msg}"
                );
            }
            other => panic!("越界须是 CodeEE，实际: {other:?}"),
        }
    }
}

#[test]
fn train_family_records_call_stop_do() {
    let img = build_main(|b| {
        let call_arg = b.int_const(7);
        b.add_stmt(OP_W19_LONG, w19_long(57, call_arg)); // CALLTRAIN
        b.add_stmt(OP_W19_LONG, w19_long(58, NO_EXPR)); // STOPCALLTRAIN
        let do_arg = b.int_const(3);
        b.add_stmt(OP_W19_LONG, w19_long(5, do_arg)); // DOTRAIN（复用 kind5）
    });
    let (exec, out) = run(img, None);
    assert_returned(&out);
    let events = exec.train_events();
    assert_eq!(events.len(), 3, "三条训练请求: {events:?}");
    assert_eq!(events[0].kind, TrainKind::Call);
    assert_eq!(events[0].arg, 7);
    assert_eq!(events[1].kind, TrainKind::Stop);
    assert_eq!(events[1].arg, 0);
    assert_eq!(events[2].kind, TrainKind::Do);
    assert_eq!(events[2].arg, 3);
}

#[test]
fn train_log_is_bounded_and_drainable() {
    let total = 300i64;
    let img = build_main(|b| {
        for n in 0..total {
            let arg = b.int_const(n);
            b.add_stmt(OP_W19_LONG, w19_long(57, arg)); // CALLTRAIN n
        }
    });
    let (mut exec, out) = run(img, None);
    assert_returned(&out);
    let cap = KernelExec::<FlatImage>::TRAIN_EVENT_CAPACITY;
    assert_eq!(cap, 256, "训练观测日志容量显式约定");
    let events = exec.train_events();
    assert_eq!(events.len(), cap, "超过容量后不得继续线性增长");
    let dropped = (total as usize) - cap;
    for (i, ev) in events.iter().enumerate() {
        assert_eq!(ev.arg, (dropped + i) as i64, "必须丢弃最旧并保序保留最近 {cap} 条");
    }

    let drained = exec.drain_train_events();
    assert_eq!(drained.len(), cap);
    assert_eq!(drained[0].arg, dropped as i64);
    assert_eq!(drained[cap - 1].arg, total - 1);
    assert!(exec.train_events().is_empty(), "drain 后未消费日志必须清空");
    assert!(exec.drain_train_events().is_empty(), "重复 drain 为空，不重复交付");
}

#[test]
fn dumprand_snapshots_sfmt_state() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19_long(9, NO_EXPR)); // DUMPRAND（复用 kind9）
    });
    let (exec, out) = run(img, None);
    assert_returned(&out);
    let dump = exec.last_rand_dump().expect("DUMPRAND 应落快照");
    assert_eq!(dump.len(), rusera_vm_rng::RANDDATA_LEN, "SFMT 625 字");
}

#[test]
fn updatecheck_without_port_reports_code_error() {
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19_long(56, NO_EXPR)); // UPDATECHECK
    });
    let (_exec, out) = run(img, None);
    let err = out.expect_err("无更新端口必须显式报 CodeEE");
    match err.erb() {
        Some(rusera_vm_types::ErbError::Code { message, .. }) => {
            assert!(message.to_string().contains("UPDATECHECK"), "got: {message}");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

#[test]
fn setbgmvolume_records_host_volume() {
    let img = build_main(|b| {
        let vol = b.int_const(80);
        b.add_stmt(OP_W19_LONG, w19_long(53, vol)); // SETBGMVOLUME
    });
    let (exec, out) = run(img, Some(HostBundle::new()));
    assert_returned(&out);
    let host = exec.host().expect("host retained");
    let state = host
        .audio()
        .channel_state(AudioChannel::Bgm)
        .expect("Bgm 声道应被音量命令初始化");
    assert_eq!(state.volume, 80);
}

#[test]
fn wrapper_delegates_host_logic_audio_kinds() {
    // 包装器不得截获 11/12/13：PLAYBGM(kind13) 仍走 W25-L4 音频路径。
    let img = build_main(|b| {
        let bgm = b.str_const("bgm/title.ogg");
        b.add_stmt(OP_W19_LONG, w19_long(13, bgm)); // PLAYBGM
    });
    let (exec, out) = run(img, Some(HostBundle::new()));
    assert_returned(&out);
    let host = exec.host().expect("host retained");
    let cmds = host.audio_commands();
    assert_eq!(cmds.len(), 1, "PLAYBGM 经委托记录一条命令: {cmds:?}");
    assert!(
        matches!(cmds[0].channel, AudioChannel::Bgm),
        "应为 Bgm 声道: {:?}",
        cmds[0]
    );
}
