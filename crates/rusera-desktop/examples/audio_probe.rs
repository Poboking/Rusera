//! Real-device audio probe. Plays a caller-supplied MP3 through the same
//! RodioAudioOutput used by rusera-desktop-native and reports consumed positions.
//!
//! Usage: cargo run --release -p rusera-desktop --example audio_probe -- <sound.mp3> [ms]
//! This opens the system default endpoint; pass a real game sound path only on a
//! machine where audible playback is intended.

use std::time::Duration;

use rusera_desktop::audio::AudioOutput;
use rusera_desktop::{forward_kernel_audio_command, RodioAudioOutput};
use rusera_vm_host::AudioCmd;
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand};
use rusera_vm_types::ErbStr;

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("usage: audio_probe <sound.mp3> [ms]")?;
    let dur_ms: u64 = args.next().map(|s| s.parse().unwrap_or(600)).unwrap_or(600);
    let path = std::path::PathBuf::from(path);
    let mut out = RodioAudioOutput::open_default()?;
    let opened = out.diagnostics();
    println!(
        "AUDIO_PROBE_OPEN backend={} rate={} channels={} device={}",
        opened.backend, opened.sample_rate, opened.channels, opened.device
    );
    // Exercise the same kernel AudioCmd -> SendControl/PlaybackRequest adapter as NativeSession.
    let play_cmd = AudioCmd {
        channel: AudioChannel::Sound(0),
        command: AudioCommand::Play {
            file: ErbStr::from_str(&path.to_string_lossy()),
            repeat: 0,
        },
    };
    forward_kernel_audio_command(&mut out, &play_cmd, Some(&path), 25)
        .map_err(|e| format!("AUDIO_PROBE_PLAY_FAIL {e}"))?;
    std::thread::sleep(Duration::from_millis(dur_ms));
    let played = out.diagnostics();
    let pos1 = played
        .active
        .iter()
        .find(|c| c.channel == AudioChannel::Sound(0))
        .map(|c| c.position_ms)
        .unwrap_or(0);
    println!(
        "AUDIO_PROBE_PLAYED position_ms={} play_calls={} decode_errors={}",
        pos1, played.play_calls, played.decode_errors
    );
    forward_kernel_audio_command(
        &mut out,
        &AudioCmd {
            channel: AudioChannel::Sound(0),
            command: AudioCommand::Pause,
        },
        None,
        25,
    )?;
    std::thread::sleep(Duration::from_millis(120));
    let paused_at = out
        .diagnostics()
        .active
        .iter()
        .find(|c| c.channel == AudioChannel::Sound(0))
        .map(|c| c.position_ms)
        .unwrap_or(0);
    std::thread::sleep(Duration::from_millis(250));
    let paused_later = out
        .diagnostics()
        .active
        .iter()
        .find(|c| c.channel == AudioChannel::Sound(0))
        .map(|c| c.position_ms)
        .unwrap_or(0);
    println!("AUDIO_PROBE_PAUSE paused_at_ms={paused_at} after_250ms={paused_later}");
    forward_kernel_audio_command(
        &mut out,
        &AudioCmd {
            channel: AudioChannel::Sound(0),
            command: AudioCommand::Resume,
        },
        None,
        25,
    )?;
    std::thread::sleep(Duration::from_millis(250));
    let resumed = out
        .diagnostics()
        .active
        .iter()
        .find(|c| c.channel == AudioChannel::Sound(0))
        .map(|c| c.position_ms)
        .unwrap_or(0);
    println!("AUDIO_PROBE_RESUMED position_ms={resumed}");
    forward_kernel_audio_command(
        &mut out,
        &AudioCmd {
            channel: AudioChannel::Sound(0),
            command: AudioCommand::Stop,
        },
        None,
        25,
    )?;
    std::thread::sleep(Duration::from_millis(80));
    let stopped = out.diagnostics();
    println!(
        "AUDIO_PROBE_STOPPED active={} controls={}",
        stopped.active.len(),
        stopped.control_calls
    );
    if pos1 == 0 || resumed <= paused_later || !stopped.active.is_empty() {
        return Err(format!("probe failed: pos1={pos1} paused={paused_at}/{paused_later} resumed={resumed} active_after_stop={}", stopped.active.len()));
    }
    println!(
        "AUDIO_PROBE_OK file={} decoded_position_advanced=true pause_resume_stop=true",
        path.display()
    );
    Ok(())
}
