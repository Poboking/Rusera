//! 生产级 `Session` 唯一装配源（`SessionBootSpec`）。
//!
//! 此前同一套生产环境在 `rusera-realturn`、`rusera-kernel-ffi`、`rusera-desktop` 各自拼装，
//! 造成配置链/端口/SQL/写根互相漂移（例如 kernel-ffi `SessionLoad` 缺 SQL、角色端口、
//! 存档钩子和 `_Replace.csv`）。本模块把「已验证可过真实回合 golden 的全套装配」收敛到
//! session 层一处，宿主只提供路径与偏好（[`SessionBootSpec`]），不再各自拼零件。
//!
//! 端口/语义锚点：
//! - 三层配置链 `_default.config` → `emuera.config` → `_fixed.config`（`ConfigData.cs:479-510`），
//!   再叠 `CSV/_Replace.csv`（`ConfigData.cs:512-520`）与壳层覆写；
//! - `SYSTEM_TITLE` 首条常为 `LOADGLOBAL` / `SQL_CONNECT`，故 `global.sav`、槽位存档、
//!   SQL、角色端口必须在 `Session::from_image_with_global_game_save_and_host` 开跑前就位；
//! - 种子根 `game_root` 供 CSV/GAMEBASE/ERD/SQL 初始 XML/素材读取；可写根 `write_root`
//!   承接 `sav/`、`global.sav`、`dat/`、SQL 数据库与 `SAVE_FILE` 相对路径。

#![forbid(unsafe_code)]

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use rusera_vm_config::{
    std_fs::StdConfigFs, ConfigFile, ConfigKey, ConfigStore, ConfigValue, EffectiveConfig,
    EmueraConfigParser, LanguageSetting,
};
use rusera_vm_exec::{FlatStmtSource, GameBaseConsts, GlobalSave, KeywordTables};
use rusera_vm_host::HostBundle;
use rusera_vm_ir::LoadOptions;
use rusera_vm_ports::host_state::ConfigTerm;
use rusera_vm_runtime::{
    read_use_erd_config_with_diagnostics, AdaptedImage, RuntimeBoot, RuntimeBootError,
};
use rusera_vm_save::character_port::CharaPrefetch;
use rusera_vm_save::fs_port::FsSavePort;
use rusera_vm_save::{FsGameSave, FsGlobalSave, FsSaveFilePort, GameBaseData, SaveConfig};
use rusera_vm_store::VariableSizes;
use rusera_vm_text::codepage::CodePage;
use rusera_vm_types::ErbStr;

use crate::{Session, SessionError, SessionOptions, SessionSaveBinding};

/// 生产会话启动参数（宿主无关）。
#[derive(Clone, Debug)]
pub struct SessionBootSpec {
    /// erbc 四件套目录（含 `program.erbc` / `program.meta` / `program.stmt.idx`）。
    pub erbc_dir: PathBuf,
    /// 只读种子/资源根（`CSV/`、`GAMEBASE.CSV`、`plugins/`、`sound/`、`resources/`、`emuera.config`）。
    pub game_root: PathBuf,
    /// 可写根（存档、`dat/`、SQL 库文件、`SAVE_FILE` 相对路径）。`None` 时等于 `game_root`。
    pub write_root: Option<PathBuf>,
    /// 标题入口函数名，默认 `"SYSTEM_TITLE"`。
    pub entry: String,
    /// `None` = 按 `<game_root>/emuera.config` 的 `USE ERD`（缺省 true）。
    pub use_erd: Option<bool>,
    /// 单次 `tick` 指令预算（预算耗尽会话停在 `Running` 待下一拍续跑）。
    pub max_instructions: u64,
    pub continue_on_gap: bool,
    /// 控制台字符列宽（realturn/golden 对拍口径为 199）。
    pub client_columns: i32,
    pub max_lines: usize,
    pub raw_html_delta: bool,
    pub rand_seed: Option<i64>,
    pub fixed_clock_ms: Option<i64>,
    pub start_ms: u64,
    /// 不挂真实全局存档落盘（回放/无写入测试用）。
    pub no_save_global: bool,
    /// 为开屏菜单「读档」注入 `FsSavePort` 绑定（关闭则保持仅发 `LoadGameRequested` 事件 seam）。
    pub install_title_save_binding: bool,
    pub title_load_slot: i32,
    /// 用 `HeadlessGameMenu` 承接脚本内 `SAVEGAME`/`LOADGAME` 的自动槽菜单。
    pub headless_game_menu_slot: Option<i64>,
    /// 壳层配置覆写（追加于三层链 + `_Replace.csv` 之后；键支持日文/英文标签，经配置解析链赋值）。
    pub config_overrides: Vec<(String, String)>,
}

impl Default for SessionBootSpec {
    fn default() -> Self {
        Self {
            erbc_dir: PathBuf::new(),
            game_root: PathBuf::new(),
            write_root: None,
            entry: "SYSTEM_TITLE".to_string(),
            use_erd: None,
            max_instructions: 2_000_000,
            continue_on_gap: false,
            client_columns: 199,
            max_lines: 10_000,
            raw_html_delta: false,
            rand_seed: None,
            fixed_clock_ms: None,
            start_ms: 0,
            no_save_global: false,
            install_title_save_binding: true,
            title_load_slot: 0,
            headless_game_menu_slot: None,
            config_overrides: Vec::new(),
        }
    }
}

impl SessionBootSpec {
    pub fn write_root(&self) -> PathBuf {
        self.write_root
            .clone()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| self.game_root.clone())
    }

    /// 从 erbc 目录打开生产会话（`RuntimeBoot` 一次装载 + 后台 chara I/O 预取重叠）。
    pub fn open_erbc(&self) -> Result<BootedSession<AdaptedImage>, SessionBootError> {
        let dir = &self.erbc_dir;
        self.open_erbc_with_paths(
            &dir.join("program.erbc"),
            &dir.join("program.meta"),
            &dir.join("program.stmt.idx"),
        )
    }

    /// 以显式三文件打开生产会话：ERBC/Meta/StmtIdx 可为任意文件名，校验与适配链同 [`Self::open_erbc`]。
    pub fn open_erbc_with_paths(
        &self,
        erbc_path: &Path,
        meta_path: &Path,
        stmt_idx_path: &Path,
    ) -> Result<BootedSession<AdaptedImage>, SessionBootError> {
        if self.game_root.as_os_str().is_empty() {
            return Err(SessionBootError::Spec(
                "game_root must not be empty".to_string(),
            ));
        }
        let mut config_warnings = Vec::new();
        let use_erd = self.use_erd.unwrap_or_else(|| {
            read_use_erd_config_with_diagnostics(&self.game_root, &mut config_warnings)
        });
        let game_root_for_chara = self.game_root.clone();
        let prefetch = std::thread::spawn(move || CharaPrefetch::collect(&game_root_for_chara));
        let t0 = std::time::Instant::now();
        let boot = RuntimeBoot::open_with_paths(
            erbc_path,
            meta_path,
            stmt_idx_path,
            &self.game_root,
            use_erd,
            LoadOptions::default(),
        )
        .map_err(SessionBootError::Runtime)?;
        let open_ms = t0.elapsed().as_millis() as u64;
        let mut warnings: Vec<String> = config_warnings;
        warnings.extend(boot.warnings().iter().map(|w| w.to_string()));
        let parts = boot.into_parts();
        let gd = parts.game_data;
        let mut out = self.build(
            parts.adapted,
            Some(gd.keywords),
            Some(gd.sizes),
            Some(gd.game_base),
            Some(prefetch),
            warnings,
        )?;
        out.timings.open_ms = open_ms;
        Ok(out)
    }

    /// 用已解码的映像（如 ERIM `FlatImage`）走同一套生产配置/端口/存档装配。
    pub fn assemble_image<S: FlatStmtSource>(
        &self,
        image: S,
    ) -> Result<BootedSession<S>, SessionBootError> {
        let warnings = Vec::new();
        let prefetch = if self.game_root.as_os_str().is_empty() {
            None
        } else {
            Some(std::thread::spawn({
                let root = self.game_root.clone();
                move || CharaPrefetch::collect(&root)
            }))
        };
        self.build(image, None, None, None, prefetch, warnings)
    }

    fn build<S: FlatStmtSource>(
        &self,
        image: S,
        tables: Option<KeywordTables>,
        sizes: Option<VariableSizes>,
        game_base: Option<GameBaseConsts>,
        prefetch: Option<JoinHandle<CharaPrefetch>>,
        warnings: Vec<String>,
    ) -> Result<BootedSession<S>, SessionBootError> {
        let build_t0 = std::time::Instant::now();
        let game_root = self.game_root.clone();
        let write_root = self.write_root();

        // 1) 三层配置链 + `_Replace.csv` + 壳层覆写。
        let loaded = EffectiveConfig::load_game_config_chain_with(&game_root, &StdConfigFs);
        let mut all_warnings = warnings;
        for w in &loaded.warnings {
            all_warnings.push(format!("emuera.config: {w:?}"));
        }
        let mut config_store: ConfigStore = loaded.effective.source.clone();
        let mut raw_config_map = loaded.effective.config_map.clone();
        let replace_path = game_root.join("CSV").join("_Replace.csv");
        match fs::read(&replace_path) {
            Ok(bytes) => {
                if let Some(lines) = EmueraConfigParser::read_config_lines_from_bytes(&bytes) {
                    let replace_file = ConfigFile::new("_Replace.csv", lines.clone());
                    let (outcome, replace_raw_map) =
                        EmueraConfigParser::load_replace_file_with_raw_map(
                            &replace_file,
                            &mut config_store,
                        );
                    for w in &outcome.warnings {
                        all_warnings.push(format!("_Replace.csv: {w:?}"));
                    }
                    raw_config_map.extend(replace_raw_map);
                } else {
                    all_warnings.push(format!(
                        "_Replace.csv: 编码识别失败，已跳过（{}）",
                        replace_path.display()
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => all_warnings.push(format!(
                "_Replace.csv: 读取失败（{}）：{e}",
                replace_path.display()
            )),
        }
        if !self.config_overrides.is_empty() {
            let outcome = EmueraConfigParser::load_override_map(
                &mut config_store,
                "shell-overrides",
                &self.config_overrides,
                false,
                false,
            );
            for w in &outcome.warnings {
                all_warnings.push(format!("config-override: {w:?}"));
            }
            for (k, v) in &self.config_overrides {
                let upper = k.trim().to_ascii_uppercase();
                if !upper.is_empty() {
                    raw_config_map.insert(upper, v.clone());
                }
            }
        }
        let mut effective = EffectiveConfig::of(config_store.clone());
        effective.config_map = raw_config_map;

        // 2) 角色端口（后台并行 CPU 解析 + CompatiSPChara）。
        let chara_port = match (prefetch, tables.as_ref(), sizes.as_ref()) {
            (Some(handle), Some(t), Some(sz)) => {
                let Ok(pref) = handle.join() else {
                    return Err(SessionBootError::Spec(
                        "chara build worker panicked".to_string(),
                    ));
                };
                let sp = effective.bool(ConfigKey::CompatiSPChara);
                Some(pref.build(t, sz).with_sp_enabled(sp))
            }
            (Some(handle), _, _) => {
                // 无关键字/尺寸表时 join 防止后台线程泄漏；空表端口仍可兜底。
                let _ = handle.join();
                None
            }
            (None, _, _) => None,
        };

        // 3) 存档钩子与配置开关。
        let save_config = SaveConfig::from_effective(&effective);
        let global_save: Option<Box<dyn GlobalSave>> = if self.no_save_global {
            None
        } else {
            Some(Box::new(
                FsGlobalSave::new_with_write_root(&game_root, &write_root)
                    .with_save_config(save_config.clone()),
            ))
        };
        let game_save: Option<Box<dyn rusera_vm_exec::GameSave>> = Some(Box::new(
            FsGameSave::new_with_write_root(&game_root, &write_root)
                .with_save_config(save_config.clone())
                .with_text_read_options(SessionSaveBinding::pc4981_float9_read_options()),
        ));
        let game_base_data = GameBaseData {
            game_code: game_base.as_ref().map(|g| g.game_code).unwrap_or(0),
            version: game_base.as_ref().map(|g| g.version).unwrap_or(0),
            allow_version: game_base.as_ref().map(|g| g.allow_version).unwrap_or(-1),
            version_defined: game_base.as_ref().map(|g| g.version != 0),
        };

        // 4) SessionOptions + HostBundle 安装闭包（SQL/SAVE_FILE/角色/素材/配置回调一次接全）。
        let mut options = SessionOptions {
            max_instructions: self.max_instructions,
            entry: if self.entry.trim().is_empty() {
                "SYSTEM_TITLE".to_string()
            } else {
                self.entry.clone()
            },
            continue_on_gap: self.continue_on_gap,
            start_ms: self.start_ms,
            rand_seed: self.rand_seed,
            keyword_tables: tables,
            variable_sizes: sizes,
            game_base: game_base.clone(),
            effective_config: Some(effective.clone()),
            ..SessionOptions::default()
        };
        options.exec.raw_html_delta = self.raw_html_delta;
        options.exec.form_codec = Some(codepage_for_language(effective.language));

        let client_columns = self.client_columns;
        let max_lines = self.max_lines;
        let fixed_clock_ms = self.fixed_clock_ms;
        let game_root_for_sql_and_assets = game_root.clone();
        let sql_write = write_root.join("sql");
        let write_for_port = write_root.clone();
        let game_root_for_port = game_root.clone();
        let save_config_for_port = save_config.clone();
        let config_for_callback = config_store.clone();

        let session_result = Session::from_image_with_global_game_save_and_host(
            image,
            options,
            global_save,
            game_save,
            move |host: &mut HostBundle| {
                host.console_mut().set_client_width(client_columns);
                host.console_mut().line_sink_mut().set_max_lines(max_lines);
                if let Some(ms) = fixed_clock_ms {
                    host.set_now(ms);
                }
                host.set_sql_port(Some(Box::new(rusera_vm_sql::RustSqlitePort::new(
                    game_root_for_sql_and_assets.clone(),
                    sql_write,
                ))));
                host.set_save_file_port(Some(Box::new(
                    FsSaveFilePort::new_with_write_root(&game_root_for_port, &write_for_port)
                        .with_save_config(save_config_for_port.clone()),
                )));
                if let Some(cp) = chara_port {
                    host.set_character_port(Some(Box::new(cp)));
                }
                host.graphics_mut()
                    .set_asset_root(game_root_for_sql_and_assets.as_path());
                host.set_sound_asset_root(game_root_for_sql_and_assets.as_path());
                install_config_port(host, config_for_callback);
            },
        );

        let mut session = session_result.map_err(SessionBootError::Session)?;
        let mut identity = crate::SessionIdentity::new().with_config_store(config_store);
        identity.game_base = game_base;
        session.set_identity(identity);
        if self.no_save_global {
            session.install_no_save_global_save();
        }
        if self.install_title_save_binding {
            let port = FsSavePort::new(&write_root).with_save_folder(save_config.use_save_folder);
            let mut binding =
                SessionSaveBinding::fs(&write_root, self.title_load_slot, game_base_data);
            binding.port = Box::new(port);
            session.set_save_binding(Some(binding));
        }
        if let Some(slot) = self.headless_game_menu_slot {
            session.install_headless_game_menu(&game_root, &write_root, slot);
        }

        Ok(BootedSession {
            session,
            effective,
            game_root,
            write_root,
            warnings: all_warnings,
            timings: BootTimings {
                open_ms: 0,
                assemble_ms: build_t0.elapsed().as_millis() as u64,
            },
        })
    }
}

fn codepage_for_language(lang: Option<LanguageSetting>) -> CodePage {
    match lang {
        Some(LanguageSetting::ChineseHans) => CodePage::Cp936,
        Some(LanguageSetting::ChineseHant) => CodePage::Cp950,
        Some(LanguageSetting::Korean) => CodePage::Cp949,
        Some(LanguageSetting::Japanese) | None => CodePage::Cp932,
    }
}

/// 把 `ConfigStore` 全量项暴露给 `ConfigPort`（MONEYSTR/BARCHAR/GETCONFIG 同一数据源）。
fn install_config_port(host: &mut HostBundle, cfg: ConfigStore) {
    let money_label = cfg
        .item_of(ConfigKey::MoneyLabel)
        .string_value()
        .to_string();
    host.config_mut().set_str("MONEYLABEL", &money_label);
    host.config_mut().set_int(
        "MONEYFIRST",
        i64::from(cfg.item_of(ConfigKey::MoneyFirst).bool_value()),
    );
    host.config_mut().set_callback(move |key| {
        let item = cfg.resolve_any_key(&key.to_string())?;
        let term = match item.value() {
            ConfigValue::Bool(v) => ConfigTerm::Int(i64::from(*v)),
            ConfigValue::IntValue(v) => ConfigTerm::Int(i64::from(*v)),
            ConfigValue::LongValue(v) => ConfigTerm::Int(*v),
            ConfigValue::StringValue(v) => ConfigTerm::Str(ErbStr::from_str(v)),
            ConfigValue::CharValue(v) => ConfigTerm::Int(i64::from(*v)),
            ConfigValue::ColorValue(c) => {
                ConfigTerm::Int((i64::from(c.r) << 16) | (i64::from(c.g) << 8) | i64::from(c.b))
            }
            ConfigValue::EnumValue { constant, .. } => ConfigTerm::Str(ErbStr::from_str(constant)),
            ConfigValue::StringList(_) | ConfigValue::LongList(_) => return None,
        };
        Some(term)
    });
}

/// 已装配完成的生产会话与出处元数据。
/// 冷启动分段墙钟（毫秒）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BootTimings {
    /// `RuntimeBoot::open` 墙钟毫秒（容器、全局表、关键字表、尺寸、GameBase）。
    pub open_ms: u64,
    /// 宿主端口/配置链/角色预取/Session 构造墙钟毫秒。
    pub assemble_ms: u64,
}

/// 已装配完成的生产会话与出处元数据。
pub struct BootedSession<S: FlatStmtSource> {
    pub session: Session<S>,
    pub effective: EffectiveConfig,
    pub game_root: PathBuf,
    pub write_root: PathBuf,
    pub warnings: Vec<String>,
    pub timings: BootTimings,
}

impl<S: FlatStmtSource> BootedSession<S> {
    pub fn into_session(self) -> Session<S> {
        self.session
    }
}

#[derive(Debug)]
pub enum SessionBootError {
    Spec(String),
    Runtime(RuntimeBootError),
    Session(SessionError),
}

impl fmt::Display for SessionBootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spec(msg) => write!(f, "boot spec: {msg}"),
            Self::Runtime(e) => write!(f, "runtime boot: {e}"),
            Self::Session(e) => write!(f, "session open: {e}"),
        }
    }
}

impl std::error::Error for SessionBootError {}
