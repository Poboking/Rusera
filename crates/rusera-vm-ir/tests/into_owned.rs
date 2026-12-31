//! W22-L3 定向：`Program::into_owned` 把借自容器字节的 `Cow` 字符串复制为 `'static`，
//! 而 `code`/`constants` 等解码期拥有的大池直接移动（不深拷贝），逐字段数据一致。
//!
//! 旧 `lazy::own_program` 对整份 `Program`（含数百万语句/表达式节点池）再深拷贝一次，
//! boot 实测约 0.87s；本方法只复制借自容器的字符串，大池 move。

use std::borrow::Cow;

use rusera_vm_ir::program::{FuncInfo, Program};

#[test]
fn w22_l3_into_owned_clones_borrowed_cows_and_preserves_pools() {
    // 借用字符串只在块内存活；into_owned 返回 Program<'static>，块结束后仍可访问即证明已复制。
    let owned = {
        let name = String::from("MAIN");
        let label = String::from("L0");
        let param = String::from("X");
        let prog = Program {
            version: 2,
            strings: vec![Cow::Borrowed("STR")],
            constants: vec![1, 2, 3],
            exprs: None,
            stmts: None,
            functions: vec![FuncInfo {
                name: Cow::Borrowed(&name),
                entry_pc: 0,
                arity: 1,
                slot_count: 2,
                labels: vec![(Cow::Borrowed(&label), 7)],
                param_names: vec![Cow::Borrowed(&param)],
            }],
            entry_function: 0,
            global_slots: 4,
            code: Vec::new().into(),
            lines: None,
            call_args: Vec::new(),
        };
        prog.into_owned()
    };

    assert_eq!(owned.version, 2);
    assert_eq!(owned.strings.len(), 1);
    assert_eq!(owned.strings[0].as_ref(), "STR");
    assert_eq!(owned.constants, vec![1, 2, 3], "常量池移动且值不变");
    assert_eq!(owned.entry_function, 0);
    assert_eq!(owned.global_slots, 4);
    assert_eq!(owned.functions.len(), 1);
    let f = &owned.functions[0];
    assert_eq!(f.name.as_ref(), "MAIN");
    assert_eq!(f.entry_pc, 0);
    assert_eq!(f.arity, 1);
    assert_eq!(f.slot_count, 2);
    assert_eq!(f.labels.len(), 1);
    assert_eq!(f.labels[0].0.as_ref(), "L0");
    assert_eq!(f.labels[0].1, 7);
    assert_eq!(f.param_names.len(), 1);
    assert_eq!(f.param_names[0].as_ref(), "X");
}
