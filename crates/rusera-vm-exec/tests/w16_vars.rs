//! W16-L3 变量声明边界 exec 侧端到端（`rusera-vm-exec/src/sysvar.rs` + `getvar.rs` 面）。
//!
//! 覆盖：
//! - **FLOAT**：零维浮点系统变量 `RESULTF` 经 `KernelExec::system_store_mut()`（即 `sysvar.rs`
//!   `SysVars` 桥底层 store，`vm.rs:598-605`）读写往返；浮点/整型类型分离；
//! - **0 维数组（rank=0 标量）**：`RESULTF` 空下标 `&[]` 是合法零维访问，带一个下标 `&[0]`
//!   必须被拒（`getvar.rs:987-1002` 下标个数不符 / `sysvar.rs` 标量错维）。
//!
//! 用户全局标量（`#DIM GSCALAR` 无 dim 段）的完整降级→执行端到端在
//! `rusera-vm-runtime/tests/w16_core.rs::w16_zero_dim_global_scalar_read_write_end_to_end`。
//! REF 私有**数组**写穿透由 `tests/ref_params.rs::ref_int_array_reads_current_value_and_writes_through`
//! 覆盖（MAIN 私有局部数组 `X` 经 REF 实参传入 CALLEE，写穿透回 `X[0]/X[1]`），
//! 其读写经本 lane 所有的 `expr.rs` `read_int_var/write_int_var` REF 别名穿透。
//! 标量 REF（rank==0）按 `ref_params.rs:12` 注释在降级/运行期显式拒绝，不在此重复。
//!
//! 锚：Kotlin `core-vm/.../vars/VariableStore.kt`（real 读写与错型/错维）；
//! C# `reference/emuera-cs/` 系统变量 RESULTF 浮点存储。
#![forbid(unsafe_code)]

use rusera_vm_exec::{ExecConfig, KernelExec, ProgramBuilder};
use rusera_vm_types::ErbReal;

fn empty_exec() -> KernelExec {
    let b = ProgramBuilder::new();
    let img = b.finish().expect("empty image valid");
    KernelExec::new(img, ExecConfig::default())
}

#[test]
fn w16_float_zero_dim_system_var_roundtrip_type_and_arity() {
    let mut exec = empty_exec();
    let store = exec.system_store_mut();

    // 零维 FLOAT 标量：空下标写 2.5 → 同 bits 读回（NaN/±0 位模式由 a2_sysvar 直测覆盖）。
    store
        .write_real("RESULTF", &[], ErbReal::from_bits(2.5f64.to_bits()))
        .expect("write RESULTF");
    let got = store.read_real("RESULTF", &[]).expect("read RESULTF");
    assert_eq!(got.bits(), 2.5f64.to_bits(), "FLOAT 往返位模式一致");

    // 零维标量带下标 = 错维，必须报错（不得静默按 flat=0 读）。
    assert!(
        store.read_real("RESULTF", &[0]).is_err(),
        "rank-0 FLOAT 带下标必须拒绝"
    );
    assert!(
        store
            .write_real("RESULTF", &[0], ErbReal::from_bits(1.0f64.to_bits()))
            .is_err(),
        "rank-0 FLOAT 写下标必须拒绝"
    );

    // FLOAT 变量拒绝整型写（类型分离，sysvar.rs write_real/write_int 分派）。
    assert!(
        store.write_int("RESULTF", &[], 1).is_err(),
        "FLOAT 变量不得接受整型写"
    );
}
