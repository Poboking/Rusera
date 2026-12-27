//! A3 全局存档钩子（`LOADGLOBAL` / `SAVEGLOBAL`）。
//!
//! 语义锚：C# `FunctionIdentifier.cs:1801-1834`（语句入口）、
//! `VariableEvaluator.cs:2474-2511`（保存失败 → `CodeEE(ErrorSavingGlobalData)`）、
//! `VariableEvaluator.cs:2513-2589`（无档/类别不符/唯一码不符/版本不符/读异常一律 `false`，不抛错）、
//! `Lang.cs:1502`（保存失败文案）；Kotlin `StatementExecutor.kt:1315-1321` / `:4029-4035`
//! （`LOADGLOBAL` 成功后写 `RESULT[0] = 1/0`）。
//!
//! 文件格式与存档内容（`global.sav`、用户定义全局变量）属宿主层（`rusera-vm-save` 的
//! `SaveBridge` + `FsSavePort`）；exec 只认钩子，不依赖 save crate，也不碰文件系统。
#![forbid(unsafe_code)]

use rusera_vm_store::VariableStore;

/// C# `Lang.cs:1502`：`ErrorSavingGlobalData` 的日文正文（保存失败时 `CodeEE` 的 message）。
pub const SAVE_GLOBAL_ERROR_TEXT: &str = "グローバルデータの保存中にエラーが発生しました";

/// 全局存档钩子：由宿主（realturn 驱动 / 会话层）注入，exec 在执行 `LOADGLOBAL`/`SAVEGLOBAL`
/// 时同步调用。钩子实现单线程语义（不要求 `Send`）。
pub trait GlobalSave {
    /// `SAVEGLOBAL`：把当前系统变量仓储里的全局变量写出。
    ///
    /// `Err(detail)` 仅作宿主诊断：exec 一律按 C# `:2506-2509` 收敛成
    /// `CodeEE(SAVE_GLOBAL_ERROR_TEXT)`。
    fn save_global(&mut self, store: &VariableStore) -> Result<(), String>;

    /// `LOADGLOBAL`：从全局存档读回 `store`。
    ///
    /// 返回 `false` = 无档 / 类别不符 / 唯一码不符 / 版本不符 / 读失败（C# `:2513-2589`）；
    /// 这些情况 exec 只把 `RESULT[0]` 写 0，不抛错。
    fn load_global(&mut self, store: &mut VariableStore) -> bool;
}
