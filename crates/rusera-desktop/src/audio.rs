//! 桌面宿主音频消费者：把 `rusera-vm-host::HostAudio` 记录的控制命令转发给 sink。
//!
//! 现状（2026-12-27 深夜更新）：
//! - 生产设备后端为 [`crate::RodioAudioOutput`]（rodio 0.23 / cpal 0.18 / Symphonia），
//!   真实打开系统默认输出；`NativeSession::sync` 把内核 AudioCmd 归一后转发设备。
//! - [`NullSink`] / [`NullAudioOutput`] 仅作无设备降级与测试；[`RecordingSink`] / [`RecordingAudioOutput`]
//!   记录命令供定向回归，不冒充出声。
//! - 命令来源是 `take_audio_commands()`；AudioChannelBank 维护可观察声道状态，
//!   `AudioOutputDiagnostics.position_ms` 来自 rodio `Player::get_pos`（输出回调真实消费）。
//! - 最新资源 `sound/` 实有 MP3 等文件；`examples/audio_probe.rs` 播 `bad-apple-audio.mp3`
//!   验证硬件位置推进、暂停不前进、恢复继续、停止清声道。
//!
//! 声道口径（`GlobalStatic.cs:41-43`、`Sound.NAudio.cs`）：`Sound[10]` + Bgm；默认音量100、
//! 速度100%。暂停/恢复/停止/调音量/变速传至对应声道 Player。title DEMO 的资源定位/离线解析
//! 仍见 `title_demo.rs`；`TITLE_AUDIO_ASSET` 仅定位诊断，生产 PLAY 由内核命令走真实后端。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use rusera_vm_host::AudioCmd;
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand};
use rusera_vm_types::ErbStr;

use crate::fonts::GameResourceKind;

/// 音频命令接收端（宿主后端实现；生产后端落地前只有 Null/Recording 两档）。
pub trait AudioSink {
    /// 转发一条已归一化的音频控制命令。
    fn apply(&mut self, cmd: &AudioCmd);
}

/// 空设备降级：丢弃全部命令，不发声。
#[derive(Default)]
pub struct NullSink;

impl AudioSink for NullSink {
    fn apply(&mut self, _cmd: &AudioCmd) {}
}

/// 记录型 sink：保留命令序列，供测试 / 调试核对。
#[derive(Default)]
pub struct RecordingSink {
    pub commands: Vec<AudioCmd>,
}

impl AudioSink for RecordingSink {
    fn apply(&mut self, cmd: &AudioCmd) {
        self.commands.push(cmd.clone());
    }
}

/// 音频消费者：持有 sink，从会话宿主侧取走命令并转发。
pub struct AudioConsumer {
    sink: Box<dyn AudioSink>,
}

impl Default for AudioConsumer {
    fn default() -> Self {
        Self::null()
    }
}

impl AudioConsumer {
    /// 包一个自定义 sink（测试 / 后端落地用）。
    pub fn new(sink: Box<dyn AudioSink>) -> Self {
        Self { sink }
    }

    /// 空设备降级消费者。
    pub fn null() -> Self {
        Self::new(Box::new(NullSink))
    }

    /// 转发一条命令（测试 / 直喂用）。
    pub fn apply(&mut self, cmd: &AudioCmd) {
        self.sink.apply(cmd);
    }

    /// 借 sink（观测记录；类型由调用方已知）。
    pub fn sink_mut(&mut self) -> &mut dyn AudioSink {
        &mut *self.sink
    }
}

// ───────────────────────── 通道播放状态机（契约 §2.2 第 4 项）─────────────────────────

/// 单个音频通道的桌面侧播放状态（消费 `AudioCmd` + 宿主后端意图）。
///
/// 语义锚（C# 侧，详见 `rusera-vm-host/src/audio.rs` 头注）：
/// - `AudioChannel::Bgm` 对应 `GlobalStatic.Bgm`；`AudioChannel::Sound(i)` 对应
///   `GlobalStatic.Sound[i]`（默认 10 声道，`GlobalStatic.cs:67-68`）。
/// - 音量百分比 0..=100（`Sound.NAudio.cs:338` 默认 1.0 → 100）；
///   速度百分比默认 100（`Sound.cs` `getSpeed()` 1.0 → 100）。
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelPlayback {
    pub channel: AudioChannel,
    /// 是否处于播放态（`Resume`/`play` 置真，`Pause`/`Stop` 置假）。
    pub playing: bool,
    /// 是否被暂停（`Pause` 置真，`Resume`/`Stop`/`play` 清假）。
    pub paused: bool,
    /// 通道音量 0..=100。
    pub volume: u8,
    /// 是否循环播放：由 `AudioCommand::Play.repeat` 派生（`repeat < 0` 为无限循环，
    /// 见 [`AudioChannelBank::apply`] 的 Play 分支；PLAYBGM 恒 -1、PLAYSOUND 缺省 1，
    /// `rusera-vm-ports/src/host_state.rs:96-98`）。desktop 演示链 `DemoAudioChain::play`
    /// 另以 repeat=-1/0 表达 title cue 循环意图；设备播放由 AudioOutput 后端解码与输出。
    pub loop_play: bool,
    /// 播放速度百分比（`SetSpeed` 透传）。
    pub speed_percent: i64,
    /// 变速是否保持音高（`SetSpeed` 透传）。
    pub preserve_pitch: bool,
    /// 当前装载的声音资源相对路径（`Stop` 清空；`play` 注入）。
    pub resource: Option<String>,
}

impl ChannelPlayback {
    pub fn new(channel: AudioChannel) -> Self {
        Self {
            channel,
            playing: false,
            paused: false,
            volume: 100,
            loop_play: false,
            speed_percent: 100,
            preserve_pitch: false,
            resource: None,
        }
    }
}

/// 桌面侧音频通道状态机：消费 `HostAudio::take_commands()` 取出的 [`AudioCmd`]，
/// 按通道维护播放/暂停/停止/变速/音量/循环状态，供未来真实输出后端或观测读取。
///
/// 现状如实说明：内核归一化命令面（`rusera-vm-ports::AudioCommand`）目前只有
/// `Pause / Resume / Stop / SetSpeed`，**没有** Play/Volume/Loop 命令；播放启动、
/// 音量与循环意图由桌面后端经 [`AudioChannelBank::play`] /
/// [`AudioChannelBank::set_volume`] / [`AudioChannelBank::set_loop`] 在宿主侧表达，
/// 待 内核命令面 扩展内核命令面后改为由 `take_commands` 驱动（需组长接线）。
/// 无真实设备时本状态机只做内存状态，配合 [`NullSink`] 静默降级，不发声。
#[derive(Default, Debug)]
pub struct AudioChannelBank {
    channels: HashMap<AudioChannel, ChannelPlayback>,
}

impl AudioChannelBank {
    pub fn new() -> Self {
        Self::default()
    }

    /// 消费一条内核音频控制命令（`NativeSession::sync` 从 `take_audio_commands` 喂入）。
    pub fn apply(&mut self, cmd: &AudioCmd) {
        match cmd.command {
            AudioCommand::Play { ref file, repeat } => {
                let slot = self
                    .channels
                    .entry(cmd.channel)
                    .or_insert_with(|| ChannelPlayback::new(cmd.channel));
                slot.playing = true;
                slot.paused = false;
                slot.resource = Some(file.to_string());
                slot.loop_play = repeat < 0;
            }
            AudioCommand::SetVolume { volume } => {
                let slot = self
                    .channels
                    .entry(cmd.channel)
                    .or_insert_with(|| ChannelPlayback::new(cmd.channel));
                slot.volume = volume.clamp(0, 100) as u8;
            }
            // 控制类命令只作用于已存在通道：对从未播放的通道 Stop/Pause/Resume/SetSpeed
            // 不创建空壳记录，与下方 pause/resume/stop/set_loop 直控入口口径一致。
            AudioCommand::Pause
            | AudioCommand::Resume
            | AudioCommand::Stop
            | AudioCommand::SetSpeed { .. } => {
                let Some(slot) = self.channels.get_mut(&cmd.channel) else {
                    return;
                };
                match cmd.command {
                    AudioCommand::Pause => {
                        slot.playing = false;
                        slot.paused = true;
                    }
                    AudioCommand::Resume => {
                        slot.playing = true;
                        slot.paused = false;
                    }
                    AudioCommand::Stop => {
                        slot.playing = false;
                        slot.paused = false;
                        slot.resource = None;
                    }
                    AudioCommand::SetSpeed {
                        speed_percent,
                        preserve_pitch,
                    } => {
                        slot.speed_percent = speed_percent;
                        slot.preserve_pitch = preserve_pitch;
                    }
                    _ => unreachable!("outer match restricted to control commands"),
                }
            }
        }
    }

    /// 宿主后端启动一个通道播放（资源定位/解码后调用）。
    ///
    /// `volume` 夹到 0..=100；`loop_play` 控制循环。真实解码/输出未接入前只更新状态。
    pub fn play(
        &mut self,
        channel: AudioChannel,
        resource: Option<String>,
        loop_play: bool,
        volume: u8,
    ) {
        let slot = self
            .channels
            .entry(channel)
            .or_insert_with(|| ChannelPlayback::new(channel));
        slot.playing = true;
        slot.paused = false;
        slot.resource = resource;
        slot.loop_play = loop_play;
        slot.volume = volume.clamp(0, 100);
    }

    pub fn stop(&mut self, channel: AudioChannel) {
        if let Some(slot) = self.channels.get_mut(&channel) {
            slot.playing = false;
            slot.paused = false;
            slot.resource = None;
        }
    }

    pub fn pause(&mut self, channel: AudioChannel) {
        if let Some(slot) = self.channels.get_mut(&channel) {
            slot.playing = false;
            slot.paused = true;
        }
    }

    pub fn resume(&mut self, channel: AudioChannel) {
        if let Some(slot) = self.channels.get_mut(&channel) {
            slot.playing = true;
            slot.paused = false;
        }
    }

    pub fn set_volume(&mut self, channel: AudioChannel, volume: u8) {
        let slot = self
            .channels
            .entry(channel)
            .or_insert_with(|| ChannelPlayback::new(channel));
        slot.volume = volume.clamp(0, 100);
    }

    pub fn set_loop(&mut self, channel: AudioChannel, loop_play: bool) {
        if let Some(slot) = self.channels.get_mut(&channel) {
            slot.loop_play = loop_play;
        }
    }

    pub fn get(&self, channel: AudioChannel) -> Option<&ChannelPlayback> {
        self.channels.get(&channel)
    }

    /// 可变通道状态（DEMO 链把解析出的绝对路径回填资源字段用）。
    pub fn get_mut(&mut self, channel: AudioChannel) -> Option<&mut ChannelPlayback> {
        self.channels.get_mut(&channel)
    }

    pub fn is_playing(&self, channel: AudioChannel) -> bool {
        self.channels.get(&channel).is_some_and(|s| s.playing)
    }

    /// 当前处于播放态的通道（按 `AudioChannel` 枚举序，便于观测/测试）。
    pub fn playing_channels(&self) -> Vec<AudioChannel> {
        let mut out: Vec<AudioChannel> = self
            .channels
            .iter()
            .filter(|(_, s)| s.playing)
            .map(|(c, _)| *c)
            .collect();
        out.sort_by_key(|c| match c {
            AudioChannel::Bgm => 0,
            AudioChannel::Sound(i) => 1000 + *i as u32,
        });
        out
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }
}

// ───────────────────────── 声音资源定位（契约 §2.2 第 4 项）─────────────────────────

/// 已定位并读入内存的声音资源（真实解码待音频后端；当前只做定位 + 读字节）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundResource {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// 声音资源定位器：把相对路径解析到游戏根下的声音目录。
pub trait SoundResolver {
    /// 定位文件（不读盘）；不存在返回 `None`。
    fn locate(&self, rel: &str) -> Option<PathBuf>;
    /// 定位并读入字节；路径越界 / 不存在 / 读失败返回带上下文的 `Err`。
    fn load(&self, rel: &str) -> Result<SoundResource, String>;
}

/// 基于文件系统的声音资源定位器。
///
/// 查找顺序（复用 [`GameResourceKind`] 的词法根化与 `..` 拒收）：
/// 1. `<game>/sound/<rel>`（真实 eraTW 4.981 声音目录，单数 `sound/`）；
/// 2. `<game>/resources/sound/<rel>`（素材分仓镜像布局）。
///
/// 只做定位与读字节；音频解码（ogg/wav/mp3）与输出设备在引入离线可得依赖前不做，
/// OGG 等解码与设备输出由 [`crate::RodioAudioOutput`] 承担；本定位器只负责资源读取。
#[derive(Clone, Debug)]
pub struct FsSoundResolver {
    game_dir: PathBuf,
}

impl FsSoundResolver {
    pub fn new(game_dir: impl Into<PathBuf>) -> Self {
        Self {
            game_dir: game_dir.into(),
        }
    }

    /// 候选绝对路径（按查找顺序；不访问文件系统）。
    pub fn candidates(&self, rel: &str) -> Vec<PathBuf> {
        let rel_path = Path::new(rel);
        let mut out = Vec::new();
        if let Some(p) = GameResourceKind::Sound.resolve(&self.game_dir, rel_path) {
            out.push(p);
        }
        let resources_sound = Path::new("sound").join(rel_path);
        if let Some(p) = GameResourceKind::Resources.resolve(&self.game_dir, &resources_sound) {
            out.push(p);
        }
        out
    }
}

impl SoundResolver for FsSoundResolver {
    fn locate(&self, rel: &str) -> Option<PathBuf> {
        self.candidates(rel).into_iter().find(|p| p.is_file())
    }

    fn load(&self, rel: &str) -> Result<SoundResource, String> {
        let path = self.locate(rel).ok_or_else(|| {
            format!(
                "sound resource not found under {}: {rel}",
                self.game_dir.display()
            )
        })?;
        let bytes = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        Ok(SoundResource { path, bytes })
    }
}

// ───────────────────────── title DEMO 音频链（SoundResolver → Bank → Sink）─────────────────────────

/// title DEMO 一条提示音 cue（通道 + 相对资源路径 + 循环/音量意图）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleDemoCue {
    pub channel: AudioChannel,
    pub rel: String,
    pub loop_play: bool,
    pub volume: u8,
}

/// 标题 DEMO 缺省 cue 表（常规命名；离线语料 `sound/` 为空时逐条 Err，不 panic）。
///
/// 真实标题脚本证据（fixcore 语料暂存 `TITLE.ERB`；主语料
/// `eraTW4.981-261116-EAGLOV3/ERB` 无 TITLE/SYSTEM_TITLE 命中）：主标题流程无
/// PLAYBGM；DEMO 子流程 `@BADAPPLE`（TITLE.ERB:140-141）`SETSOUNDVOLUME 50` +
/// `PLAYSOUND "bad-apple-audio.MP3"`（音效声道，非 BGM），按键时 `STOPSOUND`
/// （:167）。脚本驱动的 cue 由 [`crate::title_demo::resolve_title_audio_script`]
/// 解析；生产路径仍由内核 PLAYBGM/PLAYSOUND 经 [`DemoAudioChain::apply_kernel_cmd`]
/// 驱动，本表仅作无脚本时的桌面离线演示/测试兜底。
pub fn default_title_demo_cues() -> Vec<TitleDemoCue> {
    vec![
        TitleDemoCue {
            channel: AudioChannel::Bgm,
            rel: "bgm/title.ogg".to_string(),
            loop_play: true,
            volume: 100,
        },
        TitleDemoCue {
            channel: AudioChannel::Sound(0),
            rel: "se/title_click.ogg".to_string(),
            loop_play: false,
            volume: 80,
        },
    ]
}

/// 由标题脚本解析结果构造 DEMO cue：PLAYSOUND 走音效声道 `Sound(0)`（emuera
/// PLAYSOUND = 音效通道，非 BGM），非循环，音量取脚本 SETSOUNDVOLUME（缺省 50）。
pub fn title_demo_cues_from_script(play_sound: Option<&str>, volume: u8) -> Vec<TitleDemoCue> {
    let Some(rel) = play_sound else {
        return Vec::new();
    };
    vec![TitleDemoCue {
        channel: AudioChannel::Sound(0),
        rel: rel.to_string(),
        loop_play: false,
        volume,
    }]
}

/// DEMO 已装载音频的有界缓存：同时限制条目数与字节数，按确定性插入序逐出。
///
/// 更新已有键记为最新；单项超过总预算时仍可播放/返回，但不驻留缓存。
const LOADED_AUDIO_ENTRY_LIMIT: usize = 32;
const LOADED_AUDIO_BYTE_LIMIT: usize = 32 * 1024 * 1024;

#[derive(Debug)]
struct LoadedAudioCache {
    entries: HashMap<String, SoundResource>,
    order: VecDeque<String>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for LoadedAudioCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_entries: LOADED_AUDIO_ENTRY_LIMIT,
            max_bytes: LOADED_AUDIO_BYTE_LIMIT,
        }
    }
}

impl LoadedAudioCache {
    fn get(&self, key: &str) -> Option<&SoundResource> {
        self.entries.get(key)
    }

    fn remove(&mut self, key: &str) {
        if let Some(old) = self.entries.remove(key) {
            self.bytes = self.bytes.saturating_sub(old.bytes.len());
        }
        self.order.retain(|entry| entry != key);
    }

    fn insert(&mut self, key: String, resource: SoundResource) {
        self.remove(&key);
        let incoming = resource.bytes.len();
        if self.max_entries == 0 || incoming > self.max_bytes {
            return;
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.bytes.saturating_add(incoming) > self.max_bytes)
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(old.bytes.len());
            }
        }
        self.bytes = self.bytes.saturating_add(incoming);
        self.order.push_back(key.clone());
        self.entries.insert(key, resource);
    }
}

/// SoundResolver → AudioChannelBank → AudioSink 的 DEMO 音频链。
///
/// 职责（任务 6）：把相对资源名经 [`SoundResolver`] 定位并读字节，喂给
/// [`AudioChannelBank`] 维护播放状态，同时把归一化 `AudioCommand::Play` 转发给
/// [`AudioSink`]（记录命令；真实设备播放由 AudioOutput 承担）。内核
/// `take_audio_commands` 的命令经 [`DemoAudioChain::apply_kernel_cmd`] 进入同一状态机。
pub struct DemoAudioChain {
    resolver: Box<dyn SoundResolver>,
    bank: AudioChannelBank,
    consumer: AudioConsumer,
    loaded: LoadedAudioCache,
    /// 设备写入后端（Null/Recording/RodioAudioOutput）；通道状态仍由 bank/consumer 维护。
    output: Box<dyn AudioOutput>,
}

impl DemoAudioChain {
    pub fn new(resolver: Box<dyn SoundResolver>) -> Self {
        Self {
            resolver,
            bank: AudioChannelBank::new(),
            consumer: AudioConsumer::null(),
            loaded: LoadedAudioCache::default(),
            output: Box::new(NullAudioOutput),
        }
    }

    pub fn with_sink(resolver: Box<dyn SoundResolver>, sink: Box<dyn AudioSink>) -> Self {
        Self {
            resolver,
            bank: AudioChannelBank::new(),
            consumer: AudioConsumer::new(sink),
            loaded: LoadedAudioCache::default(),
            output: Box::new(NullAudioOutput),
        }
    }

    /// 注入设备写入后端。
    pub fn with_output(resolver: Box<dyn SoundResolver>, output: Box<dyn AudioOutput>) -> Self {
        Self {
            resolver,
            bank: AudioChannelBank::new(),
            consumer: AudioConsumer::null(),
            loaded: LoadedAudioCache::default(),
            output,
        }
    }

    pub fn set_output(&mut self, output: Box<dyn AudioOutput>) {
        self.output = output;
    }

    pub fn output(&self) -> &dyn AudioOutput {
        &*self.output
    }

    pub fn bank(&self) -> &AudioChannelBank {
        &self.bank
    }

    pub fn bank_mut(&mut self) -> &mut AudioChannelBank {
        &mut self.bank
    }

    pub fn consumer_mut(&mut self) -> &mut AudioConsumer {
        &mut self.consumer
    }

    pub fn resolver(&self) -> &dyn SoundResolver {
        &*self.resolver
    }

    pub fn loaded(&self, rel: &str) -> Option<&SoundResource> {
        self.loaded.get(rel)
    }

    /// 注入缓存预算（测试/资源紧张宿主）；后续 `play` 按新预算确定性逐出。
    pub fn set_loaded_cache_limits(&mut self, max_entries: usize, max_bytes: usize) {
        self.loaded.max_entries = max_entries;
        self.loaded.max_bytes = max_bytes;
        while self.loaded.entries.len() > max_entries || self.loaded.bytes > max_bytes {
            let Some(oldest) = self.loaded.order.pop_front() else {
                break;
            };
            if let Some(old) = self.loaded.entries.remove(&oldest) {
                self.loaded.bytes = self.loaded.bytes.saturating_sub(old.bytes.len());
            }
        }
    }

    /// 当前缓存条目数（诊断/测试）。
    pub fn loaded_cache_len(&self) -> usize {
        self.loaded.entries.len()
    }

    /// 当前缓存音频字节数（诊断/测试）。
    pub fn loaded_cache_bytes(&self) -> usize {
        self.loaded.bytes
    }

    /// 解析 → 读字节 → bank.play → 转发 Play 命令给 sink；解析/读盘失败返回 Err（bank 不变）。
    pub fn play(
        &mut self,
        channel: AudioChannel,
        rel: &str,
        loop_play: bool,
        volume: u8,
    ) -> Result<SoundResource, String> {
        let resource = self.resolver.load(rel)?;
        let path = resource.path.to_string_lossy().into_owned();
        // 设备写入先于可观察状态提交：后端失败时 bank/consumer/loaded 保持原样，
        // 调用方拿到 Err，不会出现「报告播放成功但设备从未起播」。
        let request = PlaybackRequest {
            channel,
            path: resource.path.clone(),
            loop_play,
            volume,
            sample_rate: 0,
            channels: 0,
            pcm: None,
        };
        self.output
            .play(&request)
            .map_err(|e| format!("audio output play failed: {e}"))?;
        self.bank
            .play(channel, Some(path.clone()), loop_play, volume);
        let cmd = AudioCmd {
            channel,
            command: AudioCommand::Play {
                file: ErbStr::from_str(&path),
                repeat: if loop_play { -1 } else { 0 },
            },
        };
        self.consumer.apply(&cmd);
        self.loaded.insert(rel.to_string(), resource.clone());
        Ok(resource)
    }

    /// 消费一条内核音频命令：bank + sink；Play 时若 resolver 能定位则把通道资源补全为绝对路径。
    pub fn apply_kernel_cmd(&mut self, cmd: &AudioCmd) {
        self.bank.apply(cmd);
        self.consumer.apply(cmd);
        if let AudioCommand::Play { file, .. } = &cmd.command {
            if let Some(path) = self.resolver.locate(&file.to_string()) {
                if let Some(slot) = self.bank.get_mut(cmd.channel) {
                    slot.resource = Some(path.to_string_lossy().into_owned());
                }
            }
        }
    }

    /// 按 cue 表顺序播放标题 DEMO；逐条返回结果（缺文件记 Err，不中断其余 cue）。
    pub fn play_title_demo(&mut self, cues: &[TitleDemoCue]) -> Vec<Result<SoundResource, String>> {
        cues.iter()
            .map(|cue| self.play(cue.channel, &cue.rel, cue.loop_play, cue.volume))
            .collect()
    }
}

#[cfg(test)]
mod bank_tests {
    use super::*;

    fn cmd(channel: AudioChannel, command: AudioCommand) -> AudioCmd {
        AudioCmd { channel, command }
    }

    #[test]
    fn apply_pause_resume_stop_and_speed_per_channel() {
        let mut bank = AudioChannelBank::new();
        bank.play(AudioChannel::Bgm, Some("bgm/title.ogg".into()), true, 70);
        bank.apply(&cmd(AudioChannel::Bgm, AudioCommand::Resume));
        assert!(bank.is_playing(AudioChannel::Bgm));
        bank.apply(&cmd(AudioChannel::Bgm, AudioCommand::Pause));
        assert!(!bank.is_playing(AudioChannel::Bgm));
        assert!(bank.get(AudioChannel::Bgm).unwrap().paused);
        bank.apply(&cmd(
            AudioChannel::Bgm,
            AudioCommand::SetSpeed {
                speed_percent: 150,
                preserve_pitch: true,
            },
        ));
        let bgm = bank.get(AudioChannel::Bgm).unwrap();
        assert_eq!(bgm.speed_percent, 150);
        assert!(bgm.preserve_pitch);

        // 音效声道独立：Sound(0) 不受 Bgm 影响；Bgm 仍处 Pause，故播放列表仅 Sound(0)。
        bank.play(AudioChannel::Sound(0), Some("se/ok.ogg".into()), false, 80);
        bank.apply(&cmd(AudioChannel::Sound(0), AudioCommand::Resume));
        assert!(bank.is_playing(AudioChannel::Sound(0)));
        assert!(!bank.is_playing(AudioChannel::Sound(1)));
        assert_eq!(bank.playing_channels(), vec![AudioChannel::Sound(0)]);
        assert!(bank.get(AudioChannel::Bgm).unwrap().paused);

        // Stop 清播放态与资源，但保留速度/音量配置。
        bank.play(AudioChannel::Sound(0), Some("se/ok.ogg".into()), true, 80);
        assert_eq!(
            bank.get(AudioChannel::Sound(0))
                .unwrap()
                .resource
                .as_deref(),
            Some("se/ok.ogg")
        );
        bank.apply(&cmd(AudioChannel::Sound(0), AudioCommand::Stop));
        let s0 = bank.get(AudioChannel::Sound(0)).unwrap();
        assert!(!s0.playing);
        assert!(s0.resource.is_none());
        assert_eq!(s0.volume, 80);
        assert_eq!(s0.speed_percent, 100);
    }

    #[test]
    fn play_volume_clamp_loop_and_manual_controls() {
        let mut bank = AudioChannelBank::new();
        bank.play(AudioChannel::Sound(3), Some("a.ogg".into()), true, 250);
        let s = bank.get(AudioChannel::Sound(3)).unwrap();
        assert_eq!(s.volume, 100);
        assert!(s.loop_play);
        assert!(s.playing);

        bank.set_volume(AudioChannel::Sound(3), 0);
        assert_eq!(bank.get(AudioChannel::Sound(3)).unwrap().volume, 0);
        bank.set_loop(AudioChannel::Sound(3), false);
        assert!(!bank.get(AudioChannel::Sound(3)).unwrap().loop_play);
        bank.pause(AudioChannel::Sound(3));
        assert!(!bank.is_playing(AudioChannel::Sound(3)));
        bank.resume(AudioChannel::Sound(3));
        assert!(bank.is_playing(AudioChannel::Sound(3)));
        bank.stop(AudioChannel::Sound(3));
        assert!(!bank.is_playing(AudioChannel::Sound(3)));
        assert_eq!(bank.channel_count(), 1);
    }

    #[test]
    fn control_commands_never_create_ghost_channels() {
        let mut bank = AudioChannelBank::new();
        for command in [
            AudioCommand::Pause,
            AudioCommand::Resume,
            AudioCommand::Stop,
            AudioCommand::SetSpeed {
                speed_percent: 150,
                preserve_pitch: true,
            },
        ] {
            bank.apply(&cmd(AudioChannel::Bgm, command));
        }
        bank.stop(AudioChannel::Bgm);
        bank.pause(AudioChannel::Bgm);
        bank.resume(AudioChannel::Bgm);
        bank.set_loop(AudioChannel::Bgm, true);
        assert_eq!(bank.channel_count(), 0);
        assert!(bank.get(AudioChannel::Bgm).is_none());
        assert!(bank.playing_channels().is_empty());

        // Play 与 SetVolume 是创建入口：与 play()/set_volume() 直控一致。
        bank.apply(&cmd(
            AudioChannel::Sound(2),
            AudioCommand::SetVolume { volume: 55 },
        ));
        assert_eq!(bank.channel_count(), 1);
        assert_eq!(bank.get(AudioChannel::Sound(2)).unwrap().volume, 55);
        bank.apply(&cmd(
            AudioChannel::Sound(2),
            AudioCommand::Play {
                file: rusera_vm_types::ErbStr::from_str("se/ok.ogg"),
                repeat: -1,
            },
        ));
        assert!(bank.is_playing(AudioChannel::Sound(2)));
        assert!(bank.get(AudioChannel::Sound(2)).unwrap().loop_play);
    }

    #[test]
    fn fs_resolver_locates_sound_and_resources_sound_and_rejects_traversal() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-w15-audio-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("sound")).unwrap();
        std::fs::create_dir_all(dir.join("resources").join("sound")).unwrap();
        std::fs::write(dir.join("sound").join("bgm.ogg"), b"OGG1").unwrap();
        std::fs::write(dir.join("resources").join("sound").join("se.wav"), b"RIFF").unwrap();

        let resolver = FsSoundResolver::new(&dir);
        assert_eq!(
            resolver.locate("bgm.ogg"),
            Some(dir.join("sound").join("bgm.ogg"))
        );
        assert_eq!(
            resolver.locate("se.wav"),
            Some(dir.join("resources").join("sound").join("se.wav"))
        );
        let loaded = resolver.load("bgm.ogg").unwrap();
        assert_eq!(loaded.bytes, b"OGG1");
        // 越界 / 不存在拒收。
        assert!(resolver.locate("../escape.ogg").is_none());
        assert!(resolver.locate("missing.ogg").is_none());
        assert!(resolver.load("missing.ogg").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod demo_chain_tests {
    use super::*;
    use std::fs;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct SharedSink {
        commands: Arc<Mutex<Vec<AudioCmd>>>,
    }

    impl AudioSink for SharedSink {
        fn apply(&mut self, cmd: &AudioCmd) {
            self.commands.lock().unwrap().push(cmd.clone());
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusera-demo-audio-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn chain_resolves_plays_in_bank_and_forwards_play_cmd() {
        let dir = temp_dir("chain");
        fs::create_dir_all(dir.join("sound").join("bgm")).unwrap();
        fs::write(dir.join("sound").join("bgm").join("title.ogg"), b"OGG1").unwrap();

        let commands = Arc::new(Mutex::new(Vec::new()));
        let sink = SharedSink {
            commands: commands.clone(),
        };
        let mut chain =
            DemoAudioChain::with_sink(Box::new(FsSoundResolver::new(&dir)), Box::new(sink));

        let res = chain
            .play(AudioChannel::Bgm, "bgm/title.ogg", true, 90)
            .unwrap();
        assert_eq!(res.bytes, b"OGG1");
        let slot = chain.bank().get(AudioChannel::Bgm).unwrap();
        assert!(slot.playing);
        assert!(slot.loop_play);
        assert_eq!(slot.volume, 90);
        assert_eq!(
            slot.resource.as_deref(),
            Some(
                dir.join("sound")
                    .join("bgm")
                    .join("title.ogg")
                    .to_str()
                    .unwrap()
            )
        );
        let recorded = commands.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].channel, AudioChannel::Bgm);
        assert!(matches!(
            recorded[0].command,
            AudioCommand::Play { repeat: -1, .. }
        ));

        // 缺文件：Err 且不改变另一通道播放态。
        assert!(chain
            .play(AudioChannel::Sound(1), "se/missing.ogg", false, 50)
            .is_err());
        assert!(!chain.bank().is_playing(AudioChannel::Sound(1)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_demo_cues_record_per_cue_results_and_loop_bgm() {
        let dir = temp_dir("title");
        fs::create_dir_all(dir.join("sound").join("bgm")).unwrap();
        fs::write(dir.join("sound").join("bgm").join("title.ogg"), b"OGG1").unwrap();

        let mut chain = DemoAudioChain::new(Box::new(FsSoundResolver::new(&dir)));
        let results = chain.play_title_demo(&default_title_demo_cues());
        assert_eq!(results.len(), 2);
        assert!(results[0].is_ok(), "bgm/title.ogg 存在");
        assert!(
            results[1].is_err(),
            "se/title_click.ogg 离线语料缺失：逐条 Err 不中断"
        );
        let bgm = chain.bank().get(AudioChannel::Bgm).unwrap();
        assert!(bgm.playing);
        assert!(bgm.loop_play);
        assert_eq!(bgm.volume, 100);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_kernel_play_cmd_enriches_resource_path() {
        let dir = temp_dir("kernel");
        fs::create_dir_all(dir.join("sound")).unwrap();
        fs::write(dir.join("sound").join("a.ogg"), b"OGG1").unwrap();
        let mut chain = DemoAudioChain::new(Box::new(FsSoundResolver::new(&dir)));
        let cmd = AudioCmd {
            channel: AudioChannel::Sound(0),
            command: AudioCommand::Play {
                file: ErbStr::from_str("a.ogg"),
                repeat: 0,
            },
        };
        chain.apply_kernel_cmd(&cmd);
        let slot = chain.bank().get(AudioChannel::Sound(0)).unwrap();
        assert!(slot.playing);
        assert_eq!(
            slot.resource.as_deref(),
            Some(dir.join("sound").join("a.ogg").to_str().unwrap())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaded_cache_enforces_entry_and_byte_limits_with_fifo_eviction() {
        let dir = temp_dir("cache");
        fs::create_dir_all(dir.join("sound")).unwrap();
        for (name, bytes) in [
            ("a.ogg", b"AAAAAA".as_slice()),
            ("b.ogg", b"BBBBBB".as_slice()),
            ("c.ogg", b"CCCCCC".as_slice()),
        ] {
            fs::write(dir.join("sound").join(name), bytes).unwrap();
        }
        let mut chain = DemoAudioChain::new(Box::new(FsSoundResolver::new(&dir)));
        chain.set_loaded_cache_limits(2, 12);
        chain.play(AudioChannel::Bgm, "a.ogg", true, 80).unwrap();
        chain.play(AudioChannel::Bgm, "b.ogg", true, 80).unwrap();
        assert_eq!(chain.loaded_cache_len(), 2);
        assert_eq!(chain.loaded_cache_bytes(), 12);
        chain.play(AudioChannel::Bgm, "c.ogg", true, 80).unwrap();
        assert!(
            chain.loaded("a.ogg").is_none(),
            "oldest entry must be evicted"
        );
        assert!(chain.loaded("b.ogg").is_some());
        assert!(chain.loaded("c.ogg").is_some());
        assert_eq!(chain.loaded_cache_len(), 2);
        assert_eq!(chain.loaded_cache_bytes(), 12);
        assert!(chain.bank().is_playing(AudioChannel::Bgm));

        // 单项超过总预算仍可播放并返回，但不驻留。
        chain.set_loaded_cache_limits(4, 4);
        let large = chain.play(AudioChannel::Bgm, "a.ogg", false, 80).unwrap();
        assert_eq!(large.bytes, b"AAAAAA");
        assert!(chain.loaded("a.ogg").is_none());
        assert!(chain.loaded_cache_len() <= 1);
        assert!(chain.loaded_cache_bytes() <= 4);

        // 读取失败不改变缓存/播放状态。
        let before = chain.loaded_cache_bytes();
        assert!(chain
            .play(AudioChannel::Sound(1), "missing.ogg", false, 50)
            .is_err());
        assert_eq!(chain.loaded_cache_bytes(), before);
        let _ = fs::remove_dir_all(&dir);
    }
}

// ───────────────────────── 设备写入抽象 + 纯 PCM 混合核 ─────────────────────────

/// 一次播放请求（已解析资源；`pcm=None` 时由设备后端自行解码）。
#[derive(Clone, Debug)]
pub struct PlaybackRequest {
    pub channel: AudioChannel,
    pub path: PathBuf,
    pub loop_play: bool,
    pub volume: u8,
    pub sample_rate: u32,
    pub channels: u16,
    /// 解码后的交错 PCM（f32 [-1,1]）；None = 仅路径/状态，后端自行解码。
    pub pcm: Option<Vec<f32>>,
}

/// 单通道设备进度（来自真实 rodio Player，仅在设备回调消费样本后推进）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioChannelDiagnostics {
    pub channel: AudioChannel,
    pub position_ms: u64,
    pub queue_empty: bool,
}

/// 设备后端可观测读数。默认空实现保持不变，Null/Recording 不冒充实播。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioOutputDiagnostics {
    pub backend: String,
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub play_calls: u64,
    pub decode_errors: u64,
    pub control_calls: u64,
    pub active: Vec<AudioChannelDiagnostics>,
}

/// 音频设备写入端口。Null/Recording 用于无设备降级与测试；RodioAudioOutput 为真实默认设备后端。
pub trait AudioOutput: Send {
    fn play(&mut self, request: &PlaybackRequest) -> Result<(), String>;
    fn flush(&mut self) {}
    /// 运行时通道控制（Pause/Resume/Stop/SetVolume/SetSpeed）；无设备后端默认无操作。
    fn control(&mut self, _channel: AudioChannel, _command: &AudioCommand) -> Result<(), String> {
        Ok(())
    }
    /// 后端/设备进度诊断。
    fn diagnostics(&self) -> AudioOutputDiagnostics {
        AudioOutputDiagnostics::default()
    }
}

/// 空后端：静默丢弃（headless/无设备；通道状态仍由 AudioChannelBank 维护）。
#[derive(Debug, Default)]
pub struct NullAudioOutput;

impl AudioOutput for NullAudioOutput {
    fn play(&mut self, _request: &PlaybackRequest) -> Result<(), String> {
        Ok(())
    }
}

/// 记录型后端（测试/观测）：保存请求副本。
#[derive(Debug, Default)]
pub struct RecordingAudioOutput {
    pub requests: Vec<PlaybackRequest>,
}

impl AudioOutput for RecordingAudioOutput {
    fn play(&mut self, request: &PlaybackRequest) -> Result<(), String> {
        self.requests.push(request.clone());
        Ok(())
    }
}

/// 纯 PCM 混合核：把 `src` 按 `volume/100` 增益叠加进 `dst`（已有样本相加，
/// 不足处追加；交错 f32，clamp 到 [-1,1]）。`repeat > 1` 有限重复混入，
/// `repeat <= 1` 单份；无限循环由设备层按帧续播，本纯核不物化无限样本。
/// 返回写入样本数；`src` 为空时 no-op 返回 0。
pub fn mix_pcm_into(dst: &mut Vec<f32>, src: &[f32], volume: u8, repeat: i64) -> usize {
    if src.is_empty() {
        return 0;
    }
    let gain = volume as f32 / 100.0;
    let passes = if repeat > 1 {
        usize::try_from(repeat).unwrap_or(usize::MAX).min(16)
    } else {
        1
    };
    let mut written = 0;
    for _ in 0..passes {
        for (i, &sample) in src.iter().enumerate() {
            let scaled = (sample * gain).clamp(-1.0, 1.0);
            if let Some(slot) = dst.get_mut(i) {
                *slot = (*slot + scaled).clamp(-1.0, 1.0);
            } else {
                dst.push(scaled);
            }
            written += 1;
        }
    }
    written
}

#[cfg(test)]
mod output_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct SharedOutput {
        requests: Arc<Mutex<Vec<PlaybackRequest>>>,
    }

    impl AudioOutput for SharedOutput {
        fn play(&mut self, request: &PlaybackRequest) -> Result<(), String> {
            self.requests.lock().unwrap().push(request.clone());
            Ok(())
        }
    }

    struct FailingOutput;

    impl AudioOutput for FailingOutput {
        fn play(&mut self, _request: &PlaybackRequest) -> Result<(), String> {
            Err("device offline".to_string())
        }
    }

    #[test]
    fn chain_forwards_playback_request_to_output() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-audio-output-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("sound").join("bgm")).unwrap();
        std::fs::write(dir.join("sound").join("bgm").join("title.ogg"), b"OGG1").unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let output = SharedOutput {
            requests: requests.clone(),
        };
        let mut chain =
            DemoAudioChain::with_output(Box::new(FsSoundResolver::new(&dir)), Box::new(output));
        chain
            .play(AudioChannel::Bgm, "bgm/title.ogg", true, 80)
            .unwrap();
        let recorded = requests.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].channel, AudioChannel::Bgm);
        assert_eq!(recorded[0].volume, 80);
        assert!(recorded[0].loop_play);
        assert!(recorded[0].path.ends_with("title.ogg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chain_does_not_commit_playback_state_when_output_fails() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-audio-failure-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("sound").join("bgm")).unwrap();
        std::fs::write(dir.join("sound").join("bgm").join("title.ogg"), b"OGG1").unwrap();
        let mut chain = DemoAudioChain::with_output(
            Box::new(FsSoundResolver::new(&dir)),
            Box::new(FailingOutput),
        );
        let err = chain
            .play(AudioChannel::Bgm, "bgm/title.ogg", true, 80)
            .unwrap_err();
        assert!(err.contains("device offline"));
        assert!(!chain.bank.is_playing(AudioChannel::Bgm));
        assert!(chain.bank.get(AudioChannel::Bgm).is_none());
        assert!(chain.loaded("bgm/title.ogg").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mix_pcm_gain_and_clamp() {
        let mut dst = Vec::new();
        let written = mix_pcm_into(&mut dst, &[1.0, -2.0, 0.5], 50, 1);
        assert_eq!(written, 3);
        assert!((dst[0] - 0.5).abs() < 1e-6);
        assert_eq!(dst[1], -1.0, "超幅 clamp");
        assert!((dst[2] - 0.25).abs() < 1e-6);
        assert_eq!(mix_pcm_into(&mut Vec::new(), &[], 100, 1), 0);
        let mut existing = vec![0.25];
        let n = mix_pcm_into(&mut existing, &[0.5, -0.5], 100, 1);
        assert_eq!(n, 2);
        assert!(
            (existing[0] - 0.75).abs() < 1e-6,
            "must add into existing dst sample"
        );
        assert!((existing[1] + 0.5).abs() < 1e-6);
        // repeat>1：同一样本位重复叠加并逐次 clamp；返回实际写入样本数（passes*len）。
        let mut repeated = vec![0.25, -0.5];
        let n = mix_pcm_into(&mut repeated, &[0.5, -0.5], 100, 3);
        assert_eq!(n, 6, "3 passes × 2 samples");
        assert!(
            (repeated[0] - 1.0).abs() < 1e-6,
            "0.25+0.5+0.5→clamp1，再加仍1"
        );
        assert!((repeated[1] + 1.0).abs() < 1e-6, "-0.5-0.5→clamp-1");
        // repeat<=1 视为单份；负值不物化无限循环。
        let mut once = vec![0.0];
        assert_eq!(mix_pcm_into(&mut once, &[0.5], 100, -7), 1);
        assert!((once[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn null_output_accepts_and_recording_captures() {
        let mut null = NullAudioOutput;
        assert!(null
            .play(&PlaybackRequest {
                channel: AudioChannel::Sound(0),
                path: PathBuf::from("x.ogg"),
                loop_play: false,
                volume: 10,
                sample_rate: 44100,
                channels: 2,
                pcm: None,
            })
            .is_ok());
        let mut recording = RecordingAudioOutput::default();
        recording
            .play(&PlaybackRequest {
                channel: AudioChannel::Bgm,
                path: PathBuf::from("y.ogg"),
                loop_play: true,
                volume: 100,
                sample_rate: 0,
                channels: 0,
                pcm: None,
            })
            .unwrap();
        assert_eq!(recording.requests.len(), 1);
    }
}
