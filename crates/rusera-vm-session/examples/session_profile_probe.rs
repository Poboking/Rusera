//! Host 会话性能剖面探针：真实 erbc.v1 标题页 → Choice(0) → 逐函数/逐 opcode 耗时 Top。
//! 用法：cargo run -p rusera-vm-session --example session_profile_probe --release -- <erbc.v1 目录> <游戏根目录>

use std::env;
use std::path::PathBuf;
use std::time::Instant;

use rusera_vm_exec::FlatStmtSource;
use rusera_vm_session::{InputEvent, SessionBootSpec};
use rusera_vm_session::SessionState;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let erbc_dir = PathBuf::from(&args[0]);
    let game_root = PathBuf::from(&args[1]);
    let write_root = env::temp_dir().join("rusera-session-profile-probe-write");
    let _ = std::fs::remove_dir_all(&write_root);
    std::fs::create_dir_all(&write_root).unwrap();

    let spec = SessionBootSpec {
        erbc_dir,
        game_root,
        write_root: Some(write_root),
        max_instructions: 2_000_000,
        client_columns: 100,
        ..Default::default()
    };
    let t = Instant::now();
    let mut booted = spec.open_erbc().expect("open session");
    let mut sess = booted.session;
    println!("OPEN {:.1}ms", t.elapsed().as_secs_f64() * 1000.0);
    if let Some(ls) = sess.kernel().image().lazy_stats() {
        println!("lazy after open: {ls:?}");
    }
    if let Some(lt) = sess.kernel().image().lazy_timing_stats() {
        println!("lazy timing after open: {:.1}ms", lt.total_lower_ns as f64 / 1e6);
    }

    let mut now = 0u64;
    let mut prev = sess.total_executed();
    for i in 0..40 {
        now += 1;
        let t = Instant::now();
        match sess.tick(now) {
            Ok(rep) => {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let exec = sess.total_executed();
                let d = exec - prev;
                prev = exec;
                println!(
                    "title tick#{i} {ms:.1}ms state={:?} wait={:?} delta={d} budget={} seq={}",
                    sess.state(),
                    sess.waiting(),
                    rep.budget_exhausted,
                    sess.console_cursor()
                );
                if matches!(sess.state(), SessionState::WaitInput) {
                    break;
                }
            }
            Err(e) => {
                println!("title tick#{i} ERR {e:?}");
                return;
            }
        }
    }
    if let Some(lt) = sess.kernel().image().lazy_timing_stats() {
        println!("lazy timing after title: {:.1}ms", lt.total_lower_ns as f64 / 1e6);
    }

    let _ = rusera_vm_sql::profile::take();
    // 开启逐语句采样，提交 Choice(0) 并跑完该等待。
    sess.kernel_mut().enable_profile();
    sess.submit_input(InputEvent::Choice(0));
    let prev_exec_before = sess.total_executed();
    for i in 0..20 {
        now += 1;
        let t = Instant::now();
        match sess.tick(now) {
            Ok(rep) => {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let exec = sess.total_executed();
                let d = exec - prev;
                prev = exec;
                println!(
                    "choice tick#{i} {ms:.1}ms state={:?} wait={:?} delta={d} budget={} seq={}",
                    sess.state(),
                    sess.waiting(),
                    rep.budget_exhausted,
                    sess.console_cursor()
                );
                if matches!(sess.state(), SessionState::WaitInput) {
                    break;
                }
            }
            Err(e) => {
                println!("choice tick#{i} ERR {e:?}");
                break;
            }
        }
    }
    let _ = prev_exec_before;
    let (sql_ns, sql_cnt) = rusera_vm_sql::profile::take();
    println!(
        "SQL profile: {:.1}ms in {sql_cnt} calls ({:.1}us/call)",
        sql_ns as f64 / 1e6,
        sql_ns as f64 / 1e3 / sql_cnt.max(1) as f64
    );
    if let Some(lt) = sess.kernel().image().lazy_timing_stats() {
        println!("lazy timing after choice: {:.1}ms", lt.total_lower_ns as f64 / 1e6);
    }
    if let Some(ls) = sess.kernel().image().lazy_stats() {
        println!("lazy after choice: {ls:?}");
    }

    if let Some(p) = sess.kernel_mut().take_profile(true) {
        let total_ns = p.total_ns();
        let total_cnt = p.total_cnt();
        println!(
            "PROFILE total={:.1}ms stmts={} ns/stmt={:.0}",
            total_ns as f64 / 1e6,
            total_cnt,
            total_ns as f64 / total_cnt.max(1) as f64
        );
        let mut fns: Vec<(usize, u64, u64)> = p
            .fn_ns
            .iter()
            .enumerate()
            .map(|(i, &ns)| (i, ns, p.fn_cnt[i]))
            .filter(|x| x.1 > 0)
            .collect();
        fns.sort_by(|a, b| b.1.cmp(&a.1));
        println!("TOP FUNCTIONS (by self dispatch time):");
        for (i, ns, cnt) in fns.into_iter().take(25) {
            let name = sess.kernel().image().func(i as u32).name.clone();
            println!(
                "  {:8.1}ms {:9} stmts {:6.0}ns/stmt  {name}",
                ns as f64 / 1e6,
                cnt,
                ns as f64 / cnt.max(1) as f64
            );
        }
        let mut ops: Vec<(usize, u64, u64)> = p
            .op_ns
            .iter()
            .enumerate()
            .map(|(i, &ns)| (i, ns, p.op_cnt[i]))
            .filter(|x| x.1 > 0)
            .collect();
        ops.sort_by(|a, b| b.1.cmp(&a.1));
        println!("TOP OPCODES (by dispatch time):");
        for (i, ns, cnt) in ops.into_iter().take(25) {
            let name = rusera_vm_tables::opcode(i as u16)
                .map(|o| o.name)
                .unwrap_or("?");
            println!(
                "  {:8.1}ms {:9} stmts {:6.0}ns/stmt  op{i} {name}",
                ns as f64 / 1e6,
                cnt,
                ns as f64 / cnt.max(1) as f64
            );
        }
    }
}
