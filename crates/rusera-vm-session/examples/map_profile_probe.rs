//! Host 会话性能剖面探针：走到动画地图等待态，剖面动画 tick 热点。

use std::env;
use std::path::PathBuf;
use std::time::Instant;

use rusera_vm_exec::FlatStmtSource;
use rusera_vm_input::event::{ElementState, InputEvent as VmInputEvent, KeyEvent};
use rusera_vm_input::keymap::{Modifiers, VirtualKey};
use rusera_vm_session::{InputEvent, SessionBootSpec, SessionState};

fn return_press() -> InputEvent {
    InputEvent::Vm(VmInputEvent::Key(KeyEvent {
        key: VirtualKey::RETURN,
        modifiers: Modifiers::NONE,
        state: ElementState::Pressed,
        text: Vec::new(),
        repeat: false,
    }))
}

fn run_to_wait(sess: &mut rusera_vm_session::Session, now: &mut u64, label: &str) {
    let mut prev = sess.total_executed();
    for i in 0..20 {
        *now += 1;
        let t = Instant::now();
        match sess.tick(*now) {
            Ok(rep) => {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let exec = sess.total_executed();
                let d = exec - prev;
                prev = exec;
                println!(
                    "{label} tick#{i} {ms:.1}ms state={:?} wait={:?} spec={:?} delta={d} budget={}",
                    sess.state(),
                    sess.waiting(),
                    sess.wait_spec(),
                    rep.budget_exhausted
                );
                let lines = sess.console_display_lines();
                let tail: Vec<&String> = lines.iter().rev().take(6).collect();
                println!("  tail: {:?}", tail.into_iter().rev().collect::<Vec<_>>());
                if matches!(sess.state(), SessionState::WaitInput) {
                    break;
                }
            }
            Err(e) => {
                println!("{label} tick#{i} ERR {e:?}");
                break;
            }
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let erbc_dir = PathBuf::from(&args[0]);
    let game_root = PathBuf::from(&args[1]);
    let write_root = env::temp_dir().join("rusera-map-profile-probe-write");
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
    let mut booted = spec.open_erbc().expect("open session");
    let mut sess = booted.session;
    {
        let img = sess.kernel().image();
        for n in [
            "DRAW_COLOREDMAP",
            "GETANIMATIONCHARACTER",
            "GETSEASONALCOLORS",
            "GET_MAP_REPLACEMENT",
            "物件データ",
            "GMF_GETBIT",
            "GETMAP",
            "APPLYCOLOR",
            "APPLYCOLOR_F",
            "GETEFFECTCOND",
        ] {
            if let Some(fid) = img.resolve_function(n) {
                let f = img.func(fid);
                println!(
                    "META {n} fid={fid} entry={} local_int={} local_str={} arg_int={} arg_str={} params={} defaults={} pint={} pstr={} pconst={}",
                    f.entry, f.local_int, f.local_str, f.arg_int, f.arg_str,
                    img.func_params(fid).len(),
                    img.func_param_defaults(fid).len(),
                    img.private_int_init(fid).len(),
                    img.private_str_init(fid).len(),
                    img.private_const_locals(fid).len(),
                );
            }
        }
    }
    let mut now = 0u64;
    run_to_wait(&mut sess, &mut now, "boot");

    let seq: Vec<(&str, InputEvent)> = vec![
        ("start", InputEvent::Choice(0)),
        ("mode", InputEvent::Choice(0)),
        ("patch", InputEvent::Choice(999)),
        ("continue", return_press()),
        ("chara", InputEvent::Choice(9999)),
        ("confirm", InputEvent::Choice(0)),
        ("scenario", InputEvent::Choice(0)),
        ("map", InputEvent::Choice(1)),
    ];
    for (label, ev) in seq {
        sess.submit_input(ev);
        run_to_wait(&mut sess, &mut now, label);
    }

    // 动画等待态：继续推进时钟，统计连续 tick。
    if args.get(2).map(|s| s == "profile").unwrap_or(false) { sess.kernel_mut().enable_profile(); }
    let _ = sess.kernel_mut().take_profile(true);
    rusera_vm_builtins::reset_pure_profile();
    let mut prev = sess.total_executed();
    let mut total_ms = 0.0;
    let mut total_delta = 0u64;
    for i in 0..40 {
        now += 100;
        let t = Instant::now();
        match sess.tick(now) {
            Ok(rep) => {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let exec = sess.total_executed();
                let d = exec - prev;
                prev = exec;
                total_ms += ms;
                total_delta += d;
                println!(
                    "anim#{i} {ms:.1}ms state={:?} wait={:?} delta={d} budget={} cursor={} lines={}",
                    sess.state(),
                    sess.waiting(),
                    rep.budget_exhausted,
                    sess.console_cursor(),
                    sess.console_display_lines().len()
                );
            }
            Err(e) => {
                println!("anim#{i} ERR {e:?}");
                break;
            }
        }
    }
    if total_delta > 0 {
        if let Some(p) = sess.kernel_mut().take_profile(true) {
            let total_ns = p.total_ns();
            let total_cnt = p.total_cnt();
            println!(
                "ANIM PROFILE wall={total_ms:.1}ms stmts={total_cnt} delta_total={total_delta} ns/stmt={:.0}",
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
            println!("TOP FUNCTIONS:");
            for (i, ns, cnt) in fns.into_iter().take(30) {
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
            println!("TOP OPCODES:");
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
    let prof_rows = rusera_vm_builtins::dump_pure_profile();
    if !prof_rows.is_empty() {
        println!("TOP PURE BUILTINS:");
        for (name, ns, cnt) in prof_rows.into_iter().take(25) {
            println!(
                "  {:8.1}ms {:9} calls {:7.0}ns/call  {name}",
                ns as f64 / 1e6,
                cnt,
                ns as f64 / cnt.max(1) as f64
            );
        }
    }
}



