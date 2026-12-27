//! W20-L1 存档/读档语句族宿主端口（`SAVEDATA`/`LOADDATA`/`SAVELOADGAME`/`RESETGLOBAL`/
//! `SAVECHARA`/`LOADCHARA`/`SAVEVAR`/`LOADVAR`/`DELDATA`）。
//!
//! exec 不依赖 `rusera-vm-save`：本模块只定义钩子 trait 与 `KernelExec` 上的委托方法；
//! 真实 FS 实现由宿主 crate（`rusera-vm-save::game_save::FsGameSave`）注入。
//!
//! 语义锚（C# 1.824 基线，`reference/emuera-cs/`）：
//! - `SAVEDATA` 参数校验：`Process.cs:1327-1349`（slot<0 / slot>int.MaxValue /
//!   saveText 含 `'\n'` → `CodeEE`）；写档走 `VariableEvaluator.cs:2644-2686`（`SaveTo`）。
//! - `LOADDATA`：`Process.cs:1841-1860`（同参数校验 + `CheckData` 状态门）；
//!   `VariableEvaluator.cs:2687-2730`（`LoadFrom`：无档 → `ExeEE(NotExistPath)`）。
//! - `DELDATA`：`VariableEvaluator.cs:2687-2730`（只读档 → `CodeEE`）。
//! - `SAVECHARA`/`LOADCHARA`：`VariableEvaluator.cs:2248-2309`（`RESULT=1/0`）。
//! - `SAVEVAR`/`LOADVAR`：`VariableEvaluator.cs:2332-2408`（`RESULT=1/0`）。
//! - `RESETGLOBAL`：`VariableEvaluator.cs:1348`（`ResetGlobalData`）。
//! - `SAVEGAME`/`LOADGAME`：`FunctionIdentifier.cs:2956-2980` → `ProcessState.SaveLoadData`
//!   （C# 进存档/读档菜单状态；headless 内核无菜单，宿主可显式实现为快速槽位存读）。
//!
//! 错误通道：`GameSaveError::Code` → exec `CodeEE`（`code_error`）；
//! `GameSaveError::Fault` → exec `ExeEE`（`exec_error(Other)`）。
#![forbid(unsafe_code)]

use rusera_vm_store::VariableStore;
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind};

use crate::source::FlatStmtSource;
use crate::vm::KernelExec;

/// 宿主存档操作错误。exec 按 C# 通道收敛（见模块注释）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameSaveError {
    /// `CodeEE` 类：参数非法、只读档、宿主明确拒绝等脚本级错误。
    Code(String),
    /// `ExeEE`/fatal 类：缺档、IO、门控失败等执行期异常。
    Fault(String),
}

impl GameSaveError {
    pub fn code(msg: impl Into<String>) -> Self {
        Self::Code(msg.into())
    }

    pub fn fault(msg: impl Into<String>) -> Self {
        Self::Fault(msg.into())
    }
}

/// 一次 1/0 返回型存档操作（`SAVECHARA`/`LOADCHARA`/`LOADVAR`）失败时的诊断。
///
/// 脚本可见的 `RESULT` 仍严格保持 C# 的 1/0 语义；本结构只供宿主/会话诊断查询，
/// 不参与存档格式，也不改变 `Result` 型写档方法的错误通道。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSaveFailure {
    /// 触发失败的语句名：`SAVECHARA` / `LOADCHARA` / `LOADVAR`。
    pub op: String,
    /// 宿主给出的具体原因（或 exec 的缺钩子/无详情兜底文案）。
    pub detail: String,
}

impl GameSaveFailure {
    pub fn new(op: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            op: op.into(),
            detail: detail.into(),
        }
    }
}

/// 存档/读档宿主钩子。由 `rusera-vm-save` 的 FS 实现注入；exec 只认 trait。
///
/// 钩子实现单线程语义（不要求 `Send`），与 [`crate::global_save::GlobalSave`] 一致。
pub trait GameSave {
    /// `SAVEDATA(slot, saveText)`：写普通槽位（SaveBridge Normal + slot_service 门控/备份）。
    fn save_slot(
        &mut self,
        slot: i64,
        save_text: &str,
        store: &VariableStore,
    ) -> Result<(), GameSaveError>;

    /// `LOADDATA(slot)`：读普通槽位并 apply 进 `store`；缺档/门控失败 → [`GameSaveError::Fault`]。
    fn load_slot(&mut self, slot: i64, store: &mut VariableStore) -> Result<(), GameSaveError>;

    /// `DELDATA(slot)`：删除槽位；只读/IO 失败 → [`GameSaveError::Code`]。
    fn delete_slot(&mut self, slot: i64) -> Result<(), GameSaveError>;

    /// `SAVECHARA(name, mes, charas)`：写角色档；返回 `RESULT`（1=成功，0=失败）。
    fn save_chara(
        &mut self,
        name: &str,
        mes: &str,
        charas: &[i64],
        store: &VariableStore,
    ) -> i64;

    /// `LOADCHARA(name)`：读角色档并 apply；返回 `RESULT`（1=成功，0=失败）。
    fn load_chara(&mut self, name: &str, store: &mut VariableStore) -> i64;

    /// `SAVEVAR(name, mes, var_names, store)`：写变量档；失败 → [`GameSaveError::Fault`]/[`GameSaveError::Code`]。
    ///
    /// `var_names` 为脚本可变参变量名（r17 契约，紧挨 `store` 前）：空切片 = 全量用户变量
    /// （保持既有 SAVEVAR 字节口径）；非空 = 仅写选中变量（l5 `FsGameSave::save_var_named` 子集）。
    fn save_var(
        &mut self,
        name: &str,
        mes: &str,
        var_names: &[String],
        store: &VariableStore,
    ) -> Result<(), GameSaveError>;

    /// `LOADVAR(name)`：读变量档并 apply；返回 `RESULT`（1=成功，0=失败）。
    fn load_var(&mut self, name: &str, store: &mut VariableStore) -> i64;

    /// 取走最近一次 1/0 方法（`save_chara`/`load_chara`/`load_var`）失败时留下的诊断。
    ///
    /// 默认 `None`：旧宿主实现无需改动即可继续编译；实现方应在下一次 1/0 调用入口清旧、
    /// 失败时保存 `GameSaveFailure`、成功时保持 `None`，`take` 语义为取走后清空。
    fn take_last_failure(&mut self) -> Option<GameSaveFailure> {
        None
    }

    /// `RESETGLOBAL`：复位宿主侧全局/变量仓储（exec 扁平全局槽由 `KernelExec::reset_global_data` 另清）。
    fn reset_global(&mut self, store: &mut VariableStore);

    /// `SAVEGAME`（无参；C# 进存档菜单）。headless 默认显式不支持，宿主可覆盖为快速槽位写。
    fn save_game(&mut self, store: &VariableStore) -> Result<(), GameSaveError> {
        let _ = store;
        Err(GameSaveError::fault(
            "SAVEGAME requires the interactive save menu; headless kernel has no menu host",
        ))
    }

    /// `LOADGAME`（无参；C# 进读档菜单）。headless 默认显式不支持，宿主可覆盖为快速槽位读。
    fn load_game(&mut self, store: &mut VariableStore) -> Result<(), GameSaveError> {
        let _ = store;
        Err(GameSaveError::fault(
            "LOADGAME requires the interactive load menu; headless kernel has no menu host",
        ))
    }
}

impl<S: FlatStmtSource> KernelExec<S> {
    /// 注入/卸下存档读档钩子（`None` = 无宿主：SAVEDATA/LOADDATA 等走显式错误通道，不 panic）。
    pub fn set_game_save(&mut self, hook: Option<Box<dyn GameSave>>) {
        // 换钩子后上一钩子的失败诊断不再有效；getter 从新钩子首次 1/0 调用重新起算。
        self.game_save_failure = None;
        self.game_save = hook;
    }

    /// 是否已注入存档钩子（测试/会话装配诊断）。
    pub fn has_game_save(&self) -> bool {
        self.game_save.is_some()
    }

    /// 最近一次 `SAVECHARA`/`LOADCHARA`/`LOADVAR` 失败的诊断；最近一次 1/0 调用成功、
    /// 尚未调用或已换钩子时为 `None`。只读，不消费内部记录（下一次 1/0 调用入口清旧）。
    pub fn game_save_failure(&self) -> Option<&GameSaveFailure> {
        self.game_save_failure.as_ref()
    }

    /// 收口一次 1/0 调用的诊断：`code == 0` 时记录宿主取回的原因或兜底文案；其它返回码
    /// （正常为 1）视为成功并清空。返回值原样交回脚本层，绝不改写 `RESULT` 语义。
    fn settle_game_save_failure(
        &mut self,
        op: &'static str,
        code: i64,
        failure: Option<GameSaveFailure>,
    ) -> i64 {
        if code == 0 {
            self.game_save_failure = Some(failure.unwrap_or_else(|| {
                GameSaveFailure::new(op, "hook returned 0 without detail")
            }));
        } else {
            self.game_save_failure = None;
        }
        code
    }

    fn game_save_missing(&self, what: &str) -> ErbError {
        self.exec_error(
            ExecErrorKind::UnsupportedStatement,
            &format!("{what}: game save host not installed"),
        )
    }

    fn map_game_save_error(&self, what: &str, err: GameSaveError) -> ErbError {
        match err {
            GameSaveError::Code(msg) => self.code_error(&format!("{what}: {msg}")),
            GameSaveError::Fault(msg) => {
                self.exec_error(ExecErrorKind::Other, &format!("{what}: {msg}"))
            }
        }
    }

    /// `SAVEDATA`：C# `Process.cs:1327-1349` 参数校验 + 钩子写槽。
    pub(crate) fn save_data(&mut self, slot: i64, save_text: &str) -> Result<(), ErbError> {
        if slot < 0 {
            return Err(self.code_error("SAVEDATA: save slot number is negative"));
        }
        if slot > i32::MAX as i64 {
            return Err(self.code_error("SAVEDATA: save slot number exceeds int.MaxValue"));
        }
        if save_text.contains('\n') {
            return Err(self.code_error("SAVEDATA: save text must not contain a newline"));
        }
        // 保存边界保证系统 RESULT 权威与 COUNT/循环权威镜像一致后再交给宿主快照。
        self.sync_reserved_from_store(false);
        let Some(hook) = self.game_save.as_mut() else {
            return Err(self.game_save_missing("SAVEDATA"));
        };
        let store = self.sys.store();
        let result = hook.save_slot(slot, save_text, store);
        result.map_err(|e| self.map_game_save_error("SAVEDATA", e))
    }

    /// `LOADDATA`：C# `Process.cs:1841-1860` 参数校验 + 钩子读槽并 apply。
    pub(crate) fn load_data(&mut self, slot: i64) -> Result<(), ErbError> {
        if slot < 0 {
            return Err(self.code_error("LOADDATA: save slot number is negative"));
        }
        if slot > i32::MAX as i64 {
            return Err(self.code_error("LOADDATA: save slot number exceeds int.MaxValue"));
        }
        let Some(hook) = self.game_save.as_mut() else {
            return Err(self.game_save_missing("LOADDATA"));
        };
        let store = self.sys.store_mut();
        let result = hook.load_slot(slot, store);
        match result {
            Ok(()) => {
                self.sync_reserved_from_store(true);
                Ok(())
            }
            Err(e) => Err(self.map_game_save_error("LOADDATA", e)),
        }
    }

    /// `DELDATA`：参数校验 + 钩子删槽（只读档由宿主收敛为 `Code`）。
    pub(crate) fn delete_data(&mut self, slot: i64) -> Result<(), ErbError> {
        if slot < 0 {
            return Err(self.code_error("DELDATA: save slot number is negative"));
        }
        if slot > i32::MAX as i64 {
            return Err(self.code_error("DELDATA: save slot number exceeds int.MaxValue"));
        }
        let Some(hook) = self.game_save.as_mut() else {
            return Err(self.game_save_missing("DELDATA"));
        };
        let result = hook.delete_slot(slot);
        result.map_err(|e| self.map_game_save_error("DELDATA", e))
    }

    /// `SAVECHARA`：返回 `RESULT`（1/0）；无钩子按失败 0（C# 捕获异常写 0）。
    /// 每次入口清旧诊断；返回 0 时记录宿主 `take_last_failure` 或兜底原因，成功清空。
    pub(crate) fn save_chara(
        &mut self,
        name: &str,
        mes: &str,
        charas: &[i64],
    ) -> i64 {
        self.game_save_failure = None;
        self.sync_reserved_from_store(false);
        let Some(hook) = self.game_save.as_mut() else {
            self.game_save_failure =
                Some(GameSaveFailure::new("SAVECHARA", "game save host not installed"));
            return 0;
        };
        let store = self.sys.store();
        let code = hook.save_chara(name, mes, charas, store);
        let failure = hook.take_last_failure();
        self.settle_game_save_failure("SAVECHARA", code, failure)
    }

    /// `LOADCHARA`：返回 `RESULT`（1/0）；无钩子按失败 0。诊断通道同 `save_chara`。
    pub(crate) fn load_chara(&mut self, name: &str) -> i64 {
        self.game_save_failure = None;
        let (code, failure) = {
            let Some(hook) = self.game_save.as_mut() else {
                self.game_save_failure =
                    Some(GameSaveFailure::new("LOADCHARA", "game save host not installed"));
                return 0;
            };
            let store = self.sys.store_mut();
            let code = hook.load_chara(name, store);
            (code, hook.take_last_failure())
        };
        self.sync_reserved_from_store(true);
        self.settle_game_save_failure("LOADCHARA", code, failure)
    }

    /// `SAVEVAR`：写变量档。`var_names` 空 = 全量；非空 = 仅选中变量（r17 契约）。
    pub(crate) fn save_var(
        &mut self,
        name: &str,
        mes: &str,
        var_names: &[String],
    ) -> Result<(), ErbError> {
        self.sync_reserved_from_store(false);
        let Some(hook) = self.game_save.as_mut() else {
            return Err(self.game_save_missing("SAVEVAR"));
        };
        let store = self.sys.store();
        let result = hook.save_var(name, mes, var_names, store);
        result.map_err(|e| self.map_game_save_error("SAVEVAR", e))
    }

    /// `LOADVAR`：返回 `RESULT`（1/0）；无钩子按失败 0。诊断通道同 `save_chara`。
    pub(crate) fn load_var(&mut self, name: &str) -> i64 {
        self.game_save_failure = None;
        let (code, failure) = {
            let Some(hook) = self.game_save.as_mut() else {
                self.game_save_failure =
                    Some(GameSaveFailure::new("LOADVAR", "game save host not installed"));
                return 0;
            };
            let store = self.sys.store_mut();
            let code = hook.load_var(name, store);
            (code, hook.take_last_failure())
        };
        self.sync_reserved_from_store(true);
        self.settle_game_save_failure("LOADVAR", code, failure)
    }

    /// `RESETGLOBAL`：先把 exec 扁平全局槽复位到镜像初值（C# `ResetGlobalData` →
    /// `SetDefaultGlobalValue`），再让宿主复位其变量仓储全局域。
    pub(crate) fn reset_global_data(&mut self) {
        // 先把镜像初值拷出（`self.image()` 经方法调用借整个 self，不能与 globals_* 可变借并存）。
        let int_init: Vec<(u32, i64)> = self.image().global_int_init().to_vec();
        let str_init: Vec<(u32, String)> = self.image().global_str_init().to_vec();
        let real_init: Vec<(u32, f64)> = self.image().global_real_init().to_vec();
        for slot in self.globals_int.iter_mut() {
            *slot = 0;
        }
        for slot in self.globals_str.iter_mut() {
            *slot = ErbStr::empty();
        }
        for slot in self.globals_real.iter_mut() {
            *slot = 0.0;
        }
        for (idx, v) in int_init {
            if let Some(slot) = self.globals_int.get_mut(idx as usize) {
                *slot = v;
            }
        }
        for (idx, s) in str_init {
            if let Some(slot) = self.globals_str.get_mut(idx as usize) {
                *slot = ErbStr::from_str(&s);
            }
        }
        for (idx, v) in real_init {
            if let Some(slot) = self.globals_real.get_mut(idx as usize) {
                *slot = v;
            }
        }
        if let Some(hook) = self.game_save.as_mut() {
            hook.reset_global(self.sys.store_mut());
        }
        // RESULT 镜像回到系统权威；COUNT 循环权威不被 RESETGLOBAL 改写，只重写其系统镜像。
        self.sync_reserved_from_store(false);
    }

    /// `SAVEGAME`（无参菜单态；headless 由宿主钩子决定）。
    pub(crate) fn save_game(&mut self) -> Result<(), ErbError> {
        self.sync_reserved_from_store(false);
        let Some(hook) = self.game_save.as_mut() else {
            return Err(self.game_save_missing("SAVEGAME"));
        };
        let store = self.sys.store();
        let result = hook.save_game(store);
        result.map_err(|e| self.map_game_save_error("SAVEGAME", e))
    }

    /// `LOADGAME`（无参菜单态；headless 由宿主钩子决定）。
    pub(crate) fn load_game(&mut self) -> Result<(), ErbError> {
        let Some(hook) = self.game_save.as_mut() else {
            return Err(self.game_save_missing("LOADGAME"));
        };
        let store = self.sys.store_mut();
        let result = hook.load_game(store);
        match result {
            Ok(()) => {
                self.sync_reserved_from_store(true);
                Ok(())
            }
            Err(e) => Err(self.map_game_save_error("LOADGAME", e)),
        }
    }
}
