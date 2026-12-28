//! Task 5 显示链性能量化探针（release 下运行）：
//! 1) 1 万行 `LineBufferConsole`：`lines()` 深克隆 vs `lines_slice()` 零拷贝借用；
//! 2) 端到端 C ABI `SessionDisplay`：未命中（零克隆 + wire 编码） vs 精确缓存命中直出信封。
#[cfg(feature = "c-abi")]
fn main() {
    use std::hint::black_box;
    use std::time::Instant;

    use rusera_kernel_ffi::exports::{
        __test_clear_display_cache, rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close,
        rusera_kernel_open, RuseraByteBuf,
    };
    use rusera_kernel_ffi::handle::RuseraKernel;
    use rusera_kernel_wire as w;
    use rusera_kernel_wire::{
        Cmd, KernelConfig, Reply, ReplyEnvelope, SessionInput, SessionLoad, Step,
    };
    use rusera_vm_exec::{FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_PRINTV, OP_RETURN};
    use rusera_vm_host::host_logic::console_sink::LineBufferConsole;

    let mut sink = LineBufferConsole::new(199, 10_000);
    for i in 0..10_000 {
        sink.print_line(&format!(
            "显示测试行 {i}：甲乙丙丁戊己庚辛壬癸，用于量化深克隆与编码开销。"
        ));
    }
    let iters_sink = 200;
    let t = Instant::now();
    for _ in 0..iters_sink {
        let v = sink.lines();
        black_box(v.len());
    }
    let clone_ms = t.elapsed().as_secs_f64() * 1000.0 / iters_sink as f64;

    let t = Instant::now();
    for _ in 0..iters_sink {
        let s = sink.lines_slice();
        let checksum: i64 = s.iter().map(|l| l.serial).sum();
        black_box(checksum);
    }
    let slice_ms = t.elapsed().as_secs_f64() * 1000.0 / iters_sink as f64;
    println!(
        "SINK lines=10000 old_lines_clone_ms={clone_ms:.4} new_lines_slice_serial_ms={slice_ms:.4}"
    );

    // 端到端 SessionDisplay（500 行带中文串的控制台）。
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(FuncMeta {
        name: "EVENTFIRST".into(),
        entry: 0,
        end: 501,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    for _ in 0..500 {
        let e = b.int_const(42);
        b.add_stmt(
            OP_PRINTV,
            Site::PrintValue {
                expr: e,
                newline: true,
                wait: false,
            },
        );
    }
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let tmp = std::env::temp_dir().join(format!("rusera-display-bench-{}.erbc", std::process::id()));
    std::fs::write(&tmp, b.encode().unwrap()).unwrap();

    let cfg = KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes: 0,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root: None,
    };
    let cfg_b = cfg.encode().unwrap();
    let mut k: *mut RuseraKernel = std::ptr::null_mut();
    assert_eq!(
        unsafe { rusera_kernel_open(cfg_b.as_ptr(), cfg_b.len() as u32, &mut k) },
        0
    );

    let call_cmd = |cmd: Cmd| -> (i32, Vec<u8>) {
        let req = cmd.request().unwrap().encode().unwrap();
        let mut out = RuseraByteBuf::empty();
        let st = unsafe { rusera_kernel_call(k, req.as_ptr(), req.len() as u32, &mut out) };
        let bytes = if out.len > 0 {
            unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }.to_vec()
        } else {
            Vec::new()
        };
        unsafe { rusera_kernel_buf_free(&mut out) };
        (st, bytes)
    };
    let text = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let (st, _) = call_cmd(Cmd::SessionLoad(SessionLoad {
        erbc: text(tmp.to_str().unwrap()),
        meta: Vec::new(),
        stmt_idx: Vec::new(),
        entry: text("SYSTEM_TITLE"),
        max_instructions: 10_000_000,
        flags: 0,
        ..Default::default()
    }));
    assert_eq!(st, 0);
    let _ = call_cmd(Cmd::SessionInput(SessionInput {
        kind: 1,
        text: Vec::new(),
        int_value: 0,
        now_ms: 0,
    }));
    for now in 1..6 {
        let _ = call_cmd(Cmd::SessionTick(Step {
            max_instructions: 10_000_000,
            now_ms: now,
        }));
    }

    let n_frames = 1000;
    // 预热一帧，确保首帧也是未命中口径。
    __test_clear_display_cache(k);
    let (_, raw_first) = call_cmd(Cmd::SessionDisplay);
    let env0 = ReplyEnvelope::decode(&raw_first).unwrap();
    let d0 = match Reply::decode(env0.reply_tag, &env0.reply).unwrap() {
        Reply::Display(d) => d,
        other => panic!("expected Display, got {other:?}"),
    };
    println!(
        "DISPLAY frame_lines={} wire_envelope_bytes={}",
        d0.lines.len(),
        raw_first.len()
    );

    let t = Instant::now();
    for _ in 0..n_frames {
        __test_clear_display_cache(k);
        let (s, raw) = call_cmd(Cmd::SessionDisplay);
        assert_eq!(s, 0);
        black_box(raw.len());
    }
    let miss_ms = t.elapsed().as_secs_f64() * 1000.0 / n_frames as f64;

    let t = Instant::now();
    for _ in 0..n_frames {
        let (s, raw) = call_cmd(Cmd::SessionDisplay);
        assert_eq!(s, 0);
        black_box(raw.len());
    }
    let hit_ms = t.elapsed().as_secs_f64() * 1000.0 / n_frames as f64;

    // 校验缓存命中字节与未命中逐字节相等。
    __test_clear_display_cache(k);
    let (_, raw_miss) = call_cmd(Cmd::SessionDisplay);
    let (_, raw_hit) = call_cmd(Cmd::SessionDisplay);
    assert_eq!(raw_miss, raw_hit, "命中字节必须与未命中完全一致");

    println!(
        "SESSION_DISPLAY lines={} miss_encode_ms={miss_ms:.4} hit_cached_ms={hit_ms:.4} speedup={:.2}x identical_bytes=true",
        d0.lines.len(),
        miss_ms / hit_ms
    );

    unsafe { rusera_kernel_close(k) };
    let _ = std::fs::remove_file(tmp);
}

#[cfg(not(feature = "c-abi"))]
fn main() {}
