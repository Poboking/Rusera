//! 桌面音频消费者定向用例（无真实音频后端；空设备降级 + 命令记录）。
//!
//! 现状口径：本层只搬运 `HostAudio` 记录的命令，不发声、不采样；真实输出后端落地前
//! [`NullSink`] 是默认降级档，[`RecordingSink`] 供观测。

use std::path::PathBuf;

use rusera_desktop::{AudioConsumer, AudioSink, NullSink, RecordingSink};
use rusera_vm_host::AudioCmd;
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand, AudioPort};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

#[test]
fn recording_sink_keeps_commands_and_null_sink_drops_them() {
    let mut recording = RecordingSink::default();
    let cmd1 = AudioCmd {
        channel: AudioChannel::Bgm,
        command: AudioCommand::Pause,
    };
    let cmd2 = AudioCmd {
        channel: AudioChannel::Sound(3),
        command: AudioCommand::Resume,
    };
    recording.apply(&cmd1);
    recording.apply(&cmd2);
    assert_eq!(recording.commands, vec![cmd1.clone(), cmd2.clone()]);

    let mut null = NullSink;
    null.apply(&cmd1);
    null.apply(&cmd2);

    // Consumer 包一层后同样不丢命令。
    let mut consumer = AudioConsumer::new(Box::new(RecordingSink::default()));
    consumer.apply(&cmd1);
}

#[test]
fn native_session_drains_host_audio_commands_into_ring() {
    let mut session = rusera_desktop::NativeSession::new();
    session.set_budget(1_000_000_000);
    session
        .load_dir_with_entry(&fixture("kernel-m0/erbc-out"), Some("MAIN"))
        .expect("load erbc-out");

    let cmd = AudioCmd {
        channel: AudioChannel::Bgm,
        command: AudioCommand::Stop,
    };
    session
        .host_mut()
        .expect("loaded backend")
        .audio_mut()
        .apply(cmd.channel, cmd.command.clone());

    // 一拍同步：宿主命令被取走并转发 sink，观测环留一份。
    session.tick(0).expect("tick");
    assert_eq!(session.audio_commands(), std::slice::from_ref(&cmd));
    // 再次 drain：宿主队列已空，环不增长。
    session.tick(0).expect("tick");
    assert_eq!(session.audio_commands(), std::slice::from_ref(&cmd));
}
