//! W25-L4 title DEMO audio 语句定向测试：PLAYSOUND / SETSOUNDVOLUME / PLAYBGM
//! 经 W19Long 站点 → `AudioPort` → `HostAudio` headless 真实状态/命令队列。
//!
//! 语义锚（4.981 蛇版只读参考）：
//! - PLAYSOUND：`Instraction.Child.cs:2779-2822`（选首个空闲 Sound 槽、全忙回落 0、repeat 缺省 1）；
//! - SETSOUNDVOLUME：`Instraction.Child.cs:2886-2904` + `Sound.NAudio.cs:487`（Math.Clamp 0..100）；
//! - PLAYBGM：`Instraction.Child.cs:2843-2871`（Bgm.play(file, -1) 无限循环）。
//!
//! 不调用图片生成；音频为 headless 状态记录（命令队列 + 播放/音量态），不伪造出声。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    YieldKind, NO_EXPR, OP_RETURN, OP_W19_LONG,
};
use rusera_vm_host::{AudioCmd, HostBundle};
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand};
use rusera_vm_types::ErbStr;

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

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome { kind: YieldKind::Returned { .. }, .. }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

fn w19_long(kind: u8, a: u32) -> Site {
    Site::W19Long { kind, a, b: NO_EXPR, c: NO_EXPR }
}

#[test]
fn playsound_picks_free_channel_and_records_play() {
    // Sound(0) 正在播放 → 选首个空闲 Sound(1)（C# :2802-2812）。
    let mut host = HostBundle::new();
    host.audio_mut().set_channel_state(
        AudioChannel::Sound(0),
        rusera_vm_host::ChannelState { playing: true, ..Default::default() },
    );
    let img = build_main(|b| {
        let file = b.str_const("se/title.ogg");
        b.add_stmt(OP_W19_LONG, w19_long(11, file)); // PLAY_SOUND
    });
    let (exec, out) = run(img, Some(host));
    assert_returned(&out);

    let host = exec.host().expect("host retained");
    let cmds = host.audio_commands();
    assert_eq!(cmds.len(), 1, "PLAYSOUND 记录一条 Play 命令: {cmds:?}");
    assert_eq!(
        cmds[0],
        AudioCmd {
            channel: AudioChannel::Sound(1),
            command: AudioCommand::Play {
                file: ErbStr::from_str("se/title.ogg"),
                repeat: 1,
            },
        }
    );
    assert!(host.audio().channel_state(AudioChannel::Sound(1)).unwrap().playing);
    // 被占用的 Sound(0) 不受影响。
    assert!(host.audio().channel_state(AudioChannel::Sound(0)).unwrap().playing);
}

#[test]
fn playsound_forwards_repeat_and_clamps_below_one() {
    for (repeat, expected) in [(3i64, 3i64), (-2, 1)] {
        let img = build_main(|b| {
            let file = b.str_const("se/title.ogg");
            let repeat = b.int_const(repeat);
            b.add_stmt(
                OP_W19_LONG,
                Site::W19Long { kind: 11, a: file, b: repeat, c: NO_EXPR },
            );
        });
        let (exec, out) = run(img, Some(HostBundle::new()));
        assert_returned(&out);
        let cmds = exec.host().expect("host retained").audio_commands();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            cmds[0].command,
            AudioCommand::Play { repeat, .. } if repeat == expected
        ), "PLAYSOUND repeat={repeat} must clamp to max(repeat,1), got {:?}", cmds[0]);
    }
}

#[test]
fn playsound_formats_real_filename_with_dotnet_semantics() {
    let expected = String::from_utf16(&rusera_vm_exec::format_real(1e20).unwrap()).unwrap();
    assert_ne!(expected, "100000000000000000000", "must use scientific E+ notation");
    let img = build_main(|b| {
        let file = b.float_const(1e20);
        b.add_stmt(OP_W19_LONG, w19_long(11, file));
    });
    let (exec, out) = run(img, Some(HostBundle::new()));
    assert_returned(&out);
    let cmds = exec.host().expect("host retained").audio_commands();
    assert_eq!(cmds.len(), 1);
    match &cmds[0].command {
        AudioCommand::Play { file, .. } => assert_eq!(file.to_string(), expected),
        other => panic!("expected Play, got {other:?}"),
    }
}

#[test]
fn setsoundvolume_clamps_all_channels_and_playbgm_loops() {
    let img = build_main(|b| {
        let vol = b.int_const(150); // 越界 → 夹到 100（Sound.NAudio.cs:487）
        b.add_stmt(OP_W19_LONG, w19_long(12, vol)); // SET_SOUND_VOLUME
        let bgm = b.str_const("bgm/title.ogg");
        b.add_stmt(OP_W19_LONG, w19_long(13, bgm)); // PLAY_BGM
    });
    let (exec, out) = run(img, Some(HostBundle::new()));
    assert_returned(&out);

    let host = exec.host().expect("host retained");
    let cmds = host.audio_commands();
    // 10 个 Sound 槽各一条 SetVolume（C# :2896-2902 遍历），外加一条 Bgm Play。
    let volume_cmds: Vec<_> = cmds
        .iter()
        .filter(|c| matches!(c.command, AudioCommand::SetVolume { .. }))
        .collect();
    assert_eq!(volume_cmds.len(), 10, "SETSOUNDVOLUME 遍历 10 声道: {cmds:?}");
    for i in 0..10 {
        assert_eq!(
            host.audio().channel_state(AudioChannel::Sound(i)).unwrap().volume,
            100,
            "Sound({i}) 音量夹取到 100"
        );
    }
    let bgm_play = cmds
        .iter()
        .find(|c| c.channel == AudioChannel::Bgm)
        .expect("PLAYBGM 记录 Bgm 命令");
    assert_eq!(
        bgm_play.command,
        AudioCommand::Play { file: ErbStr::from_str("bgm/title.ogg"), repeat: -1 }
    );
    assert!(host.audio().channel_state(AudioChannel::Bgm).unwrap().playing);
}

#[test]
fn audio_without_host_noop_and_missing_file_expr_errors() {
    // 无 host：与 STOPBGM 同式 no-op（Kotlin NoopSoundSink），不报错。
    let img = build_main(|b| {
        let file = b.str_const("se/x.ogg");
        b.add_stmt(OP_W19_LONG, w19_long(11, file));
        let vol = b.int_const(50);
        b.add_stmt(OP_W19_LONG, w19_long(12, vol));
        let bgm = b.str_const("bgm/x.ogg");
        b.add_stmt(OP_W19_LONG, w19_long(13, bgm));
    });
    let (_exec, out) = run(img, None);
    assert_returned(&out);

    // 有 host 但文件名实参缺失（NO_EXPR）：显式 ErbError，不伪装空文件名成功。
    let img = build_main(|b| {
        b.add_stmt(OP_W19_LONG, w19_long(11, NO_EXPR));
    });
    let (_exec, out) = run(img, Some(HostBundle::new()));
    assert!(out.is_err(), "缺失文件名表达式必须报错");
}
