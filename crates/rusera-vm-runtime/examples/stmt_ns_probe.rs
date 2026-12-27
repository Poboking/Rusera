//! 单语句纳秒探针：把 exec 热循环拆成「空语句 / 全局赋值 / global=const+const /
//! 局部赋值 / 局部读-写 / 全局读→局部写」六档，各档同构 N 条语句，测 ns/stmt。
//!
//! 用途：给 `rall-l4`（极端性能）提供可复现的 exec 读数与分解证据，把「循环派发开销」
//! 与「变量/表达式开销」分开，避免混成一个数。用法：
//!
//! ```text
//! cargo run --release -p rusera-vm-runtime --example stmt_ns_probe -- [stmts] [rounds]
//! ```
//!
//! 每档先跑一次热态（预热降级/帧分配），再跑 `rounds` 轮、每轮 3 遍，取轮最小值。

use std::time::Instant;

use rusera_vm_exec::{
    ExecConfig, FlatImage, KernelExec, ProgramBuilder, Site, VarRef, EXPR_ADD, OP_ASSIGN, OP_NOP,
    OP_RETURN,
};

#[derive(Clone, Copy, Debug)]
enum Kind {
    Nop,
    GlobalConst,
    GlobalAdd,
    GlobalAdd3,
    GlobalRead,
    LocalConst,
    LocalCopy,
    GlobalToLocal,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Nop => "OP_NOP",
            Kind::GlobalConst => "GlobalInt(0) = 7",
            Kind::GlobalAdd => "GlobalInt(0) = 3 + 4",
            Kind::GlobalAdd3 => "GlobalInt(0) = ((3 + 4) + 3) + 4",
            Kind::GlobalRead => "GlobalInt(0) = GlobalInt(1)",
            Kind::LocalConst => "LocalInt(1) = 7",
            Kind::LocalCopy => "LocalInt(1) = LocalInt(0)",
            Kind::GlobalToLocal => "LocalInt(1) = GlobalInt(0)",
        }
    }
}

fn build(n: usize, kind: Kind) -> Result<FlatImage, String> {
    let mut b = ProgramBuilder::new();
    b.globals(4, 0);
    let c7 = b.int_const(7);
    let c3 = b.int_const(3);
    let c4 = b.int_const(4);
    let add = b.binary(EXPR_ADD, c3, c4);
    let add2 = b.binary(EXPR_ADD, add, c3);
    let add3 = b.binary(EXPR_ADD, add2, c4);
    let zero = b.int_const(0);
    let local0 = b.var_expr(VarRef::LocalInt(0));
    let global0 = b.var_expr(VarRef::GlobalInt(0));
    let global1 = b.var_expr(VarRef::GlobalInt(1));
    for _ in 0..n {
        let (op, site) = match kind {
            Kind::Nop => (OP_NOP, Site::None),
            Kind::GlobalConst => (
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::GlobalInt(0),
                    expr: c7,
                },
            ),
            Kind::GlobalAdd => (
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::GlobalInt(0),
                    expr: add,
                },
            ),
            Kind::GlobalAdd3 => (
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::GlobalInt(0),
                    expr: add3,
                },
            ),
            Kind::GlobalRead => (
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::GlobalInt(0),
                    expr: global1,
                },
            ),
            Kind::LocalConst => (
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::LocalInt(1),
                    expr: c7,
                },
            ),
            Kind::LocalCopy => (
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::LocalInt(1),
                    expr: local0,
                },
            ),
            Kind::GlobalToLocal => (
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::LocalInt(1),
                    expr: global0,
                },
            ),
        };
        b.add_stmt(op, site);
    }
    let ret_pc = b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(rusera_vm_exec::FuncMeta {
        name: "__stmt_probe".to_string(),
        entry: 0,
        end: ret_pc + 1,
        local_int: 4,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    b.finish()
}

fn measure(kind: Kind, n: usize, rounds: usize) -> Option<f64> {
    let img = build(n, kind).ok()?;
    let mut k = KernelExec::new(img, ExecConfig::default());
    let budget = (n + 16) as u64;
    // 预热：首轮含降级/帧分配，不计入。
    let warm = k.call_function("__stmt_probe", budget, 0).ok()?;
    if warm.executed == 0 {
        return None;
    }
    let mut best = f64::INFINITY;
    for _ in 0..rounds {
        let t = Instant::now();
        let mut total = 0u64;
        for _ in 0..3 {
            if let Ok(o) = k.call_function("__stmt_probe", budget, 0) {
                total += o.executed;
            }
        }
        let d = t.elapsed();
        if total == 0 {
            return None;
        }
        let v = d.as_nanos() as f64 / total as f64;
        if v < best {
            best = v;
        }
    }
    Some(best)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let n: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(65_536);
    let rounds: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(5);
    println!("# stmt_ns_probe (n={n}, rounds={rounds}, min-of-rounds, 3 passes/round)");
    println!();
    println!("| statement | ns/stmt |");
    println!("|---|---:|");
    for kind in [
        Kind::Nop,
        Kind::GlobalConst,
        Kind::GlobalAdd,
        Kind::GlobalAdd3,
        Kind::GlobalRead,
        Kind::LocalConst,
        Kind::LocalCopy,
        Kind::GlobalToLocal,
    ] {
        match measure(kind, n, rounds) {
            Some(v) => println!("| `{}` | {:.1} |", kind.name(), v),
            None => println!("| `{}` | N/A |", kind.name()),
        }
    }
}
