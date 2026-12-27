//! `realturn-driver`：真实 erbc 会话驱动、采集与阻断落盘。

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rusera_dbg::cli_args::{reject_option_value, split_option, take_option_value};
use rusera_vm_exec::WaitSpec;
use rusera_vm_session::{InputEvent, Session, SessionError, SessionState, WaitKind};
use serde::Serialize;
use serde_json::{json, Value};

use crate::display::{lines_plain_text, render_screen_events, DisplayModel};
use crate::report::{rfc3339_utc, BlockInfo};
use crate::script::{next_submission, parse_script};
use crate::sha256::digest_reader;

pub const EXIT_OK: i32 = 0;
pub const EXIT_BLOCKED: i32 = 2;

/// 跨层装载诊断探针开关（`RUSERA_REALTurn_BOOT_PROBE` 存在即开）：打印 boot 装载状态与
/// session 建店后系统 store 的 ITEMNAME def 维度。默认关，避免常规冒烟输出噪声。
fn boot_probe_enabled() -> bool {
    std::env::var("RUSERA_REALTurn_BOOT_PROBE").is_ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliArgs {
    pub erbc_dir: PathBuf,
    pub game_root: PathBuf,
    /// W28-L3 r23：`--source-game-dir` 记录真实语料源根。冒烟常用临时 junction 根作为
    /// `--game-root`（运行时实际装载根），source_dir 仅作 capture 出处元数据；缺省回退 game_root。
    pub source_game_dir: Option<PathBuf>,
    pub script: PathBuf,
    pub out_dir: PathBuf,
    pub entry: String,
    pub stop_on: Option<String>,
    pub max_steps: usize,
    pub timeout_ms: u64,
    pub max_instructions: u64,
    /// W7-KEYWORD：`--no-erd` 关闭用户 ERD 字典装载（默认按 `<game_root>/emuera.config`
    /// 的 `USE ERD`，缺省 true；`ConfigData.cs:134`）。
    pub no_erd: bool,
    /// W16-L2：`--collect-gaps` 静态 blocker 清单模式：只做 lazy prepare +
    /// `deferred_gaps` 排序落盘（`collect-gaps.json` / `collect-gaps.txt`），
    /// 不启动 `Session`，故不要求 `--game-root` / `--script`。
    pub collect_gaps: bool,
    /// W21-L2：`--continue-on-gap` 运行期遇缺口（`OP_GAP` 哨兵 / runtime deferred）
    /// 不 Fault，跳过该语句并记中性默认值继续；命中聚合落 `<out>/dynamic_gaps.json`。
    /// 默认 `false` 保持 fail-closed 基线（遇缺口即 BLOCKED 退出 2，不写 dynamic_gaps.json）。
    pub continue_on_gap: bool,
    /// W29：确定性 RNG 种子（复刻 golden capture 的 `environment.rand_seed`）。
    pub rand_seed: Option<u64>,
    /// 宿主墙钟（Unix epoch 毫秒）；复刻 golden capture 的 `started_at_utc`，
    /// 让 `GETTIME`/`GETTIMES` 等日期相关脚本输出确定性一致（缺省 0 = 1970-01-01 UTC+8）。
    pub clock_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliAction {
    Help,
    Run(CliArgs),
}

pub const USAGE: &str = "\
realturn-driver — W2-E2E 真实 erbc 回合采集腿（Rust）

USAGE:
  realturn-driver --erbc-dir DIR --game-root DIR --script FILE --out DIR
                   [--entry NAME] [--stop-on TEXT] [--max-steps N] [--timeout-ms N]
                   [--max-instructions N] [--no-erd] [--continue-on-gap]
                   [--source-game-dir DIR] [--rand-seed N] [--clock-ms EPOCH_MS]

  realturn-driver --collect-gaps --erbc-dir DIR --out DIR

普通回合模式写 golden 同 schema 的 events.jsonl / state.json / capture.json。引擎无法
继续（Fault / 超时 / 打开失败）时退出码 2 并写 blocked.json；命中 --stop-on 或
max-steps 为 STOPPED_ON（退出 0），脚本正常返回为 COMPLETED（退出 0）。

--continue-on-gap（W21-L2，默认关闭 = fail-closed 基线）：运行期遇 OP_GAP/deferred 缺口
不 Fault，跳过该语句并给中性默认值（语句位空操作 / 表达式结果 0 或空串 / 调用返回 0）
继续执行；结束时（含 BLOCKED 与提前返回）把命中聚合写 <out>/dynamic_gaps.json
（schema kernel-oracle-real-turn-gaps/v1：total_hits/unique/gaps[{pc,erbc_pc,source,
neutral,message,count}]，count desc、pc asc，附 status/screens/executed）。旗标关闭时
不写 dynamic_gaps.json，行为与旧基线完全一致（遇缺口即 BLOCKED 退出 2）。

capture.json 恒增加法字段 timings：phases{open_ms,keyword_tables_ms,session_open_ms,
total_ms} 与 screens[{step,ms_since_prev,elapsed_ms,executed_delta}]、executed 总数。
--max-steps N 可在第 N 屏截停（terminal.kind=max_steps，退出 0），用于性能对照。

--collect-gaps 静态探针（W16-L2）：lazy 装载并逐函数 prepare，把 deferred gap 与整函数
prepare 失败按 erbc pc 排序，写 collect-gaps.json（schema kernel-oracle-real-turn-gaps/v1）
与 collect-gaps.txt；采集成功即退出 0（gap 是发现项，不是驱动失败），仅打开/写盘失败退 2。
";

pub fn parse_cli<I: IntoIterator<Item = String>>(args: I) -> Result<CliAction, String> {
    let argv: Vec<String> = args.into_iter().collect();
    let mut erbc_dir = None;
    let mut game_root = None;
    let mut source_game_dir = None;
    let mut script = None;
    let mut out_dir = None;
    let mut entry = "SYSTEM_TITLE".to_string();
    let mut stop_on = None;
    let mut max_steps: usize = 200;
    let mut timeout_ms: u64 = 300_000;
    let mut max_instructions: u64 = 1_000_000;
    let mut no_erd = false;
    let mut collect_gaps = false;
    let mut continue_on_gap = false;
    let mut rand_seed: Option<u64> = None;
    let mut clock_ms: Option<i64> = None;
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--help" || arg == "-h" {
            return Ok(CliAction::Help);
        }
        let parsed = split_option(arg);
        let (name, inline) = (parsed.name, parsed.inline);
        match name {
            "--erbc-dir" => {
                erbc_dir = Some(PathBuf::from(take_option_value(
                    &argv, &mut i, name, inline,
                )?))
            }
            "--game-root" => {
                game_root = Some(PathBuf::from(take_option_value(
                    &argv, &mut i, name, inline,
                )?))
            }
            "--source-game-dir" => {
                source_game_dir = Some(PathBuf::from(take_option_value(
                    &argv, &mut i, name, inline,
                )?))
            }
            "--script" => {
                script = Some(PathBuf::from(take_option_value(
                    &argv, &mut i, name, inline,
                )?))
            }
            "--out" => {
                out_dir = Some(PathBuf::from(take_option_value(
                    &argv, &mut i, name, inline,
                )?))
            }
            "--entry" => {
                entry = take_option_value(&argv, &mut i, name, inline)?;
                if entry.is_empty() {
                    return Err("--entry 不可为空".to_string());
                }
            }
            "--stop-on" => stop_on = Some(take_option_value(&argv, &mut i, name, inline)?),
            "--max-steps" => {
                let raw = take_option_value(&argv, &mut i, name, inline)?;
                max_steps = raw
                    .parse::<usize>()
                    .map_err(|_| format!("--max-steps 不是正整数：{raw}"))?;
                if max_steps == 0 {
                    return Err("--max-steps 必须 >= 1".to_string());
                }
            }
            "--timeout-ms" => {
                let raw = take_option_value(&argv, &mut i, name, inline)?;
                timeout_ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("--timeout-ms 不是非负整数：{raw}"))?;
                if timeout_ms == 0 {
                    return Err("--timeout-ms 必须 >= 1".to_string());
                }
            }
            "--max-instructions" => {
                let raw = take_option_value(&argv, &mut i, name, inline)?;
                max_instructions = raw
                    .parse::<u64>()
                    .map_err(|_| format!("--max-instructions 不是正整数：{raw}"))?;
                if max_instructions == 0 {
                    return Err("--max-instructions 必须 >= 1".to_string());
                }
            }
            "--no-erd" => {
                reject_option_value(name, inline)?;
                no_erd = true;
            }
            "--collect-gaps" => {
                reject_option_value(name, inline)?;
                collect_gaps = true;
            }
            "--continue-on-gap" => {
                reject_option_value(name, inline)?;
                continue_on_gap = true;
            }
            "--rand-seed" => {
                let raw = take_option_value(&argv, &mut i, name, inline)?;
                let v = raw
                    .parse::<i64>()
                    .map_err(|_| format!("--rand-seed 不是 0..=i64::MAX 的整数：{raw}"))?;
                if v < 0 {
                    return Err(format!("--rand-seed 不能为负：{raw}"));
                }
                rand_seed = Some(v as u64);
            }
            "--clock-ms" => {
                let raw = take_option_value(&argv, &mut i, name, inline)?;
                clock_ms = Some(
                    raw.parse::<i64>()
                        .map_err(|_| format!("--clock-ms 不是整数：{raw}"))?,
                );
            }
            other => return Err(format!("未知参数：{other}")),
        }
        i += 1;
    }
    let erbc_dir = erbc_dir.ok_or_else(|| "缺少 --erbc-dir".to_string())?;
    let out_dir = out_dir.ok_or_else(|| "缺少 --out".to_string())?;
    // --collect-gaps 是纯静态探针：不启动 Session，game-root/script 非必需。
    let game_root = if collect_gaps {
        game_root.unwrap_or_default()
    } else {
        game_root.ok_or_else(|| "缺少 --game-root".to_string())?
    };
    let script = if collect_gaps {
        script.unwrap_or_default()
    } else {
        script.ok_or_else(|| "缺少 --script".to_string())?
    };
    Ok(CliAction::Run(CliArgs {
        erbc_dir,
        game_root,
        source_game_dir,
        script,
        out_dir,
        entry,
        stop_on,
        max_steps,
        timeout_ms,
        max_instructions,
        no_erd,
        collect_gaps,
        continue_on_gap,
        rand_seed,
        clock_ms,
    }))
}

#[derive(Clone, Debug)]
pub struct ArtifactInfo {
    pub name: &'static str,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug)]
pub struct ErbcFingerprint {
    pub artifacts: Vec<ArtifactInfo>,
    pub manifest_sha256: String,
    pub manifest_text: String,
}

fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    let file = File::open(path).map_err(|e| format!("打开 {} 失败：{e}", path.display()))?;
    let bytes = file
        .metadata()
        .map_err(|e| format!("读取 {} 元数据失败：{e}", path.display()))?
        .len();
    let sha = digest_reader(file).map_err(|e| format!("哈希 {} 失败：{e}", path.display()))?;
    Ok((bytes, sha))
}

pub fn fingerprint_erbc(dir: &Path) -> Result<ErbcFingerprint, String> {
    let mut artifacts = Vec::new();
    for name in ["program.erbc", "program.meta", "program.stmt.idx"] {
        let (bytes, sha256) = sha256_file(&dir.join(name))?;
        artifacts.push(ArtifactInfo {
            name,
            bytes,
            sha256,
        });
    }
    let manifest_path = dir.join("manifest.txt");
    let (_, manifest_sha256) = sha256_file(&manifest_path)?;
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("读取 {} 失败：{e}", manifest_path.display()))?;
    Ok(ErbcFingerprint {
        artifacts,
        manifest_sha256,
        manifest_text,
    })
}

fn manifest_value(manifest: &str, key: &str) -> Option<String> {
    for line in manifest.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            if let Some(value) = rest.strip_prefix(' ') {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

#[derive(Clone, Debug)]
struct ScreenRecord {
    step: usize,
    /// golden `script_step`：auto 屏为 `null`，消费脚本行为 1-based 计数。
    script_step: Option<usize>,
    auto: bool,
    wait_kind: String,
    submit: Option<String>,
    submit_via: Option<String>,
    /// golden `request` 对象的 JSON 文本（由当前 WaitSpec + 内核默认值诚实生成）；`None` → null。
    request: Option<String>,
    console_lines: usize,
}

/// 由当前 [`WaitSpec`] + 内核默认值生成诚实的 `request` JSON（state.json 元数据；
/// 比较器只比 events.jsonl，不读此字段）。字段形状对齐 golden `capture.state.json`
/// 的 request（`type`/`form`/`time_limit_ms`/`def_int`/`def_str`/`regions`）。
fn wait_request_json(spec: Option<&WaitSpec>, sess: &Session) -> Option<String> {
    use serde_json::json;
    let v = match spec {
        None | Some(WaitSpec::AnyKey) => json!({"type":"ANY","form":"ANY_KEY","time_limit_ms":0}),
        Some(WaitSpec::EnterKey { .. }) => {
            json!({"type":"KEY","form":"ENTER_KEY","time_limit_ms":0})
        }
        Some(WaitSpec::WaitKey) => json!({"type":"KEY","form":"WAIT_KEY","time_limit_ms":0}),
        Some(WaitSpec::Number {
            min,
            max,
            timeout_ms,
        }) => json!({
            "type":"INT","form":"VALUE","time_limit_ms":timeout_ms,
            "min":min,"max":max,"def_int":sess.wait_default_int()
        }),
        Some(WaitSpec::Text {
            max_len,
            timeout_ms,
        }) => json!({
            "type":"STR","form":"VALUE","time_limit_ms":timeout_ms,
            "max_len":max_len,"def_str":sess.wait_default_str()
        }),
        Some(WaitSpec::TimedAnyKey { timeout_ms }) => {
            json!({"type":"ANY","form":"ANY_KEY","time_limit_ms":timeout_ms})
        }
        Some(WaitSpec::Void { timeout_ms }) => {
            json!({"type":"ANY","form":"VOID","time_limit_ms":timeout_ms})
        }
        Some(WaitSpec::TimedWaitKey { timeout_ms }) => {
            json!({"type":"KEY","form":"WAIT_KEY","time_limit_ms":timeout_ms})
        }
        Some(WaitSpec::Click { regions }) => {
            let rs: Vec<_> = regions
                .iter()
                .map(|r| json!({"id":r.id,"x":r.x,"y":r.y,"w":r.w,"h":r.h}))
                .collect();
            json!({"type":"CLICK","form":"BUTTON","regions":rs})
        }
    };
    Some(v.to_string())
}

/// 只推进会话控制台游标并判断是否有新片段，不构造/排版 `DisplayModel`。
fn poll_console_changed(sess: &mut Session, seen_cursor: &mut u64) -> bool {
    let _ = sess.take_console_delta();
    let now = sess.console_cursor();
    let changed = now != *seen_cursor;
    *seen_cursor = now;
    changed
}

/// 单屏发布唯一出口：渲染 events、统计执行/耗时并构造 `ScreenRecord`。
#[allow(clippy::too_many_arguments)]
fn emit_screen(
    started: Instant,
    step: usize,
    lines: &[crate::display::DisplayLine],
    wait_kind: &str,
    script_step: Option<usize>,
    auto: bool,
    submit: Option<String>,
    submit_via: Option<String>,
    request: Option<String>,
    sess: &Session,
    writer: &mut BufWriter<File>,
    seq: &mut u64,
    events_total: &mut u64,
    screen_timings: &mut Vec<crate::survey::ScreenTiming>,
    last_screen_elapsed_ms: &mut u64,
    last_screen_executed: &mut u64,
) -> Result<ScreenRecord, ()> {
    let before = *seq;
    let mut text = String::new();
    render_screen_events(step, lines, seq, &mut text);
    writer.write_all(text.as_bytes()).map_err(|_| ())?;
    *events_total += *seq - before;
    crate::survey::record_screen_timing(
        screen_timings,
        step,
        started,
        last_screen_elapsed_ms,
        last_screen_executed,
        sess.total_executed(),
    );
    Ok(ScreenRecord {
        step,
        script_step,
        auto,
        wait_kind: wait_kind.to_string(),
        submit,
        submit_via,
        request,
        console_lines: lines.len(),
    })
}

/// 终止判定：真正命中 stop_on 与跑满 max-steps 的 terminal 必须可区分，status 同为 STOPPED_ON。
fn stop_terminal(stop_hit: bool) -> (&'static str, &'static str) {
    if stop_hit {
        ("{\"kind\":\"stop_on\"}", "STOPPED_ON")
    } else {
        ("{\"kind\":\"max_steps\"}", "STOPPED_ON")
    }
}

/// timeout 终态：固定错误类别并把阈值写进可读消息。
fn timeout_block_info(timeout_ms: u64) -> BlockInfo {
    BlockInfo {
        kind: "Timeout".to_string(),
        message: format!("realturn-driver timeout after {timeout_ms} ms"),
        pc: None,
        gap: None,
        line: None,
    }
}

/// Click 无命中区是 WaitSpecGap（fail-closed），绝不伪造点击事件。
fn click_gap_block_info() -> BlockInfo {
    BlockInfo {
        kind: "WaitSpecGap".to_string(),
        message: "WaitSpec::Click 无 regions，真实按钮表单需 present 层提供命中区".to_string(),
        pc: None,
        gap: None,
        line: None,
    }
}

struct RealRun {
    events_writer: BufWriter<File>,
    script: crate::script::Script,
    script_sha: String,
    case: String,
    started_at_utc: String,
    fingerprint_join: Option<std::thread::JoinHandle<Result<ErbcFingerprint, String>>>,
    session: Option<Session>,
    open_error: Option<SessionError>,
    open_ms: u64,
    session_open_ms: u64,
    model: DisplayModel,
    seq: u64,
    events_total: u64,
    console_lines_total: usize,
    screens: Vec<ScreenRecord>,
    script_consumed: usize,
    clock_ms: u64,
    stop_tail: std::collections::VecDeque<String>,
    status: String,
    terminal: Option<String>,
    blocked: Option<BlockInfo>,
    blocked_reason: Option<String>,
    total_executed: u64,
    final_state: String,
    screen_timings: Vec<crate::survey::ScreenTiming>,
    last_screen_elapsed_ms: u64,
    last_screen_executed: u64,
}

impl RealRun {
    fn prepare(args: &CliArgs, started: Instant) -> Result<Self, i32> {
        let started_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let started_at_utc = rfc3339_utc(started_ms);

        if let Err(msg) = fs::create_dir_all(&args.out_dir) {
            eprintln!("realturn-driver: 创建输出目录失败：{msg}");
            return Err(EXIT_BLOCKED);
        }
        for name in [
            "events.jsonl",
            "state.json",
            "capture.json",
            "blocked.json",
            "dynamic_gaps.json",
        ] {
            let path = args.out_dir.join(name);
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
        }
        // W21-L2：会话建立前的提前 BLOCKED 返回（脚本/游戏根/erbc 指纹/events 文件）
        // 也在 --continue-on-gap 开启时留一份零命中 dynamic_gaps.json；旗标关闭时不写，
        // 保持旧基线产物集合不变。
        let script_text = match fs::read_to_string(&args.script) {
            Ok(t) => t,
            Err(e) => {
                eprintln!(
                    "realturn-driver: 读取脚本 {} 失败：{e}",
                    args.script.display()
                );
                write_early_gaps(args, "BLOCKED");
                return Err(EXIT_BLOCKED);
            }
        };
        if !args.game_root.is_dir() {
            eprintln!(
                "realturn-driver: --game-root 不是目录：{}",
                args.game_root.display()
            );
            write_early_gaps(args, "BLOCKED");
            return Err(EXIT_BLOCKED);
        }
        let script = parse_script(&script_text);
        let script_sha = crate::sha256::digest(script_text.as_bytes());
        let case = args
            .script
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "rust-realturn".to_string());

        // [W22-L3] 指纹（program.erbc/meta/stmt.idx/manifest 共约 472MB 纯 Rust sha256）
        // 仅用于 capture.json 报告，与 open/keyword/session/执行无数据依赖。旧实现串行在装载前
        // （实测约 2.5–3s）；改为后台线程与主装载/执行链并行，写 capture 前 join。sha256 仍真实
        // 计算并写入报告（非缓存/非桩），只是与无依赖的装载工作重叠。失败仍 fail-closed：join 到
        // Err 即 BLOCKED、不写 capture（退出码/状态与旧串行一致）。先做廉价存在性预检，缺文件/不可读
        // 仍在启动早期按旧判据 BLOCKED。
        for name in [
            "program.erbc",
            "program.meta",
            "program.stmt.idx",
            "manifest.txt",
        ] {
            let p = args.erbc_dir.join(name);
            if let Err(e) = std::fs::metadata(&p) {
                eprintln!("realturn-driver: 打开 {} 失败：{e}", p.display());
                write_early_gaps(args, "BLOCKED");
                return Err(EXIT_BLOCKED);
            }
        }
        let erbc_dir_for_fp = args.erbc_dir.clone();
        let fingerprint_join = std::thread::spawn(move || fingerprint_erbc(&erbc_dir_for_fp));

        let events_path = args.out_dir.join("events.jsonl");
        let events_file = match File::create(&events_path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("realturn-driver: 创建 events.jsonl 失败：{e}");
                write_early_gaps(args, "BLOCKED");
                return Err(EXIT_BLOCKED);
            }
        };
        let events_writer = BufWriter::new(events_file);

        let model = DisplayModel::new();
        let seq: u64 = 0;
        let events_total: u64 = 0;
        // W21-L2：末屏行数语义（全屏快照口径）：每次取屏直接赋值为当屏 lines.len()，
        // 供 state.json final_console_lines 匹配 golden（golden final == 末屏 console_lines）。
        let console_lines_total: usize = 0;
        let screens: Vec<ScreenRecord> = Vec::new();
        let script_consumed: usize = 0;
        let clock_ms: u64 = 0;
        // 跨屏保留最近 200 条显示行，镜像 golden `console.tailText(200)` 的 stop_on 探测。
        let stop_tail: std::collections::VecDeque<String> = std::collections::VecDeque::new();
        let status = "BLOCKED".to_string();
        let terminal: Option<String> = None;
        let blocked: Option<BlockInfo> = None;
        let blocked_reason: Option<String> = None;
        let total_executed: u64 = 0;
        let final_state = "Title".to_string();
        let mut open_error: Option<SessionError> = None;
        // W21-L2：逐屏计时（capture.json timings.screens），跨屏持有上一屏基线。
        let screen_timings: Vec<crate::survey::ScreenTiming> = Vec::new();
        let last_screen_elapsed_ms: u64 = 0;
        let last_screen_executed: u64 = 0;

        let spec = rusera_vm_session::SessionBootSpec {
            erbc_dir: args.erbc_dir.clone(),
            game_root: args.game_root.clone(),
            write_root: None,
            entry: args.entry.clone(),
            use_erd: Some(!args.no_erd && rusera_vm_runtime::read_use_erd_config(&args.game_root)),
            max_instructions: args.max_instructions,
            continue_on_gap: args.continue_on_gap,
            client_columns: 199,
            max_lines: 10_000,
            // 真实回放对拍 golden 的 ConsoleSink TextSpan 口径：HTML_PRINT 保留原文不剥标签。
            raw_html_delta: true,
            rand_seed: args
                .rand_seed
                .map(|s| i64::try_from(s).expect("CLI restricts rand_seed to i64::MAX")),
            fixed_clock_ms: args.clock_ms,
            start_ms: 0,
            no_save_global: false,
            install_title_save_binding: false,
            title_load_slot: 0,
            headless_game_menu_slot: None,
            config_overrides: Vec::new(),
        };
        let mut session: Option<Session> = None;
        let open_ms: u64;
        let mut session_open_ms: u64 = 0;
        match spec.open_erbc() {
            Ok(booted) => {
                open_ms = booted.timings.open_ms;
                session_open_ms = booted.timings.assemble_ms;
                session = Some(booted.session);
            }
            Err(e) => {
                let mapped = match e {
                    rusera_vm_session::SessionBootError::Session(se) => se,
                    rusera_vm_session::SessionBootError::Spec(m) => {
                        SessionError::Adapter(rusera_vm_runtime::AdapterError::Load(m))
                    }
                    rusera_vm_session::SessionBootError::Runtime(re) => {
                        let adapter = match re {
                            rusera_vm_runtime::RuntimeBootError::Load(le) => match le {
                                rusera_vm_ir::LoadError::Io(m) => {
                                    rusera_vm_runtime::AdapterError::Io(m)
                                }
                                other => rusera_vm_runtime::AdapterError::Load(other.to_string()),
                            },
                            rusera_vm_runtime::RuntimeBootError::Adapt(ae) => ae,
                        };
                        SessionError::Adapter(adapter)
                    }
                };
                open_ms = started.elapsed().as_millis() as u64;
                open_error = Some(mapped);
            }
        }

        // 建店后探针（RUSERA_REALTurn_BOOT_PROBE=1）：只读核对 session 内核系统 store 里
        // ITEMNAME 的实际 def 维度，定位「boot sizes 已加载但 store 仍默认」类跨层问题；
        // 不改 session/l2，仅经公开 kernel()/system_store()/def_by_id 读取。
        if boot_probe_enabled() {
            if let Some(sess) = session.as_ref() {
                let store = sess.kernel().system_store();
                match store.def_id("ITEMNAME") {
                    Some(id) => eprintln!(
                        "realturn-driver: probe: system_store ITEMNAME id={id} def={:?}",
                        store.def_by_id(id)
                    ),
                    None => eprintln!("realturn-driver: probe: system_store 无 ITEMNAME 定义"),
                }
            } else if open_error.is_some() {
                eprintln!("realturn-driver: probe: session 未建成（open_error），跳过 store 探针");
            }
        }

        Ok(Self {
            events_writer,
            script,
            script_sha,
            case,
            started_at_utc,
            fingerprint_join: Some(fingerprint_join),
            session,
            open_error,
            open_ms,
            session_open_ms,
            model,
            seq,
            events_total,
            console_lines_total,
            screens,
            script_consumed,
            clock_ms,
            stop_tail,
            status,
            terminal,
            blocked,
            blocked_reason,
            total_executed,
            final_state,
            screen_timings,
            last_screen_elapsed_ms,
            last_screen_executed,
        })
    }

    fn execute(&mut self, args: &CliArgs, started: Instant) {
        if let Some(e) = self.open_error.as_ref() {
            let info = BlockInfo::from_session_error(e);
            self.blocked_reason = Some("session_open_failed".to_string());
            self.blocked = Some(info);
            self.final_state = "OpenFailed".to_string();
            return;
        }
        let Some(mut sess) = self.session.take() else {
            self.blocked_reason = Some("session_open_failed".to_string());
            self.final_state = "OpenFailed".to_string();
            return;
        };
        let mut seen_console_cursor: u64 = 0;

        loop {
            self.final_state = format!("{:?}", sess.state());
            if started.elapsed().as_millis() as u64 > args.timeout_ms {
                self.blocked_reason = Some("timeout".to_string());
                self.blocked = Some(timeout_block_info(args.timeout_ms));
                break;
            }
            let mut tick_now: Option<u64> = None;
            let should_break = match sess.state() {
                SessionState::Fault => self.on_fault(&sess),
                SessionState::Finished => {
                    self.on_finished(started, &mut sess, &mut seen_console_cursor)
                }
                SessionState::WaitInput => self.on_wait_input(
                    args,
                    started,
                    &mut sess,
                    &mut seen_console_cursor,
                    &mut tick_now,
                ),
                SessionState::Running | SessionState::Title | SessionState::Initialize => {
                    tick_now = Some(self.clock_ms);
                    false
                }
            };
            if should_break {
                break;
            }

            if let Some(now) = tick_now {
                match sess.tick(now) {
                    Ok(_) => {}
                    Err(e) => {
                        let info = BlockInfo::from_session_error(&e);
                        self.blocked_reason = Some("tick_error".to_string());
                        self.blocked = Some(info);
                        self.final_state = format!("{:?}", sess.state());
                        break;
                    }
                }
            }
        }
        self.finish_session(started, sess, &mut seen_console_cursor);
    }

    /// 终态：收尾取末屏、更新累计执行数并保存会话供指纹后报告。
    fn finish_session(
        &mut self,
        started: Instant,
        mut sess: Session,
        seen_console_cursor: &mut u64,
    ) {
        self.total_executed = sess.total_executed();
        let console_changed = poll_console_changed(&mut sess, seen_console_cursor);
        if self.status == "BLOCKED" && (console_changed || self.events_total == 0) {
            let lines = self.model.take_screen(&mut sess);
            self.console_lines_total = lines.len();
            if !lines.is_empty() {
                let step = self.screens.len();
                if let Ok(rec) = emit_screen(
                    started,
                    step,
                    &lines,
                    "blocked",
                    Some(self.script_consumed),
                    false,
                    None,
                    None,
                    None,
                    &sess,
                    &mut self.events_writer,
                    &mut self.seq,
                    &mut self.events_total,
                    &mut self.screen_timings,
                    &mut self.last_screen_elapsed_ms,
                    &mut self.last_screen_executed,
                ) {
                    self.screens.push(rec);
                }
            }
        }
        self.session = Some(sess);
    }

    /// Fault 终态只记录首个锁存错误或明确 invariant，循环立即退出。
    fn on_fault(&mut self, sess: &Session) -> bool {
        self.final_state = "Fault".to_string();
        if let Some(e) = sess.fault() {
            self.blocked = Some(BlockInfo::from_session_error(e));
        } else {
            self.blocked = Some(BlockInfo {
                kind: "Fault".to_string(),
                message: "session in Fault without latched error".to_string(),
                pc: None,
                gap: None,
                line: None,
            });
        }
        self.blocked_reason = Some("session_fault".to_string());
        true
    }

    /// Finished：先发布新增末屏（若有），再记录 COMPLETED 与终值。
    fn on_finished(&mut self, started: Instant, sess: &mut Session, seen: &mut u64) -> bool {
        self.final_state = "Finished".to_string();
        if poll_console_changed(sess, seen) {
            let lines = self.model.take_screen(sess);
            self.console_lines_total = lines.len();
            let step = self.screens.len();
            match emit_screen(
                started,
                step,
                &lines,
                "finished",
                Some(self.script_consumed),
                false,
                None,
                None,
                None,
                sess,
                &mut self.events_writer,
                &mut self.seq,
                &mut self.events_total,
                &mut self.screen_timings,
                &mut self.last_screen_elapsed_ms,
                &mut self.last_screen_executed,
            ) {
                Ok(rec) => self.screens.push(rec),
                Err(()) => {
                    self.blocked_reason = Some("events_write_failed".to_string());
                    return true;
                }
            }
        }
        self.status = "COMPLETED".to_string();
        self.terminal = Some(match sess.finished_value() {
            Some(v) => format!("{{\"kind\":\"finished\",\"value\":{v}}}"),
            None => "{\"kind\":\"finished\",\"value\":null}".to_string(),
        });
        true
    }

    /// WaitInput：限时非取值等待只推虚拟钟；取值等待发布一屏、判停或提交。
    fn on_wait_input(
        &mut self,
        args: &CliArgs,
        started: Instant,
        sess: &mut Session,
        seen: &mut u64,
        tick_now: &mut Option<u64>,
    ) -> bool {
        match sess.waiting() {
            Some(WaitKind::Time { until_ms }) => {
                *tick_now = Some(self.clock_ms.max(until_ms));
                self.clock_ms = self.clock_ms.max(until_ms);
                false
            }
            Some(kind @ (WaitKind::Input | WaitKind::OpeningMenu)) => {
                self.on_value_wait(args, started, sess, seen, tick_now, kind)
            }
            None => {
                self.blocked_reason = Some("waitinput_without_wait_kind".to_string());
                self.blocked = Some(BlockInfo {
                    kind: "SessionInvariant".to_string(),
                    message: "state=WaitInput but waiting() is None".to_string(),
                    pc: None,
                    gap: None,
                    line: None,
                });
                true
            }
        }
    }

    /// 取值等待的状态转移：终时等待推钟；普通/限时键发布屏并按 stop/max/click 决定提交或结束。
    fn on_value_wait(
        &mut self,
        args: &CliArgs,
        started: Instant,
        sess: &mut Session,
        seen: &mut u64,
        tick_now: &mut Option<u64>,
        kind: WaitKind,
    ) -> bool {
        // TWAIT 等限时非取值等待在桌面采集里由计时器自动到期，不产生输入屏。
        let timed_non_value = matches!(
            sess.wait_spec(),
            Some(
                WaitSpec::TimedAnyKey { .. }
                    | WaitSpec::Void { .. }
                    | WaitSpec::TimedWaitKey { .. }
            )
        );
        if timed_non_value {
            let add = sess.wait_spec().map(|s| s.timeout_ms()).unwrap_or(0).max(1);
            self.clock_ms = self.clock_ms.saturating_add(add);
            *tick_now = Some(self.clock_ms);
            return false;
        }
        let _ = poll_console_changed(sess, seen);
        let lines = self.model.take_screen(sess);
        self.console_lines_total = lines.len();
        let step = self.screens.len();
        let tail_text = self.record_stop_tail(&lines);
        let stop_hit = args
            .stop_on
            .as_deref()
            .filter(|s| !s.is_empty())
            .is_some_and(|needle| tail_text.contains(needle));
        let spec = sess.wait_spec().cloned();
        let sub = next_submission(
            kind,
            spec.as_ref(),
            &self.script.lines,
            &mut self.script_consumed,
        );
        let request_json = wait_request_json(spec.as_ref(), sess);

        if stop_hit || step + 1 >= args.max_steps {
            if self
                .publish_screen(started, step, &lines, &sub, request_json, sess)
                .is_err()
            {
                return true;
            }
            let (terminal, status) = stop_terminal(stop_hit);
            self.terminal = Some(terminal.to_string());
            self.status = status.to_string();
            return true;
        }

        // Click 等待但内核未给命中区：fail-closed，不伪造点击空转。
        if sub.wait_kind == "click" && matches!(sub.event, InputEvent::Cancel) {
            if self
                .publish_screen(started, step, &lines, &sub, request_json, sess)
                .is_err()
            {
                return true;
            }
            self.status = "BLOCKED".to_string();
            self.blocked_reason = Some("click_wait_without_hit_regions".to_string());
            self.blocked = Some(click_gap_block_info());
            return true;
        }

        if self
            .publish_screen(started, step, &lines, &sub, request_json, sess)
            .is_err()
        {
            return true;
        }
        sess.submit_input(sub.event);
        for extra in sub.extra_events {
            sess.submit_input(extra);
        }
        self.clock_ms = self.clock_ms.saturating_add(1);
        *tick_now = Some(self.clock_ms);
        false
    }

    fn record_stop_tail(&mut self, lines: &[crate::display::DisplayLine]) -> String {
        let full_text = lines_plain_text(lines);
        for line in full_text.split('\n') {
            if !line.is_empty() {
                self.stop_tail.push_back(line.to_string());
                if self.stop_tail.len() > 200 {
                    self.stop_tail.pop_front();
                }
            }
        }
        self.stop_tail
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn publish_screen(
        &mut self,
        started: Instant,
        step: usize,
        lines: &[crate::display::DisplayLine],
        sub: &crate::script::Submission,
        request_json: Option<String>,
        sess: &Session,
    ) -> Result<(), ()> {
        let rec = emit_screen(
            started,
            step,
            lines,
            &sub.wait_kind,
            sub.script_step,
            sub.auto,
            Some(sub.submit.clone()),
            Some(sub.submit_via.to_string()),
            request_json,
            sess,
            &mut self.events_writer,
            &mut self.seq,
            &mut self.events_total,
            &mut self.screen_timings,
            &mut self.last_screen_elapsed_ms,
            &mut self.last_screen_executed,
        )
        .map_err(|()| {
            self.blocked_reason = Some("events_write_failed".to_string());
        })?;
        self.screens.push(rec);
        Ok(())
    }

    fn finalize(&mut self, args: &CliArgs, started: Instant) -> i32 {
        if let Err(e) = self.events_writer.flush() {
            eprintln!("realturn-driver: flush events.jsonl 失败：{e}");
            mark_artifact_blocked(
                &mut self.status,
                &mut self.blocked_reason,
                "events_flush_failed",
            );
        }
        let _ = self.open_error;

        // 上面的流程块只更新局部状态；这里统一落盘。
        // W21-L2：final_console_lines = 末屏行数（取屏时直接赋值，全屏快照口径）。
        let final_console_lines = self.console_lines_total;
        let mut status_for_capture = self.status.clone();

        // W21-L2：汇总四阶段 + 逐屏计时（capture.json timings 字段，加法兼容）。
        let total_ms = started.elapsed().as_millis() as u64;
        let timing_report = crate::survey::TimingReport {
            phases: crate::survey::PhaseTimings {
                open_ms: self.open_ms,
                session_open_ms: self.session_open_ms,
                total_ms,
            },
            screens: std::mem::take(&mut self.screen_timings),
            executed: self.total_executed,
        };

        let terminal_text = self.terminal.clone();
        let state_json = build_state_json(
            &self.case,
            &self.status,
            self.terminal.as_deref(),
            final_console_lines,
            &self.screens,
        );
        // 写 capture 前回收后台指纹（真实 sha256 已在后台算完，结果嵌入报告）。
        let fingerprint = match self
            .fingerprint_join
            .take()
            .expect("fingerprint thread joined once")
            .join()
        {
            Ok(Ok(f)) => f,
            Ok(Err(msg)) => {
                eprintln!("realturn-driver: {msg}");
                let _ = write_blocked_reason(&args.out_dir, "fingerprint_failed");
                write_early_gaps(args, "BLOCKED");
                return EXIT_BLOCKED;
            }
            Err(panic) => {
                eprintln!("realturn-driver: 指纹线程 panic: {panic:?}");
                let _ = write_blocked_reason(&args.out_dir, "fingerprint_panic");
                write_early_gaps(args, "BLOCKED");
                return EXIT_BLOCKED;
            }
        };
        if let Err(e) = fs::write(args.out_dir.join("state.json"), state_json) {
            eprintln!("realturn-driver: 写 state.json 失败：{e}");
            mark_artifact_blocked(
                &mut self.status,
                &mut self.blocked_reason,
                "state_write_failed",
            );
            status_for_capture = self.status.clone();
        }
        let engine_tag = manifest_value(&fingerprint.manifest_text, "erbcc");
        let layout_version = manifest_value(&fingerprint.manifest_text, "container-version");

        let capture_json = build_capture_json(
            &self.case,
            &status_for_capture,
            terminal_text.as_deref(),
            &args,
            &self.script,
            &self.script_sha,
            self.script_consumed,
            &fingerprint,
            engine_tag.as_deref(),
            layout_version.as_deref(),
            &self.started_at_utc,
            total_ms,
            self.screens.len(),
            &timing_report,
        );
        if let Err(e) = fs::write(args.out_dir.join("capture.json"), capture_json) {
            eprintln!("realturn-driver: 写 capture.json 失败：{e}");
            mark_artifact_blocked(
                &mut self.status,
                &mut self.blocked_reason,
                "capture_write_failed",
            );
        }

        // W21-L2：--continue-on-gap 开启时，无论 COMPLETED/STOPPED_ON/BLOCKED 都把
        // 运行期 gap 命中聚合落 dynamic_gaps.json（含引擎 BLOCKED 路径）；旗标关闭时不写，
        // 保持旧基线产物集合与 fail-closed 行为。会话未建立（open 失败）时命中为空。
        if args.continue_on_gap {
            let empty_hits: &[rusera_vm_exec::GapHit] = &[];
            let gap_hits = self
                .session
                .as_ref()
                .map(|s| s.gap_hits())
                .unwrap_or(empty_hits);
            if let Err(e) = crate::survey::write_dynamic_gaps(
                &args.out_dir,
                gap_hits,
                &self.status,
                self.screens.len(),
                self.total_executed,
            ) {
                eprintln!("realturn-driver: 写 dynamic_gaps.json 失败：{e}");
                mark_artifact_blocked(
                    &mut self.status,
                    &mut self.blocked_reason,
                    "dynamic_gaps_write_failed",
                );
            }
        }

        let exit = if artifact_exit_code(&self.status) == EXIT_BLOCKED {
            let reason = self
                .blocked_reason
                .clone()
                .unwrap_or_else(|| "engine_blocked".to_string());
            #[derive(Serialize)]
            struct BlockedJson<'a> {
                schema: &'static str,
                case: &'a str,
                status: &'static str,
                reason: &'a str,
                kind: Option<&'a str>,
                message: Option<&'a str>,
                pc: Option<u64>,
                gap: Option<&'a str>,
                line: Option<i64>,
                step: usize,
                events: u64,
                executed: u64,
                session_state: &'a str,
                last_submit: Option<&'a str>,
            }
            let payload = BlockedJson {
                schema: "kernel-oracle-real-turn-blocked/v1",
                case: &self.case,
                status: "BLOCKED",
                reason: &reason,
                kind: self.blocked.as_ref().map(|b| b.kind.as_str()),
                message: self.blocked.as_ref().map(|b| b.message.as_str()),
                pc: self.blocked.as_ref().and_then(|b| b.pc),
                gap: self.blocked.as_ref().and_then(|b| b.gap.as_deref()),
                line: self.blocked.as_ref().and_then(|b| b.line),
                step: self.screens.len(),
                events: self.events_total,
                executed: self.total_executed,
                session_state: &self.final_state,
                last_submit: self.screens.last().and_then(|s| s.submit.as_deref()),
            };
            let mut blocked_json = serde_json::to_string(&payload).expect("blocked json");
            blocked_json.push('\n');
            if let Err(e) = fs::write(args.out_dir.join("blocked.json"), blocked_json) {
                eprintln!("realturn-driver: 写 blocked.json 失败：{e}");
            }
            eprintln!(
            "realturn-driver: BLOCKED reason={reason} kind={} pc={:?} gap={:?} step={} events={} executed={}",
            self.blocked.as_ref().map(|b| b.kind.as_str()).unwrap_or("?"),
            self.blocked.as_ref().and_then(|b| b.pc),
            self.blocked.as_ref().and_then(|b| b.gap.as_deref()),
            self.screens.len(),
            self.events_total,
            self.total_executed
        );
            EXIT_BLOCKED
        } else {
            eprintln!(
                "realturn-driver: {} screens={} events={} executed={} elapsed_ms={}",
                self.status,
                self.screens.len(),
                self.events_total,
                self.total_executed,
                started.elapsed().as_millis()
            );
            EXIT_OK
        };
        exit
    }
}

pub fn run(args: CliArgs) -> i32 {
    // W16-L2：静态 blocker 清单模式独立分支（不建 Session、不读脚本/游戏根）。
    if args.collect_gaps {
        return crate::collect_gaps::run_collect_gaps(&args);
    }
    let started = Instant::now();
    let mut state = match RealRun::prepare(&args, started) {
        Ok(state) => state,
        Err(code) => return code,
    };
    state.execute(&args, started);
    state.finalize(&args, started)
}

fn write_early_gaps(args: &CliArgs, status: &str) {
    if args.continue_on_gap {
        if let Err(e) = crate::survey::write_dynamic_gaps_empty(&args.out_dir, status, 0, 0) {
            eprintln!("realturn-driver: 写 dynamic_gaps.json 失败：{e}");
        }
    }
}

fn build_state_json(
    case: &str,
    status: &str,
    terminal: Option<&str>,
    final_console_lines: usize,
    screens: &[ScreenRecord],
) -> String {
    #[derive(Serialize)]
    struct StateScreen<'a> {
        step: usize,
        script_step: Option<usize>,
        auto: bool,
        wait_kind: &'a str,
        submit: Option<&'a str>,
        submit_via: Option<&'a str>,
        awaiting_any_key: bool,
        request: Value,
        system_state: &'static str,
        current_function: Option<()>,
        real_consumed_seq: Option<()>,
        console_lines: usize,
        last_step: Option<()>,
    }
    #[derive(Serialize)]
    struct StateOut<'a> {
        schema: &'static str,
        case: &'a str,
        status: &'a str,
        terminal: Value,
        final_console_lines: usize,
        screens: Vec<StateScreen<'a>>,
    }
    let screens = screens
        .iter()
        .map(|s| StateScreen {
            step: s.step,
            script_step: s.script_step,
            auto: s.auto,
            wait_kind: &s.wait_kind,
            submit: s.submit.as_deref(),
            submit_via: s.submit_via.as_deref(),
            awaiting_any_key: s.wait_kind == "any_key",
            request: s
                .request
                .as_deref()
                .and_then(|r| serde_json::from_str(r).ok())
                .unwrap_or(Value::Null),
            system_state: "RustSession",
            current_function: None,
            real_consumed_seq: None,
            console_lines: s.console_lines,
            last_step: None,
        })
        .collect();
    let out = StateOut {
        schema: "kernel-oracle-real-turn-state/v1",
        case,
        status,
        terminal: terminal
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or(Value::Null),
        final_console_lines,
        screens,
    };
    let mut s = serde_json::to_string(&out).expect("state json");
    s.push('\n');
    s
}

/// 产物落盘失败统一升级为 BLOCKED + 具体 reason，最终退出码只由该状态裁决。
fn mark_artifact_blocked(
    status: &mut String,
    blocked_reason: &mut Option<String>,
    code: &'static str,
) {
    *status = "BLOCKED".to_string();
    *blocked_reason = Some(code.to_string());
}

fn artifact_exit_code(status: &str) -> i32 {
    if status == "BLOCKED" {
        EXIT_BLOCKED
    } else {
        EXIT_OK
    }
}

/// 可空文本 JSON 值（serde_json 统一转义）；保留给捕获报告辅助与回归测试。
#[cfg(test)]
fn json_nullable_string(value: Option<&str>) -> String {
    value
        .map(|s| serde_json::to_string(s).expect("string json"))
        .unwrap_or_else(|| "null".to_string())
}

/// 指纹线程失败的统一阻断落盘：结果 JSON 与退出码 2 必须同时出现，不能只留成功味道的 state。
fn write_blocked_reason(out_dir: &Path, reason: &str) -> std::io::Result<()> {
    let mut s = json!({"status":"BLOCKED","reason":reason}).to_string();
    s.push('\n');
    fs::write(out_dir.join("blocked.json"), s)
}

/// 递归统计目录下常规文件数（对齐桌面端 `RealTurnCapture.kt:455/458` 的 `Files.walk`
/// 计数口径：ERB/CSV 目录下所有普通文件，不限扩展名）；目录缺失返回 `None`（JSON null）。
fn count_regular_files(dir: &Path) -> Option<u64> {
    let root_meta = fs::symlink_metadata(dir).ok()?;
    if !root_meta.file_type().is_dir() {
        return None;
    }
    let mut count = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries = fs::read_dir(&d).ok()?;
        for entry in entries {
            let entry = entry.ok()?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).ok()?;
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                count += 1;
            }
        }
    }
    Some(count)
}

/// `CSV/VariableSize.csv` 的 SHA-256（缺失/不可读返回 `None` → JSON null；
/// 对齐 `RealTurnCapture.kt:452-453`）。
fn variable_size_csv_sha256(game_root: &Path) -> Option<String> {
    let file = fs::File::open(game_root.join("CSV").join("VariableSize.csv")).ok()?;
    crate::sha256::digest_reader(file).ok()
}

fn build_capture_json(
    case: &str,
    status: &str,
    terminal: Option<&str>,
    args: &CliArgs,
    script: &crate::script::Script,
    script_sha: &str,
    script_consumed: usize,
    fingerprint: &ErbcFingerprint,
    engine_tag: Option<&str>,
    layout_version: Option<&str>,
    started_at_utc: &str,
    elapsed_ms: u64,
    screens: usize,
    timings: &crate::survey::TimingReport,
) -> String {
    let hostname = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_string());
    let os = std::env::var("OS").unwrap_or_else(|_| "Windows".to_string());
    let os_arch = std::env::var("PROCESSOR_ARCHITECTURE").unwrap_or_else(|_| "amd64".to_string());
    let program_sha = fingerprint
        .artifacts
        .iter()
        .find(|a| a.name == "program.erbc")
        .map(|a| a.sha256.as_str())
        .unwrap_or("");
    let source_dir = args.source_game_dir.as_deref().unwrap_or(&args.game_root);
    let erb_files = count_regular_files(&args.game_root.join("ERB"));
    let csv_files = count_regular_files(&args.game_root.join("CSV"));
    let var_size_sha = variable_size_csv_sha256(&args.game_root);
    let artifacts: Vec<Value> = fingerprint
        .artifacts
        .iter()
        .map(|a| {
            json!({
                "name": a.name, "bytes": a.bytes, "sha256": a.sha256
            })
        })
        .collect();
    let root = json!({
        "schema": "kernel-oracle-real-turn/v1",
        "case": case, "status": status,
        "terminal": terminal.and_then(|t| serde_json::from_str::<Value>(t).ok()).unwrap_or(Value::Null),
        "entry": args.entry,
        "console_encoding": "UTF-16LE lowercase hex; one record per display line; events.jsonl print records carry the same bytes in utf16le_hex; newline events mark ended lines",
        "screens": screens,
        "inputs_scripted_consumed": script_consumed,
        "inputs_scripted_total": script.lines.len(),
        "script": {
            "path": args.script.to_string_lossy(),
            "sha256": script_sha,
            "lines": script.lines,
        },
        "stop_on": args.stop_on,
        "erbc": {
            "dir": args.erbc_dir.to_string_lossy(),
            "artifacts": artifacts,
            "manifest_sha256": fingerprint.manifest_sha256,
            "layouts": {"version": layout_version},
        },
        "metadata": {
            "engine_tag": engine_tag, "functions": null, "labels": null,
            "program_sha256": program_sha,
        },
        "corpus": {
            "dir": args.game_root.to_string_lossy(),
            "source_dir": source_dir.to_string_lossy(),
            "save_ops": "Session defaults only: this driver does not install FsGlobalSave, FsSaveFilePort or FsCharacterPort; write_root is None",
            "erb_files": erb_files, "csv_files": csv_files,
            "variable_size_csv_sha256": var_size_sha,
        },
        "environment": {
            "os": os, "os_version": null, "os_arch": os_arch,
            "java_version": null, "java_vm": null, "hostname": hostname,
            "console_columns": 199, "screen_w": null, "screen_h": null,
            "density_dpi": null, "canvas_width_px": null, "font_pixel_size": null,
            "frame_gate_enabled": null, "rand_seed": null, "driver": "realturn-driver",
        },
        "started_at_utc": started_at_utc,
        "elapsed_ms": elapsed_ms,
        "timings": timings,
    });
    let mut out = serde_json::to_string(&root).expect("capture json");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cli_parses_required_and_optional_flags() {
        let act = parse_cli(argv(&[
            "--erbc-dir",
            "erbc",
            "--game-root=game",
            "--script",
            "s.txt",
            "--out",
            "o",
            "--entry",
            "MAIN",
            "--stop-on",
            "x y",
            "--max-steps",
            "3",
            "--timeout-ms=500",
            "--max-instructions",
            "9",
        ]))
        .unwrap();
        let CliAction::Run(a) = act else {
            panic!("expected run");
        };
        assert_eq!(a.erbc_dir, PathBuf::from("erbc"));
        assert_eq!(a.game_root, PathBuf::from("game"));
        assert_eq!(a.script, PathBuf::from("s.txt"));
        assert_eq!(a.out_dir, PathBuf::from("o"));
        assert_eq!(a.entry, "MAIN");
        assert_eq!(a.stop_on.as_deref(), Some("x y"));
        assert_eq!(a.max_steps, 3);
        assert_eq!(a.timeout_ms, 500);
        assert_eq!(a.max_instructions, 9);
        assert!(!a.no_erd, "默认按 emuera.config 的 USE ERD（缺省 true）");
        assert!(!a.collect_gaps, "普通回合模式默认关闭 --collect-gaps");
        let act = parse_cli(argv(&[
            "--erbc-dir",
            "erbc",
            "--game-root",
            "game",
            "--script",
            "s.txt",
            "--out",
            "o",
            "--no-erd",
        ]))
        .unwrap();
        let CliAction::Run(a) = act else {
            panic!("expected run");
        };
        assert!(a.no_erd);
    }

    #[test]
    fn cli_collect_gaps_needs_only_erbc_and_out() {
        let act = parse_cli(argv(&[
            "--collect-gaps",
            "--erbc-dir",
            "erbc",
            "--out",
            "o",
        ]))
        .unwrap();
        let CliAction::Run(a) = act else {
            panic!("expected run");
        };
        assert!(a.collect_gaps);
        assert_eq!(a.erbc_dir, PathBuf::from("erbc"));
        assert_eq!(a.out_dir, PathBuf::from("o"));
        assert!(
            a.game_root.as_os_str().is_empty(),
            "collect 模式不要求 game-root"
        );
        assert!(a.script.as_os_str().is_empty(), "collect 模式不要求 script");
        let inline = parse_cli(argv(&["--collect-gaps", "--erbc-dir=e", "--out=o"])).unwrap();
        let CliAction::Run(a) = inline else {
            panic!("expected inline run")
        };
        assert_eq!(
            (a.erbc_dir.as_path(), a.out_dir.as_path()),
            (Path::new("e"), Path::new("o"))
        );
        // 普通回合模式仍强制 game-root/script。
        assert!(parse_cli(argv(&["--erbc-dir", "e", "--out", "o"])).is_err());
        assert!(parse_cli(argv(&["--erbc-dir", "e", "--game-root", "g", "--out", "o"])).is_err());
    }

    #[test]
    fn cli_rejects_missing_and_unknown_and_help_works() {
        assert!(parse_cli(argv(&["--erbc-dir", "e"])).is_err());
        assert!(parse_cli(argv(&["--bogus", "x"])).is_err());
        assert!(parse_cli(argv(&["--max-steps", "0"])).is_err());
        assert!(parse_cli(argv(&[
            "--erbc-dir",
            "e",
            "--game-root",
            "g",
            "--script",
            "s",
            "--out",
            "o",
            "--no-erd=true",
        ]))
        .is_err());
        assert_eq!(parse_cli(argv(&["--help"])).unwrap(), CliAction::Help);
    }

    #[test]
    fn state_json_has_golden_fields_and_null_unavailable() {
        let s = build_state_json(
            "c",
            "STOPPED_ON",
            None,
            2,
            &[ScreenRecord {
                step: 0,
                script_step: Some(1),
                auto: false,
                wait_kind: "input".into(),
                submit: Some("0".into()),
                submit_via: Some("int".into()),
                request: None,
                console_lines: 2,
            }],
        );
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["schema"], "kernel-oracle-real-turn-state/v1");
        assert_eq!(v["screens"][0]["step"], 0);
        assert_eq!(v["screens"][0]["script_step"], 1);
        assert!(v["screens"][0]["request"].is_null());
        assert_eq!(v["screens"][0]["system_state"], "RustSession");
        assert_eq!(v["screens"][0]["console_lines"], 2);
    }

    #[test]
    fn auto_anykey_screen_renders_null_step_and_request() {
        let s = build_state_json(
            "c",
            "STOPPED_ON",
            None,
            1,
            &[ScreenRecord {
                step: 3,
                script_step: None,
                auto: true,
                wait_kind: "any_key".into(),
                submit: Some("0".into()),
                submit_via: Some("int".into()),
                request: Some("{\"type\":\"ANY\",\"form\":\"ANY_KEY\"}".into()),
                console_lines: 1,
            }],
        );
        let v: Value = serde_json::from_str(&s).unwrap();
        assert!(v["screens"][0]["script_step"].is_null());
        assert_eq!(v["screens"][0]["auto"], true);
        assert_eq!(v["screens"][0]["awaiting_any_key"], true);
        assert_eq!(v["screens"][0]["request"]["type"], "ANY");
        assert_eq!(v["screens"][0]["request"]["form"], "ANY_KEY");
    }

    #[test]
    fn rand_seed_cli_accepts_only_nonnegative_i64_range() {
        let parsed = parse_cli(argv(&[
            "--erbc-dir",
            "e",
            "--game-root",
            "g",
            "--script",
            "s",
            "--out",
            "o",
            "--rand-seed",
            "9223372036854775807",
        ]))
        .unwrap();
        let CliAction::Run(a) = parsed else {
            panic!("expected run")
        };
        assert_eq!(a.rand_seed, Some(i64::MAX as u64));
        for bad in ["9223372036854775808", "-1"] {
            assert!(
                parse_cli(argv(&[
                    "--erbc-dir",
                    "e",
                    "--game-root",
                    "g",
                    "--script",
                    "s",
                    "--out",
                    "o",
                    "--rand-seed",
                    bad,
                ]))
                .is_err(),
                "must reject {bad}"
            );
        }
    }

    #[test]
    fn count_regular_files_counts_nested_regular_files_only() {
        let root = std::env::temp_dir().join(format!(
            "rusera-count-files-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("one.txt"), b"1").unwrap();
        fs::write(root.join("a/two.txt"), b"2").unwrap();
        fs::write(root.join("a/b/three.txt"), b"3").unwrap();
        assert_eq!(count_regular_files(&root), Some(3));
        assert_eq!(count_regular_files(&root.join("missing")), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_layout_version_is_escaped_as_json_string() {
        assert_eq!(json_nullable_string(None), "null");
        let raw = "v4\"\\\n";
        let encoded = json_nullable_string(Some(raw));
        assert_eq!(encoded, "\"v4\\\"\\\\\\n\"");
        assert!(encoded.starts_with('"') && encoded.ends_with('"'));
        assert!(!encoded[1..encoded.len() - 1].contains('\n'));
    }

    #[test]
    fn fingerprint_failure_writes_parseable_blocked_reason() {
        let dir =
            std::env::temp_dir().join(format!("rusera-realturn-blocked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_blocked_reason(&dir, "fingerprint_failed").unwrap();
        let text = fs::read_to_string(dir.join("blocked.json")).unwrap();
        assert!(text.contains("\"status\":\"BLOCKED\""), "{text}");
        assert!(text.contains("\"reason\":\"fingerprint_failed\""), "{text}");
        assert!(write_blocked_reason(&dir.join("missing"), "fingerprint_panic").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn artifact_write_failures_upgrade_status_reason_capture_and_exit_code() {
        for code in [
            "events_flush_failed",
            "state_write_failed",
            "capture_write_failed",
            "dynamic_gaps_write_failed",
        ] {
            let mut status = "COMPLETED".to_string();
            let mut capture_status = status.clone();
            let mut reason: Option<String> = None;
            mark_artifact_blocked(&mut status, &mut reason, code);
            capture_status = status.clone();
            assert_eq!(status, "BLOCKED");
            assert_eq!(capture_status, "BLOCKED");
            assert_eq!(reason.as_deref(), Some(code));
            assert_eq!(artifact_exit_code(&status), EXIT_BLOCKED);
        }
        assert_eq!(artifact_exit_code("COMPLETED"), EXIT_OK);
        assert_eq!(artifact_exit_code("STOPPED_ON"), EXIT_OK);
    }

    #[test]
    fn stop_transition_distinguishes_stop_on_hit_from_max_steps_truncation() {
        assert_eq!(
            stop_terminal(true),
            ("{\"kind\":\"stop_on\"}", "STOPPED_ON")
        );
        assert_eq!(
            stop_terminal(false),
            ("{\"kind\":\"max_steps\"}", "STOPPED_ON")
        );
    }

    #[test]
    fn timeout_and_missing_click_regions_leave_structured_fail_closed_blocks() {
        let timeout = timeout_block_info(321);
        assert_eq!(timeout.kind, "Timeout");
        assert!(timeout.message.contains("321 ms"));
        assert_eq!((timeout.pc, timeout.gap, timeout.line), (None, None, None));
        let click = click_gap_block_info();
        assert_eq!(click.kind, "WaitSpecGap");
        assert!(click.message.contains("regions"));
        assert_eq!((click.pc, click.gap, click.line), (None, None, None));
    }
}
