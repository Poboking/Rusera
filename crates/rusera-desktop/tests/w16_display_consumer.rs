//! 纵切端到端：SETFONT/FONTSTYLE/SETCOLOR/TEXT_BGC → exec ConsoleChunk 5 样式字段
//! → NativeSession 快照 StyleRun → present 合成帧（headless 读数）。
//!
//! 三条腿：
//! 1. 合成 ERIM 脚本（ProgramBuilder 直构，不依赖真实 erbc blocker）经 `NativeSession`
//!    跑通执行 + compose，断言 StyleRun 与解码 FrameIR 的字重/斜体/font_id/衬底色；
//! 2. kernel-wire 编码/解码 5 字段 → 映射进 desktop `StyledConsoleChunk` → 生产 `DisplayState`；
//! 3. C ABI 对照桥（kernel-m0 夹具）GetConsole → wire 块 → 生产 `DisplayState` 文本对齐。

#![deny(unsafe_op_in_unsafe_fn)]

#[allow(unused_extern_crates)]
extern crate rusera_kernel_ffi;

use std::path::PathBuf;

use rusera_desktop::{
    apply_console_chunk, apply_console_chunks,
    present::{self, style_mask, ComposerConfig},
    ConsoleFrameComposer, DisplayState, NativeSession, StyledConsoleChunk,
};
use rusera_kernel_wire as w;
use rusera_vm_exec::{
    FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_FONT_STYLE, OP_PRINT, OP_RETURN, OP_SET_COLOR,
    OP_SET_FONT, OP_SET_TEXT_BG,
};
use rusera_vm_session::SessionState;
use frame_ir::Frame;

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

/// 合成 SETFONT + FONTSTYLE + SETCOLOR + TEXT_BGC + PRINT 脚本（单块携带全部 5 样式快照）。
fn build_styled_erim() -> Vec<u8> {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let font = b.str_const("MS Gothic");
    b.add_stmt(OP_SET_FONT, Site::SetFont { expr: font });
    let mask = b.int_const(3); // 粗体 | 斜体
    b.add_stmt(
        OP_FONT_STYLE,
        Site::FontStyle {
            mode: 0,
            expr: mask,
        },
    );
    let r = b.int_const(255);
    let g = b.int_const(17);
    let bl = b.int_const(34);
    b.add_stmt(
        OP_SET_COLOR,
        Site::SetColor {
            back: false,
            single: false,
            r,
            g,
            b: bl,
        },
    );
    let bg_rgb = b.int_const(0x00_3366_99);
    let opacity = b.int_const(50);
    b.add_stmt(
        OP_SET_TEXT_BG,
        Site::SetTextBg {
            rgb: bg_rgb,
            opacity,
        },
    );
    let form = b.literal_form("styled");
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: false,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.encode().expect("encode styled erim")
}

#[test]
fn synthetic_style_script_flows_through_native_session_to_composed_frame() {
    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    // 合成脚本只定义 MAIN（无 SYSTEM_TITLE），装载时直接指定入口 MAIN，
    // 与 native_run_erbc 的 load_dir_with_entry(entry=MAIN) 同范式。
    session
        .load_flat_bytes_with_entry(&build_styled_erim(), Some("MAIN"))
        .expect("load synthetic erim");
    // 合成脚本 MAIN 无 WAIT_INPUT：驱动到 Finished/Fault（与 native_run_erbc 同范式）。
    let mut periods = 0u32;
    loop {
        match session.state() {
            Some(SessionState::Finished) => break,
            Some(SessionState::Fault) => panic!("native fault: {:?}", session.fault()),
            Some(SessionState::WaitInput) => panic!("unexpected WaitInput in styled script"),
            _ => {}
        }
        periods += 1;
        assert!(periods < 100_000, "native livelock in styled script");
        session.tick(0).expect("native tick");
    }
    assert_eq!(session.state(), Some(SessionState::Finished));

    // ---- Native 快照消费：StyleRun 五字段（text_bg ARGB 与显示模型同口径）----
    let snapshot = session.snapshot();
    let lines = &snapshot.console.lines;
    assert_eq!(lines.len(), 1, "单块非换行文本落一行");
    let line = &lines[0];
    assert_eq!(line.text(), "styled");
    assert_eq!(line.style_runs.len(), 1, "带样式块登记一条 StyleRun");
    let run = &line.style_runs[0];
    assert_eq!((run.at, run.len), (0, 6));
    assert_eq!(
        run.color, 0xFFFF_1122,
        "fore = SETCOLOR(255,17,34) 不透明 ARGB"
    );
    assert_eq!(
        run.bg, 0x7F_3366_99,
        "text_bg(0x336699,50%) 线性 alpha=127，优先于 back"
    );
    assert_eq!(run.style_mask, style_mask::BOLD | style_mask::ITALIC);
    // 族名先经 `fonts::resolve_family_alias` 折到随包九族再取句柄（`MS Gothic` →
    // `Sarasa Mono SC`）：不折会让同一字体落到未注册族上，字形全丢。断言锚是**折叠后**的族名。
    let expected_font_id =
        frame_ir::font_id(rusera_desktop::fonts::resolve_family_alias("MS Gothic"));
    assert_eq!(run.font_id, expected_font_id);

    // ---- present 合成：解码 FrameIR 核对文本 run / 样式 / 衬底矩形 ----
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(640, 360));
    let frame = composer.compose(&snapshot);
    let decoded = Frame::decode(&frame.bytes).expect("decode composed frame");

    assert!(frame.text_runs >= 1);
    let mut found_text = false;
    let mut found_bg_rect = false;
    for i in 0..decoded.text_run_count() {
        let tr = decoded.text_run(i);
        let text = decoded.text_string(tr);
        if text == "styled" {
            found_text = true;
            assert_eq!(tr.color_argb, 0xFFFF_1122);
            let st = decoded.text_style(tr.style_id as usize);
            assert_eq!(
                st.font_id, expected_font_id,
                "font_id（折叠到随包族后）进 TextStyle"
            );
            assert_eq!(st.weight, 700, "BOLD → bold_weight");
            assert_ne!(
                st.flags & frame_ir::text_style_flags::ITALIC,
                0,
                "ITALIC → flags"
            );
        }
    }
    assert!(found_text, "帧内存在 styled 文本 run");
    for i in 0..decoded.rect_count() {
        let rect = decoded.rect(i);
        // present 保留显式 alpha（TEXT_BGC opacity 50% → 0x7f），不再强制 0xFF。
        if rect.color == 0x7F33_6699 {
            found_bg_rect = true;
        }
    }
    assert!(
        found_bg_rect,
        "text_bg 衬底经 resolve→RectInst 发射并保留显式 alpha（0x7f336699）"
    );

    // ---- headless 可观察读数（--nocapture 时打印）----
    println!("=== styled headless display report ===");
    println!(
        "lines={} frame_gen={} text_runs={} rects={} styles={} bytes={} hash={:#018x}",
        lines.len(),
        frame.generation,
        frame.text_runs,
        frame.rects,
        frame.style_count,
        frame.bytes.len(),
        frame.content_hash()
    );
    for (li, l) in lines.iter().enumerate() {
        println!("line[{li}] text={:?}", l.text());
        for r in &l.style_runs {
            println!(
                "  StyleRun at={} len={} fg={:#010x} bg={:#010x} mask={:#04x} font_id={}",
                r.at, r.len, r.color, r.bg, r.style_mask, r.font_id
            );
        }
        for s in present::resolve_line_spans(l) {
            println!(
                "  ResolvedSpan [{},{}) fg={:#010x} bg={:#010x} mask={:#04x} font_id={}",
                s.start, s.end, s.fg, s.bg, s.style_mask, s.font_id
            );
        }
    }
    for i in 0..decoded.text_run_count() {
        let tr = decoded.text_run(i);
        let st = decoded.text_style(tr.style_id as usize);
        println!(
            "  FrameTextRun {:?} color={:#010x} style_id={} font_id={} weight={} flags={:#x}",
            decoded.text_string(tr),
            tr.color_argb,
            tr.style_id,
            st.font_id,
            st.weight,
            st.flags
        );
    }
    for i in 0..decoded.rect_count() {
        let rc = decoded.rect(i);
        println!(
            "  FrameRect x={} y={} w={} h={} color={:#010x}",
            rc.x, rc.y, rc.w, rc.h, rc.color
        );
    }
}

/// wire `ConsoleChunk` → desktop `StyledConsoleChunk`（字段顺序与 ffi handle 转发一致）。
fn wire_chunk_to_view(c: &w::ConsoleChunk) -> StyledConsoleChunk {
    StyledConsoleChunk {
        seq: c.seq,
        newline: c.kind == w::PrintKind::Newline,
        units: c.text.clone(),
        fore: c.fore,
        back: c.back,
        text_bg: c.text_bg,
        font_style: c.font_style,
        font_face: c.font_face.clone(),
        alignment: c.alignment,
    }
}

#[test]
fn wire_five_style_fields_roundtrip_to_desktop_consumer() {
    let chunk = w::ConsoleChunk {
        seq: 7,
        kind: w::PrintKind::Text,
        text: "wire".encode_utf16().collect(),
        fore: 0xFF_1122_33,
        back: 0xFF_0011_22,
        text_bg: Some((0x336699, 40)),
        font_style: 0b1111,
        font_face: "Yu Gothic".encode_utf16().collect(),
        alignment: 1,
    };
    let reply = w::Reply::Console(w::ConsoleDelta {
        seq_base: 0,
        chunks: vec![chunk],
    });
    let env = reply.envelope().expect("envelope");
    let bytes = env.encode().expect("encode envelope");
    let decoded_env = w::ReplyEnvelope::decode(&bytes).expect("decode envelope");
    let decoded =
        w::Reply::decode(decoded_env.reply_tag, &decoded_env.reply).expect("decode reply");
    let w::Reply::Console(delta) = decoded else {
        panic!("expected Console reply");
    };
    assert_eq!(delta.chunks.len(), 1);
    let c = &delta.chunks[0];
    // wire 层 5 字段不丢。
    assert_eq!(c.fore, 0xFF_1122_33);
    assert_eq!(c.back, 0xFF_0011_22);
    assert_eq!(c.text_bg, Some((0x336699, 40)));
    assert_eq!(c.font_style, 0b1111);
    assert_eq!(String::from_utf16_lossy(&c.font_face), "Yu Gothic");

    // desktop 消费者：映射 → 生产 DisplayState 共享投影 → StyleRun。
    let mut state = DisplayState::new();
    assert!(apply_console_chunk(&mut state, &wire_chunk_to_view(c)));
    let snap = state.snapshot();
    let line = &snap.console.lines[0];
    assert_eq!(line.text(), "wire");
    let r = &line.style_runs[0];
    assert_eq!(r.color, 0xFF_1122_33);
    assert_eq!(r.bg, 0x66_3366_99, "text_bg 40% alpha=102(0x66) 覆盖 back");
    assert_eq!(r.style_mask, 0b1111);
    assert_eq!(r.font_id, frame_ir::font_id("Yu Gothic"));
}

// ── C ABI 对照桥 → desktop DisplayState 文本对齐（kernel-m0 夹具）──────────────

#[repr(C)]
struct RuseraKernel {
    _private: [u8; 0],
}

#[repr(C)]
struct RuseraByteBuf {
    ptr: *mut u8,
    len: u32,
    cap: u32,
}

impl RuseraByteBuf {
    fn empty() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }
}

extern "C" {
    fn rusera_kernel_abi_version() -> u32;
    fn rusera_kernel_open(cfg: *const u8, cfg_len: u32, out: *mut *mut RuseraKernel) -> i32;
    fn rusera_kernel_close(k: *mut RuseraKernel);
    fn rusera_kernel_call(
        k: *mut RuseraKernel,
        input: *const u8,
        in_len: u32,
        out: *mut RuseraByteBuf,
    ) -> i32;
    fn rusera_kernel_buf_free(buf: *mut RuseraByteBuf);
}

struct CSession {
    k: *mut RuseraKernel,
}

impl Drop for CSession {
    fn drop(&mut self) {
        if !self.k.is_null() {
            unsafe { rusera_kernel_close(self.k) };
            self.k = std::ptr::null_mut();
        }
    }
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn c_open() -> CSession {
    assert_eq!(unsafe { rusera_kernel_abi_version() }, w::ABI_VERSION);
    let cfg = w::KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes: 0,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root: None,
    };
    let cfg_bytes = cfg.encode().expect("encode config");
    let mut k: *mut RuseraKernel = std::ptr::null_mut();
    let st = unsafe {
        rusera_kernel_open(
            cfg_bytes.as_ptr(),
            cfg_bytes.len() as u32,
            &mut k as *mut *mut RuseraKernel,
        )
    };
    assert_eq!(st, w::STATUS_OK);
    CSession { k }
}

unsafe fn take_buf(out: &mut RuseraByteBuf) -> Vec<u8> {
    let bytes = if out.ptr.is_null() || out.len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }.to_vec()
    };
    unsafe { rusera_kernel_buf_free(out) };
    bytes
}

fn c_send(session: &CSession, cmd: w::Cmd) -> (i32, w::ReplyEnvelope) {
    let req = cmd
        .request()
        .and_then(|r| r.encode())
        .expect("encode request");
    let mut out = RuseraByteBuf::empty();
    let st = unsafe { rusera_kernel_call(session.k, req.as_ptr(), req.len() as u32, &mut out) };
    let bytes = unsafe { take_buf(&mut out) };
    let env = w::ReplyEnvelope::decode(&bytes).expect("decode envelope");
    assert_eq!(env.status, st);
    (st, env)
}

fn decode_reply(env: &w::ReplyEnvelope) -> w::Reply {
    w::Reply::decode(env.reply_tag, &env.reply).expect("decode reply")
}

#[test]
fn ffi_console_chunks_map_to_desktop_model_text_aligned() {
    let dir = fixtures_root().join("kernel-m0/erbc-out");
    let session = c_open();
    let (st, env) = c_send(
        &session,
        w::Cmd::LoadArtifact(w::LoadArtifact {
            erbc: utf16(&dir.join("program.erbc").to_string_lossy()),
            meta: utf16(&dir.join("program.meta").to_string_lossy()),
            stmt_idx: utf16(&dir.join("program.stmt.idx").to_string_lossy()),
        }),
    );
    assert_eq!(st, w::STATUS_OK, "load: {env:?}");

    let (st, mut env) = c_send(
        &session,
        w::Cmd::CallFunction(w::CallFunction {
            name: utf16("MAIN"),
            max_instructions: 1_000_000_000,
            now_ms: 0,
        }),
    );
    assert_eq!(st, w::STATUS_OK);
    loop {
        let w::Reply::Step(rep) = decode_reply(&env) else {
            panic!("expected Step")
        };
        if matches!(rep.yield_kind, w::YieldKind::Returned) {
            break;
        }
        assert!(matches!(rep.yield_kind, w::YieldKind::BudgetExhausted));
        let (next_st, next) = c_send(
            &session,
            w::Cmd::Step(w::Step {
                max_instructions: 1_000_000_000,
                now_ms: 0,
            }),
        );
        assert_eq!(next_st, w::STATUS_OK);
        env = next;
    }

    // 翻页取全部控制台块，经 wire→desktop 映射喂生产 DisplayState。
    let mut state = DisplayState::new();
    let mut since = 0u64;
    let mut total = 0usize;
    loop {
        let (st, env) = c_send(
            &session,
            w::Cmd::GetConsole(w::GetConsole { since_seq: since }),
        );
        assert_eq!(st, w::STATUS_OK);
        let w::Reply::Console(delta) = decode_reply(&env) else {
            panic!("expected Console")
        };
        if delta.chunks.is_empty() {
            break;
        }
        let last = delta.chunks.last().unwrap().seq;
        let views: Vec<StyledConsoleChunk> = delta.chunks.iter().map(wire_chunk_to_view).collect();
        assert!(apply_console_chunks(&mut state, &views));
        total += delta.chunks.len();
        since = last + 1;
    }
    assert!(total > 0, "m0 应产出控制台块");

    let snap = state.snapshot();
    let texts: Vec<String> = snap.console.lines.iter().map(|l| l.text()).collect();
    assert_eq!(
        texts,
        vec!["m0-flow", "6", "sum=18", "high", "tail=40:\"done\"", ""],
        "FFI wire 块 → desktop DisplayState 文本与旧直连链对齐"
    );
}
