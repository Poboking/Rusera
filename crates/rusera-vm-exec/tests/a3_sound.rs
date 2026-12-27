//! W2-CORE2 A3 声音语句定向单测（exec 侧）：STOPBGM / STOPSOUND。
//!
//! 语义锚：
//! - STOPBGM：Kotlin `StatementExecutor.kt:1227-1229` / `:3943-3945` → `ctx.sound.stopBgm()`；
//!   C# `FunctionIdentifier.cs:2706-2718`（`GlobalStatic.Bgm.stop()`），
//!   `GlobalStatic.cs:44` 的 `Bgm` 恒非空（`new Sound()`）。
//! - STOPSOUND：Kotlin `StatementExecutor.kt:1221-1223` / `:3937-3939` → `ctx.sound.stopSound()`；
//!   C# `FunctionIdentifier.cs:2654-2676` 先把 `GlobalStatic.Sound` 的 10 个空槽 materialize，
//!   再只停正在播的声道（Kotlin `SoundChannelTable.kt:143-153`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    YieldKind, NO_EXPR, OP_RETURN, OP_STOP_BGM, OP_STOP_SOUND,
};
use rusera_vm_host::{ChannelState, HostBundle};
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand};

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
    b.globals(0, 0);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn playing() -> ChannelState {
    ChannelState {
        total_ms: 1_000,
        current_ms: 500,
        playing: true,
        ..ChannelState::default()
    }
}

fn run(img: FlatImage, host: Option<HostBundle>) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    if let Some(host) = host {
        exec.set_host(host);
    }
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome { kind: YieldKind::Returned { .. }, .. }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

#[test]
fn a3_stopbgm_stops_host_bgm_and_records_command() {
    // 锚：C# FunctionIdentifier.cs:2706-2718（GlobalStatic.Bgm.stop()）。
    let img = build_main(|b| {
        b.add_stmt(OP_STOP_BGM, Site::StopBgm);
    });
    let mut host = HostBundle::new();
    assert!(host.audio_mut().set_channel_state(AudioChannel::Bgm, playing()));
    let (exec, out) = run(img, Some(host));
    assert_returned(&out);

    let host = exec.host().expect("host retained");
    let bgm = host.audio().channel_state(AudioChannel::Bgm).expect("bgm slot");
    assert!(!bgm.playing);
    assert_eq!(bgm.current_ms, 0);
    assert_eq!(
        host.audio_commands(),
        &[rusera_vm_host::AudioCmd {
            channel: AudioChannel::Bgm,
            command: AudioCommand::Stop,
        }]
    );
}

#[test]
fn a3_stopsound_stops_playing_channels_and_materializes_empty_slots() {
    // 锚：C# FunctionIdentifier.cs:2654-2676（全部 new Sound()，只 stop 正在播的）。
    let img = build_main(|b| {
        b.add_stmt(OP_STOP_SOUND, Site::StopSound);
    });
    let mut host = HostBundle::new();
    {
        let audio = host.audio_mut();
        assert!(audio.set_channel_state(AudioChannel::Sound(0), playing()));
        assert!(audio.set_channel_state(AudioChannel::Sound(3), playing()));
        // Sound(5)：已存在但未播放（空槽 materialize 后应保留为未播状态，不产生 Stop 命令）。
        assert!(audio.set_channel_state(AudioChannel::Sound(5), ChannelState::default()));
    }
    let (exec, out) = run(img, Some(host));
    assert_returned(&out);

    let host = exec.host().expect("host retained");
    let audio = host.audio();
    // 全部 10 个声道都 materialize（对应 C# 的 new Sound()）。
    assert_eq!(audio.channel_count(), 10);
    for i in 0..10 {
        assert!(
            audio.channel_state(AudioChannel::Sound(i)).is_some(),
            "Sound({i}) must be materialized"
        );
    }
    for i in [0usize, 3] {
        let st = audio.channel_state(AudioChannel::Sound(i)).unwrap();
        assert!(!st.playing, "Sound({i}) must stop");
        assert_eq!(st.current_ms, 0, "Sound({i}) stop resets progress");
    }
    let st5 = audio.channel_state(AudioChannel::Sound(5)).unwrap();
    assert!(!st5.playing);
    // 只为正在播的两个声道记录 Stop 命令。
    let cmds = host.audio_commands();
    assert_eq!(cmds.len(), 2, "only playing channels push Stop: {cmds:?}");
    assert!(cmds.iter().all(|c| c.command == AudioCommand::Stop));
    assert!(cmds.iter().any(|c| c.channel == AudioChannel::Sound(0)));
    assert!(cmds.iter().any(|c| c.channel == AudioChannel::Sound(3)));
}

#[test]
fn a3_stop_statements_without_host_are_noops() {
    // 无宿主 = Kotlin 缺省 NoopSoundSink 等价行为：两条语句都不报错地跑过。
    let img = build_main(|b| {
        b.add_stmt(OP_STOP_BGM, Site::StopBgm);
        b.add_stmt(OP_STOP_SOUND, Site::StopSound);
    });
    let (exec, out) = run(img, None);
    assert_returned(&out);
    assert!(exec.latched_error().is_none());
}

#[test]
fn a3_stopbgm_site_mismatch_is_reported() {
    let img = build_main(|b| {
        b.add_stmt(OP_STOP_BGM, Site::None);
    });
    let (exec, out) = run(img, Some(HostBundle::new()));
    assert!(out.is_err(), "site mismatch must be a semantic error");
    assert!(exec.latched_error().is_some());
}
