//! W21-L2：运行期动态缺口聚合落盘 + 分阶段计时埋点。
//!
//! 两块纯数据/纯函数能力，便于定向单测：
//! - [`aggregate_gap_hits`] 把 `Session::gap_hits()`（`rusera-vm-exec` 运行期
//!   continue-on-gap 命中）按 (pc, erbc_pc, source, neutral, message) 聚合成
//!   `dynamic_gaps.json`（schema `kernel-oracle-real-turn-gaps/v1`）。
//! - [`TimingReport`] / [`ScreenTiming`] 记录 open / keyword_tables / session_open /
//!   total 四阶段毫秒与逐屏增量，嵌入 capture.json 的 `timings` 字段（加法兼容）。
//!
//! 计时只用 `std::time::Instant`，不引入新依赖。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusera_vm_exec::{GapHit, GapNeutral, GapSource};
use serde::Serialize;

/// dynamic_gaps.json 的 schema 标识（与静态 collect-gaps.json 区分：本文件是运行期命中）。
pub const GAPS_SCHEMA: &str = "kernel-oracle-real-turn-gaps/v1";

/// 聚合后的单条缺口组（同身份键的多次命中合并计数）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GapGroup {
    /// 扁平语句下标（`OP_GAP` 哨兵所在 pc）。
    pub pc: u64,
    /// 对应 erbc 源 pc（无映射为 `None` → JSON null）。
    pub erbc_pc: Option<u32>,
    /// `"op_gap"` | `"deferred"`。
    pub source: &'static str,
    /// `"statement"` | `"expr_result"` | `"call_return"`。
    pub neutral: &'static str,
    /// 缺口消息（未映射原因 / deferred `what`）。
    pub message: String,
    /// 该组命中次数。
    pub count: u64,
}

/// 动态缺口聚合报告。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GapReport {
    /// 命中总条数（聚合前）。
    pub total_hits: u64,
    /// 去重后的缺口组数。
    pub unique: usize,
    /// 排序后的组（count desc, pc asc，再以 erbc_pc/message 兜底确定性）。
    pub gaps: Vec<GapGroup>,
}

fn source_name(source: GapSource) -> &'static str {
    match source {
        GapSource::OpGap => "op_gap",
        GapSource::Deferred => "deferred",
    }
}

fn neutral_name(neutral: GapNeutral) -> &'static str {
    match neutral {
        GapNeutral::Statement => "statement",
        GapNeutral::ExprResult => "expr_result",
        GapNeutral::CallReturn => "call_return",
    }
}

/// 把运行期 gap 命中聚合成报告。排序：`count` 降序、`pc` 升序；同 count/pc 时
/// 以 erbc_pc、message 兜底，保证输出确定性。
pub fn aggregate_gap_hits(hits: &[GapHit]) -> GapReport {
    // 身份键：pc + erbc_pc + source + neutral + message。同一 pc 的记录在
    // record_gap_hit 中来源/消息固定，这里仍按完整元组分组以避免任何字段漂移。
    let mut counts: BTreeMap<(u64, Option<u32>, &'static str, &'static str, String), u64> =
        BTreeMap::new();
    let mut total_hits = 0u64;
    for hit in hits {
        total_hits = total_hits.saturating_add(1);
        let key = (
            hit.pc as u64,
            hit.erbc_pc,
            source_name(hit.source),
            neutral_name(hit.neutral),
            hit.message.clone(),
        );
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut gaps: Vec<GapGroup> = counts
        .into_iter()
        .map(|((pc, erbc_pc, source, neutral, message), count)| GapGroup {
            pc,
            erbc_pc,
            source,
            neutral,
            message,
            count,
        })
        .collect();
    gaps.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.pc.cmp(&b.pc))
            .then_with(|| a.erbc_pc.cmp(&b.erbc_pc))
            .then_with(|| a.message.cmp(&b.message))
    });
    GapReport {
        total_hits,
        unique: gaps.len(),
        gaps,
    }
}

/// 渲染 dynamic_gaps.json 文本（schema 见模块文档）。
pub fn render_dynamic_gaps_json(report: &GapReport, status: &str, screens: usize, executed: u64) -> String {
    #[derive(Serialize)]
    struct Out<'a> {
        schema: &'static str,
        mode: &'static str,
        total_hits: u64,
        unique: usize,
        gaps: &'a [GapGroup],
        status: &'a str,
        screens: usize,
        executed: u64,
    }
    let mut s = serde_json::to_string(&Out {
        schema: GAPS_SCHEMA, mode: "runtime", total_hits: report.total_hits,
        unique: report.unique, gaps: &report.gaps, status, screens, executed,
    }).expect("simple gap report serializes");
    s.push('\n');
    s
}

/// 聚合 `hits` 并写到 `<out_dir>/dynamic_gaps.json`；返回写入路径。
/// BLOCKED / 提前返回路径也可调用（hits 传空切片即写零命中报告）。
pub fn write_dynamic_gaps(
    out_dir: &Path,
    hits: &[GapHit],
    status: &str,
    screens: usize,
    executed: u64,
) -> Result<PathBuf, String> {
    let report = aggregate_gap_hits(hits);
    let json = render_dynamic_gaps_json(&report, status, screens, executed);
    let path = out_dir.join("dynamic_gaps.json");
    fs::write(&path, json).map_err(|e| format!("写 {} 失败：{e}", path.display()))?;
    Ok(path)
}

/// 零命中落盘（用于会话尚未建立的提前 BLOCKED 返回；仍显式留下证据文件）。
pub fn write_dynamic_gaps_empty(
    out_dir: &Path,
    status: &str,
    screens: usize,
    executed: u64,
) -> Result<PathBuf, String> {
    write_dynamic_gaps(out_dir, &[], status, screens, executed)
}

/// 四阶段墙钟毫秒（`Instant` 差值；未跑到的阶段为 0）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PhaseTimings {
    /// `AdaptedImage::open` 起止。
    pub open_ms: u64,
    /// `Session::from_image_with_global_game_save_and_host` 起止。
    pub session_open_ms: u64,
    /// 驱动整体起止（run 入口到统一落盘）。
    pub total_ms: u64,
}

/// 单屏计时记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ScreenTiming {
    /// 屏序号（0-based，与 state.json screens[].step 一致）。
    pub step: usize,
    /// 距上一屏的墙钟毫秒。
    pub ms_since_prev: u64,
    /// 距 run 起点的累计墙钟毫秒。
    pub elapsed_ms: u64,
    /// 距上一屏的累计执行指令增量。
    pub executed_delta: u64,
}

/// capture.json `timings` 字段的完整报告。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TimingReport {
    pub phases: PhaseTimings,
    pub screens: Vec<ScreenTiming>,
    /// 终态累计执行指令数。
    pub executed: u64,
}

/// 记录一屏的计时与执行增量。`prev_elapsed` / `prev_executed` 由调用方跨屏持有，
/// 首次调用传 0；函数内部做饱和减法，避免异常时钟/回退导致下溢。
pub fn record_screen_timing(
    out: &mut Vec<ScreenTiming>,
    step: usize,
    started: Instant,
    prev_elapsed: &mut u64,
    prev_executed: &mut u64,
    executed: u64,
) {
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let ms_since_prev = elapsed_ms.saturating_sub(*prev_elapsed);
    let executed_delta = executed.saturating_sub(*prev_executed);
    out.push(ScreenTiming {
        step,
        ms_since_prev,
        elapsed_ms,
        executed_delta,
    });
    *prev_elapsed = elapsed_ms;
    *prev_executed = executed;
}

/// 渲染 capture.json 内嵌的 `timings` 对象（不含外层逗号；调用方负责拼接）。
pub fn render_timings_json(report: &TimingReport) -> String {
    serde_json::to_string(report).expect("simple timing report serializes")
}
