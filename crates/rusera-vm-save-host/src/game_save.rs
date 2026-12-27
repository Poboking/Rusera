//! W20-L1 存档/读档语句族的真实文件系统宿主实现（`rusera-vm-exec::GameSave`）。
//!
//! exec 不依赖本 crate；本模块把 exec 定义的 [`GameSave`] 钩子接到既有基建：
//! - 普通槽位 `SAVEDATA`/`LOADDATA`/`DELDATA` 一律走 [`slot_service::save_slot`] /
//!   [`slot_service::load_slot`]（SaveBridge 抓取/编码 + UniqueCode/版本门控 + 备份轮转），
//!   不另写第二套 capture/encode/门控；槽位字节文件名 `save{slot:02}.sav`（`fs_port.rs`）。
//! - `SAVECHARA`/`LOADCHARA` 落 `dat/chara_<name>.dat`（C# `VariableEvaluator.cs:2054-2057`
//!   `getSaveDataPathC`，`Program.cs:216-218` `DatDir=<ExeDir>/dat`），容器类别 CharVar(3)。
//! - `SAVEVAR`/`LOADVAR` 落 `dat/var_<name>.dat`（C# `VariableEvaluator.cs:2049-2052`
//!   `getSaveDataPathV`），容器类别 Var(2)。
//! - `RESETGLOBAL` 复位 store 侧全局/角色变量仓储（exec 扁平全局槽由 `KernelExec` 另清）。
//!
//! 语义锚（C# 1.824 基线，`reference/emuera-cs/`）：
//! - `SAVEDATA` 写档：`VariableEvaluator.cs:2644-2686`（`SaveTo`，header 含 saveText）；
//!   参数校验在 `Process.cs:1327-1349`（exec 层）。
//! - `LOADDATA` 缺档：`VariableEvaluator.cs:2687-2730`（`LoadFrom` → `ExeEE(NotExistPath)`）。
//! - `SAVECHARA`/`LOADCHARA`：`VariableEvaluator.cs:2248-2309`（`RESULT=1/0`；缺档/门控不过 → 0）。
//! - `SAVEVAR`/`LOADVAR`：`VariableEvaluator.cs:2332-2408`（`RESULT=1/0`）。
//! - `RESETGLOBAL`：`VariableEvaluator.cs:1348`（`ResetGlobalData`）。
//!
//! 已知近似（TODO(verify)，不伪装成原版逐字节）：
//! - 子集写：`SAVECHARA` 经 `save_chara(charas)` → `BridgeOptions.chara_positions`（r11）、
//!   `SAVEVAR` 经 `save_var_named(var_names)` → `BridgeOptions.var_names`（r16），只抓脚本
//!   显式列出的角色 NO / 变量名；空名单 = 全量（对齐 C# 空参全量口径）。
//! - `LOADCHARA` 读侧（r20 对齐 4.981 权威，`VariableEvaluator.cs:2663-2709`，
//!   `CharacterList.AddRange` 在 `:2694`）：C# 把每个读到的 `CharacterData` 无条件追加到
//!   角色列表末尾（非按 NO 覆写、不去重）；Rust `SaveBridge::apply_charvar_blocks` 以
//!   `active_chara_count()` 为基址按块序写 `base+i`，写前 `ensure_chara_capacity`（l2 r15，
//!   `store.rs:711`）扩容 + `set_active_chara_count` 激活。复刻语料
//!   `eraTW4.981-261116-EAGLOV3/ERB` 全量 `SAVECHARA`/`LOADCHARA` 命中 0（该语料不使用角色
//!   档族），追加语义由 `w28_l5_chara_subset.rs` 定向测试锁定，真机 round-trip 待宿主。
//! - `SAVEGAME`/`LOADGAME` 在 C# 是交互式存档/读档菜单状态（`FunctionIdentifier.cs:2956-2980`），
//!   headless 内核无菜单宿主；trait 默认显式 Fault，本实现不伪造快速槽位。
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use rusera_vm_exec::{GameSave, GameSaveError, GameSaveFailure};
use rusera_vm_ports::save::SavePort;
use rusera_vm_store::VariableStore;

use crate::bridge::{BridgeOptions, SaveBridge, SaveMeta, SaveScope};
use crate::fs_global::SaveConfig;
use crate::fs_port::FsSavePort;
use crate::slot_service::{self, BackupPolicy, SlotLoadRequest, SlotSaveRequest};
use crate::{check_version, unique_code_equal_to, GameBaseData, Save};

/// 真实文件系统存档钩子。持有游戏根与按 `emuera.config` 解析的存档开关/门控基。
pub struct FsGameSave {
    root: PathBuf,
    config: SaveConfig,
    game_base: GameBaseData,
    meta: SaveMeta,
    options: BridgeOptions,
    compress: bool,
    backup: BackupPolicy,
    /// 文本 Normal 槽位读侧段集（宿主按游戏版本注入；None=Classic6 默认）。
    text_read_options: Option<crate::text::TextReadOptions>,
    config_error: Option<crate::SaveError>,
    /// 可选失败观察者：GameSave API 仍返回 0，但宿主可收到被折叠原因（诊断不改语义）。
    failure_observer: Option<Box<dyn Fn(&str, &str) + Send>>,
    /// 最近一次 1/0 方法失败的诊断（与 observer 并行保留；`take_last_failure` 取走即清）。
    last_failure: Option<GameSaveFailure>,
}

impl FsGameSave {
    /// 以宿主 `game_root`（realturn `--game-root` / desktop `--game-dir`）建钩子；
    /// 配置读 `<root>/emuera.config`，GameBase 读 `<root>/GAMEBASE.CSV`（与
    /// [`crate::FsSaveFilePort`] 同源），使槽位 UniqueCode/版本门控与真实 PC 档一致。
    pub fn new(game_root: &Path) -> Self {
        Self::build(game_root, game_root)
    }

    /// 种子根（`emuera.config` / `GAMEBASE.CSV`）与可写根（`sav/`、`dat/` 落点）分离构造。
    pub fn new_with_write_root(game_root: &Path, write_root: &Path) -> Self {
        Self::build(game_root, write_root)
    }

    fn build(game_root: &Path, write_root: &Path) -> Self {
        let (config, config_error) = match SaveConfig::try_from_emuera_config(&game_root.join("emuera.config")) {
            Ok(config) => (config, None),
            Err(error) => (SaveConfig::default(), Some(error)),
        };
        let gb = rusera_vm_runtime::load_game_base(game_root);
        let game_base = GameBaseData {
            game_code: gb.game_code,
            version: gb.version,
            allow_version: gb.allow_version,
            version_defined: Some(gb.version != 0),
        };
        let meta = SaveMeta {
            unique_code: gb.game_code,
            script_version: gb.version,
            description: String::new(),
        };
        Self::assemble(game_root, write_root, config, game_base, meta, config_error)
    }

    fn assemble(
        _game_root: &Path,
        write_root: &Path,
        config: SaveConfig,
        game_base: GameBaseData,
        meta: SaveMeta,
        config_error: Option<crate::SaveError>,
    ) -> Self {
        // Normal 槽位（SAVEDATA/LOADDATA）按 SystemSaveInBinary 选 binary/文本；
        // CharVar/Var 独立 dat 容器在 save_chara/save_var 内强制 binary（文本 codec 未覆盖）。
        let system_save_in_binary = config.system_save_in_binary;
        Self {
            root: write_root.to_path_buf(),
            compress: config.compress_save_data,
            backup: BackupPolicy::default(),
            config,
            game_base,
            meta,
            options: BridgeOptions {
                user_savedata: None,
                system_save_in_binary,
                chara_positions: None,
                var_names: None,
                text_segments: crate::text::TextExtensionSegments::Classic6,
            },
            text_read_options: None,
            config_error,
            failure_observer: None,
            last_failure: None,
        }
    }

    /// 安装/卸载 SAVECHARA/LOADCHARA/LOADVAR 的 RESULT=0 原因观察者。
    pub fn set_failure_observer(&mut self, observer: Option<Box<dyn Fn(&str, &str) + Send>>) {
        self.failure_observer = observer;
    }

    fn report_failure(&mut self, op: &str, detail: impl Into<String>) {
        // detail 只构造一次：observer 先借用，随后 move 进 last_failure。
        let detail = detail.into();
        if let Some(observer) = &self.failure_observer {
            observer(op, &detail);
        }
        self.last_failure = Some(GameSaveFailure::new(op, detail));
    }

    /// 覆写存档开关（与 `EffectiveConfig` 对齐）。
    pub fn with_save_config(mut self, config: SaveConfig) -> Self {
        self.compress = config.compress_save_data;
        self.options.system_save_in_binary = config.system_save_in_binary;
        self.config = config;
        self.config_error = None;
        self
    }

    /// 构造时读取 emuera.config 的分类错误；由 `with_save_config` 注入最终配置后清除。
    pub fn config_error(&self) -> Option<&crate::SaveError> {
        self.config_error.as_ref()
    }

    fn require_config(&self) -> Result<(), GameSaveError> {
        self.config_error.as_ref().map_or(Ok(()), |error| Err(fault("存档配置", error)))
    }

    /// 当前可写游戏根（诊断/测试用）。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 注入文本槽位读侧段集：读 PC 4.981 Float9 文本档传
    /// `TextReadOptions { segments: TextExtensionSegments::Float9, ..Default::default() }`
    /// （Kotlin `SaveTextFormat.kt:629`）。段集不由档内标记自动探测——fork 与 4.980 的扩展区
    /// 标记同为 `__EMUERA_1808_STRAT__`，盘上无法区分 6/9 段（`SaveTextFormat.kt:99,717-718`），
    /// 故由宿主按游戏版本配置决定；不调用本方法时维持 Classic6（既有字节口径）。
    pub fn with_text_read_options(
        mut self,
        options: crate::text::TextReadOptions,
    ) -> Self {
        // 同一会话读写必须使用同一段集（4.980 Classic6 / 4.981 Float9）。
        self.options.text_segments = options.segments;
        self.text_read_options = Some(options);
        self
    }

    /// `dat/` 目录（C# `Program.DatDir`，`Program.cs:216-218`）。
    fn dat_dir(&self) -> PathBuf {
        self.root.join("dat")
    }

    /// `dat/chara_<name>.dat`（C# `VariableEvaluator.cs:2054-2057`）。
    fn chara_path(&self, name: &str) -> PathBuf {
        self.dat_dir().join(format!("chara_{}.dat", safe_dat_name(name)))
    }

    /// `dat/var_<name>.dat`（C# `VariableEvaluator.cs:2049-2052`）。
    fn var_path(&self, name: &str) -> PathBuf {
        self.dat_dir().join(format!("var_{}.dat", safe_dat_name(name)))
    }

    /// 构造一对指向同一根的槽位端口：`port` 走 `SavePort`，`backup` 走 `SlotBackup`
    /// （`slot_service` 要求两个独立实例，见 `slot_service.rs:291-292` 测试范式）。
    fn slot_ports(&self) -> (FsSavePort, FsSavePort) {
        let port = FsSavePort::new(&self.root).with_save_folder(self.config.use_save_folder);
        let backup = FsSavePort::new(&self.root).with_save_folder(self.config.use_save_folder);
        (port, backup)
    }

    /// SAVEVAR 子集生产入口（exec `GameSave::save_var` trait 扩参前的 save 侧高层接缝）。
    ///
    /// `var_names` 为空 = 全量可写用户变量（与 trait [`GameSave::save_var`] 一致）；非空 = 只抓
    /// 这些变量名（大小写不敏感，经 [`BridgeOptions::var_names`] 过滤，读侧 `apply` 按 entry 键名
    /// 对称写回）。对齐 C# `SAVEVAR(name, mes, vars[])` 显式变量子集
    /// （`VariableEvaluator.cs:2332-2408`）。exec 侧接线片段见 W28-L5r16 交付。
    pub fn save_var_named(
        &mut self,
        name: &str,
        mes: &str,
        var_names: &[String],
        store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        self.write_var_dat(name, mes, var_names, store)
    }

    /// SAVEVAR dat 写盘共享核：`SaveBridge::capture(Var)` → 强制 binary 编码 → 原子写
    /// `dat/var_<name>.dat`。`var_names` 空 = 全量；非空注入 [`BridgeOptions::var_names`] 子集过滤。
    fn write_var_dat(
        &self,
        name: &str,
        mes: &str,
        var_names: &[String],
        store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        self.require_config()?;
        let path = self.var_path(name);
        let mut meta = self.meta.clone();
        meta.description = mes.to_string();
        // Var dat 容器固定 binary（文本 codec 未覆盖）；子集过滤在 capture_variables 按名生效，
        // 读侧 apply 按 entry 键名写回，子集读写对称。
        let mut var_options = self.options.clone();
        var_options.system_save_in_binary = true;
        var_options.var_names = if var_names.is_empty() {
            None
        } else {
            Some(var_names.to_vec())
        };
        let save = SaveBridge::capture(store, SaveScope::Var, meta, &var_options)
            .map_err(|e| fault("SAVEVAR", e))?;
        let bytes = save.encode();
        crate::fs_atomic::atomic_write(&path, &bytes).map_err(|e| fault("SAVEVAR write", e))?;
        Ok(())
    }
}

/// 把脚本传入的档名清洗成安全文件名片段：保留 Unicode 与常见标点，去掉路径分隔符、
/// 盘符/通配/控制字符与首尾点，杜绝 `../` 穿越（C# `CheckDatFilename` 的 Rust 侧保守近似）。
fn safe_dat_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(
                c,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
            ) || c.is_control()
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim().to_string();
    if cleaned.is_empty() {
        "unnamed".to_string()
    } else {
        cleaned
    }
}

fn fault<E: std::fmt::Display>(op: &str, e: E) -> GameSaveError {
    GameSaveError::fault(format!("{op}: {e}"))
}

impl GameSave for FsGameSave {
    fn save_slot(
        &mut self,
        slot: i64,
        save_text: &str,
        store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        self.require_config()?;
        let slot_i32 = i32::try_from(slot).map_err(|_| fault("SAVEDATA", format!("槽位号超出 i32 范围: {slot}")))?;
        let (mut port, mut backup) = self.slot_ports();
        // saveText 写进档头 description（C# SaveToStreamBinary 的 saveDataText，
        // VariableEvaluator.cs:2591-2607）；每次调用覆盖 meta，避免串档。
        let mut meta = self.meta.clone();
        meta.description = save_text.to_string();
        let outcome = slot_service::save_slot(
            &mut port,
            Some(&mut backup),
            SlotSaveRequest {
                slot: slot_i32,
                store,
                game_base: &self.game_base,
                meta,
                options: &self.options,
                compress: self.compress,
                backup: self.backup,
            },
        )
        .map_err(|e| fault("SAVEDATA", e))?;
        let _ = outcome;
        Ok(())
    }

    fn load_slot(&mut self, slot: i64, store: &mut VariableStore) -> Result<(), GameSaveError> {
        self.require_config()?;
        let slot_i32 = i32::try_from(slot).map_err(|_| fault("LOADDATA", format!("槽位号超出 i32 范围: {slot}")))?;
        let (mut port, _backup) = self.slot_ports();
        slot_service::load_slot(
            &mut port,
            SlotLoadRequest {
                slot: slot_i32,
                store,
                game_base: &self.game_base,
                text_read_options: self.text_read_options,
            },
        )
        .map_err(|e| fault("LOADDATA", e))?;
        Ok(())
    }

    fn delete_slot(&mut self, slot: i64) -> Result<(), GameSaveError> {
        self.require_config()?;
        let slot_i32 = i32::try_from(slot).map_err(|_| fault("DELDATA", format!("槽位号超出 i32 范围: {slot}")))?;
        let (mut port, _backup) = self.slot_ports();
        // 缺档幂等（FsSavePort::delete 缺失返回 Ok(false)）；只读/权限 IO 错误收敛 CodeEE
        // （C# DelData 对只读档抛 CodeEE，VariableEvaluator.cs:2687-2730）。
        port.delete(slot_i32)
            .map(|_| ())
            .map_err(|e| GameSaveError::code(format!("DELDATA: {e}")))
    }

    fn save_chara(
        &mut self,
        name: &str,
        mes: &str,
        charas: &[i64],
        store: &VariableStore,
    ) -> i64 {
        self.last_failure = None;
        if let Some(error) = &self.config_error {
            self.report_failure("SAVECHARA", format!("{name}: 存档配置不可用: {error}"));
            return 0;
        }
        // SAVECHARA 子集：charas 为角色槽位列表（exec `h_save_chara` 求值的角色位置）。
        // 空列表 = 无第三参/未指定 → 全量抓取（保全量 dat 字节口径与无参用例）；
        // 非空时经 BridgeOptions.chara_positions 只抓指定槽位，读侧按块内 NO 对称写回。
        // dat 容器固定 binary（CharVar 文本 codec 未覆盖），不受 Normal 槽位开关影响。
        let path = self.chara_path(name);
        let mut meta = self.meta.clone();
        meta.description = mes.to_string();
        let mut char_options = self.options.clone();
        char_options.system_save_in_binary = true;
        // 负值不是角色位置。全负名单等同未给出有效子集，不能变成 Some(空) 抓取 0 个角色。
        let positions: Vec<usize> = charas
            .iter()
            .filter(|&&p| p >= 0)
            .filter_map(|&p| usize::try_from(p).ok())
            .collect();
        if !positions.is_empty() {
            char_options.chara_positions = Some(positions);
        }
        let captured = SaveBridge::capture(store, SaveScope::CharVar, meta, &char_options);
        let save = match captured {
            Ok(save) => save,
            Err(error) => {
                self.report_failure("SAVECHARA", format!("{name}: 抓取失败: {error}"));
                return 0;
            }
        };
        let bytes = save.encode();
        // dat 容器固定 binary；经原子写核落盘（失败仍按 C# SAVECHARA RESULT=0 收敛）。
        if let Err(error) = crate::fs_atomic::atomic_write(&path, &bytes) {
            self.report_failure("SAVECHARA", format!("{name}: 写盘失败: {error}"));
            return 0;
        }
        1
    }

    fn load_chara(&mut self, name: &str, store: &mut VariableStore) -> i64 {
        self.last_failure = None;
        if let Some(error) = &self.config_error {
            self.report_failure("LOADCHARA", format!("{name}: 存档配置不可用: {error}"));
            return 0;
        }
        let path = self.chara_path(name);
        let Ok(bytes) = fs::read(&path) else {
            self.report_failure("LOADCHARA", format!("{name}: 缺档或读取失败 {}", path.display()));
            return 0; // C# LoadChara 缺档 → RESULT=0（VariableEvaluator.cs:2289-2292）。
        };
        let Ok(save) = crate::decode(&bytes) else {
            self.report_failure("LOADCHARA", format!("{name}: 存档解码失败"));
            return 0;
        };
        let Save::Binary(binary) = &save else {
            self.report_failure("LOADCHARA", format!("{name}: 字符变量档不是二进制容器"));
            return 0;
        };
        if binary.file_type() != 3 {
            self.report_failure("LOADCHARA", format!("{name}: 文件类型 {} 不是 CharVar(3)", binary.file_type()));
            return 0; // CharVar
        }
        if !unique_code_equal_to(&self.game_base, binary.unique_code) {
            self.report_failure("LOADCHARA", format!("{name}: uniqueCode 不一致"));
            return 0;
        }
        if !check_version(&self.game_base, binary.script_version, None) {
            self.report_failure("LOADCHARA", format!("{name}: scriptVersion 不兼容"));
            return 0;
        }
        match SaveBridge::apply(&save, store, SaveScope::CharVar) {
            Ok(_) => 1,
            Err(error) => {
                self.report_failure("LOADCHARA", format!("{name}: 应用失败: {error}"));
                0
            }
        }
    }

    fn save_var(
        &mut self,
        name: &str,
        mes: &str,
        var_names: &[String],
        store: &VariableStore,
    ) -> Result<(), GameSaveError> {
        // W28-L5 r17 契约：exec `GameSave::save_var` 扩 `var_names`（紧挨 `store` 前）；
        // 空名单 = 全量用户变量，非空经 [`FsGameSave::save_var_named`] → `BridgeOptions.var_names`
        // 子集过滤（读侧按 entry 键名对称写回）。
        self.save_var_named(name, mes, var_names, store)
    }

    fn load_var(&mut self, name: &str, store: &mut VariableStore) -> i64 {
        self.last_failure = None;
        if let Some(error) = &self.config_error {
            self.report_failure("LOADVAR", format!("{name}: 存档配置不可用: {error}"));
            return 0;
        }
        let path = self.var_path(name);
        let Ok(bytes) = fs::read(&path) else {
            self.report_failure("LOADVAR", format!("{name}: 缺档或读取失败 {}", path.display()));
            return 0; // C# LoadVariable 缺档 → RESULT=0（VariableEvaluator.cs:2372-2375）。
        };
        let Ok(save) = crate::decode(&bytes) else {
            self.report_failure("LOADVAR", format!("{name}: 存档解码失败"));
            return 0;
        };
        let Save::Binary(binary) = &save else {
            self.report_failure("LOADVAR", format!("{name}: 变量档不是二进制容器"));
            return 0;
        };
        if binary.file_type() != 2 {
            self.report_failure("LOADVAR", format!("{name}: 文件类型 {} 不是 Var(2)", binary.file_type()));
            return 0; // Var
        }
        if !unique_code_equal_to(&self.game_base, binary.unique_code) {
            self.report_failure("LOADVAR", format!("{name}: uniqueCode 不一致"));
            return 0;
        }
        if !check_version(&self.game_base, binary.script_version, None) {
            self.report_failure("LOADVAR", format!("{name}: scriptVersion 不兼容"));
            return 0;
        }
        match SaveBridge::apply(&save, store, SaveScope::Var) {
            Ok(_) => 1,
            Err(error) => {
                self.report_failure("LOADVAR", format!("{name}: 应用失败: {error}"));
                0
            }
        }
    }

    fn reset_global(&mut self, store: &mut VariableStore) {
        // C# ResetGlobalData（VariableEvaluator.cs:1348）：清全局/角色变量并还原默认值。
        // exec 侧 KernelExec::reset_global_data 已复位扁平 globals_int/str/real 槽到镜像初值；
        // 这里补 store 仓储侧（g_int*/g_str*/角色块 + 全局浮点默认值）。
        store.reset_values();
        store.reset_global_float_values();
    }

    fn take_last_failure(&mut self) -> Option<GameSaveFailure> {
        self.last_failure.take()
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn folded_load_failures_still_return_zero_but_report_op_and_reason() {
        let dir = std::env::temp_dir().join(format!(
            "rusera_game_save_diag_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(dir.join("dat")).unwrap();
        let mut game = FsGameSave::new(&dir);
        let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let sink = Arc::clone(&seen);
        game.set_failure_observer(Some(Box::new(move |op, detail| {
            sink.lock().unwrap().push((op.to_string(), detail.to_string()));
        })));
        std::fs::write(game.var_path("corrupt"), b"not a save").unwrap();
        let mut store = VariableStore::new_system(1);
        assert_eq!(game.load_chara("missing", &mut store), 0);
        assert_eq!(game.load_var("missing", &mut store), 0);
        assert_eq!(game.load_var("corrupt", &mut store), 0);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert_eq!(seen[0].0, "LOADCHARA");
        assert!(seen[0].1.contains("missing") && seen[0].1.contains("缺档或读取失败"), "{seen:?}");
        assert_eq!(seen[1].0, "LOADVAR");
        assert!(seen[1].1.contains("missing") && seen[1].1.contains("缺档或读取失败"), "{seen:?}");
        assert_eq!(seen[2].0, "LOADVAR");
        assert!(seen[2].1.contains("corrupt") && seen[2].1.contains("不是二进制容器"), "{seen:?}");
        drop(seen);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folded_failures_store_op_and_detail_until_taken_and_success_clears_old() {
        let dir = std::env::temp_dir().join(format!(
            "rusera_game_save_take_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("dat")).unwrap();
        let mut game = FsGameSave::new(&dir);
        let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let sink = Arc::clone(&seen);
        game.set_failure_observer(Some(Box::new(move |op, detail| {
            sink.lock().unwrap().push((op.to_string(), detail.to_string()));
        })));
        std::fs::write(game.var_path("corrupt"), b"not a save").unwrap();
        let mut store = VariableStore::new_system(1);

        // 1) 缺档：RESULT 仍为 0，take 取到 op + 具体 detail；二次 take 为 None。
        assert_eq!(game.load_chara("missing", &mut store), 0);
        let failure = game.take_last_failure().expect("LOADCHARA failure detail");
        assert_eq!(failure.op, "LOADCHARA");
        assert!(
            failure.detail.contains("missing") && failure.detail.contains("缺档或读取失败"),
            "detail={}",
            failure.detail
        );
        assert!(game.take_last_failure().is_none(), "take must clear stored failure");

        // 2) 解码/类型失败：不同 op 的 detail 独立保留，observer 仍被调用。
        assert_eq!(game.load_var("corrupt", &mut store), 0);
        let failure = game.take_last_failure().expect("LOADVAR failure detail");
        assert_eq!(failure.op, "LOADVAR");
        assert!(failure.detail.contains("corrupt") && failure.detail.contains("不是二进制容器"), "detail={}", failure.detail);
        assert!(game.take_last_failure().is_none());
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2, "{seen:?}");
            assert_eq!(seen[0].0, "LOADCHARA");
            assert_eq!(seen[1].0, "LOADVAR");
            assert!(seen[0].1.contains("missing") && seen[0].1.contains("缺档或读取失败"), "{seen:?}");
            assert_eq!(seen[1].1, failure.detail);
        }

        // 3) 先留一条旧失败，再执行成功 1/0 写档：返回值仍 1，旧诊断被清且不产生新失败。
        assert_eq!(game.load_chara("stale", &mut store), 0);
        assert!(game.take_last_failure().is_some());
        assert_eq!(game.load_chara("stale2", &mut store), 0);
        assert!(game.take_last_failure().is_some(), "second failure refreshed detail");
        let seen_before = seen.lock().unwrap().len();
        assert_eq!(
            game.save_chara("clean", "描述", &[], &store),
            1,
            "valid temp dat dir should persist chara save"
        );
        assert!(
            game.take_last_failure().is_none(),
            "successful 1/0 call must leave no failure detail"
        );
        assert_eq!(
            seen.lock().unwrap().len(),
            seen_before,
            "success must not emit a failure observation"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_chara_write_failure_reports_op_and_detail() {
        let dir = std::env::temp_dir().join(format!(
            "rusera_game_save_write_fail_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // write_root 指向普通文件：chara_path 落在该文件之下，atomic_write 必失败。
        let blocked_root = dir.join("blocked_root");
        std::fs::write(&blocked_root, b"not a directory").unwrap();
        let mut game = FsGameSave::new(&blocked_root);
        let store = VariableStore::new_system(0);
        assert_eq!(game.save_chara("chara_x", "mes", &[], &store), 0);
        let failure = game.take_last_failure().expect("SAVECHARA write failure detail");
        assert_eq!(failure.op, "SAVECHARA");
        assert!(
            failure.detail.contains("chara_x") && failure.detail.contains("写盘失败"),
            "detail={}",
            failure.detail
        );
        assert!(game.take_last_failure().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
