//! m1_coverage：真实 erbc 静态覆盖探针。
//!
//! 用法：m1_coverage --erbc-dir <dir> [--entry-only] [--top N] [--show N]
//!                  [--entry-gaps] [--eager] [--run] [--budget N]
//! 输出：入口函数前若干条指令/语句、指令 opcode 频率、语句名频率、
//! W16-L2 lazy 全函数 prepare 后的 `AdaptedImage::deferred_gaps()` 统计
//! （数量 / 按原因 top / entry gaps / 从入口静态可达 gap 排序）。
//!
//! 口径：
//! - 默认走 lazy 路径（`AdaptedImage::from_image`）：boot 只降入口函数，随后逐函数
//!   `ensure_function`；单函数硬降级失败被缓存并计入 `prepare failures`，不中断其余函数，
//!   因此全量 deferred gaps 可达。旧 eager 路径（`from_image_eager`）在首个硬 gap
//!   （如 `invalid at pc ...: expression node ... out of range`）即 Err，deferred 统计
//!   不可达；仅在显式 `--eager` 时复跑对照。
//! - 「reachable」是静态调用图近似：扫描各已降级函数窗口内的 `Site::Call/CallTyped`
//!   直接被调函数，从入口 BFS；`CallByName` 运行期按名解析，不进静态图（只在报告里注明）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use rusera_vm_exec::{ExecConfig, FlatStmtSource, GapNeutral, KernelExec, Site};
use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::{AdaptedImage, DeferredGap};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn op_name(op: i32) -> &'static str {
    rusera_vm_tables::OPCODES
        .get(op as usize)
        .map(|r| r.name)
        .unwrap_or("?")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(flag(&args, "--erbc-dir").expect("--erbc-dir"));
    let top: usize = flag(&args, "--top")
        .map(|v| v.parse().unwrap())
        .unwrap_or(40);
    let show: usize = flag(&args, "--show")
        .map(|v| v.parse().unwrap())
        .unwrap_or(40);
    let entry_only = args.iter().any(|a| a == "--entry-only");
    let run = args.iter().any(|a| a == "--run");
    let entry_gaps_all = args.iter().any(|a| a == "--entry-gaps");
    let eager = args.iter().any(|a| a == "--eager");
    let budget: u64 = flag(&args, "--budget")
        .map(|v| v.parse().unwrap())
        .unwrap_or(50_000_000);

    let image = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open");
    let prog = image.decoded().expect("decode");
    let stmts = prog.stmts.as_ref().expect("stmts");
    let _strings = &prog.strings;
    let sstrings = &stmts.strings;

    let stmt_name = |idx: i32| -> String {
        let s = &stmts.stmts[idx as usize];
        sstrings.get(s.code as usize).cloned().unwrap_or("?".into())
    };

    let entry = prog.entry_function as usize;
    let f = &prog.functions[entry];
    let start = f.entry_pc as usize;
    let end = if entry + 1 < prog.functions.len() {
        prog.functions[entry + 1].entry_pc as usize
    } else {
        prog.code.len()
    };
    println!(
        "entry function {entry} name={} range={start}..{end} len={}",
        f.name,
        end - start
    );
    println!("--- entry first {show} instructions ---");
    for pc in start..(start + show).min(end) {
        let ins = &prog.code[pc];
        let (iop, ia, ib, ic) = (ins.op, ins.a, ins.b, ins.c);
        let desc = if (29..=197).contains(&iop) {
            format!(
                "{} [stmt#{} tag={}]",
                stmt_name(ia),
                ia,
                stmts.stmts[ia as usize].tag
            )
        } else {
            op_name(iop).to_string()
        };
        println!("pc{pc}: a={} b={} c={} -> {}", ia, ib, ic, desc);
    }

    // W18-L4 诊断：`--dump-pc N` 打印指令+语句体/参数；`--find-var A,B` 扫两表达式池定位 VarRef 行列。
    if let Some(pc_s) = flag(&args, "--dump-pc") {
        let pc: usize = pc_s.parse().expect("--dump-pc");
        let ins = &prog.code[pc];
        let (dop, da, db, dc) = (ins.op, ins.a, ins.b, ins.c);
        println!(
            "DUMP pc={pc} a={} b={} c={} op={}({})",
            da,
            db,
            dc,
            dop,
            op_name(dop)
        );
        // 定位 pc 所属函数（entry_pc 升序，end=下一函数 entry）。
        let mut owner = None;
        for (fi, f) in prog.functions.iter().enumerate() {
            let next = prog
                .functions
                .get(fi + 1)
                .map(|n| n.entry_pc)
                .unwrap_or(i32::MAX);
            if pc as i32 >= f.entry_pc && (pc as i32) < next {
                owner = Some((fi, f.name.as_ref(), f.entry_pc));
                break;
            }
        }
        println!("  owner_fn={owner:?}");
        if (29..=197).contains(&dop) {
            let si = da as usize;
            let st = &stmts.stmts[si];
            println!(
                "  stmt[{si}] tag={} line={} raw={} code={} name={}",
                st.tag,
                st.line,
                st.raw,
                st.code,
                stmt_name(da)
            );
            println!("  body={:?}", st.body);
            println!("  arg={:?}", st.arg);
            if let rusera_vm_ir::program::StmtBody::One(ei) = &st.body {
                if let Some(n) = stmts.nodes.get(*ei as usize) {
                    println!("  body_expr[{ei}]={n:?}");
                }
            }
        }
    }
    if let Some(names) = flag(&args, "--find-var") {
        for name in names.split(',') {
            let mut hits = 0u32;
            let mut scan = |pool: &[rusera_vm_ir::program::ExprNode], label: &str| {
                for (i, n) in pool.iter().enumerate() {
                    if let rusera_vm_ir::program::ExprNode::VarRef {
                        name: vn,
                        line,
                        col,
                        operand_type,
                        indices,
                        sub_key,
                        ..
                    } = n
                    {
                        if vn == name {
                            println!(
                                "FIND {name} in {label} node={i} line={line} col={col} ot={operand_type} sub={sub_key:?} idx={indices:?}"
                            );
                            hits += 1;
                        }
                    }
                }
            };
            if let Some(e) = &prog.exprs {
                scan(&e.nodes, "expr");
            }
            scan(&stmts.nodes, "stmt");
            println!("FIND {name} total={hits}");
        }
    }

    let mut opcount: BTreeMap<String, u64> = BTreeMap::new();
    let mut stmtcount: BTreeMap<String, u64> = BTreeMap::new();
    let mut total = 0u64;
    let scan_range = if entry_only {
        start..end
    } else {
        0..prog.code.len()
    };
    for pc in scan_range {
        let ins = &prog.code[pc];
        let (iop, ia) = (ins.op, ins.a);
        total += 1;
        if (29..=197).contains(&iop) {
            let name = stmt_name(ia);
            *opcount.entry(format!("STMT:{name}")).or_default() += 1;
            *stmtcount.entry(name).or_default() += 1;
        } else {
            *opcount.entry(op_name(iop).to_string()).or_default() += 1;
        }
    }
    println!("--- total instructions {total} ---");
    let mut v: Vec<_> = opcount.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    println!("--- top opcodes ---");
    for (k, c) in v.into_iter().take(top) {
        println!("{c:>10}  {k}");
    }
    let mut v: Vec<_> = stmtcount.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    println!("--- top statement names ---");
    for (k, c) in v.into_iter().take(top) {
        println!("{c:>10}  {k}");
    }

    if !eager {
        run_lazy(&image, start, end, top, show, entry_gaps_all, run, budget);
    }
    if eager {
        run_eager(&image, start, end, top, show, run, budget);
    }
}

/// W16-L2：lazy boot + 全函数 prepare + deferred gaps 统计。
#[allow(clippy::too_many_arguments)]
fn run_lazy(
    image: &ProgramImage,
    start: usize,
    end: usize,
    top: usize,
    show: usize,
    entry_gaps_all: bool,
    run: bool,
    budget: u64,
) {
    println!();
    println!("=== W16-L2 lazy prepare (AdaptedImage::from_image) ===");
    let mut adapted = match AdaptedImage::from_image(image) {
        Ok(a) => a,
        Err(e) => {
            println!("lazy boot failed: {e}");
            return;
        }
    };
    let fn_total = adapted.flat().function_count_u() as usize;
    let entry_id = adapted.entry_function_id();
    let entry_name = adapted.entry_function_name().to_string();
    println!(
        "lazy boot OK: entry_id={entry_id} name={entry_name} is_lazy={}",
        adapted.is_lazy()
    );

    // 逐函数 prepare：单函数失败缓存并重放错误，不中断其余函数（与 exec 运行期钩子同口径）。
    let mut prepared = 0u32;
    let mut failed = 0u32;
    let mut failures: Vec<(u32, u32, String)> = Vec::new();
    for id in 0..fn_total as u32 {
        match adapted.ensure_function(id) {
            Ok(()) => prepared += 1,
            Err(e) => {
                failed += 1;
                failures.push((id, e.erbc_pc, e.what));
            }
        }
    }
    let stats = adapted.lazy_stats();
    let timing = adapted.lazy_timing_stats().unwrap_or_default();
    println!("prepare functions: total={fn_total} prepared={prepared} failed={failed}");
    if let Some(s) = stats {
        println!(
            "lazy_stats: lowered_functions={} failed_functions={} lowered_statements={} \
             deferred_gaps={} total_lower_ns={}",
            s.lowered_functions,
            s.failed_functions,
            s.lowered_statements,
            s.deferred_gaps,
            timing.total_lower_ns
        );
    }
    if !failures.is_empty() {
        println!("--- prepare failures (first {show}) ---");
        for (id, pc, what) in failures.iter().take(show) {
            println!("fn_id={id} erbc_pc={pc} {what}");
        }
    }

    // 已发布函数窗口（prepare 顺序 = fn id 顺序，窗口按 stmt 起点递增）。
    let mut windows: Vec<(u32, u32, u32)> = Vec::new();
    for id in 0..fn_total as u32 {
        if let Some((e, en)) = adapted.flat().func_window(id) {
            windows.push((e, en, id));
        }
    }
    let owner_fn = |stmt: u32| -> Option<u32> {
        let idx = windows.partition_point(|(e, _, _)| *e <= stmt);
        windows.get(idx.checked_sub(1)?).and_then(
            |(_e, en, id)| {
                if stmt < *en {
                    Some(*id)
                } else {
                    None
                }
            },
        )
    };
    let fn_name = |id: u32| -> String { adapted.func(id).name.clone() };

    let mut gaps: Vec<DeferredGap> = adapted.deferred_gaps().to_vec();
    gaps.sort_by_key(|g| (g.pc, g.stmt));
    println!("deferred gaps: {}", gaps.len());

    // W17-L4：中性结果分类直方图（continue-on-gap 记账元数据；纯增量观测，不改变总数/top）。
    let mut n_stmt = 0u64;
    let mut n_expr = 0u64;
    let mut n_call = 0u64;
    for g in &gaps {
        match adapted.gap_class(g.stmt).unwrap_or(GapNeutral::Statement) {
            GapNeutral::Statement => n_stmt += 1,
            GapNeutral::ExprResult => n_expr += 1,
            GapNeutral::CallReturn => n_call += 1,
        }
    }
    println!("gap neutral: statement={n_stmt} expr_result={n_expr} call_return={n_call}");

    // 按原因聚合（原因原文可能含动态 pc，截断 110 字符保持 top 可读）。
    let mut by_reason: BTreeMap<String, (u64, u32, Option<u32>)> = BTreeMap::new();
    for g in &gaps {
        let key: String = g.what.chars().take(110).collect();
        let owner = owner_fn(g.stmt);
        let e = by_reason.entry(key).or_insert((0, g.pc, owner));
        e.0 += 1;
        if g.pc < e.1 {
            e.1 = g.pc;
            e.2 = owner;
        }
    }
    let mut v: Vec<_> = by_reason.into_iter().collect();
    v.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
    println!("--- top gap reasons (top {top}) ---");
    for (k, (c, pc, owner)) in v.into_iter().take(top) {
        match owner {
            Some(id) => println!("{c:>10}  [first pc={pc} fn={id}:{}] {k}", fn_name(id)),
            None => println!("{c:>10}  [first pc={pc}] {k}"),
        }
    }

    // entry gaps：erbc 入口函数 pc 区间内的 gap。
    let mut entry_gaps: Vec<&DeferredGap> = gaps
        .iter()
        .filter(|g| (g.pc as usize) >= start && (g.pc as usize) < end)
        .collect();
    entry_gaps.sort_by_key(|g| g.pc);
    println!("--- entry gaps ({}) ---", entry_gaps.len());
    let entry_show = if entry_gaps_all {
        entry_gaps.len()
    } else {
        show
    };
    for g in entry_gaps.iter().take(entry_show) {
        let owner = owner_fn(g.stmt)
            .map(|id| format!(" fn={}:{}", id, fn_name(id)))
            .unwrap_or_default();
        println!("pc={} stmt={}{} {}", g.pc, g.stmt, owner, g.what);
    }
    if !entry_gaps_all && entry_gaps.len() > show {
        println!(
            "… {} more entry gaps (pass --entry-gaps to list all)",
            entry_gaps.len() - show
        );
    }

    // 静态调用图：扫描已降级窗口内的直接调用（Call/CallTyped），从入口 BFS。
    let mut edges: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (e, en, id) in &windows {
        let mut callees = Vec::new();
        for stmt in *e..*en {
            match adapted.site(stmt) {
                Site::Call { callee, .. } | Site::CallTyped { callee, .. } => callees.push(callee),
                _ => {}
            }
        }
        edges.insert(*id, callees);
    }
    let mut reachable = BTreeSet::new();
    let mut queue = vec![entry_id];
    while let Some(id) = queue.pop() {
        if reachable.insert(id) {
            if let Some(cs) = edges.get(&id) {
                queue.extend(cs.iter().copied());
            }
        }
    }
    let mut reachable_gaps: Vec<&DeferredGap> = gaps
        .iter()
        .filter(|g| {
            owner_fn(g.stmt)
                .map(|id| reachable.contains(&id))
                .unwrap_or(false)
        })
        .collect();
    reachable_gaps.sort_by_key(|g| (g.pc, g.stmt));
    let unreachable_count = gaps.len() - reachable_gaps.len();
    println!(
        "--- reachable gaps from entry ({} functions reachable; {} gaps, sorted by pc) ---",
        reachable.len(),
        reachable_gaps.len()
    );
    for g in reachable_gaps.iter().take(show) {
        let owner = owner_fn(g.stmt)
            .map(|id| format!(" fn={}:{}", id, fn_name(id)))
            .unwrap_or_default();
        println!("pc={} stmt={}{} {}", g.pc, g.stmt, owner, g.what);
    }
    if reachable_gaps.len() > show {
        println!(
            "… {} more reachable gaps (pass --show N to expand)",
            reachable_gaps.len() - show
        );
    }
    println!(
        "unreachable/ownerless gaps: {unreachable_count} (CallByName 运行期按名解析不进静态图)"
    );

    if run {
        let entry = adapted.entry_function_name().to_string();
        let mut kernel = KernelExec::new(adapted, ExecConfig::default());
        let res = rusera_vm_runtime::run_entry(&mut kernel, &entry, budget, 1_000_000);
        let events = rusera_vm_runtime::console_event_lines(&kernel.console_delta(0));
        println!("--- run outcome ---");
        match res {
            Ok((ret, steps)) => println!("returned ret={ret} steps={steps}"),
            Err(e) => println!("ERROR: {e:?}\nDISPLAY: {e}"),
        }
        let st = kernel.stats();
        println!(
            "run stats: statements={} calls={} returns={} callforms={} prints={} errors={} aborts={} call_depth={} console_bytes={}",
            st.statements, st.calls, st.returns, st.callforms, st.prints, st.errors,
            st.aborts, kernel.call_depth(), st.console_bytes,
        );
        println!("console events: {}", events.len());
        for l in events.iter().take(show) {
            println!("OUT| {l}");
        }
        for l in events
            .iter()
            .rev()
            .take(show.min(20))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            println!("TAIL| {l}");
        }
    }
}

/// W15 旧口径：eager 全量降级；首个硬 gap 即 Err（保留供 `--eager` 对照）。
#[allow(clippy::too_many_arguments)]
fn run_eager(
    image: &ProgramImage,
    start: usize,
    end: usize,
    top: usize,
    show: usize,
    run: bool,
    budget: u64,
) {
    println!();
    println!("=== W15 eager prepare (AdaptedImage::from_image_eager) ===");
    match AdaptedImage::from_image_eager(image) {
        Ok(a) => {
            use rusera_vm_exec::{ExecConfig, FlatStmtSource, KernelExec};
            println!("lower_program OK statements={}", a.stmt_count());
            let gaps = a.deferred_gaps();
            println!("deferred gaps: {}", gaps.len());
            {
                let n = a.stmt_count();
                let mut bad = 0u64;
                let mut first_bad: Vec<u32> = Vec::new();
                let mut hist = [0u64; 256];
                for i in 0..n {
                    let op = FlatStmtSource::op(&a, i);
                    hist[op as usize] += 1;
                    if op as usize >= 250 {
                        bad += 1;
                        if first_bad.len() < 8 {
                            first_bad.push(i);
                        }
                    }
                }
                println!("flat stmts={n} op>=250 count={bad} first={first_bad:?}");
                print!("head ops:");
                for i in 0..16.min(n) {
                    print!(" {}", FlatStmtSource::op(&a, i));
                }
                println!();
                print!("head sites:");
                for i in 0..16.min(n) {
                    print!(" {:?}", FlatStmtSource::site(&a, i));
                }
                println!();
                println!(
                    "entry stmt idx for entry func name={}",
                    a.entry_function_name()
                );
            }
            let mut by_reason: BTreeMap<String, (u64, u32)> = BTreeMap::new();
            for g in gaps {
                let key: String = g.what.chars().take(110).collect();
                let e = by_reason.entry(key).or_insert((0, g.pc));
                e.0 += 1;
            }
            let mut v: Vec<_> = by_reason.into_iter().collect();
            v.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
            for (k, (c, pc)) in v.into_iter().take(top) {
                println!("{c:>10}  [first pc={pc}] {k}");
            }
            let mut eg: Vec<_> = gaps
                .iter()
                .filter(|g| (g.pc as usize) >= start && (g.pc as usize) < end)
                .collect();
            eg.sort_by_key(|g| g.pc);
            println!("--- entry gaps ({}) ---", eg.len());
            for g in eg.iter().take(show) {
                println!("pc={} stmt={} {}", g.pc, g.stmt, g.what);
            }
            if run {
                let entry = a.entry_function_name().to_string();
                let mut kernel = KernelExec::new(a, ExecConfig::default());
                let res = rusera_vm_runtime::run_entry(&mut kernel, &entry, budget, 1_000_000);
                let events = rusera_vm_runtime::console_event_lines(&kernel.console_delta(0));
                println!("--- run outcome ---");
                match res {
                    Ok((ret, steps)) => println!("returned ret={ret} steps={steps}"),
                    Err(e) => println!("ERROR: {e:?}\nDISPLAY: {e}"),
                }
                let st = kernel.stats();
                println!(
                    "run stats: statements={} calls={} returns={} callforms={} prints={} errors={} aborts={} call_depth={} console_bytes={}",
                    st.statements, st.calls, st.returns, st.callforms, st.prints, st.errors,
                    st.aborts, kernel.call_depth(), st.console_bytes,
                );
                println!("console events: {}", events.len());
                for l in events.iter().take(show) {
                    println!("OUT| {l}");
                }
                for l in events
                    .iter()
                    .rev()
                    .take(show.min(20))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    println!("TAIL| {l}");
                }
            }
        }
        Err(e) => println!("lower_program first gap: {e}"),
    }
}
