//! 真实 erbc 语料「旧全量 AST 常驻」vs「新 mmap 惰性壳 + 按需语句解码」独立进程对比探针。
//!
//! 用法：
//!   boot_mem_probe <erbc_dir> old [sample_funcs]
//!   boot_mem_probe <erbc_dir> new [sample_funcs]
//!   boot_mem_probe <erbc_dir> verify

use std::hash::{Hash, Hasher};
use std::time::Instant;

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[cfg(windows)]
#[link(name = "psapi")]
extern "system" {
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn GetProcessMemoryInfo(
        h: *mut core::ffi::c_void,
        counters: *mut ProcessMemoryCounters,
        cb: u32,
    ) -> i32;
}

/// 返回 (working_set, private_pagefile_usage, peak_working_set)。
fn mem() -> (usize, usize, usize) {
    #[cfg(windows)]
    unsafe {
        let mut c = ProcessMemoryCounters::default();
        c.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        return (
            c.working_set_size,
            c.pagefile_usage,
            c.peak_working_set_size,
        );
    }
    #[cfg(not(windows))]
    (0, 0, 0)
}

fn mib_u(d: usize) -> f64 {
    d as f64 / 1048576.0
}

fn dmib(after: usize, before: usize) -> f64 {
    (after as f64 - before as f64) / 1048576.0
}

fn sample_fis(n_funcs: usize, count: usize, entry_id: u32) -> Vec<u32> {
    if n_funcs == 0 || count == 0 {
        return Vec::new();
    }
    let count = count.min(n_funcs);
    let mut out: Vec<u32> = Vec::with_capacity(count);
    for k in 0..count {
        out.push(((k as u64 * n_funcs as u64) / count as u64) as u32);
    }
    if !out.contains(&entry_id) {
        out[0] = entry_id;
    }
    out
}

fn open_img(dir: &std::path::Path) -> rusera_vm_ir::ProgramImage {
    rusera_vm_ir::ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &Default::default(),
    )
    .expect("open")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(&args[1]);
    let mode = args.get(2).map(String::as_str).unwrap_or("new");
    let sample_count: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(4000);

    if mode == "verify" {
        // 语义等价对拍：全量 decode 池 vs 壳池 + MappedStmtPool。
        let image = open_img(&dir);
        let t = Instant::now();
        let full = image.decoded().expect("full decoded");
        let t_full = t.elapsed().as_millis();
        let m = image.mapped_stmt_pool().expect("mapped");
        let shell = image.decoded_lazy_shell().expect("shell");

        assert_eq!(shell.code, full.code, "code 不一致");
        assert_eq!(shell.constants, full.constants, "constants 不一致");
        assert_eq!(shell.functions, full.functions, "functions 不一致");
        assert_eq!(shell.entry_function, full.entry_function);
        assert_eq!(shell.global_slots, full.global_slots);
        assert_eq!(shell.call_args, full.call_args);
        assert_eq!(
            shell.exprs.as_ref().unwrap().nodes,
            full.exprs.as_ref().unwrap().nodes,
            "段 2 节点不一致"
        );
        assert_eq!(
            shell.exprs.as_ref().unwrap().roots,
            full.exprs.as_ref().unwrap().roots,
            "段 2 roots 不一致"
        );
        let fp = full.stmts.as_ref().unwrap();
        assert_eq!(
            shell.stmts.as_ref().unwrap().nodes,
            fp.nodes,
            "段 3 表达式节点不一致"
        );
        assert_eq!(m.stmt_count(), fp.stmts.len() as u32);
        assert_eq!(m.string_count(), fp.strings.len());

        // 全量逐串比对（213 万串全量核对，无抽样盲区）
        for (i, s) in fp.strings.iter().enumerate() {
            assert_eq!(Some(s.as_str()), m.get_str(i), "局部串第 {i} 项不一致");
        }
        // 全量语句逐条解码比对（205 万条全量核对）
        let t = Instant::now();
        for i in 0..fp.stmts.len() {
            let st = m.decode_stmt(i as u32).expect("decode_stmt");
            assert_eq!(st, fp.stmts[i], "第 {i} 条语句不一致");
        }
        let verify_stmts_ms = t.elapsed().as_millis();
        assert_eq!(m.get_str(fp.strings.len()), None);
        println!(
            "VERIFY_OK full_decode_ms={t_full} verify_all_strings_and_stmts_ms={verify_stmts_ms} strings={} stmts={}",
            fp.strings.len(),
            fp.stmts.len()
        );
        return;
    }

    let (_ws0, pf0, _) = mem();
    let t_all = Instant::now();
    let t = Instant::now();
    let image = open_img(&dir);
    let open_ms = t.elapsed().as_millis();
    let (_, pf1, _) = mem();

    let (
        mut adapted,
        extra_pool_ms,
        dpriv_extra_pool,
        decode_ms,
        dpriv_decode,
        shell_ms,
        dpriv_shell,
        boot_ms,
        dpriv_boot,
    ) = if mode == "old" {
        let t = Instant::now();
        let prog = image.decoded().expect("decoded");
        let t_dec = t.elapsed().as_millis();
        let (_, pf_dec, _) = mem();
        let t = Instant::now();
        let prog_owned = prog.into_owned();
        let ad = rusera_vm_runtime::AdaptedImage::from_owned_image_program(
            &image,
            prog_owned,
            rusera_vm_runtime::GlobalPlan::default(),
        )
        .expect("from_owned_image_program(old)");
        let t_boot = t.elapsed().as_millis();
        let (_, pf_boot, _) = mem();
        (
            ad,
            0u128,
            0.0,
            t_dec,
            dmib(pf_dec, pf1),
            0u128,
            0.0,
            t_boot,
            dmib(pf_boot, pf_dec),
        )
    } else {
        let t = Instant::now();
        let m = image.mapped_stmt_pool().expect("mapped_stmt_pool");
        let me = image.mapped_expr_pool().expect("mapped_expr_pool");
        let t_pool = t.elapsed().as_millis();
        let pool_heap = m.owned_heap_bytes() + me.owned_heap_bytes();
        let (_, pf_pool, _) = mem();
        let t = Instant::now();
        let prog = image.decoded_lazy_shell_compact().expect("shell");
        assert!(prog.stmts.as_ref().is_none_or(|sp| sp.stmts.is_empty()));
        let t_shell = t.elapsed().as_millis();
        let (_, pf_shell, _) = mem();
        let t = Instant::now();
        let prog_owned = prog.into_owned();
        let ad = rusera_vm_runtime::AdaptedImage::from_shell_owned_with_expr(
            &image,
            prog_owned,
            rusera_vm_runtime::GlobalPlan::default(),
            std::sync::Arc::new(m),
            Some(std::sync::Arc::new(me)),
        )
        .expect("from_shell_owned(new)");
        let t_boot = t.elapsed().as_millis();
        let (_, pf_boot, _) = mem();
        println!(
            "pool_offsets_heap_bytes={pool_heap} ({:.2} MiB)",
            mib_u(pool_heap)        );
        (
            ad,
            t_pool,
            dmib(pf_pool, pf1),
            0u128,
            0.0,
            t_shell,
            dmib(pf_shell, pf_pool),
            t_boot,
            dmib(pf_boot, pf_shell),
        )
    };
    let (ws_boot_end, pf_boot_end, _) = mem();

    let n_funcs = adapted.flat().function_count_u();
    let fis = sample_fis(n_funcs as usize, sample_count, adapted.entry_function_id());
    let t_low = Instant::now();
    let mut ok_cnt = 0u32;
    let mut err_cnt = 0u32;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for fi in &fis {
        let before = adapted.lazy_stats().unwrap_or_default();
        match adapted.ensure_function(*fi) {
            Ok(()) => {
                ok_cnt += 1;
                0u8.hash(&mut hasher);
            }
            Err(e) => {
                err_cnt += 1;
                1u8.hash(&mut hasher);
                format!("{e:?}").hash(&mut hasher);
            }
        }
        let after = adapted.lazy_stats().unwrap_or_default();
        (after.lowered_statements - before.lowered_statements).hash(&mut hasher);
        (after.deferred_gaps - before.deferred_gaps).hash(&mut hasher);
        (after.lowered_functions - before.lowered_functions).hash(&mut hasher);
        (after.failed_functions - before.failed_functions).hash(&mut hasher);
    }
    let lower_sample_ms = t_low.elapsed().as_millis();
    let (ws_end, pf_end, peak_end) = mem();
    let stats = adapted.lazy_stats().unwrap_or_default();

    if mode == "old" {
        println!(
            "RESULT mode=old open_ms={open_ms} full_decode_ms={decode_ms} full_decode_dPriv_mib={dpriv_decode:.1} boot_ms={boot_ms} boot_dPriv_mib={dpriv_boot:.1}"
        );
    } else {
        println!(
            "RESULT mode=new open_ms={open_ms} pool_prep_ms={extra_pool_ms} pool_prep_dPriv_mib={dpriv_extra_pool:.1} shell_decode_ms={shell_ms} shell_decode_dPriv_mib={dpriv_shell:.1} boot_ms={boot_ms} boot_dPriv_mib={dpriv_boot:.1}"
        );
    }
    println!(
        "MEM mode={mode} pre_lower_priv={:.1} MiB end_priv={:.1} MiB pre_lower_ws={:.1} MiB end_ws={:.1} MiB peak_ws={:.1} MiB dPriv_boot_to_sample={:.1} MiB total_dPriv_since_start={:.1} MiB",
        mib_u(pf_boot_end),
        mib_u(pf_end),
        mib_u(ws_boot_end),
        mib_u(ws_end),
        mib_u(peak_end),
        dmib(pf_end, pf_boot_end),
        dmib(pf_end, pf0),
    );
    println!(
        "SAMPLE mode={mode} funcs={} ok={} err={} lowered_stmts={} deferred_gaps={} lower_sample_ms={} hash={:016x} total_wall_ms={}",
        fis.len(),
        ok_cnt,
        err_cnt,
        stats.lowered_statements,
        stats.deferred_gaps,
        lower_sample_ms,
        hasher.finish(),
        t_all.elapsed().as_millis()
    );
}
