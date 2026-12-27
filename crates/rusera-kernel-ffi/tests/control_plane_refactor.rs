//! Task 2/3/5 定向集成测试：token 句柄注册表零 UAF、跨线程共享 abort 接通 session、
//! session 轨堆预算/OOM 映射/Poison 控制面统一、SessionDisplay 精确缓存与零深克隆。
#![cfg(feature = "c-abi")]

use std::ffi::c_char;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rusera_kernel_ffi::exports::{
    rusera_kernel_abort, rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close,
    rusera_kernel_drain, rusera_kernel_last_error, rusera_kernel_open, RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;
use rusera_kernel_wire as w;
use rusera_kernel_wire::{
    CallFunction, Cmd, KernelConfig, Reply, ReplyEnvelope, SessionInput, SessionLoad, Step,
};
use rusera_vm_exec::{
    FuncMeta, ProgramBuilder, Site, VarRef, NO_EXPR, OP_ASSIGN, OP_JUMP, OP_PRINTV, OP_RETURN,
};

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

fn cfg(heap_soft_limit_bytes: u64) -> KernelConfig {
    KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root: None,
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn write_temp_erbc(b: &ProgramBuilder, tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "rusera-ctrl-refactor-{}-{}-{}.erbc",
        std::process::id(),
        tag,
        seq
    ));
    std::fs::write(&path, b.encode().expect("encode image")).expect("write temp erbc");
    path
}

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn open_raw(c: &KernelConfig) -> *mut RuseraKernel {
    let bytes = c.encode().unwrap();
    let mut k: *mut RuseraKernel = std::ptr::null_mut();
    let st = unsafe { rusera_kernel_open(bytes.as_ptr(), bytes.len() as u32, &mut k) };
    assert_eq!(st, w::STATUS_OK);
    assert!(!k.is_null());
    k
}

unsafe fn send(k: *mut RuseraKernel, cmd: Cmd) -> (i32, ReplyEnvelope, Vec<u8>) {
    let req = cmd.request().unwrap().encode().unwrap();
    let mut out = RuseraByteBuf::empty();
    let status = unsafe { rusera_kernel_call(k, req.as_ptr(), req.len() as u32, &mut out) };
    let raw = if out.len == 0 || out.ptr.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }.to_vec()
    };
    let env = ReplyEnvelope::decode(&raw).expect("reply envelope must decode");
    unsafe { rusera_kernel_buf_free(&mut out) };
    (status, env, raw)
}

unsafe fn last_error(k: *mut RuseraKernel) -> String {
    let mut buf = [0u8; 512];
    let mut len: u32 = 0;
    let st = unsafe {
        rusera_kernel_last_error(
            k,
            buf.as_mut_ptr() as *mut c_char,
            buf.len() as u32,
            &mut len,
        )
    };
    assert_eq!(
        st,
        w::STATUS_OK,
        "last_error must be OK on owner live handle"
    );
    String::from_utf8_lossy(&buf[..(len as usize).min(buf.len())]).into_owned()
}

fn session_load(
    k: *mut RuseraKernel,
    path: &PathBuf,
    entry: &str,
    max_ins: u64,
) -> (i32, ReplyEnvelope) {
    let load = SessionLoad {
        erbc: text(path.to_str().unwrap()),
        meta: Vec::new(),
        stmt_idx: Vec::new(),
        entry: text(entry),
        max_instructions: max_ins,
        flags: 0,
        ..Default::default()
    };
    let (st, env, _) = unsafe { send(k, Cmd::SessionLoad(load)) };
    (st, env)
}

// ---------------------------------------------------------------------------
// Task 2：句柄 token 化、幂等 close、伪造地址不解引用
// ---------------------------------------------------------------------------

#[test]
fn closed_and_forged_tokens_never_deref_and_close_is_idempotent() {
    let k1 = open_raw(&cfg(0));
    let k2 = open_raw(&cfg(0));
    assert_ne!(
        k1 as usize, k2 as usize,
        "每次 open 必须分配新 token，绝不复用"
    );

    unsafe {
        // 伪造地址（含看似魔法对齐的低地址与野指针）：只查表不解引用，全部 INVALID_HANDLE。
        for fake in [1usize, 0xDEAD_BEEF, 0xFFFF_0000_0000_0001usize, usize::MAX] {
            let fp = fake as *mut RuseraKernel;
            let (st, _, _) = send(fp, Cmd::Stats);
            assert_eq!(st, w::STATUS_INVALID_HANDLE, "forged {fake:#x} call");
            let mut out = RuseraByteBuf::empty();
            assert_eq!(rusera_kernel_drain(fp, &mut out), w::STATUS_INVALID_HANDLE);
            if !out.ptr.is_null() {
                rusera_kernel_buf_free(&mut out);
            }
            let mut buf = [0u8; 8];
            let mut len = 0u32;
            assert_eq!(
                rusera_kernel_last_error(fp, buf.as_mut_ptr() as *mut c_char, 8, &mut len),
                w::STATUS_INVALID_HANDLE
            );
            assert_eq!(len, 0);
            rusera_kernel_abort(fp);
            rusera_kernel_close(fp);
        }

        // 手工 new 一个未经 open 注册的 RuseraKernel：同样 INVALID_HANDLE。
        let mut unregistered = Box::new(RuseraKernel::new(&cfg(0)));
        let up = (&mut *unregistered) as *mut RuseraKernel;
        let (st, _, _) = send(up, Cmd::Stats);
        assert_eq!(st, w::STATUS_INVALID_HANDLE);
        drop(unregistered);

        // close k1 两次幂等；k1 关闭后 call/drain/last_error/abort 安全且 INVALID_HANDLE/no-op。
        rusera_kernel_close(k1);
        rusera_kernel_close(k1);
        let (st, _, _) = send(k1, Cmd::Stats);
        assert_eq!(st, w::STATUS_INVALID_HANDLE);
        rusera_kernel_abort(k1);
        let mut out = RuseraByteBuf::empty();
        assert_eq!(rusera_kernel_drain(k1, &mut out), w::STATUS_INVALID_HANDLE);
        if !out.ptr.is_null() {
            rusera_kernel_buf_free(&mut out);
        }

        // k2 完全不受 k1 close 影响。
        let (st, _, _) = send(k2, Cmd::Stats);
        assert_eq!(st, w::STATUS_OK);
        rusera_kernel_close(k2);
    }
}

#[test]
fn cross_thread_abort_storm_concurrent_with_owner_close_is_uaf_free() {
    for round in 0..40 {
        let k = open_raw(&cfg(0));
        let addr = k as usize;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut handles = Vec::new();
        for t in 0..4 {
            let stop_c = stop.clone();
            handles.push(std::thread::spawn(move || {
                let mut spins = 0u32;
                while !stop_c.load(Ordering::Relaxed) || spins < 50 {
                    unsafe {
                        rusera_kernel_abort(addr as *mut RuseraKernel);
                        // 非 owner 线程 close 必须是 no-op（不释放）。
                        rusera_kernel_close(addr as *mut RuseraKernel);
                    }
                    spins += 1;
                    std::hint::spin_loop();
                    if t == 0 && spins > 200 {
                        break;
                    }
                }
            }));
        }
        // owner 线程在 abort 风暴中执行 close 与后续访问。
        std::thread::sleep(Duration::from_millis(1));
        unsafe {
            rusera_kernel_close(k);
            rusera_kernel_abort(k);
        }
        stop.store(true, Ordering::Relaxed);
        for h in handles {
            h.join().unwrap();
        }
        // close 之后任何线程的 call/abort 均安全。
        unsafe {
            let (st, _, _) = send(k, Cmd::Stats);
            assert_eq!(st, w::STATUS_INVALID_HANDLE, "round {round}");
        }
    }
}

// ---------------------------------------------------------------------------
// Task 2/3：session 轨跨线程 abort 真正打断正在执行的脚本
// ---------------------------------------------------------------------------

fn build_idle_and_spin() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("IDLE", 0, 1));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("SPIN", 1, 2));
    b.add_stmt(OP_JUMP, Site::Jump { target: 1 });
    b
}

#[test]
fn cross_thread_abort_interrupts_session_call_without_killing_handle_safety() {
    let path = write_temp_erbc(&build_idle_and_spin(), "session-spin");
    let k = open_raw(&cfg(0));
    let (st, env) = session_load(k, &path, "IDLE", 500_000_000);
    assert_eq!(st, w::STATUS_OK, "SessionLoad IDLE failed: {env:?}");
    let loaded_state = match Reply::decode(env.reply_tag, &env.reply).unwrap() {
        Reply::SessionState(s) => s.state,
        other => panic!("expected SessionState, got {other:?}"),
    };
    assert_eq!(loaded_state, 4, "IDLE 顶层 RETURN 后应落 Finished(4)");

    let addr = k as usize;
    let aborter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        unsafe { rusera_kernel_abort(addr as *mut RuseraKernel) };
    });
    let t0 = Instant::now();
    let (st, env, _) = unsafe {
        send(
            k,
            Cmd::SessionCall(CallFunction {
                name: text("SPIN"),
                max_instructions: 500_000_000,
                now_ms: 0,
            }),
        )
    };
    let elapsed = t0.elapsed();
    aborter.join().unwrap();
    assert!(
        elapsed < Duration::from_secs(10),
        "跨线程 abort 未及时打断 SessionCall SPIN：耗时 {elapsed:?} status={st} env={env:?}"
    );
    // 中止经 session 轨落 Aborted 事件 + Finished（或 map_session_error 的 STATUS_ABORTED）；
    // 且中止后句柄本身仍存活可读（abort 不等于 close）。
    if st == w::STATUS_OK {
        match Reply::decode(env.reply_tag, &env.reply).unwrap() {
            Reply::SessionState(s) => {
                assert_eq!(
                    s.budget_exhausted, 0,
                    "必须是 abort 打断而非跑满 5 亿指令预算: {s:?}"
                );
                assert_eq!(s.state, 4, "session abort 后应落 Finished(4): {s:?}");
                assert_eq!(
                    s.yield_kind,
                    w::YIELD_ABORTED,
                    "TickReport.aborted 应映射 wire yield_kind=3: {s:?}"
                );
                assert_eq!(s.has_value, 0, "abort 不得伪装成脚本有返回值: {s:?}");
            }
            other => panic!("expected SessionState, got {other:?}"),
        }
    } else {
        assert_eq!(st, w::STATUS_ABORTED, "非 OK 时必须是 ABORTED，实际 {st}");
    }
    let (st_stats, _, _) = unsafe { send(k, Cmd::Stats) };
    assert_eq!(st_stats, w::STATUS_OK, "abort 后句柄 Stats 必须仍可用");
    unsafe {
        rusera_kernel_close(k);
        let _ = std::fs::remove_file(path);
    }
}

// ---------------------------------------------------------------------------
// Task 3：session 轨预算、SetHeapLimit、OOM 映射与 Poison 统一
// ---------------------------------------------------------------------------

fn build_idle_and_oom() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("IDLE", 0, 1));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let s = b.str_const("abcdefghij");
    let mut m = meta("OOMFN", 1, 3);
    m.local_str = 1;
    b.add_func(m);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalStr(0),
            expr: s,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b
}

#[test]
fn session_budget_limit_set_limit_oom_and_poison_all_wired() {
    let path = write_temp_erbc(&build_idle_and_oom(), "session-oom");
    // 子用例 A：open 时给的 KernelConfig.heap_soft_limit_bytes 直接落到 session 内核。
    {
        let k = open_raw(&cfg(24));
        let (st, _) = session_load(k, &path, "IDLE", 100_000);
        assert_eq!(st, w::STATUS_OK);
        let (st, env, _) = unsafe { send(k, Cmd::Stats) };
        assert_eq!(st, w::STATUS_OK);
        match Reply::decode(env.reply_tag, &env.reply).unwrap() {
            Reply::Stats(s) => {
                assert_eq!(s.heap_soft_limit, 24, "open 预算未落到 session 内核 budget");
            }
            other => panic!("expected Stats, got {other:?}"),
        }
        let (st, _, _) = unsafe {
            send(
                k,
                Cmd::SessionCall(CallFunction {
                    name: text("OOMFN"),
                    max_instructions: 10_000,
                    now_ms: 0,
                }),
            )
        };
        assert_eq!(
            st,
            w::STATUS_OOM,
            "session 轨超预算必须返回 STATUS_OOM，而非泛化 SCRIPT_ERROR"
        );
        let err = unsafe { last_error(k) };
        assert!(
            err.starts_with("class=") && err.contains("limit=24") && err.contains("requested="),
            "session OOM last_error 格式不符: {err}"
        );
        // Poison 后统一拦截：SessionState / SetHeapLimit / drain → POISONED，Stats / last_error 放行。
        assert_eq!(unsafe { send(k, Cmd::SessionState) }.0, w::STATUS_POISONED);
        assert_eq!(
            unsafe { send(k, Cmd::SetHeapLimit(w::SetHeapLimit { bytes: 0 })) }.0,
            w::STATUS_POISONED
        );
        let mut out = RuseraByteBuf::empty();
        assert_eq!(
            unsafe { rusera_kernel_drain(k, &mut out) },
            w::STATUS_POISONED
        );
        if !out.ptr.is_null() {
            unsafe { rusera_kernel_buf_free(&mut out) };
        }
        let (st, env, _) = unsafe { send(k, Cmd::Stats) };
        assert_eq!(st, w::STATUS_OK);
        match Reply::decode(env.reply_tag, &env.reply).unwrap() {
            Reply::Stats(s) => {
                assert_eq!(s.poisoned, 1);
                assert_eq!(s.poison_class, 3);
            }
            other => panic!("expected Stats, got {other:?}"),
        }
        assert_eq!(
            unsafe { last_error(k) },
            err,
            "OOM 后 last_error 必须保持不被覆盖"
        );
        unsafe { rusera_kernel_close(k) };
    }

    // 子用例 B：open 后通过 OP_SET_HEAP_LIMIT 动态调预算同样落到 session 内核。
    {
        let k = open_raw(&cfg(0));
        let (st, _) = session_load(k, &path, "IDLE", 100_000);
        assert_eq!(st, w::STATUS_OK);
        let (st, _, _) = unsafe { send(k, Cmd::SetHeapLimit(w::SetHeapLimit { bytes: 24 })) };
        assert_eq!(st, w::STATUS_OK);
        let (st, env, _) = unsafe { send(k, Cmd::Stats) };
        assert_eq!(st, w::STATUS_OK);
        match Reply::decode(env.reply_tag, &env.reply).unwrap() {
            Reply::Stats(s) => assert_eq!(s.heap_soft_limit, 24),
            other => panic!("expected Stats, got {other:?}"),
        }
        let (st, _, _) = unsafe {
            send(
                k,
                Cmd::SessionCall(CallFunction {
                    name: text("OOMFN"),
                    max_instructions: 10_000,
                    now_ms: 0,
                }),
            )
        };
        assert_eq!(st, w::STATUS_OOM);
        unsafe { rusera_kernel_close(k) };
    }
    let _ = std::fs::remove_file(path);
}

// ---------------------------------------------------------------------------
// Task 5：SessionDisplay 精确缓存——命中字节一致、状态推进/行变化精确失效
// ---------------------------------------------------------------------------

#[test]
fn session_display_cache_hit_is_identical_and_invalidates_on_change() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let v42 = b.int_const(42);
    b.add_func(meta("EVENTFIRST", 0, 2));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: v42,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let path = write_temp_erbc(&b, "display-cache");
    let k = open_raw(&cfg(0));

    let (st, _) = session_load(k, &path, "SYSTEM_TITLE", 100_000);
    assert_eq!(st, w::STATUS_OK);

    // d1 未命中（构建 wire 行 + 编码），d2/d3 精确命中：字节级完全相同且内容含当前状态。
    let (st1, env1, raw1) = unsafe { send(k, Cmd::SessionDisplay) };
    let (st2, _env2, raw2) = unsafe { send(k, Cmd::SessionDisplay) };
    let (st3, _env3, raw3) = unsafe { send(k, Cmd::SessionDisplay) };
    assert_eq!((st1, st2, st3), (w::STATUS_OK, w::STATUS_OK, w::STATUS_OK));
    assert!(!raw1.is_empty());
    assert_eq!(raw1, raw2, "缓存命中必须与首次编码字节完全一致");
    assert_eq!(raw2, raw3);
    assert!(matches!(
        Reply::decode(env1.reply_tag, &env1.reply).unwrap(),
        Reply::Display(_)
    ));

    // 驱动一轮真实脚本：Choice(0) + tick 进入 Initialize → 执行 EVENTFIRST 打印 42 → Finished。
    // 状态 / executed / 控制台行都会变化，缓存必须精确失效、反映新画面而非旧字节。
    unsafe {
        let (sti, _, _) = send(
            k,
            Cmd::SessionInput(SessionInput {
                kind: 1,
                text: Vec::new(),
                int_value: 0,
                now_ms: 0,
            }),
        );
        assert_eq!(sti, w::STATUS_OK);
        let (stt, _, _) = send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 100_000,
                now_ms: 1,
            }),
        );
        assert_eq!(stt, w::STATUS_OK);
        // 连续多拍直到离开 Initialize/Running（EVENTFIRST 同步跑完，通常 1-2 拍）。
        for now in 2..8 {
            let (s, _, _) = send(
                k,
                Cmd::SessionTick(Step {
                    max_instructions: 100_000,
                    now_ms: now,
                }),
            );
            assert_eq!(s, w::STATUS_OK);
        }
    }
    let (st_after, env_after, raw_after) = unsafe { send(k, Cmd::SessionDisplay) };
    assert_eq!(st_after, w::STATUS_OK);
    assert_ne!(raw_after, raw1, "会话状态/控制台变化后显示缓存不得返回旧帧");
    let disp_after = match Reply::decode(env_after.reply_tag, &env_after.reply).unwrap() {
        Reply::Display(d) => d,
        other => panic!("expected Display, got {other:?}"),
    };
    let text_after: String = disp_after
        .lines
        .iter()
        .flat_map(|l| l.segments.iter())
        .map(|s| String::from_utf16_lossy(&s.text))
        .collect::<Vec<_>>()
        .join("");
    assert!(
        text_after.contains("42"),
        "更新后画面应含 EVENTFIRST 打印的 42: {text_after:?}"
    );

    // 再取一次命中，应与变化后的首帧一致。
    let (_, _, raw_after2) = unsafe { send(k, Cmd::SessionDisplay) };
    assert_eq!(raw_after, raw_after2);

    unsafe {
        rusera_kernel_close(k);
        let _ = std::fs::remove_file(path);
    }
}
