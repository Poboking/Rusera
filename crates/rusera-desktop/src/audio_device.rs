//! Real Windows/CoreAudio desktop audio output via rodio 0.23 (cpal + Symphonia).
//!
//! The OS output stream is owned by a dedicated audio thread. NativeSession talks
//! to it through a Send command channel, so GUI/headless sessions never hold a
//! non-Send platform stream and device errors are returned to the caller.
//! Progress in diagnostics comes from rodio Player::get_pos(), fed by samples
//! actually consumed by the output callback, not from requested duration.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusera_vm_host::AudioCmd;
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};

use crate::audio::{AudioChannelDiagnostics, AudioOutput, AudioOutputDiagnostics, PlaybackRequest};

#[derive(Clone, Debug)]
struct DeviceInfo {
    sample_rate: u32,
    channels: u16,
}

/// Send 化后的控制命令：AudioCommand::Play 携带 Rc 字符串，不跨线程；Play 走 PlaybackRequest。
enum SendControl {
    Pause,
    Resume,
    Stop,
    SetVolume(i64),
    SetSpeed(i64),
}

impl SendControl {
    fn from_command(command: &AudioCommand) -> Option<Self> {
        match command {
            AudioCommand::Pause => Some(Self::Pause),
            AudioCommand::Resume => Some(Self::Resume),
            AudioCommand::Stop => Some(Self::Stop),
            AudioCommand::SetVolume { volume } => Some(Self::SetVolume(*volume)),
            AudioCommand::SetSpeed { speed_percent, .. } => Some(Self::SetSpeed(*speed_percent)),
            AudioCommand::Play { .. } => None,
        }
    }
}

enum ThreadMsg {
    Play {
        request: PlaybackRequest,
        reply: SyncSender<Result<(), String>>,
    },
    Control {
        channel: AudioChannel,
        command: SendControl,
    },
    Query {
        reply: SyncSender<AudioOutputDiagnostics>,
    },
    Shutdown,
}

/// Owned default output device. Opening fails explicitly when no output endpoint
/// exists; callers choose whether to surface the error or degrade to Null.
pub struct RodioAudioOutput {
    tx: Sender<ThreadMsg>,
    join: Option<JoinHandle<()>>,
}

impl RodioAudioOutput {
    pub fn open_default() -> Result<Self, String> {
        let (tx, rx) = mpsc::channel::<ThreadMsg>();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<DeviceInfo, String>>(1);
        let join = thread::Builder::new()
            .name("rusera-rodio-output".to_string())
            .spawn(move || audio_thread(rx, init_tx))
            .map_err(|e| format!("spawn rodio audio thread: {e}"))?;
        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(_info)) => Ok(Self {
                tx,
                join: Some(join),
            }),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(err) => Err(format!("rodio audio thread init failed: {err}")),
        }
    }

    /// Decode a file into PCM without opening a device (format probe/regression).
    pub fn decoded_duration_ms(path: &std::path::Path) -> Result<u64, String> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let decoder = Decoder::new(BufReader::new(file))
            .map_err(|e| format!("decode {}: {e}", path.display()))?;
        let rate = decoder.sample_rate().get() as u64;
        let channels = decoder.channels().get() as u64;
        let frames = decoder.count() as u64;
        Ok(frames.saturating_mul(1000) / (rate.saturating_mul(channels).max(1)))
    }
}

impl AudioOutput for RodioAudioOutput {
    fn play(&mut self, request: &PlaybackRequest) -> Result<(), String> {
        let (reply, result) = mpsc::sync_channel(1);
        self.tx
            .send(ThreadMsg::Play {
                request: request.clone(),
                reply,
            })
            .map_err(|_| "rodio audio thread has stopped".to_string())?;
        result
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| format!("rodio audio play acknowledgement: {e}"))?
    }

    fn control(&mut self, channel: AudioChannel, command: &AudioCommand) -> Result<(), String> {
        let Some(command) = SendControl::from_command(command) else {
            return Ok(());
        };
        self.tx
            .send(ThreadMsg::Control { channel, command })
            .map_err(|_| "rodio audio thread has stopped".to_string())
    }

    fn diagnostics(&self) -> AudioOutputDiagnostics {
        let (reply, result) = mpsc::sync_channel(1);
        if self.tx.send(ThreadMsg::Query { reply }).is_err() {
            return AudioOutputDiagnostics::default();
        }
        result
            .recv_timeout(Duration::from_millis(500))
            .unwrap_or_default()
    }
}

impl Drop for RodioAudioOutput {
    fn drop(&mut self) {
        let _ = self.tx.send(ThreadMsg::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn channel_key(c: AudioChannel) -> u32 {
    match c {
        AudioChannel::Bgm => 0,
        AudioChannel::Sound(i) => 1000 + i as u32,
    }
}

fn snapshot(
    players: &HashMap<AudioChannel, Player>,
    info: &DeviceInfo,
    counters: &[u64; 3],
) -> AudioOutputDiagnostics {
    let mut active: Vec<AudioChannelDiagnostics> = players
        .iter()
        .map(|(channel, player)| AudioChannelDiagnostics {
            channel: *channel,
            position_ms: player.get_pos().as_millis().min(u64::MAX as u128) as u64,
            queue_empty: player.empty(),
        })
        .collect();
    active.sort_by_key(|a| channel_key(a.channel));
    AudioOutputDiagnostics {
        backend: "rodio-0.23.0/cpal-0.18.2/symphonia".to_string(),
        device: "system default output".to_string(),
        sample_rate: info.sample_rate,
        channels: info.channels,
        play_calls: counters[0],
        decode_errors: counters[1],
        control_calls: counters[2],
        active,
    }
}

fn audio_thread(rx: Receiver<ThreadMsg>, init_tx: SyncSender<Result<DeviceInfo, String>>) {
    let mut sink: MixerDeviceSink = match DeviceSinkBuilder::open_default_sink() {
        Ok(sink) => sink,
        Err(err) => {
            let _ = init_tx.send(Err(format!("open default audio output: {err}")));
            return;
        }
    };
    sink.log_on_drop(false);
    let cfg = *sink.config();
    let info = DeviceInfo {
        sample_rate: cfg.sample_rate().get(),
        channels: cfg.channel_count().get(),
    };
    let mixer = sink.mixer().clone();
    let _ = init_tx.send(Ok(info.clone()));
    let mut players: HashMap<AudioChannel, Player> = HashMap::new();
    // [play_calls, decode_errors, control_calls]
    let mut counters = [0u64; 3];

    while let Ok(msg) = rx.recv() {
        match msg {
            ThreadMsg::Play { request, reply } => {
                counters[0] += 1;
                if let Some(old) = players.remove(&request.channel) {
                    old.stop();
                }
                let path = request.path;
                let opened = File::open(&path)
                    .map_err(|e| format!("open sound {}: {e}", path.display()))
                    .and_then(|file| {
                        Decoder::new(BufReader::new(file))
                            .map_err(|e| format!("decode sound {}: {e}", path.display()))
                    });
                let decoder = match opened {
                    Ok(decoder) => decoder,
                    Err(err) => {
                        counters[1] += 1;
                        let _ = reply.send(Err(err));
                        continue;
                    }
                };
                let player = Player::connect_new(&mixer);
                player.set_volume((request.volume.min(100) as f32) / 100.0);
                if request.loop_play {
                    player.append(decoder.repeat_infinite());
                } else {
                    player.append(decoder);
                }
                player.play();
                players.insert(request.channel, player);
                let _ = reply.send(Ok(()));
            }
            ThreadMsg::Control { channel, command } => {
                counters[2] += 1;
                match command {
                    SendControl::Pause => {
                        if let Some(player) = players.get(&channel) {
                            player.pause();
                        }
                    }
                    SendControl::Resume => {
                        if let Some(player) = players.get(&channel) {
                            player.play();
                        }
                    }
                    SendControl::Stop => {
                        if let Some(player) = players.remove(&channel) {
                            player.stop();
                        }
                    }
                    SendControl::SetVolume(volume) => {
                        if let Some(player) = players.get(&channel) {
                            player.set_volume((volume.clamp(0, 100) as f32) / 100.0);
                        }
                    }
                    SendControl::SetSpeed(speed_percent) => {
                        if let Some(player) = players.get(&channel) {
                            let speed = (speed_percent.clamp(1, 400) as f32) / 100.0;
                            player.set_speed(speed);
                        }
                    }
                }
            }
            ThreadMsg::Query { reply } => {
                let _ = reply.send(snapshot(&players, &info, &counters));
            }
            ThreadMsg::Shutdown => break,
        }
    }
    for (_, player) in players.drain() {
        player.stop();
    }
    drop(mixer);
    drop(sink);
}

/// NativeSession forwards kernel controls to the real output after updating its
/// observable channel bank. Kept as a free helper so tests can use a recording
/// AudioOutput without opening hardware.
pub fn forward_kernel_audio_command(
    output: &mut dyn AudioOutput,
    cmd: &AudioCmd,
    resolved_play: Option<&std::path::Path>,
    volume: u8,
) -> Result<(), String> {
    if let AudioCommand::Play { repeat, .. } = &cmd.command {
        let Some(path) = resolved_play else {
            return Ok(());
        };
        let request = PlaybackRequest {
            channel: cmd.channel,
            path: path.to_path_buf(),
            loop_play: *repeat < 0,
            volume,
            sample_rate: 0,
            channels: 0,
            pcm: None,
        };
        output.play(&request)
    } else {
        output.control(cmd.channel, &cmd.command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn wav_pcm16_stereo(sample_rate: u32, frames: u32) -> Vec<u8> {
        let data_len = frames * 4;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let sample = (((i % 32) as i32 - 16) * 900) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    #[test]
    fn rodio_decodes_real_pcm_container_and_reports_controls() {
        let path =
            std::env::temp_dir().join(format!("rusera-rodio-probe-{}.wav", std::process::id()));
        std::fs::write(&path, wav_pcm16_stereo(48_000, 24_000)).unwrap();
        // Pure decoder regression, no device required: 0.5 s stereo at 48 kHz.
        let ms = RodioAudioOutput::decoded_duration_ms(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert!((499..=501).contains(&ms), "decoded duration={ms}ms");
        let null = crate::audio::NullAudioOutput;
        assert_eq!(null.diagnostics(), AudioOutputDiagnostics::default());
    }

    #[test]
    fn playback_request_fields_are_forwarded_to_backend_contract() {
        #[derive(Default)]
        struct Capture {
            played: Vec<PlaybackRequest>,
            controls: Vec<AudioChannel>,
        }
        impl AudioOutput for Capture {
            fn play(&mut self, request: &PlaybackRequest) -> Result<(), String> {
                self.played.push(request.clone());
                Ok(())
            }
            fn control(
                &mut self,
                channel: AudioChannel,
                command: &AudioCommand,
            ) -> Result<(), String> {
                let _ = command;
                self.controls.push(channel);
                Ok(())
            }
        }
        let mut cap = Capture::default();
        let cmd = AudioCmd {
            channel: AudioChannel::Sound(2),
            command: AudioCommand::Play {
                file: rusera_vm_types::ErbStr::from_str("x.MP3"),
                repeat: -1,
            },
        };
        forward_kernel_audio_command(&mut cap, &cmd, Some(&PathBuf::from("x.MP3")), 55).unwrap();
        assert_eq!(cap.played.len(), 1);
        assert!(cap.played[0].loop_play);
        assert_eq!(cap.played[0].volume, 55);
        let stop = AudioCmd {
            channel: AudioChannel::Bgm,
            command: AudioCommand::Stop,
        };
        forward_kernel_audio_command(&mut cap, &stop, None, 100).unwrap();
        assert_eq!(cap.controls.len(), 1);
    }
}
