//! Phase 0 public-checkpoint timing harness for `ProgramImage::open` / `AdaptedImage::from_image`.
//! Reports both the eager full-lowering baseline (`from_image_eager`, old `from_image` meaning)
//! and the default lazy boot (`from_image`, entry function only).
//!
//! This example does not change VM semantics. It reports timings reproducible from the crate's
//! public API. Finer in-function stages (container parse, index build, `lower_pc` loop, emitted
//! materialization, etc.) are reported in `docs/agent/PERF-BASELINE-W2.md` from a temporary
//! timing-instrumented copy, because those points are private inside `rusera-vm-ir` and
//! `rusera-vm-runtime`.
//!
//! Usage:
//!   cargo run --release -p rusera-vm-bench --example phase0_breakdown -- --erbc-dir <dir>
//!   (optional `--runs N`, default 1)

use std::path::PathBuf;
use std::time::Instant;

use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::AdaptedImage;

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = arg_value(&args, "--erbc-dir").unwrap_or_else(|| {
        eprintln!("usage: phase0_breakdown --erbc-dir <dir> [--runs N]");
        std::process::exit(2);
    });
    let runs: usize = arg_value(&args, "--runs")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let dir = PathBuf::from(dir);
    let erbc = dir.join("program.erbc");
    let meta = dir.join("program.meta");
    let stmt_idx = dir.join("program.stmt.idx");

    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("started_unix_secs={since_epoch} | fixture=`{}` | runs={runs}",
        dir.display());
    println!();
    println!("| run | fs::read(erbc) ms | open total ms | open-no-read ms* | decoded() ms | call_args() ms | from_image_eager ms | eager flat_stmts | from_image lazy ms | lazy flat_stmts(boot) | lazy lowered_fns |");
    println!("|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for run in 1..=runs {
        let t = Instant::now();
        let raw = std::fs::read(&erbc).expect("read program.erbc");
        let read_ms = ms(t.elapsed());
        drop(raw);

        let t = Instant::now();
        let image = ProgramImage::open(&erbc, &meta, &stmt_idx, &LoadOptions::default())
            .expect("ProgramImage::open");
        let open_ms = ms(t.elapsed());

        let t = Instant::now();
        let prog = image.decoded().expect("ProgramImage::decoded");
        let decoded_ms = ms(t.elapsed());
        drop(prog);

        let t = Instant::now();
        let call_args = image.call_args().expect("ProgramImage::call_args");
        let call_args_ms = ms(t.elapsed());
        drop(call_args);
        // Measure each adaptation mode against its own fresh image so earlier decoded()/call_args()
        // calls cannot warm any image-local state.
        drop(image);
        let image_for_eager = ProgramImage::open(&erbc, &meta, &stmt_idx, &LoadOptions::default())
            .expect("ProgramImage::open for from_image_eager");

        let t = Instant::now();
        let eager =
            AdaptedImage::from_image_eager(&image_for_eager).expect("AdaptedImage::from_image_eager");
        let eager_ms = ms(t.elapsed());
        let eager_stmts = eager.flat().stmt_count_u();
        drop(eager);
        drop(image_for_eager);

        let image_for_lazy = ProgramImage::open(&erbc, &meta, &stmt_idx, &LoadOptions::default())
            .expect("ProgramImage::open for from_image");
        let t = Instant::now();
        let lazy = AdaptedImage::from_image(&image_for_lazy).expect("AdaptedImage::from_image");
        let lazy_ms = ms(t.elapsed());
        let lazy_stmts = lazy.flat().stmt_count_u();
        let lazy_lowered = lazy.lazy_stats().map(|s| s.lowered_functions).unwrap_or(0);
        drop(lazy);
        drop(image_for_lazy);

        println!(
            "| {run} | {read_ms:.3} | {open_ms:.3} | {:.3} | {decoded_ms:.3} | {call_args_ms:.3} | {eager_ms:.3} | {eager_stmts} | {lazy_ms:.3} | {lazy_stmts} | {lazy_lowered} |",
            open_ms - read_ms
        );
    }
    println!();
    println!("\\* `open-no-read` is residual `open total - fs::read(erbc)` (parse, decode, validation, assembly); not an in-function stage split.");
}
