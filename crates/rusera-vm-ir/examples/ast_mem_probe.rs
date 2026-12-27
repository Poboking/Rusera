use std::mem::size_of;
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

#[link(name = "psapi")]
extern "system" {
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn GetProcessMemoryInfo(h: *mut core::ffi::c_void, counters: *mut ProcessMemoryCounters, cb: u32) -> i32;
}

fn mem() -> (usize, usize) {
    unsafe {
        let mut c = ProcessMemoryCounters::default();
        c.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        (c.working_set_size, c.pagefile_usage)
    }
}

fn expr_node_heap(n: &rusera_vm_ir::program::ExprNode) -> usize {
    use rusera_vm_ir::program::ExprNode as E;
    match n {
        E::StrLiteral { value, .. } => value.capacity(),
        E::VarRef { name, sub_key, .. } => name.capacity() + sub_key.as_ref().map_or(0, |s| s.capacity()),
        E::KeywordIndexArg { var_name, .. } => var_name.capacity(),
        E::FuncCall { name, args, .. } => name.capacity() + args.capacity() * 4,
        E::Unary { op, .. } | E::UnaryAfter { op, .. } => op.capacity(),
        E::Binary { op, .. } => op.capacity(),
        E::FormString { parts, .. } => parts.capacity() * size_of::<rusera_vm_ir::program::FormPart>(),
        _ => 0,
    }
}

fn main() {
    let dir = std::env::args().nth(1).expect("usage: ast_mem_probe <erbc_dir>");
    let dir = std::path::Path::new(&dir);
    let (ws0, pf0) = mem();
    println!("sizes: ExprNode={} Stmt={} StmtBody={} Arg={} FuncInfo={} Inst={}",
        size_of::<rusera_vm_ir::program::ExprNode>(),
        size_of::<rusera_vm_ir::program::Stmt>(),
        size_of::<rusera_vm_ir::program::StmtBody>(),
        size_of::<rusera_vm_ir::program::Arg>(),
        size_of::<rusera_vm_ir::program::FuncInfo<'_>>(),
        size_of::<rusera_vm_ir::program::Inst>(),
    );
    let t = Instant::now();
    let img = rusera_vm_ir::ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &Default::default(),
    ).expect("open");
    let t_open = t.elapsed().as_millis();
    let (ws1, pf1) = mem();
    println!("open: {t_open} ms | dWS={:+} MiB dPriv={:+} MiB", (ws1 as isize - ws0 as isize) / 1048576, (pf1 as isize - pf0 as isize) / 1048576);

    let t = Instant::now();
    let prog = img.decoded().expect("decoded");
    let t_dec = t.elapsed().as_millis();
    let (ws2, pf2) = mem();
    let ep = prog.exprs.as_ref().unwrap();
    let sp = prog.stmts.as_ref().unwrap();
    let mut ep_node_str = 0usize;
    for n in &ep.nodes { ep_node_str += expr_node_heap(n); }
    let mut sp_node_str = 0usize;
    for n in &sp.nodes { sp_node_str += expr_node_heap(n); }
    let ep_tbl: usize = ep.strings.iter().map(|s| s.capacity()).sum();
    let sp_tbl: usize = sp.strings.iter().map(|s| s.capacity()).sum();
    println!("decoded: {t_dec} ms | dWS={:+} MiB dPriv={:+} MiB", (ws2 as isize - ws1 as isize) / 1048576, (pf2 as isize - pf1 as isize) / 1048576);
    println!("  epool: nodes={} ({} MiB vec) strtab={} ({} MiB vec + {} MiB heap) node_string_bytes={} MiB",
        ep.nodes.len(), ep.nodes.len() * size_of::<rusera_vm_ir::program::ExprNode>() / 1048576,
        ep.strings.len(), ep.strings.len() * 24 / 1048576, ep_tbl / 1048576, ep_node_str / 1048576);
    println!("  spool: stmts={} ({} MiB vec) nodes={} ({} MiB vec) strtab={} ({} MiB vec + {} MiB heap) node_string_bytes={} MiB",
        sp.stmts.len(), sp.stmts.len() * size_of::<rusera_vm_ir::program::Stmt>() / 1048576,
        sp.nodes.len(), sp.nodes.len() * size_of::<rusera_vm_ir::program::ExprNode>() / 1048576,
        sp.strings.len(), sp.strings.len() * 24 / 1048576, sp_tbl / 1048576, sp_node_str / 1048576);

    let t = Instant::now();
    let owned = prog.into_owned();
    let t_own = t.elapsed().as_millis();
    let (ws3, pf3) = mem();
    println!("into_owned: {t_own} ms | dWS={:+} MiB dPriv={:+} MiB", (ws3 as isize - ws2 as isize) / 1048576, (pf3 as isize - pf2 as isize) / 1048576);
    drop(owned);
    drop(img);
    let (ws4, pf4) = mem();
    println!("after drop: WS={} MiB Priv={} MiB (base WS={} Priv={})", ws4/1048576, pf4/1048576, ws0/1048576, pf0/1048576);
}