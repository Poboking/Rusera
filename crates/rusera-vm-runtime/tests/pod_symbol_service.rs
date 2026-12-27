//! 运行时装载/换系统 store 时的符号元数据回归：真实尺寸 store 绑定 `SymbolService` 权威后，
//! exec 查询、store 兼容代理与装载侧句柄必须始终是同一份数据，换 store 不丢符号。

use rusera_vm_exec::{ExecConfig, KernelExec, ProgramBuilder};
use rusera_vm_store::{VariableSizes, VariableStore};
use rusera_vm_types::SymbolService;

fn empty_image() -> rusera_vm_exec::FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.finish().expect("minimal flat image")
}

#[test]
fn runtime_sized_store_and_exec_share_loader_symbol_authority_across_replacement() {
    let symbols = SymbolService::new();
    // 装载侧先注入真实符号（宏保持源顺序；函数种类大写归一）。
    symbols.set_macro_names(vec!["FIRST_MACRO".into(), "SECOND_MACRO".into()]);
    symbols.set_user_function_kind("func_init", 2);
    symbols.insert_relation_keyword("NAME", 3);

    let sized_store = VariableStore::new_system_with_sizes(16, &VariableSizes::default())
        .with_symbol_service(symbols.share());
    let mut exec = KernelExec::new(empty_image(), ExecConfig::default());
    // 模拟 runtime 按 VariableSize.csv 替换系统 store：符号句柄随 store 进入 exec。
    exec.set_system_store(sized_store);
    assert!(exec.symbol_service().same_instance(&symbols));
    assert!(exec.system_store().symbol_service().same_instance(&symbols));
    assert_eq!(
        exec.system_store().macro_names().as_slice(),
        &["FIRST_MACRO".to_string(), "SECOND_MACRO".to_string()]
    );
    assert_eq!(exec.system_store().user_function_kind("FUNC_INIT"), Some(2));
    assert_eq!(exec.system_store().relation_keywords().get("NAME"), Some(&3));

    // 装载侧后续写入 → exec/store 热读立即可见。
    symbols.set_user_function_kind("late_method", 3);
    assert_eq!(exec.system_store().user_function_kind("late_method"), Some(3));
    // store 兼容写 → 装载侧同一权威可见（非副本）。
    exec.system_store_mut().set_macro_names(vec!["UPDATED".into()]);
    assert_eq!(&*symbols.macro_names(), &["UPDATED".to_string()]);
    assert_eq!(symbols.relation_keywords().get("NAME"), Some(&3));
}
