//! 文件系统全局存档钩子（`LOADGLOBAL` / `SAVEGLOBAL`）的共享实现（W17-L3 下沉）。
//!
//! 从 `rusera-realturn/src/global_save.rs` 迁移而来：realturn 驱动与 `rusera-desktop`
//! 宿主共用同一份真实文件读写 semantics，避免两份实现漂移。`rusera-realturn::global_save`
//! 保留同名 re-export，L2 调用方（`driver.rs` / `save_port.rs`）零改动。
//!
//! 语义锚（C# 1.824 基线）：
//! - `VariableEvaluator.cs:2474-2511`（`SaveGlobal`）：`Config.CreateSavDir()` →
//!   `FileStream(FileMode.Create)` → header/`EraSaveFileType.Global`/`ScriptUniqueCode`/
//!   `ScriptVersion`/`""` → `SaveGlobalToStreamBinary` → `WriteEOF` → 全局 EM 段 → `WriteEOF`。
//!   任何 `SystemException` 收敛成 `CodeEE(Lang.Error.ErrorSavingGlobalData)`。
//! - `VariableEvaluator.cs:2513-2589`（`LoadGlobal`）：无档 → `false`（不碰状态）；
//!   类别不符 / `UniqueCodeEqualTo` 不过 / `CheckVersion` 不过 / 读或还原抛错 → `false`，不抛错。
//! - `Config.cs:470-486`：`SavDir = ExeDir + "sav/"`（`UseSaveFolder`）否则 `ExeDir`；
//!   `Config.cs:367/371`：两个开关来自 `emuera.config`（`ConfigData.cs` `UseSaveFolder`/`SystemSaveInBinary`）。
//! - `ConfigData.cs:97/107/128`：默认值均 false；`ConfigItem.cs:233-250` bool 文法
//!   （整数非零 / YES,TRUE,前 / NO,FALSE,後）。
//! - Kotlin 口径（Android 端）：`core/save/SaveConfig.kt`（rusera 生产档 binary/zip/sav-folder 全 true）。
//!
//! 本模块只做「钩子 → SaveBridge/Fs」的胶水，存档编码与变量映射全部在本 crate
//! （[`crate::bridge`]）；它是宿主层共享件，不是产品存档路径。
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use rusera_vm_config::{ConfigKey, EffectiveConfig};
use rusera_vm_exec::GlobalSave;
use rusera_vm_store::VariableStore;

use crate::bridge::{BridgeOptions, SaveBridge, SaveMeta, SaveScope};
use crate::{check_version, unique_code_equal_to, GameBaseData, Save};

/// `emuera.config` 里与存档有关的开关/槽数（默认值同 C# `ConfigData.cs:97/107/128`
/// 与 `SaveDataNos` 夹取 [20,80]）。
///
/// W15-SaveCfg P3-③：不再在本 crate 手工 split `KEY:VALUE`，统一由
/// [`EffectiveConfig::load_emuera_config_bytes`] 解析（ConfigStore + 原版夹取链），
/// 本结构只是存档消费点的类型化视图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveConfig {
    pub use_save_folder: bool,
    pub system_save_in_binary: bool,
    pub compress_save_data: bool,
    /// `SAVE DATA NOS`（存档槽位数，夹取 [20,80]；C# `ConfigData.SaveDataNos`）。
    pub save_data_nos: i32,
}

impl Default for SaveConfig {
    fn default() -> Self {
        Self {
            use_save_folder: false,
            system_save_in_binary: false,
            compress_save_data: false,
            save_data_nos: 20,
        }
    }
}

impl SaveConfig {
    /// 从 `emuera.config` 读存档开关。仅 NotFound 使用默认值；权限/IO 失败返回
    /// `ErrorKind::Io`，带路径与原 IO 文案，不再伪装成默认配置。
    pub fn try_from_emuera_config(path: &Path) -> Result<Self, crate::SaveError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(crate::SaveError::new(
                    crate::ErrorKind::Io,
                    0,
                    format!("读取存档配置 {} 失败: {error}", path.display()),
                ))
            }
        };
        let loaded = EffectiveConfig::load_emuera_config_bytes(&bytes);
        let eff = &loaded.effective;
        Ok(Self {
            use_save_folder: eff.bool(ConfigKey::UseSaveFolder),
            system_save_in_binary: eff.bool(ConfigKey::SystemSaveInBinary),
            compress_save_data: eff.bool(ConfigKey::ZipSaveData),
            // 双保险夹取：ConfigStore 解析链已夹取，这里再 clamp 一次保证消费点口径。
            save_data_nos: eff.int(ConfigKey::SaveDataNos).clamp(20, 80),
        })
    }

    /// 兼容名称现返回分类结果；文件缺失仍是 `Ok(Default)`，读错误是 `Err(Io)`。
    pub fn from_emuera_config(path: &Path) -> Result<Self, crate::SaveError> {
        Self::try_from_emuera_config(path)
    }

    /// 从会话最终生效的 `EffectiveConfig`（含 `_Replace.csv` 与壳层覆写）派生存档开关。
    pub fn from_effective(eff: &EffectiveConfig) -> Self {
        Self {
            use_save_folder: eff.bool(ConfigKey::UseSaveFolder),
            system_save_in_binary: eff.bool(ConfigKey::SystemSaveInBinary),
            compress_save_data: eff.bool(ConfigKey::ZipSaveData),
            save_data_nos: eff.int(ConfigKey::SaveDataNos).clamp(20, 80),
        }
    }
}

/// 文件系统上的全局存档钩子（`global.sav`）。
pub struct FsGlobalSave {
    /// 可写根目录（`global.sav` 所在根）。
    root: PathBuf,
    /// 完整路径：`<root>/sav/global.sav` 或 `<root>/global.sav`（`Config.cs:470-486`）。
    path: PathBuf,
    config: SaveConfig,
    /// 存进 header 的元数据。GameBase 装配位（`GAMEBASE` 常量 / `ScriptUniqueCode`）尚未接进
    /// Rust 内核，这里用 `SaveMeta::default()`（unique_code=0），读侧也用 `GameBaseData::new(0,0)`
    /// 对齐：自写档 unique_code=0 经 [`crate::unique_code_equal_to`] 的 0 豁免可读回（`compat.rs:44-45`，
    /// C# `GameBase.cs:60-67`）。真实 PC 档头部 UniqueCode 非零，而读侧 `game_code=0`，门判 false
    /// 拒收（`load_global` 见本文件 :179-181）——这是 compat 门的忠实行为（`compat.rs` 有 0 豁免/
    /// 相等/不等三分支测试），待 host/boot 注入真实 `ScriptUniqueCode` 后即可读真实 PC 档（禁改面接线）。
    meta: SaveMeta,
    /// 读侧版本门（`GameBase.cs:60-80`，见 `rusera-vm-save::compat`）。
    game_base: GameBaseData,
    config_error: Option<crate::SaveError>,
}

impl FsGlobalSave {
    /// 以宿主 `game_root` 建钩子；配置读 `<root>/emuera.config`，身份读 `GAMEBASE.CSV`。
    /// 注意：不在此处创建 `sav/` 目录（写时 `Config.CreateSavDir` 懒创建，`Config.cs:543-548`）。
    pub fn new(game_root: &Path) -> Self {
        Self::new_with_write_root(game_root, game_root)
    }

    /// 种子根（`emuera.config` / `GAMEBASE.CSV`）与可写根分离的构造：落盘在 `write_root`。
    pub fn new_with_write_root(game_root: &Path, write_root: &Path) -> Self {
        let (config, config_error) = match SaveConfig::try_from_emuera_config(&game_root.join("emuera.config")) {
            Ok(config) => (config, None),
            Err(error) => (SaveConfig::default(), Some(error)),
        };
        let gb = rusera_vm_runtime::load_game_base(game_root);
        Self {
            root: write_root.to_path_buf(),
            path: global_path(write_root, config.use_save_folder),
            config,
            meta: SaveMeta {
                unique_code: gb.game_code,
                script_version: gb.version,
                description: String::new(),
            },
            game_base: GameBaseData {
                game_code: gb.game_code,
                version: gb.version,
                allow_version: gb.allow_version,
                version_defined: Some(gb.version != 0),
            },
            config_error,
        }
    }

    /// 覆写存档开关（与 `EffectiveConfig` 对齐），同步重算 `global.sav` 路径。
    pub fn with_save_config(mut self, config: SaveConfig) -> Self {
        self.config = config;
        self.config_error = None;
        self.path = global_path(&self.root, self.config.use_save_folder);
        self
    }

    /// 当前 `global.sav` 完整路径（诊断/测试用）。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 当前生效的配置（诊断/测试用）。
    pub fn config(&self) -> &SaveConfig {
        &self.config
    }

    /// 构造时读取 emuera.config 的分类错误；显式 `with_save_config` 注入后清除。
    pub fn config_error(&self) -> Option<&crate::SaveError> {
        self.config_error.as_ref()
    }

    fn require_config(&self) -> Result<(), String> {
        self.config_error.as_ref().map_or(Ok(()), |error| Err(error.to_string()))
    }
}

/// `Config.cs:470-486` + `VariableEvaluator.cs:2018`（`getSaveDataPathG`）：
/// `sav/` 开了就 `<root>/sav/global.sav`，否则 `<root>/global.sav`。
pub fn global_path(game_root: &Path, use_save_folder: bool) -> PathBuf {
    if use_save_folder {
        game_root.join("sav").join("global.sav")
    } else {
        game_root.join("global.sav")
    }
}

impl GlobalSave for FsGlobalSave {
    /// `SAVEGLOBAL`：抓取全局域 → 编码（binary/zip 按配置）→ 原子密度最低的普通写
    /// （`FileMode.Create` 截断重写，`VariableEvaluator.cs:2480`）。
    /// 注：C# 文本档（`SystemSaveInBinary=false`）写 `EraDataWriter` 文本；Rust 侧经
    /// [`crate::text_global`] 走 `write_text(Global)` 全链（GLOBAL/GLOBALS 聚合槽 + EMU_START 用户段），
    /// 写回失败由 exec 按 `VariableEvaluator.cs:2506-2509` 收敛成 `CodeEE(ErrorSavingGlobalData)`。
    fn save_global(&mut self, store: &VariableStore) -> Result<(), String> {
        self.require_config()?;
        if !self.config.system_save_in_binary {
            let bytes = crate::text_global::capture_text_global_bytes(
                store,
                &self.meta,
                &BridgeOptions::default(),
                &crate::TextWriteOptions::default(),
            )
            .map_err(|e| format!("capture text global: {e}"))?;
            crate::fs_atomic::atomic_write(&self.path, &bytes)
                .map_err(|e| format!("write {}: {e}", self.path.display()))?;
            return Ok(());
        }
        let mut save = SaveBridge::capture(
            store,
            SaveScope::Global,
            self.meta.clone(),
            &BridgeOptions::default(),
        )
        .map_err(|e| format!("capture global: {e}"))?;
        if let Save::Binary(binary) = &mut save {
            // C# `EraBinaryDataWriter` 是否 gzip 由 `Config.ZipSaveData` 决定；
            // `bridge.capture` 固定 `compressed=false`，这里按配置覆写。
            binary.compressed = self.config.compress_save_data;
        }
        let bytes = save.encode();
        crate::fs_atomic::atomic_write(&self.path, &bytes)
            .map_err(|e| format!("write {}: {e}", self.path.display()))?;
        Ok(())
    }

    /// `LOADGLOBAL`：严格照 `VariableEvaluator.cs:2513-2589` 的顺序：
    /// ① 文件不存在 → false（不动 store）；② 解码/分类失败 → false；
    /// ③ 文件类别必须是 Global（`file_type()==1`）；④ `UniqueCodeEqualTo`；
    /// ⑤ `CheckVersion`；⑥ `SaveBridge::apply`（未知键进 report，不覆写 store 以外状态）。
    /// 任何一步失败都只返回 false（C# 的 `catch { return false; }` 口径）。
    fn load_global(&mut self, store: &mut VariableStore) -> bool {
        if self.config_error.is_some() {
            return false;
        }
        let Ok(bytes) = fs::read(&self.path) else {
            return false;
        };
        match crate::decode(&bytes) {
            Ok(Save::Binary(binary)) => {
                if binary.file_type() != 1 {
                    return false;
                }
                if !unique_code_equal_to(&self.game_base, binary.unique_code) {
                    return false;
                }
                if !check_version(&self.game_base, binary.script_version, None) {
                    return false;
                }
                SaveBridge::apply(&Save::Binary(binary), store, SaveScope::Global).is_ok()
            }
            // 文本 global.sav（systemSaveInBinary=false）：read_text + 门控 + 应用。
            Ok(Save::Text(_)) => {
                crate::text_global::load_text_global(&bytes, store, &self.game_base).is_ok()
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "rusera-vm-save-fsglobal-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_store() -> (VariableStore, u32) {
        let store = VariableStore::new_system(1);
        let id = store.def_id("GLOBAL").expect("GLOBAL sysvar def");
        (store, id)
    }

    #[test]
    fn config_defaults_and_parse() {
        let dir = TempDir::new("cfg");
        // 无配置文件 → C# ConfigData 默认全 false
        assert_eq!(
            SaveConfig::from_emuera_config(&dir.path().join("emuera.config")).unwrap(),
            SaveConfig::default()
        );
        fs::write(
            dir.path().join("emuera.config"),
            "; comment\nUSE SAV FOLDER:YES\nUSE THE BINARY FORMAT FOR SAVING DATA:TRUE\nCOMPRESS SAVE DATA:1\n",
        )
        .unwrap();
        let cfg = SaveConfig::from_emuera_config(&dir.path().join("emuera.config")).unwrap();
        assert!(cfg.use_save_folder);
        assert!(cfg.system_save_in_binary);
        assert!(cfg.compress_save_data);
        // 小写键/值：C# ConfigItem.TryParse 大小写不敏感，GetConfigItem 按表名（英文名）
        fs::write(
            dir.path().join("emuera.config"),
            "use sav folder:no\nUSE THE BINARY FORMAT FOR SAVING DATA:FALSE\n",
        )
        .unwrap();
        let cfg = SaveConfig::from_emuera_config(&dir.path().join("emuera.config")).unwrap();
        assert!(!cfg.use_save_folder);
        assert!(!cfg.system_save_in_binary);
        // 非法值忽略、保持默认
        fs::write(dir.path().join("emuera.config"), "COMPRESS SAVE DATA:banana\n").unwrap();
        assert!(!SaveConfig::from_emuera_config(&dir.path().join("emuera.config")).unwrap().compress_save_data);
    }

    #[test]
    fn global_path_respects_use_sav_folder() {
        let root = Path::new("/tmp/game");
        assert_eq!(global_path(root, true), Path::new("/tmp/game/sav/global.sav"));
        assert_eq!(global_path(root, false), Path::new("/tmp/game/global.sav"));
    }

    #[test]
    fn save_then_load_roundtrip_global_var() {
        let dir = TempDir::new("roundtrip");
        fs::write(
            dir.path().join("emuera.config"),
            "USE SAV FOLDER:YES\nUSE THE BINARY FORMAT FOR SAVING DATA:YES\nCOMPRESS SAVE DATA:YES\n",
        )
        .unwrap();
        let (mut src, id) = sample_store();
        src.write_int_def(id, &[0], 424242).unwrap();
        let mut hook = FsGlobalSave::new(dir.path());
        assert!(hook.path().ends_with("sav/global.sav"));
        hook.save_global(&src).unwrap();
        assert!(hook.path().is_file());

        // 读进另一份全零 store：GLOBAL[0] 回到 424242
        let (mut dst, id2) = sample_store();
        assert_eq!(dst.read_int_def(id2, &[0]).unwrap(), 0);
        assert!(hook.load_global(&mut dst));
        assert_eq!(dst.read_int_def(id2, &[0]).unwrap(), 424242);
    }

    #[test]
    fn load_missing_file_is_false_without_touching_store() {
        let dir = TempDir::new("missing");
        let mut hook = FsGlobalSave::new(dir.path());
        let (mut store, id) = sample_store();
        store.write_int_def(id, &[0], 7).unwrap();
        assert!(!hook.load_global(&mut store));
        assert_eq!(store.read_int_def(id, &[0]).unwrap(), 7);
    }

    #[test]
    fn load_rejects_wrong_file_type_and_unique_code() {
        let dir = TempDir::new("gate");
        fs::write(
            dir.path().join("emuera.config"),
            "USE THE BINARY FORMAT FOR SAVING DATA:YES\n",
        )
        .unwrap();
        let (mut store, id) = sample_store();
        store.write_int_def(id, &[0], 99).unwrap();

        // 1) 类别不符：把 Normal 档放到 global.sav 位置 → false
        let normal = SaveBridge::capture(
            &store,
            SaveScope::Normal,
            SaveMeta::default(),
            &BridgeOptions::default(),
        )
        .unwrap();
        fs::write(dir.path().join("global.sav"), normal.encode()).unwrap();
        let mut hook = FsGlobalSave::new(dir.path());
        let (mut dst, _) = sample_store();
        assert!(!hook.load_global(&mut dst));

        // 2) 唯一码不符：Global 档但 unique_code 非 0 → GameBase(0) 拒
        let mut bad = SaveBridge::capture(
            &store,
            SaveScope::Global,
            SaveMeta { unique_code: 123, script_version: 0, description: String::new() },
            &BridgeOptions::default(),
        )
        .unwrap();
        if let Save::Binary(b) = &mut bad {
            b.compressed = true;
        }
        fs::write(dir.path().join("global.sav"), bad.encode()).unwrap();
        let mut hook = FsGlobalSave::new(dir.path());
        let (mut dst2, _) = sample_store();
        assert!(!hook.load_global(&mut dst2));
    }

    #[test]
    fn text_global_save_then_load_roundtrip() {
        let dir = TempDir::new("text-rt");
        // 无 emuera.config → SaveConfig 默认 system_save_in_binary=false（文本模式）。
        let (mut src, id) = sample_store();
        src.write_int_def(id, &[0], 777).unwrap();
        src.write_int_def(id, &[1], 888).unwrap();
        let mut hook = FsGlobalSave::new(dir.path());
        assert!(!hook.config().system_save_in_binary);
        hook.save_global(&src).unwrap();
        assert!(hook.path().is_file());

        // 落盘确为文本档（含 EMU_START 标记），而非二进制容器。
        let on_disk = fs::read_to_string(hook.path()).unwrap();
        assert!(on_disk.contains("__EMUERA_1808_STRAT__"));

        let (mut dst, id2) = sample_store();
        assert_eq!(dst.read_int_def(id2, &[0]).unwrap(), 0);
        assert!(hook.load_global(&mut dst));
        assert_eq!(dst.read_int_def(id2, &[0]).unwrap(), 777);
        assert_eq!(dst.read_int_def(id2, &[1]).unwrap(), 888);
    }
}
