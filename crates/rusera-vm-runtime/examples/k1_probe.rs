//! k1_probe：查看真实 erbc 前若干函数的参数表 / 私有量声明 / 调用点。
//!
//! 用法：k1_probe --erbc-dir <dir> [--funcs 6] [--call-to <fnidx>]

use std::path::PathBuf;

use rusera_vm_ir::{LoadOptions, ProgramImage};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(flag(&args, "--erbc-dir").expect("--erbc-dir"));
    let n: usize = flag(&args, "--funcs")
        .map(|v| v.parse().unwrap())
        .unwrap_or(6);
    let call_to: Option<u32> = flag(&args, "--call-to").map(|v| v.parse().unwrap());
    let image = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open");
    let prog = image.decoded().expect("decode");
    let meta = image.meta();
    for fi in 0..n.min(prog.functions.len()) {
        let f = &prog.functions[fi];
        let im = image.functions().get(fi);
        println!(
            "fn{fi} {} entry_pc={} arity={} slot_count={} prog_params={:?} image_param_count={:?} image_params={:?}",
            f.name,
            f.entry_pc,
            f.arity,
            f.slot_count,
            f.param_names.iter().map(|s| s.as_ref()).collect::<Vec<_>>(),
            im.map(|i| i.param_count()),
            im.map(|i| i.param_names.clone()),
        );
        for d in meta.private_dims.iter().filter(|d| {
            d.function_key == f.name
                || meta.functions.iter().any(|m| {
                    (m.key.as_ref() == d.function_key.as_str()
                        || m.name.as_ref() == d.function_key.as_str())
                        && m.name.as_ref() == f.name.as_ref()
                })
        }) {
            let s = &d.spec;
            println!(
                "   dim {} is_private={} is_ref={} is_static={} is_const={} is_str={} dims={:?}",
                d.name, s.is_private, s.is_ref, s.is_static, s.is_const, s.is_str, s.dims
            );
        }
    }
    if let Some(idx) = call_to {
        let mut total = 0usize;
        for (pc, ins) in prog.code.iter().enumerate() {
            if ins.op == 22 && ins.a == idx as i32 {
                total += 1;
                if total <= 12 {
                    let (ia, ib, ic) = (ins.a, ins.b, ins.c);
                    println!(
                        "callsite pc{pc}: a={} b={} c={} call_args={:?}",
                        ia,
                        ib,
                        ic,
                        prog.call_args
                            .iter()
                            .filter(|c| c.pc == pc as u32)
                            .collect::<Vec<_>>()
                    );
                }
            }
        }
        println!("call to fn{idx} total={total}");
    }
}
