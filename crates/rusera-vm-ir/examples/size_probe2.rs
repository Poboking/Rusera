use rusera_vm_ir::{LoadOptions, ProgramImage};
use std::borrow::Cow;

fn cow_cap(c: &Cow<'_, str>) -> usize {
    match c {
        Cow::Owned(s) => s.capacity(),
        Cow::Borrowed(_) => 0,
    }
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("erbc dir"));
    let img = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open");
    let meta = img.meta();
    let meta_str = |s: &str| s.len();
    let meta_fns: usize = meta.functions.len() * std::mem::size_of_val(&meta.functions[0])
        + meta.functions.iter().map(|f| meta_str(&f.key) + meta_str(&f.name) + meta_str(&f.position)).sum::<usize>();
    let meta_priv: usize = meta.private_dims.len() * std::mem::size_of_val(&meta.private_dims[0])
        + meta.private_dims.iter().map(|d| meta_str(&d.function_key) + meta_str(&d.name)).sum::<usize>();
    let meta_glob: usize = meta.global_dims.len() * std::mem::size_of_val(&meta.global_dims[0])
        + meta.global_dims.iter().map(|d| meta_str(&d.file) + meta_str(&d.raw)).sum::<usize>();
    let meta_pd: usize = meta.param_defaults.iter().map(|(a,b)| a.capacity()+b.capacity()).sum();
    println!(
        "meta funcs={} ({:.1} MiB) private_dims={} ({:.1} MiB) global_dims={} ({:.1} MiB) param_defaults={} ({:.1} MiB) counts={:?}",
        meta.functions.len(), meta_fns as f64/1048576.0,
        meta.private_dims.len(), meta_priv as f64/1048576.0,
        meta.global_dims.len(), meta_glob as f64/1048576.0,
        meta.param_defaults.len(), meta_pd as f64/1048576.0,
        meta.counts,
    );
    let prog = img.decoded_lazy_shell_compact().expect("shell").into_owned();
    println!("size_of Inst={} FuncInfo={} CallArg={} CallSite={} ExprNode={}",
        std::mem::size_of::<rusera_vm_ir::program::Inst>(),
        std::mem::size_of::<rusera_vm_ir::program::FuncInfo<'static>>(),
        std::mem::size_of::<rusera_vm_ir::program::CallArg<'static>>(),
        std::mem::size_of::<rusera_vm_ir::program::CallSite<'static>>(),
        std::mem::size_of::<rusera_vm_ir::program::ExprNode>());
    let strings: usize = prog.strings.iter().map(cow_cap).sum();
    println!("strings n={} cap={} heap={} ({:.1} MiB)", prog.strings.len(), prog.strings.capacity(), strings, strings as f64/1048576.0);
    println!("constants n={} bytes={:.1} MiB", prog.constants.len(), prog.constants.capacity() as f64*8.0/1048576.0);
    println!("code n={} bytes={:.1} MiB", prog.code.len(), prog.code.len() as f64*std::mem::size_of::<rusera_vm_ir::program::Inst>() as f64/1048576.0);
    println!("lines n={} bytes={:.1} MiB", prog.lines.as_ref().map_or(0, |l| l.len()), prog.lines.as_ref().map_or(0, |l| l.len()) as f64*4.0/1048576.0);
    let mut fn_extra = 0usize;
    let mut label_count = 0usize;
    let mut param_count = 0usize;
    for f in &prog.functions {
        fn_extra += cow_cap(&f.name)
            + f.labels.capacity() * std::mem::size_of::<(Cow<'static, str>, i32)>();
        label_count += f.labels.len();
        for (n, _) in &f.labels { fn_extra += cow_cap(n); }
        fn_extra += f.param_names.capacity() * std::mem::size_of::<Cow<'static, str>>();
        param_count += f.param_names.len();
        for p in &f.param_names { fn_extra += cow_cap(p); }
    }
    println!("functions n={} labels={} params={} bytes={:.1} MiB", prog.functions.len(), label_count, param_count,
        (prog.functions.capacity() * std::mem::size_of::<rusera_vm_ir::program::FuncInfo<'static>>() + fn_extra) as f64/1048576.0);
    let mut ca_extra = 0usize;
    let mut arg_count = 0usize;
    for s in &prog.call_args {
        ca_extra += s.args.capacity() * std::mem::size_of::<rusera_vm_ir::program::CallArg<'static>>();
        arg_count += s.args.len();
        for a in &s.args { if let Some(n) = &a.name { ca_extra += cow_cap(n); } }
    }
    println!("call_args n={} args={} bytes={:.1} MiB", prog.call_args.len(), arg_count,
        (prog.call_args.capacity() * std::mem::size_of::<rusera_vm_ir::program::CallSite<'static>>() + ca_extra) as f64/1048576.0);
    if let Some(ep) = &prog.exprs {
        println!("exprs roots={} nodes={} strings={} root_bytes={:.1} MiB", ep.roots.len(), ep.nodes.len(), ep.strings.len(), ep.roots.capacity() as f64*4.0/1048576.0);
    }
    if let Some(sp) = &prog.stmts {
        println!("stmts n={} nodes={} strings={} stmts_bytes={:.1} MiB", sp.stmts.len(), sp.nodes.len(), sp.strings.len(), sp.stmts.capacity() as f64 * std::mem::size_of::<rusera_vm_ir::program::Stmt>() as f64/1048576.0);
    }
    let mapped = img.mapped_stmt_pool().expect("pool");
    let mapped_expr = img.mapped_expr_pool().expect("epool");
    println!("mapped stmt pool owned={:.2} MiB expr owned={:.2} MiB", mapped.owned_heap_bytes() as f64/1048576.0, mapped_expr.owned_heap_bytes() as f64/1048576.0);
    println!("raw_len={} stats={:?}", img.raw_bytes().len(), img.stats());
}
