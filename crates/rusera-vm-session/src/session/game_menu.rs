//! W27-L4：SAVEGAME / LOADGAME / SAVELOADGAME 的 headless 交互菜单宿主面。
//!
//! C# 语义：`SAVEGAME`/`LOADGAME`/`SAVELOADGAME` 进入交互式存档/读档菜单状态
//! （`FunctionIdentifier.cs:2956-2985`；`Process.cs:1963-1964` 置 `SaveGame_Begin`/
//! `LoadGame_Begin` 系统态码，`ProcessState.cs:190-200`）。Kotlin 侧先问宿主
//! `systemOps.saveGame()/loadGame()`，缺失时经 `SaveLoadHandoff` 发 aux 信号并展开脚本栈
//! （`StatementExecutor.kt:5260-5320`）。
//!
//! headless 内核没有菜单 UI：本模块提供**确定性自动槽**实现 [`GameSave`]——
//! `save_game`/`load_game` 复用 `FsGameSave` 的普通槽服务（SaveBridge 全量 store 快照 +
//! UniqueCode/版本门控 + 备份轮转），把无参菜单态落到固定自动槽；交互菜单宿主
//! （desktop/Android）可另行实现 `GameSave::save_game/load_game` 弹真实菜单。
//! 其余 8 个存档方法原样委托 `FsGameSave`，保证本钩子作为 Session 唯一 GameSave 时
//! SAVEDATA/LOADDATA/SAVECHARA 等不退化。
//!
//! 已知边界（不伪装成原版逐字节）：trait 边界只拿到系统 `VariableStore`，exec 扁平全局槽/
//! RNG/脚本栈的完整游戏态快照由 session `save_api` 的 kernel 级快照链负责；C# 菜单态码与
//! `SaveLoadHandoff` aux 信号的宿主轮询接线见 `rusera-vm-host/src/host_logic/save_load_handoff.rs`。

use std::path::Path;

use rusera_vm_exec::{FlatStmtSource, GameSave, GameSaveError, GameSaveFailure};
use rusera_vm_save::FsGameSave;
use rusera_vm_store::VariableStore;

use super::Session;

/// headless 游戏菜单钩子：SAVEGAME/LOADGAME → 固定自动槽（默认 99），其余委托 [`FsGameSave`]。
pub struct HeadlessGameMenu {
    inner: FsGameSave,
    auto_slot: i64,
    /// 诊断/测试：`save_game` 实际调用次数。
    pub save_game_calls: u32,
    /// 诊断/测试：`load_game` 实际调用次数。
    pub load_game_calls: u32,
}

impl HeadlessGameMenu {
    /// headless 自动槽号（避开脚本常用 0..=9 槽位；C# 菜单槽与 SAVEDATA 槽同目录不同档名）。
    pub const DEFAULT_AUTO_SLOT: i64 = 99;

    /// 以游戏根目录构造（读 `<root>/emuera.config` 与 `GAMEBASE.CSV`，与真实槽位同口径）。
    pub fn new(game_root: &Path) -> Self {
        Self::with_slot(game_root, Self::DEFAULT_AUTO_SLOT)
    }

    /// 指定自动槽号（测试用）。
    pub fn with_slot(game_root: &Path, auto_slot: i64) -> Self {
        Self::with_roots(game_root, game_root, auto_slot)
    }

    /// 读配置/GAMEBASE 用 `game_root`，存档落盘与读取用独立 `write_root`（与标题读档同根）。
    pub fn with_roots(game_root: &Path, write_root: &Path, auto_slot: i64) -> Self {
        Self {
            inner: FsGameSave::new_with_write_root(game_root, write_root),
            auto_slot,
            save_game_calls: 0,
            load_game_calls: 0,
        }
    }

    /// 自动槽号。
    pub fn auto_slot(&self) -> i64 {
        self.auto_slot
    }
}

impl GameSave for HeadlessGameMenu {
    fn save_game(&mut self, store: &VariableStore) -> Result<(), GameSaveError> {
        // C# SAVEGAME 进菜单（FunctionIdentifier.cs:2956-2970）；headless 确定性落自动槽。
        self.inner.save_slot(self.auto_slot, "SAVEGAME", store)?;
        self.save_game_calls += 1;
        Ok(())
    }

    fn load_game(&mut self, store: &mut VariableStore) -> Result<(), GameSaveError> {
        // C# LOADGAME 进读档菜单（FunctionIdentifier.cs:2972-2985）；headless 读自动槽。
        self.inner.load_slot(self.auto_slot, store)?;
        self.load_game_calls += 1;
        Ok(())
    }

    fn save_slot(
        &mut self,
        slot: i64,
        save_text: &str,
        store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        self.inner.save_slot(slot, save_text, store)
    }

    fn load_slot(&mut self, slot: i64, store: &mut VariableStore) -> Result<(), GameSaveError> {
        self.inner.load_slot(slot, store)
    }

    fn delete_slot(&mut self, slot: i64) -> Result<(), GameSaveError> {
        self.inner.delete_slot(slot)
    }

    fn save_chara(&mut self, name: &str, mes: &str, charas: &[i64], store: &VariableStore) -> i64 {
        self.inner.save_chara(name, mes, charas, store)
    }

    fn load_chara(&mut self, name: &str, store: &mut VariableStore) -> i64 {
        self.inner.load_chara(name, store)
    }

    fn save_var(
        &mut self,
        name: &str,
        mes: &str,
        var_names: &[String],
        store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        self.inner.save_var(name, mes, var_names, store)
    }

    fn load_var(&mut self, name: &str, store: &mut VariableStore) -> i64 {
        self.inner.load_var(name, store)
    }

    fn reset_global(&mut self, store: &mut VariableStore) {
        self.inner.reset_global(store)
    }

    fn take_last_failure(&mut self) -> Option<GameSaveFailure> {
        // 1/0 方法的诊断存于内层 FsGameSave；必须显式转发，否则 trait 默认 None 会吞掉原因。
        self.inner.take_last_failure()
    }
}

impl<S: FlatStmtSource> Session<S> {
    /// W27-L4：给会话安装 headless 游戏菜单钩子（SAVEGAME/LOADGAME/SAVELOADGAME 落自动槽）。
    ///
    /// 会话构造时也可直接经 [`Session::from_image_with_global_game_save_and_host`]
    /// 传入 `Some(Box::new(HeadlessGameMenu::new(root)))`；本方法供已构造会话补装。
    pub fn install_headless_game_menu(
        &mut self,
        game_root: &Path,
        write_root: &Path,
        auto_slot: i64,
    ) {
        let menu = HeadlessGameMenu::with_roots(game_root, write_root, auto_slot);
        self.kernel.set_game_save(Some(Box::new(menu)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn headless_menu_forwards_take_last_failure_from_inner_fs() {
        let root = std::env::temp_dir().join(format!(
            "rusera_w27_l4_failure_forward_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create temp root");
        // 读配置用不存在的 game_root（取默认配置），写/读档根指向普通文件：
        // save_chara 写盘失败、load_chara/load_var 读取缺档，三条 1/0 路径都返回 0 并带原因。
        let blocked_root = root.join("blocked_root");
        std::fs::write(&blocked_root, b"not a directory").expect("create blocker file");
        let missing_game_root = root.join("missing_game");
        let mut menu = HeadlessGameMenu::with_roots(
            &missing_game_root,
            &blocked_root,
            HeadlessGameMenu::DEFAULT_AUTO_SLOT,
        );
        let mut store = VariableStore::new_system(0);

        assert_eq!(menu.save_chara("chara_a", "mes", &[], &store), 0);
        let saved = menu.take_last_failure().expect("wrapper must expose SAVECHARA failure");
        assert_eq!(saved.op, "SAVECHARA");
        assert!(saved.detail.contains("chara_a") && saved.detail.contains("写盘失败"), "{}", saved.detail);
        assert!(menu.take_last_failure().is_none(), "take through wrapper must clear inner detail");

        assert_eq!(menu.load_chara("chara_a", &mut store), 0);
        let loaded = menu.take_last_failure().expect("wrapper must expose LOADCHARA failure");
        assert_eq!(loaded.op, "LOADCHARA");
        assert!(loaded.detail.contains("chara_a") && loaded.detail.contains("缺档或读取失败"), "{}", loaded.detail);
        assert!(menu.take_last_failure().is_none());

        assert_eq!(menu.load_var("var_a", &mut store), 0);
        let var = menu.take_last_failure().expect("wrapper must expose LOADVAR failure");
        assert_eq!(var.op, "LOADVAR");
        assert!(var.detail.contains("var_a") && var.detail.contains("缺档或读取失败"), "{}", var.detail);
        assert!(menu.take_last_failure().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
