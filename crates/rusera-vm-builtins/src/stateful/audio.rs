//! 音频查询/控制内建（`EXISTSOUND` / `ISPLAYINGBGM` / `ISPLAYINGSOUND` /
//! `BGMCONTROL` / `SOUNDCONTROL` / `GETSOUNDORBGMINFO`）。
//!
//! C# 锚（fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs`）：
//! - `ExistSoundMethod`（9378-9394）：`Program.FileExists(Program.MusicDir + str) ? 1 : 0`。
//! - `IsPlayingBgmMethod`（10083-10103）：`Bgm != null && Bgm.isPlaying() ? 1 : 0`。
//! - `IsPlayingSoundMethod`（9982-10006）：`channel<0 || >=Sound.Length → -1`；
//!   通道非空且播放中 → 返回 channel，否则 `-1`。
//! - `SoundControlMethod`（10007-10082）：`channel` 越界 → `-1`（先于 op 判断）；
//!   2 参：op 0/1/2 → pause/resume/stop 返回 1，其它 → `-2`；
//!   多参：op 3 → speed=arg2/100.0f，`preservePitch = !(Count>=4 && arg3 != 0)`，返回 1，
//!   其它 op → `-2`。
//! - `BgmControlMethod`（10104-10171）：1 参：op 0/1/2 返回 1，其它 `-2`；
//!   多参：op 3 → speed=arg1/100.0f，`preservePitch = !(Count>=3 && arg2 != 0)`，返回 1；
//!   其它 `-2`。
//! - `GetSoundOrBgmInfoMethod`（9913-9980）：channel `-1` → Bgm，`0..Sound.Length` →
//!   `Sound[ch]`（空槽先 `Sound.Factory()`），其它 → 0；
//!   Bgm 为 null（未初始化）→ 0；第 2 参省略/null → 写 `RESULT_ARRAY[0..5]` 并返回总长；
//!   否则 infoType 1..5：总长/当前/播放?1:0/音量/速度百分比，其它 → 0。
//!   第 2 参省略/显式 null 的数组形式经 `ResultPort::set_result_int1d` 写
//!   `RESULT_ARRAY[0..4]` 并返回 `[0]` 总长（C# `FunctionMethodCreator.cs:8809-8816`）；
//!   宿主未注入 `ResultPort` 时 fail-closed 报 `missing_port`，不假装写回。

use crate::stateful::{
    int_value, missing_port, req_int, req_str, StatefulContext,
};
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let audio = match ctx.hosts.audio() {
        Some(port) => port,
        None => return Err(missing_port(name, "AudioPort")),
    };
    match name {
        "EXISTSOUND" => {
            let file = req_str(args, 0, name)?.clone();
            Ok(int_value(i64::from(audio.sound_exists(&file))))
        }
        "ISPLAYINGBGM" => Ok(int_value(i64::from(audio.is_playing(AudioChannel::Bgm)))),
        "ISPLAYINGSOUND" => {
            // 表行 min=0（C# OmitStart=0 的生成痕迹）；C# 实现必读第 1 参，缺槽报错。
            let channel = req_int(args, 0, name)?;
            let len = audio.sound_channel_count();
            if channel < 0 || channel as usize >= len {
                return Ok(int_value(-1));
            }
            if audio.is_playing(AudioChannel::Sound(channel as usize)) {
                Ok(int_value(channel))
            } else {
                Ok(int_value(-1))
            }
        }
        "BGMCONTROL" => {
            let op = req_int(args, 0, name)?;
            if args.len() == 1 {
                let cmd = match op {
                    0 => AudioCommand::Pause,
                    1 => AudioCommand::Resume,
                    2 => AudioCommand::Stop,
                    _ => return Ok(int_value(-2)),
                };
                audio.apply(AudioChannel::Bgm, cmd);
                return Ok(int_value(1));
            }
            if op != 3 {
                return Ok(int_value(-2));
            }
            let speed_percent = req_int(args, 1, name)?;
            let preserve_pitch = !(args.len() >= 3 && req_int(args, 2, name)? != 0);
            audio.apply(
                AudioChannel::Bgm,
                AudioCommand::SetSpeed {
                    speed_percent,
                    preserve_pitch,
                },
            );
            Ok(int_value(1))
        }
        "SOUNDCONTROL" => {
            let channel = req_int(args, 0, name)?;
            let op = req_int(args, 1, name)?;
            let len = audio.sound_channel_count();
            if channel < 0 || channel as usize >= len {
                return Ok(int_value(-1));
            }
            let target = AudioChannel::Sound(channel as usize);
            if args.len() == 2 {
                let cmd = match op {
                    0 => AudioCommand::Pause,
                    1 => AudioCommand::Resume,
                    2 => AudioCommand::Stop,
                    _ => return Ok(int_value(-2)),
                };
                audio.apply(target, cmd);
                return Ok(int_value(1));
            }
            if op != 3 {
                return Ok(int_value(-2));
            }
            let speed_percent = req_int(args, 2, name)?;
            let preserve_pitch = !(args.len() >= 4 && req_int(args, 3, name)? != 0);
            audio.apply(
                target,
                AudioCommand::SetSpeed {
                    speed_percent,
                    preserve_pitch,
                },
            );
            Ok(int_value(1))
        }
        "GETSOUNDORBGMINFO" => {
            let channel = req_int(args, 0, name)?;
            let target = if channel == -1 {
                AudioChannel::Bgm
            } else {
                let len = audio.sound_channel_count();
                if channel < 0 || channel as usize >= len {
                    return Ok(int_value(0));
                }
                AudioChannel::Sound(channel as usize)
            };
            let info = match audio.info(target) {
                Some(info) => info,
                None => return Ok(int_value(0)),
            };
            // 第 2 参省略（槽缺失）或显式 null（`Some(None)`）→ 数组形式。
            let has_info_type = matches!(args.get(1), Some(Some(_)));
            if !has_info_type {
                // C# FunctionMethodCreator.cs:8811-8816：[0]总ms [1]当前ms [2]播放
                // [3]音量 [4]速度%，返回 [0]。
                let result = ctx
                    .hosts
                    .result()
                    .ok_or_else(|| missing_port(name, "ResultPort"))?;
                result.set_result_int1d(0, info.total_ms)?;
                result.set_result_int1d(1, info.current_ms)?;
                result.set_result_int1d(2, i64::from(info.playing))?;
                result.set_result_int1d(3, info.volume)?;
                result.set_result_int1d(4, info.speed_percent)?;
                return Ok(int_value(info.total_ms));
            }
            let info_type = req_int(args, 1, name)?;
            Ok(int_value(match info_type {
                1 => info.total_ms,
                2 => info.current_ms,
                3 => i64::from(info.playing),
                4 => info.volume,
                5 => info.speed_percent,
                _ => 0,
            }))
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::audio::invoke",
            detail: format!("unexpected audio builtin {other}"),
        }),
    }
}
