//! W16-L2 `--collect-gaps`：真实 erbc 静态 blocker 清单采集（不跑 `Session`）。
//!
//! 复用全部公开 lazy API：
//! 1. [`AdaptedImage::open`] 走 lazy boot（只降入口函数）；
//! 2. 逐函数 [`AdaptedImage::ensure_function`]，单函数硬降级失败被缓存、不中断其余函数；
//! 3. [`AdaptedImage::deferred_gaps`] 取全部已降级函数的延迟哨兵 gap；
//! 4. 合并「deferred gap（静态未映射语句）」与「prepare failed（整函数硬降级失败）」，
//!    按 erbc pc 升序产出有序 blocker 清单。
//!
//! 运行期 gap 中性续跑已由 `Session` 的 continue_on_gap 开关提供；本模块只负责静态
//! blocker 清单。运行期命中聚合与落盘在 `survey` 模块。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rusera_vm_exec::FlatStmtSource;
use rusera_vm_runtime::AdaptedImage;

use crate::driver::{CliArgs, EXIT_BLOCKED, EXIT_OK};
use crate::report::rfc3339_utc;

pub const SCHEMA: &str = "kernel-oracle-real-turn-gaps/v1";
const TOP_REASONS_PRINT: usize = 20;

/// 有序 blocker 条目（deferred gap 或整函数 prepare 失败）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocker {
    /// `deferred_gap` = 静态降级哨兵（执行落入即 UnsupportedStatement）；
    /// `prepare_failed` = 函数体硬降级失败（如 expression arena 越界），运行期首调即错。
    pub kind: &'static str,
    pub pc: u64,
    pub stmt: Option<u32>,
    pub fn_id: Option<u32>,
    pub function: Option<String>,
    pub reason: String,
}

/// 合并两类来源并按 `(pc, kind 序, stmt)` 稳定排序；`kind` 序：deferred_gap 在前。
pub fn sort_blockers(mut blockers: Vec<Blocker>) -> Vec<Blocker> {
    blockers.sort_by(|a, b| {
        let ka = if a.kind == "deferred_gap" { 0 } else { 1 };
        let kb = if b.kind == "deferred_gap" { 0 } else { 1 };
        a.pc
            .cmp(&b.pc)
            .then_with(|| ka.cmp(&kb))
            .then_with(|| a.stmt.unwrap_or(u32::MAX).cmp(&b.stmt.unwrap_or(u32::MAX)))
            .then_with(|| a.reason.cmp(&b.reason))
    });
    blockers
}

/// 从已发布函数窗口构造 `flat stmt -> fn id` 的属主查询（窗口按 prepare 顺序 = id 顺序，
/// 语句区间随 append-only 单调递增，用二分查找）。
fn owner_lookup(windows: &[(u32, u32, u32)]) -> impl Fn(u32) -> Option<u32> + '_ {
    move |stmt: u32| {
        let idx = windows.partition_point(|(e, _, _)| *e <= stmt);
        windows
            .get(idx.checked_sub(1)?)
            .and_then(|(_e, en, id)| if stmt < *en { Some(*id) } else { None })
    }
}

pub fn run_collect_gaps(args: &CliArgs) -> i32 {
    let started = Instant::now();
    let started_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let generated_at = rfc3339_utc(started_ms);

    if let Err(msg) = fs::create_dir_all(&args.out_dir) {
        eprintln!("realturn-driver --collect-gaps: 创建输出目录失败：{msg}");
        return EXIT_BLOCKED;
    }

    let mut image = match AdaptedImage::open(&args.erbc_dir) {
        Ok(image) => image,
        Err(e) => {
            let msg = format!("lazy open/adapt failed: {e}");
            eprintln!("realturn-driver --collect-gaps: {msg}");
            let _ = write_manifest(
                args,
                &generated_at,
                started.elapsed().as_millis() as u64,
                None,
                &[],
                &[],
                &[],
                0,
                0,
                Some(&msg),
            );
            return EXIT_BLOCKED;
        }
    };

    let fn_total = image.flat().function_count_u() as usize;
    let entry_id = image.entry_function_id();
    let entry_name = image.entry_function_name().to_string();

    // 逐函数 prepare：失败缓存、不中断。
    let mut prepared = 0u32;
    let mut failed = 0u32;
    let mut prepare_failures: Vec<(u32, u32, String)> = Vec::new();
    for id in 0..fn_total as u32 {
        match image.ensure_function(id) {
            Ok(()) => prepared += 1,
            Err(e) => {
                failed += 1;
                prepare_failures.push((id, e.erbc_pc, e.what));
            }
        }
    }

    // 已发布窗口（stmt 区间）+ 函数名。
    let mut windows: Vec<(u32, u32, u32)> = Vec::new();
    for id in 0..fn_total as u32 {
        if let Some((e, en)) = image.flat().func_window(id) {
            windows.push((e, en, id));
        }
    }
    let owner = owner_lookup(&windows);
    let fn_name = |id: u32| -> String { image.func(id).name.clone() };

    // 合并 blocker。
    let mut blockers: Vec<Blocker> = Vec::new();
    for g in image.deferred_gaps() {
        let fn_id = owner(g.stmt);
        blockers.push(Blocker {
            kind: "deferred_gap",
            pc: g.pc as u64,
            stmt: Some(g.stmt),
            fn_id,
            function: fn_id.map(&fn_name),
            reason: g.what.clone(),
        });
    }
    for (id, pc, what) in &prepare_failures {
        blockers.push(Blocker {
            kind: "prepare_failed",
            pc: *pc as u64,
            stmt: None,
            fn_id: Some(*id),
            function: Some(fn_name(*id)),
            reason: what.clone(),
        });
    }
    let blockers = sort_blockers(blockers);

    // 原因聚合（截断 110 字符，与 m1_coverage 同口径）。
    let mut by_reason: BTreeMap<String, (u64, u64, Option<u32>)> = BTreeMap::new();
    for b in &blockers {
        let key: String = b.reason.chars().take(110).collect();
        let e = by_reason.entry(key).or_insert((0, b.pc, b.fn_id));
        e.0 += 1;
        if b.pc < e.1 {
            e.1 = b.pc;
            e.2 = b.fn_id;
        }
    }
    let mut top_reasons: Vec<_> = by_reason.into_iter().collect();
    top_reasons.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));

    let entry_blockers: Vec<&Blocker> = blockers
        .iter()
        .filter(|b| b.fn_id == Some(entry_id))
        .collect();
    let deferred_total = blockers.iter().filter(|b| b.kind == "deferred_gap").count();
    let entry_gap_count = entry_blockers.len();

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let manifest_path = args.out_dir.join("collect-gaps.json");
    if let Err(e) = write_manifest(
        args,
        &generated_at,
        elapsed_ms,
        Some((entry_id, &entry_name, fn_total as u32, prepared, failed)),
        &blockers,
        &entry_blockers,
        &top_reasons,
        deferred_total as u32,
        entry_gap_count as u32,
        None,
    ) {
        eprintln!("realturn-driver --collect-gaps: 写 {} 失败：{e}", manifest_path.display());
        return EXIT_BLOCKED;
    }

    // 人类可读清单（全量，便于直接 diff/归档）。
    let txt_path = args.out_dir.join("collect-gaps.txt");
    if let Err(e) = write_text_report(
        &txt_path,
        args,
        &entry_name,
        fn_total,
        prepared,
        failed,
        deferred_total,
        entry_gap_count,
        &blockers,
        &top_reasons,
        TOP_REASONS_PRINT,
    ) {
        eprintln!("realturn-driver --collect-gaps: 写 {} 失败：{e}", txt_path.display());
        return EXIT_BLOCKED;
    }

    println!(
        "realturn-driver --collect-gaps: functions total={fn_total} prepared={prepared} failed={failed} \
         deferred_gaps={deferred_total} entry_gaps={entry_gap_count} blockers={} elapsed_ms={elapsed_ms}",
        blockers.len()
    );
    println!("manifest: {}", manifest_path.display());
    println!("text:     {}", txt_path.display());
    for (reason, (count, pc, fn_id)) in top_reasons.iter().take(TOP_REASONS_PRINT) {
        match fn_id {
            Some(id) => println!("  {count:>6}  first_pc={pc:<10} fn={id}  {reason}"),
            None => println!("  {count:>6}  first_pc={pc:<10}  {reason}"),
        }
    }
    EXIT_OK
}

#[allow(clippy::too_many_arguments)]
fn write_manifest(
    args: &CliArgs,
    generated_at: &str,
    elapsed_ms: u64,
    entry: Option<(u32, &str, u32, u32, u32)>,
    blockers: &[Blocker],
    entry_blockers: &[&Blocker],
    top_reasons: &[(String, (u64, u64, Option<u32>))],
    deferred_total: u32,
    entry_gap_count: u32,
    open_error: Option<&str>,
) -> Result<(), String> {
    use serde_json::{json, Value};
    let (entry_id, entry_name, total, prep, fail) = match entry {
        Some((id, name, total, prep, fail)) => (Some(id), Some(name), total, prep, fail),
        None => (None, None, 0, 0, 0),
    };
    let items: Vec<Value> = blockers.iter().enumerate().map(|(i, b)| json!({
        "order": i, "kind": b.kind, "pc": b.pc, "stmt": b.stmt,
        "fn_id": b.fn_id, "function": b.function, "reason": b.reason,
    })).collect();
    // entry 集合即 fn_id==entry_id 的全部有序条目；一次线性扫描，不再 O(n²) 全表查找。
    let entry_orders: Vec<usize> = blockers.iter().enumerate()
        .filter(|(_, b)| entry_id.is_some() && b.fn_id == entry_id)
        .map(|(i, _)| i).collect();
    debug_assert_eq!(entry_orders.len(), entry_blockers.len());
    let reasons: Vec<Value> = top_reasons.iter().take(TOP_REASONS_PRINT)
        .map(|(reason, (count, pc, fn_id))| json!({
            "reason": reason, "count": count, "first_pc": pc, "fn_id": fn_id,
        })).collect();
    let mut root = json!({
        "schema": SCHEMA, "erbc_dir": args.erbc_dir.to_string_lossy(),
        "entry_id": entry_id, "entry_name": entry_name,
        "summary": {
            "functions_total": total, "functions_prepared": prep, "functions_failed": fail,
            "deferred_gaps": deferred_total, "entry_gaps": entry_gap_count,
            "blockers_total": blockers.len(),
        },
        "blockers": items, "entry_blocker_orders": entry_orders, "top_reasons": reasons,
    });
    if let Some(err) = open_error {
        root["open_error"] = json!(err);
    }
    // 时间/耗时单独 sidecar，确定性清单可直接逐字节比较。
    let timing = json!({"generated_at_utc": generated_at, "elapsed_ms": elapsed_ms});
    fs::write(args.out_dir.join("collect-gaps.timing.json"), serde_json::to_vec(&timing).unwrap())
        .map_err(|e| format!("write collect-gaps.timing.json: {e}"))?;
    let out = serde_json::to_vec(&root).map_err(|e| e.to_string())?;
    fs::write(args.out_dir.join("collect-gaps.json"), out)
        .map_err(|e| format!("write collect-gaps.json: {e}"))
}

#[allow(clippy::too_many_arguments)]
fn write_text_report(
    path: &std::path::Path,
    args: &CliArgs,
    entry_name: &str,
    fn_total: usize,
    prepared: u32,
    failed: u32,
    deferred_total: usize,
    entry_gap_count: usize,
    blockers: &[Blocker],
    top_reasons: &[(String, (u64, u64, Option<u32>))],
    top_print: usize,
) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
    let mut w = BufWriter::new(file);
    render_text_report(&mut w, path, args, entry_name, fn_total, prepared, failed, deferred_total, entry_gap_count, blockers, top_reasons, top_print)
}

#[allow(clippy::too_many_arguments)]
fn render_text_report<W: Write>(
    w: &mut W,
    path: &std::path::Path,
    args: &CliArgs,
    entry_name: &str,
    fn_total: usize,
    prepared: u32,
    failed: u32,
    deferred_total: usize,
    entry_gap_count: usize,
    blockers: &[Blocker],
    top_reasons: &[(String, (u64, u64, Option<u32>))],
    top_print: usize,
) -> Result<(), String> {
    writeln!(w, "realturn-driver --collect-gaps (schema {SCHEMA})").map_err(|e| format!("write {}: {e}", path.display()))?;
    writeln!(w, "erbc_dir: {}", args.erbc_dir.display()).map_err(|e| format!("write {}: {e}", path.display()))?;
    writeln!(w, "entry: {entry_name}").map_err(|e| format!("write {}: {e}", path.display()))?;
    writeln!(
        w,
        "functions: total={fn_total} prepared={prepared} failed={failed}; \
         deferred_gaps={deferred_total} entry_gaps={entry_gap_count} blockers={}",
        blockers.len()
    ).map_err(|e| format!("write {}: {e}", path.display()))?;
    writeln!(w, "--- top reasons (top {top_print}) ---").map_err(|e| format!("write {}: {e}", path.display()))?;
    for (reason, (count, pc, fn_id)) in top_reasons.iter().take(top_print) {
        match fn_id {
            Some(id) => {
                writeln!(w, "  {count:>6}  first_pc={pc:<10} fn={id}  {reason}").map_err(|e| format!("write {}: {e}", path.display()))?;
            }
            None => {
                writeln!(w, "  {count:>6}  first_pc={pc:<10}  {reason}").map_err(|e| format!("write {}: {e}", path.display()))?;
            }
        }
    }
    writeln!(w, "--- ordered blockers ({}) ---", blockers.len()).map_err(|e| format!("write {}: {e}", path.display()))?;
    for (i, b) in blockers.iter().enumerate() {
        let fn_part = match (&b.function, b.fn_id) {
            (Some(n), Some(id)) => format!(" fn={id}:{n}"),
            (Some(n), None) => format!(" fn={n}"),
            _ => String::new(),
        };
        let stmt_part = b.stmt.map(|s| format!(" stmt={s}")).unwrap_or_default();
        writeln!(
            w,
            "#{:05} [{}] pc={}{}{} {}",
            i,
            b.kind,
            b.pc,
            stmt_part,
            fn_part,
            b.reason
        ).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    w.flush().map_err(|e| format!("flush {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_runtime::DeferredGap;

    fn gap(pc: u32, stmt: u32, what: &str) -> DeferredGap {
        DeferredGap { pc, stmt, what: what.to_string() }
    }

    #[test]
    fn sort_blockers_orders_by_pc_then_kind_then_stmt() {
        let input = vec![
            Blocker { kind: "prepare_failed", pc: 100, stmt: None, fn_id: Some(2), function: None, reason: "f".into() },
            Blocker { kind: "deferred_gap", pc: 100, stmt: Some(9), fn_id: None, function: None, reason: "g".into() },
            Blocker { kind: "deferred_gap", pc: 50, stmt: Some(3), fn_id: None, function: None, reason: "g2".into() },
        ];
        let sorted = sort_blockers(input);
        assert_eq!(sorted[0].pc, 50);
        assert_eq!(sorted[1].kind, "deferred_gap");
        assert_eq!(sorted[1].stmt, Some(9));
        assert_eq!(sorted[2].kind, "prepare_failed");
    }

    #[test]
    fn owner_lookup_maps_stmt_to_window_owner() {
        let windows = vec![(0u32, 10u32, 0u32), (10u32, 25u32, 1u32), (25u32, 30u32, 2u32)];
        let owner = owner_lookup(&windows);
        assert_eq!(owner(0), Some(0));
        assert_eq!(owner(9), Some(0));
        assert_eq!(owner(10), Some(1));
        assert_eq!(owner(24), Some(1));
        assert_eq!(owner(25), Some(2));
        assert_eq!(owner(29), Some(2));
        assert_eq!(owner(30), None);
        assert_eq!(owner(999), None);
    }

    #[test]
    fn deferred_gaps_merge_into_blockers_with_owner() {
        // stmt 5000 不在任何已发布窗口内（owner=None）；stmt 9358 落在窗口 9000..9500（fn 3）。
        let gaps = vec![gap(759447, 5000, "FormString not mapped"), gap(8578, 9358, "CLEARLINE NoFields")];
        let windows = vec![(1000u32, 2000u32, 7u32), (9000u32, 9500u32, 3u32)];
        let owner = owner_lookup(&windows);
        let mut blockers: Vec<Blocker> = gaps
            .iter()
            .map(|g| {
                let fn_id = owner(g.stmt);
                Blocker {
                    kind: "deferred_gap",
                    pc: g.pc as u64,
                    stmt: Some(g.stmt),
                    fn_id,
                    function: None,
                    reason: g.what.clone(),
                }
            })
            .collect();
        blockers = sort_blockers(blockers);
        assert_eq!(blockers[0].pc, 8578);
        assert_eq!(blockers[0].fn_id, Some(3));
        assert_eq!(blockers[1].pc, 759447);
        assert_eq!(blockers[1].fn_id, None);
    }

    struct FailingWriter;
    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(std::io::ErrorKind::StorageFull, "disk full"))
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }

    #[test]
    fn text_report_write_failure_is_propagated_not_swallowed() {
        let args = CliArgs {
            erbc_dir: std::path::PathBuf::from("erbc"),
            game_root: Default::default(),
            source_game_dir: None,
            script: Default::default(),
            out_dir: Default::default(),
            entry: String::new(),
            stop_on: None,
            max_steps: 0,
            timeout_ms: 0,
            max_instructions: 0,
            no_erd: false,
            collect_gaps: true,
            continue_on_gap: false,
            rand_seed: None,
            clock_ms: None,
        };
        let mut w = FailingWriter;
        let err = render_text_report(
            &mut w,
            std::path::Path::new("collect-gaps.txt"),
            &args,
            "MAIN",
            1,
            0,
            0,
            0,
            0,
            &[],
            &[],
            20,
        )
        .unwrap_err();
        assert!(err.contains("disk full"), "unexpected error: {err}");
    }
}
