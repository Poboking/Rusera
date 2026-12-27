//! `core/host/SaveLoadHandoff.kt:65-154` 等价：语句层 → 进程状态机的读/存/读档交接。
//!
//! 三个写入口对应原版三处「语句里直接改 state」：
//! - `LOADDATA` 成功：`ClearFunctionList()` + `SystemState = LoadData_DataLoaded`
//!   （`Process.cs:1860-1861`）→ [`SaveLoadHandoff::request_data_loaded`]；
//! - `SAVEGAME`：`saveCurrentState(single:true)` + `SaveLoadData(true)`
//!   （`FunctionIdentifier.cs:2978-2979`）→ [`SaveLoadHandoff::request_save_game`]；
//! - `LOADGAME`：同两句、`SaveLoadData(false)`（`FunctionIdentifier.cs:2979`）
//!   → [`SaveLoadHandoff::request_load_game`]。
//!
//! 两项按原版顺序落：先 `function_list_cleared`，后 `system_state`
//! （`Process.cs:1860→1861`；`Process.cs:1963-1964` → `ProcessState.cs:194/198`）。
//!
//! Rust 侧 `VariableStore.aux` 尚未接入（跨 exec/vars 面），本批先挂最小
//! [`RuntimeAux`] 容器（`AUX_SLOT` 同名 `"save.loadHandoff"`）；接入 VariableStore 时
//! 把 `of/install` 的 `&mut RuntimeAux` 换成 `&mut VariableStore.aux` 即可，状态机本体不变。

use crate::host_logic::runtime_aux::{AuxTypeError, RuntimeAux};

/// aux 槽名（`SaveLoadHandoff.kt:131`）。
pub const AUX_SLOT: &str = "save.loadHandoff";

/// `SystemStateCode.LoadData_DataLoaded`（`ProcessState.cs:194`）。
pub const LOAD_DATA_DATA_LOADED: i32 = 528;
/// `SystemStateCode.SaveGame_Begin`（`ProcessState.cs:198`）。
pub const SAVE_GAME_BEGIN: i32 = 256;
/// `SystemStateCode.LoadGame_Begin`（`ProcessState.cs:198`）。
pub const LOAD_GAME_BEGIN: i32 = 272;

/// 待进入的系统状态码（不新造状态；值域 = `ProcessState.cs:194/198`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemStateCode(pub i32);

/// 读/存/读档交接状态机（`SaveLoadHandoff.kt:65`）。
#[derive(Debug, Default)]
pub struct SaveLoadHandoff {
    /// 「脚本函数栈应当被丢弃」信号（`ProcessState.cs:202-217` / `Process.cs:1964`）。
    function_list_cleared: bool,
    /// 待进入系统状态；`None` = 没有待办（`Process.cs:1861`）。
    system_state: Option<SystemStateCode>,
}

impl SaveLoadHandoff {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次读档成功（`Process.cs:1860-1861`）；重复调用幂等。
    pub fn request_data_loaded(&mut self) {
        self.function_list_cleared = true;
        self.system_state = Some(SystemStateCode(LOAD_DATA_DATA_LOADED));
    }

    /// 记录一次 SAVEGAME 交接（`FunctionIdentifier.cs:2978-2979`）。
    pub fn request_save_game(&mut self) {
        self.function_list_cleared = true;
        self.system_state = Some(SystemStateCode(SAVE_GAME_BEGIN));
    }

    /// 记录一次 LOADGAME 交接（`FunctionIdentifier.cs:2979`）。
    pub fn request_load_game(&mut self) {
        self.function_list_cleared = true;
        self.system_state = Some(SystemStateCode(LOAD_GAME_BEGIN));
    }

    /// 取走待进入状态（一次性；消费后归 `None`，`function_list_cleared` 保持）。
    pub fn take_system_state(&mut self) -> Option<SystemStateCode> {
        self.system_state.take()
    }

    /// 取走「函数栈整体丢弃」信号（一次性；残留标志会误丢后一条无关语句的栈）。
    pub fn take_function_list_cleared(&mut self) -> bool {
        std::mem::take(&mut self.function_list_cleared)
    }

    /// 全部归零（重开一局/卸载运行时）。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn function_list_cleared(&self) -> bool {
        self.function_list_cleared
    }

    pub fn system_state(&self) -> Option<SystemStateCode> {
        self.system_state
    }

    /// 只查不建（未装配 = 宿主没走 [`Self::install`]）。
    pub fn of(aux: &RuntimeAux) -> Result<Option<&SaveLoadHandoff>, AuxTypeError> {
        aux.peek(AUX_SLOT)
    }

    /// 可变只查不建（消费 `take_*` 一次性信号用）。
    pub fn of_mut(aux: &mut RuntimeAux) -> Result<Option<&mut SaveLoadHandoff>, AuxTypeError> {
        aux.peek_mut(AUX_SLOT)
    }

    /// 装配（只建一次；保留先装的那份，`SaveLoadHandoff.kt:137`）。
    pub fn install(aux: &mut RuntimeAux) -> Result<&mut SaveLoadHandoff, AuxTypeError> {
        aux.slot(AUX_SLOT, SaveLoadHandoff::new)
    }

    /// 现装现写：LOADDATA 成功路径（`SaveLoadHandoff.kt:140-142`）。
    pub fn request_data_loaded_on(aux: &mut RuntimeAux) -> Result<(), AuxTypeError> {
        Self::install(aux)?.request_data_loaded();
        Ok(())
    }

    /// 现装现写：SAVEGAME（`SaveLoadHandoff.kt:144-146`）。
    pub fn request_save_game_on(aux: &mut RuntimeAux) -> Result<(), AuxTypeError> {
        Self::install(aux)?.request_save_game();
        Ok(())
    }

    /// 现装现写：LOADGAME（`SaveLoadHandoff.kt:148-150`）。
    pub fn request_load_game_on(aux: &mut RuntimeAux) -> Result<(), AuxTypeError> {
        Self::install(aux)?.request_load_game();
        Ok(())
    }
}
