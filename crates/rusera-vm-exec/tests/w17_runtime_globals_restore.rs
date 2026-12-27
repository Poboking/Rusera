//! W17-L5 存档恢复闭环：`KernelExec::load_user_globals` 批量回装用户全局帧。
//! 走 kernel 真实全局桶（`globals_int`/`globals_str`）：初始化帧 → 首次写入 →
//! 再次回装覆盖 → `global_int`/`global_str` 回读；越界槽位跳过且不 panic。
#![forbid(unsafe_code)]

use rusera_vm_exec::{ExecConfig, FuncMeta, KernelExec, OP_RETURN, ProgramBuilder, Site};
use rusera_vm_types::ErbStr;

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

#[test]
fn w17_load_user_globals_restores_int_str_and_skips_oob() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 2); // 2 个 INT 全局槽 + 2 个 STR 全局槽
    let entry = b.stmt_count();
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", entry, end));
    let img = b.finish().expect("valid synthetic image");

    let mut exec = KernelExec::new(img, ExecConfig::default());

    // 初始全局帧：INT 全 0、STR 全空串。
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(0));
    assert_eq!(exec.global_str(0), Some(ErbStr::empty()));
    assert_eq!(exec.global_str(1), Some(ErbStr::empty()));

    // 首次回装（模拟存档快照写入）：只覆盖指定槽，其余保持初值。
    exec.load_user_globals(&[(0, 100)], &[(0, "old".to_string())]);
    assert_eq!(exec.global_int(0), Some(100));
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("old")));
    assert_eq!(exec.global_int(1), Some(0));
    assert_eq!(exec.global_str(1), Some(ErbStr::empty()));

    // 再次回装：越界槽位夹在有效槽位之间，跳过且不 panic；有效槽位覆盖/写入。
    exec.load_user_globals(
        &[(99, 1), (0, 42), (1, 7)],
        &[(99, "skip".to_string()), (0, "hello".to_string()), (1, "world".to_string())],
    );
    assert_eq!(exec.global_int(0), Some(42), "槽 0 被覆盖为 42");
    assert_eq!(exec.global_int(1), Some(7), "槽 1 写入 7");
    assert_eq!(exec.global_int(99), None, "越界 INT 槽不产生值");
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("hello")));
    assert_eq!(exec.global_str(1), Some(ErbStr::from_str("world")));
    assert_eq!(exec.global_str(99), None, "越界 STR 槽不产生值");

    // 空切片回装不 panic，既有值保持。
    exec.load_user_globals(&[], &[]);
    assert_eq!(exec.global_int(0), Some(42));
    assert_eq!(exec.global_str(1), Some(ErbStr::from_str("world")));
}
