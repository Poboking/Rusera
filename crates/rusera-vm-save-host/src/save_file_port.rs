//! `SaveFilePort` 的真实文件系统实现（CHKDATA/SAVENOS/SAVETEXT/LOADTEXT/EXISTFILE）。
//!
//! W18-L3 从 `rusera-realturn/src/save_port.rs` 下沉到共享 `rusera-vm-save`：realturn 驱动与
//! `rusera-desktop` Native/Legacy 两条 erbc 链共用同一份存档探测/文本读写 semantics，避免两份
//! 实现漂移。`rusera-realturn::save_port` 保留同名 re-export，L2 调用方（`driver.rs`）零改动。
//!
//! 语义锚（C# 1.824 基线，`FunctionMethodCreator.cs`）：
//! - `CHKDATA`：`:3512-3539`（`SaveDataProbe` 候选路径 + `EraDataState` 状态码/文案）；
//! - `SAVENOS`：`:3952-3966`（`Config.SaveDataNos`，[20,80] 夹取）；
//! - `SAVETEXT`：`:7952-8016`（自由文本写 UTF-8 BOM）；`LOADTEXT`：`:8041-8088`（BOM/编码探测）；
//! - `EXISTFILE`：`:1905-1923`（`File.Exists` 普通文件口径）。
//!
//! 槽位候选路径/状态码复用本 crate [`probe`]（与 Android `SaveDataProbe.kt` 同口径），
//! 文本编码复用 [`crate::text::decode_detected_text`]；`SaveConfig` 与 [`crate::fs_global`]
//! 同源（`emuera.config` 的 `USE SAV FOLDER` / `SAVE DATA NOS`）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use rusera_vm_ports::host_state::{SaveCheck, SaveFilePort, SaveFileTarget};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

use crate::fs_global::SaveConfig;
use crate::probe::{self, SaveDataState, SaveFileKind};
use crate::text::decode_detected_text;
use crate::GameBaseData;

pub struct FsSaveFilePort {
    root: PathBuf,
    config: SaveConfig,
    game_base: GameBaseData,
    config_error: Option<crate::SaveError>,
}

impl FsSaveFilePort {
    pub fn new(game_root: &Path) -> Self {
        Self::new_with_write_root(game_root, game_root)
    }

    /// 种子根与可写根分离：`config`/`game_base` 读 `game_root`，相对存档路径落 `write_root`。
    pub fn new_with_write_root(game_root: &Path, write_root: &Path) -> Self {
        match SaveConfig::try_from_emuera_config(&game_root.join("emuera.config")) {
            Ok(config) => {
                let mut port = Self::with_identity(write_root, config, game_root);
                port.config_error = None;
                port
            }
            Err(error) => {
                let mut port = Self::with_identity(write_root, SaveConfig::default(), game_root);
                port.config_error = Some(error);
                port
            }
        }
    }

    pub fn with_save_config(mut self, config: SaveConfig) -> Self {
        self.config = config;
        self.config_error = None;
        self
    }

    fn with_identity(root: &Path, config: SaveConfig, identity_root: &Path) -> Self {
        let gb = rusera_vm_runtime::load_game_base(identity_root);
        let game_base = GameBaseData {
            game_code: gb.game_code,
            version: gb.version,
            allow_version: gb.allow_version,
            version_defined: Some(gb.version != 0),
        };
        Self {
            root: root.to_path_buf(),
            config,
            game_base,
            config_error: None,
        }
    }

    /// 构造时 emuera.config 的 IO 错误；显式注入 SaveConfig 后清除。
    pub fn config_error(&self) -> Option<&crate::SaveError> {
        self.config_error.as_ref()
    }

    fn require_config(&self, op: &str) -> Result<(), ErbError> {
        self.config_error
            .as_ref()
            .map_or(Ok(()), |error| Err(erb_io(op, Path::new("emuera.config"), error)))
    }

    fn erb_path_error(op: &str, path: &str, reason: &str) -> ErbError {
        ErbError::Code {
            kind: CodeErrorKind::Other,
            message: ErbStr::from_str(&format!("{op}: 非法存档路径 {path:?}: {reason}")),
            line: 0,
        }
    }

    /// ERB 传入路径被约束为游戏根内相对路径；绝对、前缀、`..`、盘符重定向均拒绝，
    /// 现存目标/最近现存祖先再经 canonicalize 验证，防符号链接逃逸。
    fn path_for(&self, path: &str, op: &str) -> Result<PathBuf, ErbError> {
        if path.is_empty() {
            return Err(Self::erb_path_error(op, path, "空路径"));
        }
        let input = Path::new(path);
        let mut relative = PathBuf::new();
        for component in input.components() {
            match component {
                std::path::Component::Normal(part) => {
                    if part.to_string_lossy().contains(':') {
                        return Err(Self::erb_path_error(op, path, "不允许盘符或备用数据流"));
                    }
                    relative.push(part);
                }
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    return Err(Self::erb_path_error(op, path, "不允许父目录穿越"));
                }
                std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                    return Err(Self::erb_path_error(op, path, "不允许绝对路径或前缀"));
                }
            }
        }
        if relative.as_os_str().is_empty() {
            return Err(Self::erb_path_error(op, path, "路径未指向根内文件"));
        }
        let candidate = self.root.join(&relative);
        let canonical_root = fs::canonicalize(&self.root).map_err(|error| erb_io(op, &self.root, &error))?;
        let mut existing = candidate.as_path();
        let canonical_anchor = loop {
            match fs::canonicalize(existing) {
                Ok(resolved) => break resolved,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let Some(parent) = existing.parent() else {
                        return Err(Self::erb_path_error(op, path, "不存在可验证的父目录"));
                    };
                    existing = parent;
                }
                Err(error) => return Err(erb_io(op, existing, &error)),
            }
        };
        if !canonical_anchor.starts_with(&canonical_root) {
            return Err(Self::erb_path_error(op, path, "符号链接目标越出游戏根"));
        }
        Ok(candidate)
    }

    fn check_slot(&self, no: i64) -> Result<SaveCheck, ErbError> {
        if let Some(error) = &self.config_error {
            return Err(erb_io("CHKDATA", Path::new("emuera.config"), error));
        }
        let dat_dir = self.root.to_string_lossy().into_owned();
        // probe::candidate_paths 只吐相对候选（与 Kotlin `candidatePaths` 同形），
        // 存在/读取闭包在 Rust 侧是 std::fs 直接解，必须先按 self.root 生根，
        // 否则相对路径挂到进程 CWD（对齐 Kotlin BootHosts.kt:669-671 的 resolve）。
        let rel = probe::candidate_paths(
            &dat_dir,
            SaveFileKind::Normal,
            no,
            Some(self.config.use_save_folder),
        );
        let paths: Vec<String> = rel
            .iter()
            .map(|p| self.root.join(p).to_string_lossy().into_owned())
            .collect();
        for path in &paths {
            let metadata = match fs::metadata(path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(erb_io("CHKDATA", Path::new(path), &error)),
            };
            if !metadata.is_file() {
                continue;
            }
            let bytes = fs::read(path).map_err(|error| erb_io("CHKDATA", Path::new(path), &error))?;
            let result = probe::check_bytes(
                &bytes,
                SaveFileKind::Normal,
                &self.game_base,
                Some(self.game_base.version != 0),
                false,
            );
            return Ok(SaveCheck {
                state: result.state.code() as i64,
                message: ErbStr::from_str(&result.mes),
            });
        }
        let result = probe::SaveDataCheck {
            state: SaveDataState::FileNotFound,
            mes: probe::MES_NOT_FOUND.to_string(),
        };
        Ok(SaveCheck {
            state: result.state.code() as i64,
            message: ErbStr::from_str(&result.mes),
        })
    }
}

fn erb_io(op: &str, path: &Path, error: &dyn std::fmt::Display) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(&format!("{op} IO 失败 {}: {error}", path.display())),
        line: 0,
    }
}

impl SaveFilePort for FsSaveFilePort {
    fn check_save_data(&mut self, slot: i64) -> Result<SaveCheck, ErbError> {
        self.require_config("CHKDATA")?;
        self.check_slot(slot)
    }

    fn save_nos(&mut self) -> Result<i64, ErbError> {
        // W15-SaveCfg P3-③：槽位数统一来自 EffectiveConfig（SaveConfig 已夹取 [20,80]，
        // 不再在此手工解析 emuera.config）。
        Ok(self.config.save_data_nos as i64)
    }

    fn exist_file(&mut self, path: &ErbStr) -> Result<bool, ErbError> {
        self.require_config("EXISTFILE")?;
        let p = path.to_string();
        let resolved = self.path_for(&p, "EXISTFILE")?;
        match fs::metadata(&resolved) {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(erb_io("EXISTFILE", &resolved, &error)),
        }
    }

    fn save_text(
        &mut self,
        text: &ErbStr,
        target: SaveFileTarget,
        _force: bool,
    ) -> Result<bool, ErbError> {
        self.require_config("SAVETEXT")?;
        let path = match target {
            SaveFileTarget::Index(no) => self.root.join(format!("save{no:02}.txt")),
            SaveFileTarget::Path(p) => self.path_for(&p.to_string(), "SAVETEXT")?,
        };
        // W15-SaveCfg P3-④：SAVETEXT 自由文本统一写 UTF-8 BOM（与 rusera-vm-save 文本档
        // 缺省 UTF-8 口径一致，`SaveConfig.kt` SaveEncode）；读侧经 decode_detected_text
        // 识别 BOM/UTF-8/CP932，避免旧实现 UTF-16 单元 lossy 转换的歧义。
        let body = format!("\u{FEFF}{}", text.to_string());
        // 真实 IO 失败作为 RE 错误上抛，不再返回 false 让脚本误判为普通拒绝。
        crate::fs_atomic::atomic_write(&path, body.as_bytes())
            .map_err(|error| erb_io("SAVETEXT", &path, &error))?;
        Ok(true)
    }

    fn load_text(
        &mut self,
        target: SaveFileTarget,
        _force: bool,
    ) -> Result<ErbStr, ErbError> {
        self.require_config("LOADTEXT")?;
        let path = match target {
            SaveFileTarget::Index(no) => self.root.join(format!("save{no:02}.txt")),
            SaveFileTarget::Path(p) => self.path_for(&p.to_string(), "LOADTEXT")?,
        };
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ErbStr::empty()),
            Err(error) => return Err(erb_io("LOADTEXT", &path, &error)),
        };
        // W15-SaveCfg P3-④：BOM/UTF-8/CP932 探测解码（rusera-vm-save 文本编码边界）；
        // 解码失败回落 lossy UTF-8，保证 LOADTEXT 不抛错（原版读档容错口径）。
        let text = match decode_detected_text(&bytes) {
            Ok(text) => text,
            Err(_) => String::from_utf8_lossy(&bytes).into_owned(),
        };
        Ok(ErbStr::from_str(&text))
    }

    fn invoke(&mut self, name: &str, args: &[Option<Value>]) -> Result<Value, ErbError> {
        match name {
            "CHKDATA" => {
                let no = match args.first().and_then(|v| v.as_ref()) {
                    Some(Value::Int(n)) => *n,
                    _ => 0,
                };
                let res = self.check_slot(no)?;
                Ok(Value::Int(res.state))
            }
            "SAVENOS" => Ok(Value::Int(self.save_nos()?)),
            _ => Err(ErbError::Code {
                kind: rusera_vm_types::CodeErrorKind::Unsupported,
                message: ErbStr::from_str(&format!("有状态内建 {name}：宿主端口 SaveFilePort 不支持")),
                line: 0,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_save::FsGameSave;
    use rusera_vm_exec::GameSave;
    use rusera_vm_store::VariableStore;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("rusera-save-file-port-{tag}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    /// CHKDATA 的候选相对路径必须按游戏根生根：写档经 `FsGameSave` 落 `<root>/sav/`，
    /// `FsSaveFilePort` 探测时不能挂到进程 CWD（Kotlin `BootHosts.kt:669-671` 的 resolve 同口径）。
    #[test]
    fn chkdata_sees_slot_written_under_sav_folder() {
        let dir = TempDir::new("rooted");
        fs::write(
            dir.path().join("emuera.config"),
            "USE SAV FOLDER:YES\nUSE THE BINARY FORMAT FOR SAVING DATA:YES\nCOMPRESS SAVE DATA:YES\n",
        )
        .unwrap();

        let mut game = FsGameSave::new(dir.path());
        let store = VariableStore::new_system(1);
        game.save_slot(5, "测试备注", &store).unwrap();

        assert!(dir.path().join("sav").join("save05.sav").is_file());

        let mut probe = FsSaveFilePort::new(dir.path());
        let chk = probe.check_save_data(5).unwrap();
        // state 0 = Ok；1 = FileNotFound（见 probe.rs SaveDataState.code）。
        assert_eq!(chk.state, 0, "CHKDATA 未看到 sav/ 下的档: {:?}", chk.message);
        assert!(chk.message.to_string().contains("测试备注"));

        // 未写过的槽位仍是 FileNotFound。
        let missing = probe.check_save_data(77).unwrap();
        assert_eq!(missing.state, 1);
    }

    fn error_text(error: ErbError) -> String {
        match error {
            ErbError::Code { message, .. } => message.to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn erb_paths_are_root_relative_and_escape_attempts_are_rejected() {
        let dir = TempDir::new("confined");
        let mut port = FsSaveFilePort::new(dir.path());
        let text = ErbStr::from_str("payload");
        for bad in ["../escape.txt", "/absolute.txt", "", "."] {
            let target = SaveFileTarget::Path(ErbStr::from_str(bad));
            let error = port.save_text(&text, target, false).expect_err("escape path must fail");
            assert!(error_text(error).contains("非法存档路径"), "path={bad}");
        }
        assert!(!dir.path().parent().unwrap().join("escape.txt").exists());
        let error = port.exist_file(&ErbStr::from_str("../outside.txt")).expect_err("parent traversal");
        assert!(error_text(error).contains("非法存档路径"));
        #[cfg(windows)]
        {
            let error = port.exist_file(&ErbStr::from_str("..\\outside.txt")).expect_err("windows traversal");
            assert!(error_text(error).contains("非法存档路径"));
            let error = port.exist_file(&ErbStr::from_str("C:\\escape.txt")).expect_err("drive prefix");
            assert!(error_text(error).contains("非法存档路径"));
        }
        let ok = SaveFileTarget::Path(ErbStr::from_str("nested/note.txt"));
        assert!(port.save_text(&text, ok, false).unwrap());
        assert!(dir.path().join("nested").join("note.txt").is_file());
        assert_eq!(
            port.load_text(SaveFileTarget::Path(ErbStr::from_str("nested/note.txt")), false)
                .unwrap()
                .to_string(),
            "payload"
        );
    }

    #[test]
    fn config_io_failure_is_classified_and_blocks_port_operations() {
        let dir = TempDir::new("bad-config");
        // 目录占位模拟「路径存在但不可作为配置文件读取」；错误不能退回默认配置。
        fs::create_dir(dir.path().join("emuera.config")).unwrap();
        let error = SaveConfig::try_from_emuera_config(&dir.path().join("emuera.config")).unwrap_err();
        assert_eq!(error.kind, crate::ErrorKind::Io, "{error}");
        assert!(error.to_string().contains("emuera.config"), "{error}");
        let mut port = FsSaveFilePort::new(dir.path());
        assert!(port.config_error().is_some());
        let mut game = FsGameSave::new(dir.path());
        assert!(game.config_error().is_some());
        let store = VariableStore::new_system(0);
        assert!(game.save_slot(0, "must-not-write", &store).is_err());
        assert!(!dir.path().join("save00.sav").exists());
        let error = port
            .save_text(
                &ErbStr::from_str("must-not-write"),
                SaveFileTarget::Path(ErbStr::from_str("out.txt")),
                false,
            )
            .unwrap_err();
        assert!(error_text(error).contains("emuera.config"));
        assert!(!dir.path().join("out.txt").exists());
        // 显式注入最终配置是合法恢复路径。
        let mut fixed = port.with_save_config(SaveConfig::default());
        assert!(fixed.config_error().is_none());
        assert!(fixed
            .save_text(
                &ErbStr::from_str("ok"),
                SaveFileTarget::Path(ErbStr::from_str("out.txt")),
                false,
            )
            .unwrap());
    }

    #[test]
    fn write_and_read_io_failures_propagate_instead_of_false_or_empty() {
        let dir = TempDir::new("io-errors");
        let mut port = FsSaveFilePort::new(dir.path());
        fs::create_dir(dir.path().join("blocked.txt")).unwrap();
        let target = SaveFileTarget::Path(ErbStr::from_str("blocked.txt"));
        let error = port.save_text(&ErbStr::from_str("payload"), target.clone(), false).unwrap_err();
        assert!(error_text(error).contains("SAVETEXT IO 失败"));
        let error = port.load_text(target, false).unwrap_err();
        assert!(error_text(error).contains("LOADTEXT IO 失败"));
        // 真正的缺档仍是空串；只有非 NotFound 的 IO 才是错误。
        assert!(port
            .load_text(SaveFileTarget::Path(ErbStr::from_str("absent.txt")), false)
            .unwrap()
            .units()
            .is_empty());
    }

    #[test]
    fn out_of_range_slot_and_all_negative_chara_list_keep_explicit_semantics() {
        let dir = TempDir::new("slot-position-narrowing");
        let mut game = FsGameSave::new(dir.path());
        let mut store = VariableStore::new_system(2);
        store.set_active_chara_count(1).unwrap();
        let error = game.save_slot(i64::MAX, "overflow", &store).unwrap_err();
        assert!(format!("{error:?}").contains("i32"), "{error:?}");
        assert!(game.load_slot(i64::MAX, &mut store).is_err());
        assert!(game.delete_slot(i64::MIN).is_err());
        assert!(game.save_chara("allneg", "same-meta", &[-1, -99], &store) > 0);
        assert!(game.save_chara("full", "same-meta", &[], &store) > 0);
        let allneg = fs::read(dir.path().join("dat").join("chara_allneg.dat")).unwrap();
        let full = fs::read(dir.path().join("dat").join("chara_full.dat")).unwrap();
        assert_eq!(allneg, full, "全负名单等同未给子集，必须与空名单全量抓取一致");
    }
}
