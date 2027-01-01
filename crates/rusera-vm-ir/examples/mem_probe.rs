use rusera_vm_ir::program::{self, ExprNode, FormPart};
use rusera_vm_ir::{LoadOptions, ProgramImage};

fn cow_cap(c: &std::borrow::Cow<'_, str>) -> usize {
    match c {
        std::borrow::Cow::Owned(s) => s.capacity(),
        std::borrow::Cow::Borrowed(_) => 0,
    }
}

fn node_bytes(n: &ExprNode) -> usize {
    let base = std::mem::size_of::<ExprNode>();
    let extra = match n {
        ExprNode::StrLiteral { value, .. } => value.capacity(),
        ExprNode::VarRef { name, sub_key, indices, .. } => {
            name.capacity() + sub_key.as_ref().map_or(0, |s| s.capacity()) + indices.capacity() * 4
        }
        ExprNode::KeywordIndexArg { var_name, .. } => var_name.capacity(),
        ExprNode::FuncCall { name, args, .. } => name.capacity() + args.capacity() * 4,
        ExprNode::Unary { op, .. } | ExprNode::UnaryAfter { op, .. } | ExprNode::Binary { op, .. } => {
            op.capacity()
        }
        ExprNode::FormString { parts, .. } => {
            let mut e = parts.capacity() * std::mem::size_of::<FormPart>();
            for p in parts {
                if let FormPart::Text(t) = p {
                    e += t.capacity();
                }
            }
            e
        }
        _ => 0,
    };
    base + extra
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
    let prog = img.decoded_lazy_shell().expect("shell").into_owned();
    println!("size_of ExprNode={}", std::mem::size_of::<ExprNode>());
    println!("size_of Inst={}", std::mem::size_of::<program::Inst>());
    println!("size_of CallArg={}", std::mem::size_of::<program::CallArg<'static>>());
    println!("size_of CallSite={}", std::mem::size_of::<program::CallSite<'static>>());
    println!("size_of FuncInfo={}", std::mem::size_of::<program::FuncInfo<'static>>());
    let strings: usize = prog.strings.iter().map(cow_cap).sum();
    println!(
        "strings n={} cap={} heap={}",
        prog.strings.len(),
        prog.strings.capacity(),
        strings
    );
    println!(
        "constants n={} bytes={}",
        prog.constants.len(),
        prog.constants.capacity() * 8
    );
    if let Some(ep) = &prog.exprs {
        let mut total = 0usize;
        for n in &ep.nodes {
            total += node_bytes(n);
        }
        println!(
            "exprs nodes n={} bytes={} roots n={} bytes={} pool_strings n={}",
            ep.nodes.len(),
            total,
            ep.roots.len(),
            ep.roots.capacity() * 4,
            ep.strings.len()
        );
    }
    if let Some(sp) = &prog.stmts {
        let mut total = 0usize;
        for n in &sp.nodes {
            total += node_bytes(n);
        }
        println!(
            "stmts nodes n={} bytes={} stmts n={} strings n={}",
            sp.nodes.len(),
            total,
            sp.stmts.len(),
            sp.strings.len()
        );
    }
    println!(
        "code n={} bytes={}",
        prog.code.len(),
        prog.code.len() * std::mem::size_of::<program::Inst>()
    );
    println!(
        "lines n={} bytes={}",
        prog.lines.as_ref().map_or(0, |l| l.len()),
        prog.lines.as_ref().map_or(0, |l| l.len() * 4)
    );
    let mut fn_extra = 0usize;
    for f in &prog.functions {
        fn_extra += cow_cap(&f.name)
            + f.labels.capacity() * std::mem::size_of::<(std::borrow::Cow<'static, str>, i32)>();
        for (n, _) in &f.labels {
            fn_extra += cow_cap(n);
        }
        fn_extra += f.param_names.capacity() * std::mem::size_of::<std::borrow::Cow<'static, str>>();
        for p in &f.param_names {
            fn_extra += cow_cap(p);
        }
    }
    println!(
        "functions n={} bytes={}",
        prog.functions.len(),
        prog.functions.capacity() * std::mem::size_of::<program::FuncInfo<'static>>() + fn_extra
    );
    let mut ca_extra = 0usize;
    for s in &prog.call_args {
        ca_extra += s.args.capacity() * std::mem::size_of::<program::CallArg<'static>>();
        for a in &s.args {
            if let Some(n) = &a.name {
                ca_extra += cow_cap(n);
            }
        }
    }
    println!(
        "call_args n={} bytes={}",
        prog.call_args.len(),
        prog.call_args.capacity() * std::mem::size_of::<program::CallSite<'static>>() + ca_extra
    );
    println!(
        "image stats: mapped={} strings={} stmt_count={} block_blocks={}",
        img.stats().mapped_program_bytes,
        img.stats().program_strings_bytes,
        img.stats().stmts,
        img.block_count()
    );
    let mapped = img.mapped_stmt_pool().expect("pool");
    println!("mapped pool owned={}", mapped.owned_heap_bytes());
    let _ = img.meta();
}
