//! 音频端口（`AudioPort`）最小实现：记录宿主命令 + 可注入的声道状态。
//!
//! 语义锚：
//! - `GlobalStatic.cs:67-68`：`Sound[] Sound = new Sound[10]`（10 个音效声道）、
//!   `Sound Bgm = new()`。
//! - `Sound.NAudio.cs:338,485-493`：默认音量 100（`volume = 1.0f` → `getVolume()` 返回 100）；
//!   `Sound.cs` 基类 `getSpeed()` 返回 1.0 → 百分比 100。
//! - `Creator.Method.cs:9913-9980`（GETSOUNDORBGMINFO）：`Sound[ch]` 空槽先
//!   `Factory()` 再取值；`Bgm` 为空返回 0（不初始化）。
//! - `Creator.Method.cs:9982-10006`（ISPLAYINGSOUND）：空通道不算播放中。
//! - `Creator.Method.cs:10007-10171`（SOUNDCONTROL/BGMCONTROL）：层内已归一化为
//!   `AudioCommand::{Pause,Resume,Stop,SetSpeed}`。
//!
//! 约定：
//! - `apply` 把 `AudioCmd { channel, command }` 推进 `commands` 队列供宿主消费；
//!   同时更新本端口维护的最小声道状态（供 `is_playing`/`info` 查询）；
//! - `Sound(i)` 的 `i` 越界时（层内已校验，直接调用时防御）只记录命令，不动状态；
//! - `sound_exists` 按已登记音效集合精确匹配（对应 C# `Program.FileExists(MusicDir + file)`，
//!   文件系统由宿主登记表代替）。

use std::collections::HashSet;

use rusera_vm_ports::host_state::{AudioChannel, AudioCommand, AudioPort, SoundInfo};
use rusera_vm_types::ErbStr;

/// 默认音效声道数（`GlobalStatic.cs:67`）。
pub const DEFAULT_SOUND_CHANNELS: usize = 10;

/// 默认音量（`Sound.NAudio.cs:338`：`volume = 1.0f` → 100）。
pub const DEFAULT_VOLUME: i64 = 100;
/// 默认播放速度百分比（`Sound.cs` 基类 `getSpeed() => 1.0` → 100）。
pub const DEFAULT_SPEED_PERCENT: i64 = 100;

/// 一条已记录、待宿主消费的音频控制命令。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioCmd {
    pub channel: AudioChannel,
    pub command: AudioCommand,
}

/// 单个声道的可注入播放状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelState {
    pub total_ms: i64,
    pub current_ms: i64,
    pub playing: bool,
    pub volume: i64,
    pub speed_percent: i64,
    pub preserve_pitch: bool,
}

impl Default for ChannelState {
    fn default() -> Self {
        Self {
            total_ms: 0,
            current_ms: 0,
            playing: false,
            volume: DEFAULT_VOLUME,
            speed_percent: DEFAULT_SPEED_PERCENT,
            preserve_pitch: false,
        }
    }
}

impl ChannelState {
    /// 转成 `GETSOUNDORBGMINFO` 的 5 项查询结果。
    pub fn info(&self) -> SoundInfo {
        SoundInfo {
            total_ms: self.total_ms,
            current_ms: self.current_ms,
            playing: self.playing,
            volume: self.volume,
            speed_percent: self.speed_percent,
        }
    }
}

fn apply_command(slot: &mut ChannelState, command: AudioCommand) {
    match command {
        AudioCommand::Pause => slot.playing = false,
        AudioCommand::Resume => slot.playing = true,
        AudioCommand::Stop => {
            slot.playing = false;
            slot.current_ms = 0;
        }
        AudioCommand::SetSpeed {
            speed_percent,
            preserve_pitch,
        } => {
            slot.speed_percent = speed_percent;
            slot.preserve_pitch = preserve_pitch;
        }
        AudioCommand::Play { .. } => {
            // 从头播放（C# `Sound.play` 重置播放位置）；文件名/重复次数由命令队列记录。
            slot.playing = true;
            slot.current_ms = 0;
            slot.total_ms = 0;
        }
        AudioCommand::SetVolume { volume } => {
            // C# Sound.NAudio.cs:487 `Math.Clamp(volume, 0, 100)`。
            slot.volume = volume.clamp(0, 100);
        }
    }
}

/// 可观测的音频宿主端口。
#[derive(Clone, Debug)]
pub struct HostAudio {
    bgm: Option<ChannelState>,
    sounds: Vec<Option<ChannelState>>,
    commands: Vec<AudioCmd>,
    known_sounds: HashSet<ErbStr>,
}

impl Default for HostAudio {
    fn default() -> Self {
        Self {
            bgm: None,
            sounds: vec![None; DEFAULT_SOUND_CHANNELS],
            commands: Vec::new(),
            known_sounds: HashSet::new(),
        }
    }
}

impl HostAudio {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn channel_count(&self) -> usize {
        self.sounds.len()
    }

    /// 调整音效声道数（Bgm 独立，不受影响）。
    pub fn set_channel_count(&mut self, count: usize) {
        self.sounds.resize(count, None);
    }

    /// 注入声道状态（测试/宿主回填播放进度用）；越界声道返回 `false`。
    pub fn set_channel_state(&mut self, channel: AudioChannel, state: ChannelState) -> bool {
        match channel {
            AudioChannel::Bgm => {
                self.bgm = Some(state);
                true
            }
            AudioChannel::Sound(index) => match self.sounds.get_mut(index) {
                Some(slot) => {
                    *slot = Some(state);
                    true
                }
                None => false,
            },
        }
    }

    /// 读取已初始化的声道状态（不触发空槽初始化）。
    pub fn channel_state(&self, channel: AudioChannel) -> Option<ChannelState> {
        match channel {
            AudioChannel::Bgm => self.bgm,
            AudioChannel::Sound(index) => self.sounds.get(index).copied().flatten(),
        }
    }

    /// 登记一个可用音效文件（`EXISTSOUND` 命中集合）。
    pub fn register_sound(&mut self, file: &str) {
        self.known_sounds.insert(ErbStr::from_str(file));
    }

    /// 登记一个可用音效文件（`ErbStr` 形式）。
    pub fn register_sound_str(&mut self, file: ErbStr) {
        self.known_sounds.insert(file);
    }

    /// 注销一个音效文件。
    pub fn unregister_sound(&mut self, file: &str) -> bool {
        self.known_sounds.remove(&ErbStr::from_str(file))
    }

    /// 已记录、尚未被宿主取走的命令。
    pub fn commands(&self) -> &[AudioCmd] {
        &self.commands
    }

    /// 取走全部已记录命令（留给宿主音频后端执行）。
    pub fn take_commands(&mut self) -> Vec<AudioCmd> {
        std::mem::take(&mut self.commands)
    }

    /// 清空命令队列。
    pub fn clear_commands(&mut self) {
        self.commands.clear();
    }
}

impl AudioPort for HostAudio {
    fn sound_channel_count(&mut self) -> usize {
        self.sounds.len()
    }

    fn is_playing(&mut self, channel: AudioChannel) -> bool {
        match channel {
            AudioChannel::Bgm => self.bgm.map(|slot| slot.playing).unwrap_or(false),
            AudioChannel::Sound(index) => self
                .sounds
                .get(index)
                .copied()
                .flatten()
                .map(|slot| slot.playing)
                .unwrap_or(false),
        }
    }

    fn info(&mut self, channel: AudioChannel) -> Option<SoundInfo> {
        match channel {
            AudioChannel::Bgm => self.bgm.map(|slot| slot.info()),
            AudioChannel::Sound(index) => {
                let slot = self.sounds.get_mut(index)?;
                Some(slot.get_or_insert_with(ChannelState::default).info())
            }
        }
    }

    fn apply(&mut self, channel: AudioChannel, command: AudioCommand) {
        match channel {
            AudioChannel::Bgm => {
                let slot = self.bgm.get_or_insert_with(ChannelState::default);
                apply_command(slot, command.clone());
                self.commands.push(AudioCmd { channel, command });
            }
            AudioChannel::Sound(index) => {
                if let Some(slot) = self.sounds.get_mut(index) {
                    apply_command(slot.get_or_insert_with(ChannelState::default), command.clone());
                    self.commands.push(AudioCmd { channel, command });
                }
            }
        }
    }

    fn sound_exists(&mut self, file: &ErbStr) -> bool {
        self.known_sounds.contains(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_global_static_and_naudio() {
        let mut audio = HostAudio::new();
        assert_eq!(audio.sound_channel_count(), 10);
        assert!(!audio.is_playing(AudioChannel::Bgm));
        assert_eq!(audio.info(AudioChannel::Bgm), None);
        assert!(!audio.is_playing(AudioChannel::Sound(0)));
        // is_playing 不初始化空槽。
        assert_eq!(audio.channel_state(AudioChannel::Sound(0)), None);
        // info(Sound) 空槽先 Factory → 默认状态。
        assert_eq!(
            audio.info(AudioChannel::Sound(0)),
            Some(SoundInfo {
                total_ms: 0,
                current_ms: 0,
                playing: false,
                volume: 100,
                speed_percent: 100,
            })
        );
        assert_eq!(
            audio.channel_state(AudioChannel::Sound(0)),
            Some(ChannelState::default())
        );
        assert_eq!(audio.info(AudioChannel::Sound(10)), None);
        assert_eq!(audio.channel_state(AudioChannel::Sound(10)), None);
    }

    #[test]
    fn sound_registry_drives_exists() {
        let mut audio = HostAudio::new();
        let file = ErbStr::from_str("se/ok.ogg");
        assert!(!audio.sound_exists(&file));
        audio.register_sound("se/ok.ogg");
        assert!(audio.sound_exists(&file));
        assert!(audio.sound_exists(&ErbStr::from_str("se/ok.ogg")));
        assert!(!audio.sound_exists(&ErbStr::from_str("se/ok.OGG")));
        assert!(audio.unregister_sound("se/ok.ogg"));
        assert!(!audio.sound_exists(&file));
    }

    #[test]
    fn apply_records_commands_and_mutates_state() {
        let mut audio = HostAudio::new();
        audio.set_channel_state(
            AudioChannel::Bgm,
            ChannelState {
                total_ms: 60_000,
                current_ms: 10_000,
                playing: false,
                volume: 80,
                speed_percent: 100,
                preserve_pitch: false,
            },
        );
        audio.apply(AudioChannel::Bgm, AudioCommand::Resume);
        assert!(audio.is_playing(AudioChannel::Bgm));
        audio.apply(
            AudioChannel::Bgm,
            AudioCommand::SetSpeed {
                speed_percent: 150,
                preserve_pitch: true,
            },
        );
        let info = audio.info(AudioChannel::Bgm).unwrap();
        assert_eq!(info.speed_percent, 150);
        assert_eq!(info.volume, 80);
        assert_eq!(info.total_ms, 60_000);
        assert_eq!(info.current_ms, 10_000);
        assert!(
            audio
                .channel_state(AudioChannel::Bgm)
                .unwrap()
                .preserve_pitch
        );

        audio.apply(AudioChannel::Bgm, AudioCommand::Pause);
        assert!(!audio.is_playing(AudioChannel::Bgm));
        audio.apply(AudioChannel::Bgm, AudioCommand::Resume);
        audio.apply(AudioChannel::Bgm, AudioCommand::Stop);
        assert!(!audio.is_playing(AudioChannel::Bgm));
        assert_eq!(audio.info(AudioChannel::Bgm).unwrap().current_ms, 0);
        assert_eq!(
            audio.commands(),
            &[
                AudioCmd {
                    channel: AudioChannel::Bgm,
                    command: AudioCommand::Resume,
                },
                AudioCmd {
                    channel: AudioChannel::Bgm,
                    command: AudioCommand::SetSpeed {
                        speed_percent: 150,
                        preserve_pitch: true,
                    },
                },
                AudioCmd {
                    channel: AudioChannel::Bgm,
                    command: AudioCommand::Pause,
                },
                AudioCmd {
                    channel: AudioChannel::Bgm,
                    command: AudioCommand::Resume,
                },
                AudioCmd {
                    channel: AudioChannel::Bgm,
                    command: AudioCommand::Stop,
                },
            ]
        );
        let drained = audio.take_commands();
        assert_eq!(drained.len(), 5);
        assert!(audio.commands().is_empty());
    }

    #[test]
    fn sound_slot_created_on_apply_and_out_of_range_not_enqueued() {
        let mut audio = HostAudio::new();
        audio.apply(AudioChannel::Sound(3), AudioCommand::Resume);
        assert!(audio.is_playing(AudioChannel::Sound(3)));
        assert_eq!(
            audio.commands(),
            &[AudioCmd {
                channel: AudioChannel::Sound(3),
                command: AudioCommand::Resume,
            }]
        );

        audio.apply(AudioChannel::Sound(10), AudioCommand::Pause);
        assert!(!audio.is_playing(AudioChannel::Sound(10)));
        assert_eq!(audio.info(AudioChannel::Sound(10)), None);
        // 越界声道没有状态槽可执行：不得再记录成幽灵命令；旧测试钉的是错行为。
        assert_eq!(audio.commands().len(), 1);
        assert_eq!(audio.commands()[0].channel, AudioChannel::Sound(3));
    }

    #[test]
    fn resizing_sound_channels_preserves_existing_slots() {
        let mut audio = HostAudio::new();
        audio.apply(AudioChannel::Sound(1), AudioCommand::Resume);
        audio.set_channel_count(3);
        assert_eq!(audio.sound_channel_count(), 3);
        assert!(audio.is_playing(AudioChannel::Sound(1)));
        assert_eq!(audio.info(AudioChannel::Sound(3)), None);
        assert!(!audio.set_channel_state(AudioChannel::Sound(3), ChannelState::default()));
        audio.set_channel_count(1);
        assert!(!audio.is_playing(AudioChannel::Sound(1)));
        assert_eq!(audio.channel_state(AudioChannel::Sound(1)), None);
    }
}

#[cfg(test)]
mod host_audio_state_queue_tests {
    use super::*;

    #[test]
    fn play_resets_total_ms_and_out_of_range_sound_is_not_enqueued() {
        let mut a = HostAudio::new();
        a.set_channel_state(
            AudioChannel::Bgm,
            ChannelState {
                total_ms: 60_000,
                current_ms: 10_000,
                playing: false,
                volume: 80,
                speed_percent: 100,
                preserve_pitch: false,
            },
        );
        a.apply(
            AudioChannel::Bgm,
            AudioCommand::Play { file: ErbStr::from_str("new_bgm.ogg"), repeat: -1 },
        );
        let info = a.info(AudioChannel::Bgm).unwrap();
        assert_eq!(info.total_ms, 0, "new song total must not retain previous track length");
        assert_eq!(info.current_ms, 0);
        assert!(info.playing);
        assert_eq!(a.commands().len(), 1);

        a.clear_commands();
        // 越界声道：没有对应状态槽，既不更新状态也不得留下无人可执行的幽灵命令。
        a.apply(AudioChannel::Sound(999), AudioCommand::SetVolume { volume: 50 });
        assert!(a.commands().is_empty(), "out-of-range channel must not enqueue a command");
        assert!(a.channel_state(AudioChannel::Sound(999)).is_none());
    }
}
