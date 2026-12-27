//! W7-LAZY 计时探针：同一已装载 `ProgramImage` 上分别量
//! `from_image`（lazy，boot 元数据 + 入口函数）与 `from_image_eager`（W6 全量降级）。
//!
//! 用法：
//!   from_image_bench --erbc-dir <dir> [--iters N] [--full]
//! `--full` 额外把 lazy 镜像全部函数逐一 `ensure_function` 降级一遍（真实 12 万函数
//! 的无 panic/失败计数对拍，慢，默认关）。

use std::path::PathBuf;
use std::time::Instant;

use rusera_vm_exec::FlatStmtSource;
use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::AdaptedImage;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(flag(&args, "--erbc-dir").expect("--erbc-dir"));
    let iters: usize = flag(&args, "--iters")
        .map(|v| v.parse().unwrap())
        .unwrap_or(1);
    let full = args.iter().any(|a| a == "--full");

    let t = Instant::now();
    let image = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open ProgramImage");
    println!(
        "erbc-dir={} open_ms={:.1} function_count={} code_len={}",
        dir.display(),
        t.elapsed().as_secs_f64() * 1000.0,
        image.functions().len(),
        image.decoded().expect("decode").code.len()
    );

    for i in 0..iters {
        let t = Instant::now();
        let mut lazy = AdaptedImage::from_image(&image).expect("from_image");
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let st = lazy.lazy_stats().expect("lazy stats");
        println!(
            "lazy from_image iter={i} ms={ms:.1} is_lazy={} stmts={} lowered_functions={} failed_functions={} lowered_statements={} deferred_gaps={}",
            lazy.is_lazy(),
            FlatStmtSource::stmt_count(&lazy),
            st.lowered_functions,
            st.failed_functions,
            st.lowered_statements,
            st.deferred_gaps,
        );
        if full {
            let n = FlatStmtSource::function_count(&lazy);
            let t = Instant::now();
            let mut ok = 0u64;
            let mut errs: Vec<String> = Vec::new();
            for fid in 0..n {
                match lazy.ensure_function(fid) {
                    Ok(()) => ok += 1,
                    Err(pe) if errs.len() < 8 => {
                        errs.push(format!("fn{fid}@{}: {}", pe.erbc_pc, pe.what));
                    }
                    Err(_) => {}
                }
            }
            let sec = t.elapsed().as_secs_f64();
            let st = lazy.lazy_stats().expect("lazy stats");
            println!(
                "lazy full ensure iter={i} sec={sec:.2} ok={ok} lowered_functions={} failed_functions={} lowered_statements={} deferred_gaps={} errs={errs:?}",
                st.lowered_functions, st.failed_functions, st.lowered_statements, st.deferred_gaps,
            );
        }
        drop(lazy);
    }

    for i in 0..iters {
        let t = Instant::now();
        let eager = AdaptedImage::from_image_eager(&image).expect("from_image_eager");
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        println!(
            "eager from_image iter={i} ms={ms:.1} is_lazy={} stmts={} deferred_gaps={}",
            eager.is_lazy(),
            FlatStmtSource::stmt_count(&eager),
            eager.deferred_gaps().len(),
        );
        drop(eager);
    }
}
