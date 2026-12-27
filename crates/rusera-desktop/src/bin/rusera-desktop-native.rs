//! `rusera-desktop-native` — Rust 原生桌面宿主 CLI（M6 最小闭环；W2 接线；W3-C4 入口参数）。
//!
//! 装载（真实/fixture erbc 或 erim）→ 会话泵（W2 新链 `NativeSession` =
//! `rusera-vm-session::Session` + `DisplayState` + `InputQueue`）→ `rusera-present` 合成 →
//! `wgpu` 呈现（默认离屏 headless；`--wgpu` 进窗口泵模式）。
//!
//! 参数解析在 `rusera_desktop::cli`（`--help` 列出全部参数）；本文件只做流程分派：
//! - `--game-dir`：校验真实游戏根目录；字体目录回退 `<game-dir>/assets/fonts`。
//! - `--turns` / `--input`：离屏泵走 [`pump_turns`]（多回合 + 每回合一条输入），
//!   默认 `turns=1` 且无输入时与旧 `pump` 等价。

use std::process::ExitCode;

use rusera_desktop::cli::{describe_input, parse_args, usage, Args, Parsed};
use rusera_desktop::fonts::pick_font_dir;
use rusera_desktop::{
    load_font_assets, load_resource, load_single_font, parse_script, pngio, pump_turns, run_script,
    run_window, ConsoleFrameComposer, CountingPresenter, NativeSession, PumpOptions, PumpReport,
    WgpuPresenter, WindowConfig, WindowPump,
};
use rusera_present::{gfx_format, BlobId, ComposerConfig, GfxBufferRef};
use rusera_vm_session::InputEvent as SessionInput;

fn load_fonts(a: &Args) -> Result<Vec<(String, Vec<u8>)>, String> {
    // 字体：--assets / <game-dir> 下 assets/fonts / 默认真实包 assets/fonts / --font 单文件。
    let mut fonts: Vec<(String, Vec<u8>)> = Vec::new();
    let font_dir = pick_font_dir(a.assets.as_deref(), a.game_dir.as_deref());
    if let Some(dir) = &font_dir {
        fonts = load_font_assets(dir);
        println!("FONTS {} loaded from {}", fonts.len(), dir.display());
        for (family, bytes) in &fonts {
            println!("FONT_FAMILY {family} bytes={}", bytes.len());
        }
    }
    if let Some(path) = &a.font {
        fonts.push(load_single_font(path, a.family.as_deref())?);
        println!("FONT single {}", path.display());
    }
    // 资源字体为首选；仅追加本机已安装的中文回退字形（最新资源 MS 日文字体缺简体字）。
    for (family, bytes) in rusera_desktop::load_system_cjk_fallback() {
        if !fonts.iter().any(|(existing, _)| existing == &family) {
            println!("SYSTEM_FONT_FAMILY {family} bytes={}", bytes.len());
            fonts.push((family, bytes));
        }
    }
    Ok(fonts)
}

fn build_composer(
    a: &Args,
    text_metrics: Option<(f32, f32)>,
    fonts: &[(String, Vec<u8>)],
) -> (
    ConsoleFrameComposer,
    Option<std::sync::Arc<rusera_desktop::glyph_metrics::CanvasGlyphMetrics>>,
) {
    // 显式 --family 优先；否则用本次真实装载的首个可用族（资源自带 TTC 时即其真实
    // 内部族名，仓库随包字体或最终回退仍保持原默认），不再对实体字体另报缺族。
    let family = a
        .family
        .clone()
        .or_else(|| fonts.first().map(|(family, _)| family.clone()))
        .unwrap_or_else(|| "Sarasa Mono SC".to_string());
    let mut cfg = ComposerConfig::new(a.width.max(1), a.height.max(1));
    cfg.font_family = family;
    // 字号/行高随 `emuera.config`（`FONT SIZE` / `LINE HEIGHT` 生效值）；缺配置时留默认。
    if let Some((font_size_px, line_height_px)) = text_metrics {
        cfg.font_size_px = font_size_px.max(1.0);
        cfg.line_height_px = line_height_px.max(cfg.font_size_px);
    }
    let mut composer = ConsoleFrameComposer::new(cfg);
    // gfx 驻留快路径需显式 opt-in：窗口/离屏呈现后端已在每次 present 后回灌
    // `FrameStats::missing_texture_ids`（take_missing_texture_ids → note_missing_textures），
    // 设备/显存重置走 `WindowPump::invalidate_gfx_storage`。未接线回执的其它调用方保持默认 fail-open。
    composer.set_gfx_residency_enabled(true);
    // W28-L6：注入 canvas 真实字形度量（字体目录：--assets/--game-dir/随包回退）；
    // 无可用字体时合成器保持格宽估算，不阻断启动。
    // W28-R2-L1：返回同一 Arc，供 hover 合成器共享 per-char advance 缓存（避免重复整形）。
    let mut metrics_out = None;
    if let Some(metrics) = rusera_desktop::glyph_metrics::install_from_fonts(fonts) {
        composer.set_glyph_metrics(Some(metrics.clone()));
        metrics_out = Some(metrics);
    }
    (composer, metrics_out)
}

fn pump_options(a: &Args) -> PumpOptions {
    PumpOptions {
        entry: a.entry.clone(),
        budget_per_step: a.budget,
        max_frames: a.max_frames,
        max_steps: a.max_steps,
        capture_final: a.shot.is_some(),
        now_start_ms: 0,
    }
}

fn window_config(a: &Args) -> WindowConfig {
    let title = a
        .title
        .clone()
        .unwrap_or_else(|| format!("rusera-desktop-native ({}x{})", a.width, a.height));
    WindowConfig {
        title,
        width: a.width.max(1),
        height: a.height.max(1),
        shot: a.shot.clone(),
        live: a.live,
    }
}

fn save_shot(a: &Args, report: &PumpReport) -> Result<(), String> {
    if let (Some(shot), Some(cap)) = (&a.shot, &report.capture) {
        pngio::write_png(shot, cap.width, cap.height, &cap.rgba)?;
        println!("SHOT {} ({}x{})", shot.display(), cap.width, cap.height);
    }
    Ok(())
}

/// 调试：解码 `--image` 资源进会话 gfx 表并整幅落屏（`--game-dir` 校验已在 `validate` 做）。
const DEBUG_IMAGE_BLOB_ID: BlobId = 1;
const DEBUG_IMAGE_BUFFER_ID: u32 = DEBUG_IMAGE_BLOB_ID as u32;
const DEBUG_IMAGE_GENERATION: u64 = 1;

fn apply_resource_image(a: &Args, session: &mut NativeSession) -> Result<(), String> {
    let Some(rel) = &a.image else {
        return Ok(());
    };
    let game = a.game_dir.as_deref().ok_or("--image 需要 --game-dir")?;
    let img = load_resource(game, rel).map_err(|e| format!("--image: {e}"))?;
    let blob: BlobId = DEBUG_IMAGE_BLOB_ID;
    session.gfx_blobs_mut().insert_decoded(blob, &img);
    let buf = GfxBufferRef {
        id: DEBUG_IMAGE_BUFFER_ID,
        w: img.width,
        h: img.height,
        fmt: gfx_format::RGBA8,
        blob: Some(blob),
        generation: DEBUG_IMAGE_GENERATION,
        x: 0,
        y: 0,
        z: 0,
        visible: true,
        alpha: 255,
        ..GfxBufferRef::default()
    };
    session.put_gfx(buf);
    println!("GFX {} decoded {}x{}", rel.display(), img.width, img.height);
    Ok(())
}

/// 输出真实设备证据：消费位置 > 0 才表示输出回调实际拉取了音频样本；Null 不冒充。
fn report_audio(session: &NativeSession) {
    let d = session.audio_output_diagnostics();
    println!("AUDIO_STATUS backend={} device={} rate={} channels={} play_calls={} decode_errors={} control_calls={}", d.backend, d.device, d.sample_rate, d.channels, d.play_calls, d.decode_errors, d.control_calls);
    for ch in &d.active {
        println!("AUDIO_CHANNEL {:?} position_ms={} queue_empty={}", ch.channel, ch.position_ms, ch.queue_empty);
    }
    for err in session.audio_output_errors() {
        println!("AUDIO_ERROR {err}");
    }
}

/// 新链：`NativeSession`（`rusera-vm-session::Session` + `DisplayState` + `InputQueue`）。
fn run_new(a: &Args, fonts: Vec<(String, Vec<u8>)>, inputs: &[SessionInput]) -> Result<(), String> {
    let mut session = NativeSession::new();
    if let Some(limit) = a.heap_limit {
        session.set_heap_limit(limit);
    }
    // 预算在建会话（装载）时写入 `SessionOptions::max_instructions`，必须先设。
    session.set_budget(a.budget.max(1));
    // W17-L3：`--game-dir` 同时作为 GlobalSave 落盘根（erbc 装载注入真实 FsGlobalSave）
    // 与资源根；必须在 load 之前设置（钩子在 start_title 前就位）。
    if let Some(game_dir) = &a.game_dir {
        session.set_game_root(game_dir.clone());
    }
    // W28-R2-L1：hover 命中几何的真实度量在 build_composer 后与主 composer 共享同一
    // Arc<CanvasGlyphMetrics> 注入（见下方 script/窗口两分支），避免重复装载/建缓存。
    let entry = a.entry.as_deref();
    let info = if let Some(dir) = &a.erbc_dir {
        session.load_dir_with_entry(dir, entry)
    } else if let Some(erbc) = &a.erbc {
        let meta = a
            .meta
            .as_ref()
            .ok_or("--erbc needs --meta and --stmt-idx")?;
        let stmt = a
            .stmt_idx
            .as_ref()
            .ok_or("--erbc needs --meta and --stmt-idx")?;
        session.load_artifact_with_entry(erbc, meta, stmt, entry)
    } else if let Some(erim) = &a.erim {
        let bytes = std::fs::read(erim).map_err(|e| format!("read {}: {e}", erim.display()))?;
        session.load_flat_bytes_with_entry(&bytes, entry)
    } else {
        return Err(format!("no artifact given\n{}", usage()));
    }
    .map_err(|e| format!("load failed: {e}"))?;
    println!(
        "LOAD OK kind={} program_id={} entry={} flat_statements={} chain=w2-session",
        info.kind, info.program_id, info.entry_name, info.flat_statements
    );
    apply_resource_image(a, &mut session)?;

    // 文本度量：字号/行高取 `emuera.config` 生效值（对齐原版 18/18，而非合成器默认 24/28），
    // 合成器与 hover 命中几何共用同一组数，避免按钮盒与文字错位。
    let text_metrics = session.config_text_metrics();
    if let Some((font_size_px, line_height_px)) = text_metrics {
        session.set_text_metrics(font_size_px, line_height_px);
        println!("TEXT_METRICS font={font_size_px} line={line_height_px}");
    }

    // 真实默认输出设备（rodio/cpal/Symphonia）；设备打开失败时显式报告并保持 Null 降级，
    // 让无音频设备的 CI 仍能完成画面/语义回归，但绝不把降级打印成声卡实播。
    if let Some(game_dir) = &a.game_dir {
        session.set_sound_resolver(Some(Box::new(rusera_desktop::FsSoundResolver::new(
            game_dir,
        ))));
        match rusera_desktop::RodioAudioOutput::open_default() {
            Ok(output) => {
                let d = rusera_desktop::AudioOutput::diagnostics(&output);
                println!("AUDIO backend={} device={} rate={} channels={}", d.backend, d.device, d.sample_rate, d.channels);
                session.set_audio_output(Some(Box::new(output)));
            }
            Err(err) => println!("AUDIO backend=null-open-failed: {err}"),
        }
        let assets = rusera_desktop::title_demo::resolve_title_assets(game_dir);
        println!(
            "TITLE_ASSETS bgm={} image={} decoded={} font={}",
            assets
                .bgm
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "-".to_string()),
            assets
                .title_image
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "-".to_string()),
            assets.image_decoded,
            assets
                .font_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "-".to_string()),
        );
        for result in rusera_desktop::title_demo::play_title_demo_offline(game_dir) {
            match result {
                Ok(path) => println!("TITLE_AUDIO_ASSET locate-only {}", path.display()),
                Err(error) => println!("TITLE_AUDIO_ASSET skip: {error}"),
            }
        }
        // 标题页由真实脚本/会话状态驱动；离线资源探测只打印诊断，不再伪造状态屏。
    }

    if let Some(spec) = &a.script {
        // CPU 无窗口交互脚本：WindowPump + CountingPresenter（不建 wgpu 设备/窗口）。
        let ops = parse_script(spec).map_err(|e| format!("script: {e}"))?;
        let (composer, glyph) = build_composer(a, text_metrics, &fonts);
        if let Some(metrics) = glyph {
            session.set_hover_glyph_metrics(metrics);
        }
        let mut opts = pump_options(a);
        opts.capture_final = false;
        let wcfg = WindowConfig {
            title: "script".to_string(),
            width: a.width.max(1),
            height: a.height.max(1),
            shot: None,
            live: true,
        };
        let mut wp = WindowPump::new(session, composer, opts, wcfg);
        let mut presenter = CountingPresenter::default();
        let (report, log) =
            run_script(&mut wp, &mut presenter, &ops, 0).map_err(|e| format!("script: {e}"))?;
        for line in &log {
            println!("{line}");
        }
        println!(
            "PRESENT frames={} last_gen={}",
            presenter.frames, presenter.last_generation
        );
        if a.print_lines {
            for (i, line) in wp.session().lines().iter().enumerate() {
                println!("LINE {i}: {}", line.text());
            }
        }
        println!("{}", report.line());
        report_audio(wp.session());
        return Ok(());
    }

    let (mut composer, glyph) = build_composer(a, text_metrics, &fonts);
    if let Some(metrics) = glyph {
        session.set_hover_glyph_metrics(metrics);
    }
    let opts = pump_options(a);
    let family = a
        .family
        .clone()
        .or_else(|| fonts.first().map(|(family, _)| family.clone()))
        .unwrap_or_else(|| "Sarasa Mono SC".to_string());

    let report = if a.wgpu_window {
        let wcfg = window_config(a);
        let (report, session_back) = run_window(session, composer, opts, wcfg, fonts)
            .map_err(|e| format!("window pump: {e}"))?;
        if a.print_lines {
            for (i, line) in session_back.lines().iter().enumerate() {
                println!("LINE {i}: {}", line.text());
            }
        }
        report_audio(&session_back);
        report
    } else {
        let mut presenter = WgpuPresenter::headless(a.width.max(1), a.height.max(1), fonts)
            .map_err(|e| format!("wgpu headless: {e}"))?;
        println!("ADAPTER {}", presenter.adapter_summary());
        if !presenter.has_font_family(&family) {
            println!(
                "WARN no font registered for family {family:?}; text runs will not draw glyphs"
            );
        }
        let report = pump_turns(
            &mut session,
            &mut composer,
            &mut presenter,
            &opts,
            a.turns,
            inputs,
        )
        .map_err(|e| format!("pump: {e}"))?;
        save_shot(a, &report)?;
        if a.print_lines {
            for (i, line) in session.lines().iter().enumerate() {
                println!("LINE {i}: {}", line.text());
            }
        }
        report_audio(&session);
        report
    };
    println!(
        "TURNS requested={} executed={} terminal={}",
        report.turns_requested, report.turns_executed, report.terminal
    );
    println!("{}", report.line());
    Ok(())
}

fn run() -> Result<(), String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&argv)? {
        Parsed::Help => {
            println!("{}", usage());
            return Ok(());
        }
        Parsed::Args(a) => a,
    };
    let inputs = a.validate()?;
    if let Some(dir) = &a.game_dir {
        println!("GAME_DIR {}", dir.display());
    }
    for (i, input) in inputs.iter().enumerate() {
        println!("INPUT turn={} event={}", i + 1, describe_input(input));
    }
    let fonts = load_fonts(&a)?;
    run_new(&a, fonts, &inputs)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ERROR {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod debug_image_binding_tests {
    use super::{DEBUG_IMAGE_BLOB_ID, DEBUG_IMAGE_BUFFER_ID, DEBUG_IMAGE_GENERATION};

    #[test]
    fn debug_image_binding_uses_named_nonzero_ids() {
        assert_eq!(DEBUG_IMAGE_BLOB_ID, 1, "named debug blob slot is stable");
        assert_eq!(DEBUG_IMAGE_BUFFER_ID, DEBUG_IMAGE_BLOB_ID as u32);
        assert_ne!(
            DEBUG_IMAGE_GENERATION, 0,
            "generation zero means unset/cache sentinel"
        );
    }
}
