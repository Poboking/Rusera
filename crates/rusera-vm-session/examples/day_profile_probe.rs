//! 宿主存档剖面探针：读 save1000 后直接调用指定脚本函数两次并打印逐函数/逐 opcode 热点。
//! 用法：cargo run --release -p rusera-vm-session --example day_profile_probe -- <erbc目录> <游戏根> <函数名> [save路径]

use std::env;
use std::path::PathBuf;
use std::time::Instant;

use rusera_vm_exec::FlatStmtSource;
use rusera_vm_save::fs_port::FsSavePort;
use rusera_vm_save::GameBaseData;
use rusera_vm_session::{SessionBootSpec, SessionCommand, SessionSaveBinding, SessionState};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let erbc_dir = PathBuf::from(&args[0]);
    let game_root = PathBuf::from(&args[1]);
    let target_fn = args.get(2).cloned().unwrap_or_else(|| "INFO_GO_NEXTDAY".to_string());
    let save_src = PathBuf::from(
        args.get(3)
            .cloned()
            .unwrap_or_else(|| r"C:\DSH\save1000.sav".to_string()),
    );
    let write_root = env::temp_dir().join("rusera-day-profile-probe-write");
    let _ = std::fs::remove_dir_all(&write_root);
    std::fs::create_dir_all(&write_root).unwrap();
    std::fs::copy(&save_src, write_root.join("save1000.sav")).expect("copy save1000.sav");

    let spec = SessionBootSpec {
        erbc_dir,
        game_root,
        write_root: Some(write_root.clone()),
        max_instructions: 200_000_000,
        client_columns: 199,
        title_load_slot: 1000,
        ..Default::default()
    };
    let t = Instant::now();
    let booted = spec.open_erbc().expect("open session");
    let mut sess = booted.session;
    println!("OPEN {:.1}ms", t.elapsed().as_secs_f64() * 1000.0);
    let mut now = 0u64;
    for _ in 0..60 {
        now += 1;
        match sess.tick(now) {
            Ok(_) => {
                if matches!(sess.state(), SessionState::WaitInput) {
                    break;
                }
            }
            Err(e) => {
                println!("title ERR {e}");
                return;
            }
        }
    }
    if let Some(needle) = target_fn.strip_prefix("grep:") {
        let needle_upper = needle.to_ascii_uppercase();
        let n = sess.kernel().image().function_count();
        for i in 0..n {
            let name = &sess.kernel().image().func(i).name;
            if name.to_ascii_uppercase().contains(&needle_upper) {
                println!("FUNC {i} {name}");
            }
        }
        return;
    }

    let mut port = FsSavePort::new(write_root.clone());
    let game_base = GameBaseData {
        game_code: 7153,
        version: 0,
        allow_version: 12,
        version_defined: Some(false),
    };
    for run in 1..=2 {
        let cmd = SessionCommand::LoadFromSlotWithTextOptions {
            slot: 1000,
            port: &mut port,
            game_base: game_base.clone(),
            text_read_options: Some(SessionSaveBinding::pc4981_float9_read_options()),
        };
        let t_load = Instant::now();
        if let Err(e) = sess.handle_command(cmd) {
            println!("LOAD ERR {e}");
            return;
        }
        if let Some(lt) = sess.kernel().image().lazy_timing_stats() {
            println!(
                "LOAD{run} {:.1}ms lower={} funcs lower_total={:.1}ms [stmt_dec={:.1} stmt_arena={:.1} expr_arena={:.1} prepare={:.1} emit={:.1}]",
                t_load.elapsed().as_secs_f64() * 1000.0,
                sess.kernel().image().lazy_stats().map(|s| s.lowered_functions).unwrap_or(0),
                lt.total_lower_ns as f64 / 1e6,
                lt.stmt_decode_ns as f64 / 1e6,
                lt.stmt_arena_ns as f64 / 1e6,
                lt.expr_arena_ns as f64 / 1e6,
                lt.prepare_ns as f64 / 1e6,
                lt.emit_ns as f64 / 1e6
            );
        } else {
            println!("LOAD{run} {:.1}ms eager", t_load.elapsed().as_secs_f64() * 1000.0);
        }
        let _ = sess.kernel_mut().take_profile(true);
        sess.kernel_mut().reset_call_state();
        sess.kernel_mut().enable_profile();
        let t = Instant::now();
        let outcome = sess.kernel_mut().call_function(&target_fn, 500_000_000, now + 1);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        match &outcome {
            Ok(o) => println!("RUN{run} CALL {target_fn} {ms:.1}ms outcome={o:?}"),
            Err(e) => println!("RUN{run} CALL {target_fn} {ms:.1}ms ERR {e}"),
        }
        if let Some(p) = sess.kernel_mut().take_profile(true) {
            let total_ns = p.total_ns();
            let total_cnt = p.total_cnt();
            println!(
                "RUN{run} PROFILE total={:.1}ms stmts={} ns/stmt={:.0}",
                total_ns as f64 / 1e6,
                total_cnt,
                total_ns as f64 / total_cnt.max(1) as f64
            );
            let image = sess.kernel().image();
            let mut fns: Vec<(usize, u64, u64)> = p
                .fn_ns
                .iter()
                .enumerate()
                .map(|(i, &ns)| (i, ns, p.fn_cnt[i]))
                .filter(|x| x.1 > 0)
                .collect();
            fns.sort_by(|a, b| b.1.cmp(&a.1));
            println!("TOP FUNCTIONS:");
            for (i, ns, cnt) in fns.into_iter().take(22) {
                println!(
                    "  {:8.1}ms {:9} {:6.0}ns/op {:.2}%  {}",
                    ns as f64 / 1e6,
                    cnt,
                    ns as f64 / cnt.max(1) as f64,
                    ns as f64 * 100.0 / total_ns.max(1) as f64,
                    image.func(i as u32).name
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
            println!("TOP OPCODES:");
            for (i, ns, cnt) in ops.into_iter().take(12) {
                let name = rusera_vm_tables::opcode(i as u16)
                    .map(|o| o.name)
                    .unwrap_or("?");
                println!(
                    "  {:8.1}ms {:9} {:6.0}ns/op {:.2}%  op{i} {name}",
                    ns as f64 / 1e6,
                    cnt,
                    ns as f64 / cnt.max(1) as f64,
                    ns as f64 * 100.0 / total_ns.max(1) as f64
                );
            }
        }
    }
}
