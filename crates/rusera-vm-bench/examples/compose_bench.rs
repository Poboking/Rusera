//! `compose_bench` — `rusera-present` 合成器 release 基准（W2 性能基线复测）。
//!
//! 与 `kernel-bench` 第 5 段同一文字 fixture（30 行 × 120 字、1280×720、末行逐帧
//! 变化），再补一档带图形缓冲的 `compose_with_blobs`（8 张 128×128 RGBA8）。
//! 只读既有公开 API，不改既有断言。
//!
//! 用法（release）：
//!   `compose_bench [--frames N] [--gfx K] [--gfx-size PX] [--warmup W]`
//! 默认 `--frames 200 --gfx 8 --gfx-size 128 --warmup 1`。
//!
//! 输出（每行一档）：
//!   `BENCH mode=compose frames=... total_ms=... mean_us=... min_us=... p50_us=... p95_us=... max_us=... frame_bytes=... dirty=... text_runs=...`
//!   `BENCH mode=compose_with_blobs ... quads=... uploads=...`

use std::time::Instant;

use rusera_present::model::{ConsoleView, Cursor, DisplaySnapshot, GfxBufferRef, ScrollState, TextLine, WaitState};
use rusera_present::{gfx_format, ComposerConfig, ConsoleFrameComposer, GfxBlobSource};

/// 与 `kernel-bench` 第 5 段完全相同的文字 fixture：30 行 × 120 字符，末行逐帧变。
fn text_snapshot() -> DisplaySnapshot {
    let lines: Vec<TextLine> = (0..30)
        .map(|i| {
            let s = format!("{:02} {}", i, "忘れられた夢の欠片がまだここにある".repeat(4));
            TextLine::from_str(&s)
        })
        .collect();
    DisplaySnapshot {
        generation: 1,
        console: ConsoleView {
            lines,
            cursor: Cursor { line: 29, column: 8 },
            wait_state: WaitState::Idle,
            scroll_state: ScrollState::default(),
            ..Default::default()
        },
        gfx: Vec::new(),
        pending_present: true,
        presented_generation: 0,
        now_ms: 0,
        canvas_width: 0,
        canvas_height: 0,
    }
}

/// 合成器的首次调用（无「上一帧」记忆）：冷态首帧。
fn cold_first_frame_us(mut f: impl FnMut() -> u128) -> f64 {
    let t = Instant::now();
    let _ = f();
    t.elapsed().as_nanos() as f64 / 1000.0
}

/// 确定性像素源：K 张 `px × px` RGBA8 位图。
struct BlobSet {
    blobs: Vec<Vec<u8>>,
}

impl BlobSet {
    fn new(k: usize, px: usize) -> Self {
        let mut blobs = Vec::with_capacity(k);
        for b in 0..k {
            let mut v = vec![0u8; px * px * 4];
            for (i, chunk) in v.chunks_exact_mut(4).enumerate() {
                chunk[0] = ((i.wrapping_mul(31) + b * 17) & 0xFF) as u8;
                chunk[1] = ((i.wrapping_mul(7) + b * 29) & 0xFF) as u8;
                chunk[2] = ((i.wrapping_mul(13) + b * 11) & 0xFF) as u8;
                chunk[3] = 0xFF;
            }
            blobs.push(v);
        }
        BlobSet { blobs }
    }
}

impl GfxBlobSource for BlobSet {
    fn rgba8(&self, blob: u64) -> Option<&[u8]> {
        self.blobs.get(blob as usize).map(|v| v.as_slice())
    }
}

fn gfx_refs(k: usize, px: u32) -> Vec<GfxBufferRef> {
    (0..k)
        .map(|i| GfxBufferRef {
            id: i as u32,
            w: px,
            h: px,
            fmt: gfx_format::RGBA8,
            blob: Some(i as u64),
            generation: 1,
            x: ((i % 4) as i32) * (px as i32 + 8),
            y: ((i / 4) as i32) * (px as i32 + 8),
            z: i as i16,
            visible: true,
            alpha: 255,
            ..GfxBufferRef::default()
        })
        .collect()
}

fn stats(label: &str, times_ns: &mut Vec<u64>, extra: &str) -> String {
    let n = times_ns.len();
    times_ns.sort_unstable();
    let total_ns: u128 = times_ns.iter().map(|&v| v as u128).sum();
    let mean = total_ns as f64 / n as f64;
    let min = times_ns[0] as f64;
    let max = times_ns[n - 1] as f64;
    let p50 = times_ns[(n - 1) / 2] as f64;
    let p95 = times_ns[((n - 1) * 95) / 100] as f64;
    format!(
        "BENCH mode={label} frames={n} total_ms={:.2} mean_us={:.2} min_us={:.2} p50_us={:.2} p95_us={:.2} max_us={:.2} {extra}",
        total_ns as f64 / 1_000_000.0,
        mean / 1000.0,
        min / 1000.0,
        p50 / 1000.0,
        p95 / 1000.0,
        max / 1000.0,
    )
}

fn arg_usize(argv: &[String], i: usize, name: &str) -> usize {
    argv.get(i + 1)
        .unwrap_or_else(|| panic!("missing value for {name}"))
        .parse::<usize>()
        .unwrap_or_else(|_| panic!("bad value for {name}"))
}

fn main() {
    let mut frames = 200usize;
    let mut gfx = 8usize;
    let mut gfx_px = 128usize;
    let mut warmup = 1usize;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let key = argv[i].as_str();
        match key {
            "--frames" => {
                frames = arg_usize(&argv, i, "--frames");
                i += 2;
            }
            "--gfx" => {
                gfx = arg_usize(&argv, i, "--gfx");
                i += 2;
            }
            "--gfx-size" => {
                gfx_px = arg_usize(&argv, i, "--gfx-size");
                i += 2;
            }
            "--warmup" => {
                warmup = arg_usize(&argv, i, "--warmup");
                i += 2;
            }
            "-h" | "--help" => {
                println!(
                    "compose_bench [--frames N] [--gfx K] [--gfx-size PX] [--warmup W]\n  default: frames=200 gfx=8 gfx-size=128 warmup=1"
                );
                return;
            }
            other => panic!("unknown arg {other}"),
        }
    }
    assert!(frames >= 1);

    // ---- compose（纯文字）----
    {
        let snap = text_snapshot();
        // 冷态首帧：新建 composer 直接 compose，无任何预热。
        let cold_us = cold_first_frame_us(|| {
            let mut c = ConsoleFrameComposer::new(ComposerConfig::new(1280, 720));
            let _ = c.compose(&snap);
            0
        });
        // 稳态：与 kernel-bench 相同，composer 复用、末行逐帧变化。
        let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(1280, 720));
        for _ in 0..warmup {
            let _ = composer.compose(&snap);
        }
        let mut times_ns = Vec::with_capacity(frames);
        let mut frame_bytes = 0usize;
        let mut dirty = 0usize;
        let mut text_runs = 0usize;
        let mut prev_gen = 1u64;
        for g in 0..frames as u64 {
            prev_gen += 1;
            let mut s = snap.clone();
            s.generation = prev_gen;
            s.console.lines[29] = TextLine::from_str(&format!("frame {g}"));
            let t = Instant::now();
            let f = composer.compose(&s);
            times_ns.push(t.elapsed().as_nanos() as u64);
            frame_bytes = f.bytes.len();
            dirty = f.dirty.len();
            text_runs = f.text_runs;
        }
        let extra = format!(
            "fixture=text30x120_1280x720 cold_first_us={cold_us:.2} frame_bytes={frame_bytes} dirty={dirty} text_runs={text_runs}"
        );
        println!("{}", stats("compose", &mut times_ns, &extra));
    }

    // ---- compose_with_blobs（文字 + 图形缓冲）----
    {
        let mut snap = text_snapshot();
        snap.gfx = gfx_refs(gfx, gfx_px as u32);
        let blobs = BlobSet::new(gfx, gfx_px);
        let cold_us = cold_first_frame_us(|| {
            let mut c = ConsoleFrameComposer::new(ComposerConfig::new(1280, 720));
            let _ = c.compose_with_blobs(&snap, 0, &blobs);
            0
        });
        let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(1280, 720));
        for w in 0..warmup {
            let _ = composer.compose_with_blobs(&snap, w as u64, &blobs);
        }
        let mut times_ns = Vec::with_capacity(frames);
        let mut frame_bytes = 0usize;
        let mut dirty = 0usize;
        let mut text_runs = 0usize;
        let mut quads = 0u32;
        let mut uploads = 0u32;
        let mut prev_gen = 1u64;
        for g in 0..frames as u64 {
            prev_gen += 1;
            let mut s = snap.clone();
            s.generation = prev_gen;
            s.now_ms = g;
            s.console.lines[29] = TextLine::from_str(&format!("frame {g}"));
            let t = Instant::now();
            let f = composer.compose_with_blobs(&s, g, &blobs);
            times_ns.push(t.elapsed().as_nanos() as u64);
            frame_bytes = f.bytes.len();
            dirty = f.dirty.len();
            text_runs = f.text_runs;
            quads = f.quads;
            uploads = f.uploads;
        }
        let extra = format!(
            "fixture=text30x120+gfx{gfx}x{gfx_px}x{gfx_px}_rgba8_1280x720 cold_first_us={cold_us:.2} frame_bytes={frame_bytes} dirty={dirty} text_runs={text_runs} quads={quads} uploads={uploads}"
        );
        println!("{}", stats("compose_with_blobs", &mut times_ns, &extra));
    }
}
