//! 导出 aux slot 名表 TSV（单源 = `rusera_vm_ports::aux_slots::AUX_SLOTS`）。
//!
//! 用法（在 workspace-android/crates 下）：
//!   cargo run --quiet -p rusera-vm-ports --example dump_aux_slots
//! 一键落盘（推荐，本仓口径）：
//!   python devtools/gen_aux_slots.py
//! 只校验已提交的 TSV 是否新鲜：
//!   python devtools/gen_aux_slots.py --check
//!
//! 输出格式：无表头，每行 `NAME<TAB>VALUE`，按 NAME 字典序升序，行尾 LF，
//! 文件末尾恰好一个换行，共 6 条（与 `tools/kernel-oracle/aux-slots.tsv` 逐字节一致）。

fn main() {
    print!("{}", rusera_vm_ports::aux_slots::tsv());
}
