//! SAVE-01 旧档迁移判定与目录面能力，逐句移植自
//! `core-vm/src/jvmMain/kotlin/com/rusera/port/core/save/SaveFolderMigration.kt:59-495`
//! （原版锚 = `reference/emuera-cs/MinorShift.Emuera.Runtime/Config/Config.cs:478-485,551-590`）。
//!
//! 纯逻辑与 IO 分离：目录能力走 [`SaveFolderIo`]，内存夹具与 [`RootedMigrationIo`]
//! （落点 = 游戏根）各自实现；不存在磁盘读写之外的静态全局。
//!
//! 文案逐字取语料语言包 `reference-editionrusera4.980/lang/emuera.zhs.xml`
//! （与 `MinorShift.Emuera.Properties.lang.emuera-zhs.xml` 同值）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::inventory::{companion_body_of, companion_paths, is_logical_save_body};

/// 原版 `Program.ExeDir + "global.sav"` 的文件名（`SaveFolderMigration.kt:218`；Config.cs:562/575/577）。
pub const GLOBAL_FILE: &str = "global.sav";

/// 存档文件夹名（`SaveFolderMigration.kt:225`；Config.cs:470/474-476 写死 `"sav"`）。
pub const SAV_FOLDER: &str = "sav";

/// `Lang.MessageBox.DataTransfer`（`SaveFolderMigration.kt:228`）。
pub const TITLE_DATA_TRANSFER: &str = "数据移动";

/// `Lang.MessageBox.DataTransferFailure`（`SaveFolderMigration.kt:231`）。
pub const TITLE_DATA_TRANSFER_FAILURE: &str = "数据移动失败";

/// `Lang.MessageBox.FolderCreationFailure`（`SaveFolderMigration.kt:234`）。
pub const TITLE_FOLDER_CREATION_FAILURE: &str = "创建文件夹失败";

/// `Lang.MessageBox.FailedCreateSavFolder`（`SaveFolderMigration.kt:237`；Config.cs:559）。
pub const MES_FAILED_CREATE_SAV_FOLDER: &str = "创建sav文件夹失败";

/// `Lang.MessageBox.FailedMoveSavFiles`（`SaveFolderMigration.kt:240`；Config.cs:588）。
pub const MES_FAILED_MOVE_SAV_FILES: &str = "sav文件移动失败";

/// `Lang.MessageBox.SavFolderCreated`（`SaveFolderMigration.kt:243`；Config.cs:564 的询问正文）。
pub const MES_SAV_FOLDER_CREATED: &str = "已创建sav文件夹\n将现在的数据移动到sav文件夹中吗？";

/// `Lang.MessageBox.MissingSavFolder`（`SaveFolderMigration.kt:246`；Config.cs:570）。
pub const MES_MISSING_SAV_FOLDER: &str = "创建了sav文件夹但没有找到\n将其删除吗？";

/// 迁移一次的结局（`SaveFolderMigration.kt:60-90` 的九个值，每个值对应原版一条出口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MigrationOutcome {
    /// 宿主 `emuera.config` 读取失败，无法判定迁移开关；与 SwitchOff/无文件严格区分。
    ConfigError,
    /// `UseSaveFolder` 为假：原版走 Config.cs:478-481 的 else，既不建目录也不搬。
    SwitchOff,
    /// 宿主没有目录面 ⇒ 迁移不可达，静默跳过。
    IoNotFolderCapable,
    /// `sav` 目录已存在（Config.cs:482）⇒ 什么都不做（幂等的来源）。
    FolderAlreadyExists,
    /// 建目录失败：弹框后 return（Config.cs:556-561）。
    FolderCreateFailed,
    /// 根下既没有 `global.sav` 也没有 `save` 打头的 sav 档 ⇒ 原版不弹框直接 return（Config.cs:562-567）。
    NothingToMove,
    /// 用户在 `Dialog.ShowPrompt` 选了 No ⇒ 目录留着、文件不动（Config.cs:564-567）。
    Declined,
    /// 刚建的目录又不见了：弹框 + return（Config.cs:568-572）。
    FolderMissing,
    /// 全部条目搬运成功（Config.cs:573-585 的 try 走到底）。
    Completed,
    /// 搬运中途失败（Config.cs:586-589 的 catch）：已搬的不回滚、剩余留在根、只弹一条框。
    MoveFailed,
}

/// 原版 `Dialog.Show` / `Dialog.ShowPrompt` 要弹的那一条（`SaveFolderMigration.kt:100`；
/// Dialog.cs:16-19/:21-28）。core 层不弹 UI，文案随结果交出由宿主展示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationDialog {
    pub title: String,
    pub message: String,
}

impl MigrationDialog {
    pub fn new(title: &str, message: &str) -> Self {
        Self {
            title: title.to_string(),
            message: message.to_string(),
        }
    }
}

/// [`migrate`] 的一次结果（`SaveFolderMigration.kt:103-114`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationResult {
    pub outcome: MigrationOutcome,
    /// 已成功搬进 sav 的**相对根**路径（`MoveFailed` 时是部分清单）。
    pub moved: Vec<String>,
    /// 只在 `MoveFailed` 非空：搬不动的那一条（相对根）。
    pub failed_file: Option<String>,
    /// 原版要弹的框（成功路径 = `None`）。
    pub notice: Option<MigrationDialog>,
    /// 目录面真实 IO/元数据/非 Unicode 文件名诊断。NotFound 不算错误；诊断不篡改原版
    /// outcome/notice 布尔语义，但让「不可读目录被当作空表」不再无痕。
    pub io_errors: Vec<MigrationIoIssue>,
}

impl MigrationResult {
    /// 无搬运、无弹框的单纯结局（`moved = []`、`failed_file = None`、`notice = None`）。
    pub fn simple(outcome: MigrationOutcome) -> Self {
        Self {
            outcome,
            moved: Vec::new(),
            failed_file: None,
            notice: None,
            io_errors: Vec::new(),
        }
    }

    /// 这次是否真的搬走过至少一个文件（`SaveFolderMigration.kt:113`）。
    pub fn files_moved(&self) -> bool {
        !self.moved.is_empty()
    }

    pub fn has_io_errors(&self) -> bool {
        !self.io_errors.is_empty()
    }
}

/// 迁移目录面观测到的一项真实 IO 失败（相对逻辑操作/路径 + 平台错误原文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationIoIssue {
    pub operation: &'static str,
    pub path: String,
    pub message: String,
}

/// 生效的落盘策略子集（`SaveFolderMigration.kt:289-293`；Kotlin `SaveConfig` 的
/// `useSaveFolder` / `saveFolderPrefix`）。`saveFolderPrefix` 生产口径 = `"sav/"`（SaveConfig.kt:38）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFolderConfig {
    pub use_save_folder: bool,
    pub save_folder_prefix: String,
}

impl SaveFolderConfig {
    /// 生产口径的配置构造：`useSaveFolder=true` + 前缀 `"sav/"`。
    pub fn new(use_save_folder: bool) -> Self {
        Self {
            use_save_folder,
            save_folder_prefix: "sav/".to_string(),
        }
    }

    /// 原版 `Config.GlobalPath` 口径（`SaveFolderMigration.kt:292`）：
    /// 开关开时落在前缀下，关时落在游戏根。
    pub fn global_path(&self) -> String {
        if self.use_save_folder {
            format!("{}{}", self.save_folder_prefix, GLOBAL_FILE)
        } else {
            GLOBAL_FILE.to_string()
        }
    }
}

/// `SaveFileIo` 的最小增量面（`SaveFolderMigration.kt:6-11` 所述 SaveFileIo 的两项能力，
/// 路径均为**相对游戏根**的名字或前缀路径）：存在性判定与删除原语（M4-3 删除相位同一删除原语）。
pub trait SaveFileIo {
    /// 相对根路径 `rel` 是否指向一个已存在的文件（原版 `File.Exists`）。
    fn exists(&self, rel: &str) -> bool;

    /// 删除相对根路径 `rel` 的文件，返回是否删除成功（原版 `File.Delete` 失败返回 false）。
    fn delete(&self, rel: &str) -> bool;
}

/// 旧档迁移需要的目录能力（`SaveFolderMigration.kt:16-57` 的 `SaveFolderIo`）。
///
/// 缺省实现 [`root_file_names`](SaveFolderIo::root_file_names) 返回空表 ⇒ 没有目录枚举能力的宿主
/// 孤儿 GC 一步都不走（fail-safe：绝不因能力缺失而误删，同 `SaveFolderMigration.kt:44-48`）。
pub trait SaveFolderIo: SaveFileIo {
    /// 原版 `Directory.Exists(Config.SavDir)`（Config.cs:482）。
    fn save_folder_exists(&self) -> bool;

    /// 原版 `Directory.CreateDirectory(SavDir)`（Config.cs:555）：已存在也算成功；
    /// 失败（只读根 / 权限 / 根下已有同名普通文件）返回 false。
    fn create_save_folder(&self) -> bool;

    /// 原版 `Directory.GetFiles(Program.ExeDir, "save*.sav", SearchOption.TopDirectoryOnly)`
    /// （Config.cs:563 判空用、:579 真搬用）。返回相对根的文件名（顶层，无分隔符），只含普通文件。
    fn root_save_file_names(&self) -> Vec<String>;

    /// 根目录顶层**全部普通文件**名（不做形状过滤；`SaveFolderMigration.kt:40-48`）。
    /// 缺省空表 = 宿主没有目录枚举能力。
    fn root_file_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// 原版 `File.Move(src, dst)`（Config.cs:577/:583）。目标已存在时返回 false，**不覆盖**
    /// （`SaveFolderMigration.kt:51-56`）。
    fn move_to_file(&self, from_rel: &str, to_rel: &str) -> bool;

    /// 取走此前目录面调用累积的真实 IO 诊断（纯内存假体默认无诊断）。
    fn take_io_diagnostics(&self) -> Vec<MigrationIoIssue> {
        Vec::new()
    }
}

/// 缺省应答 = 「是」（`SaveFolderMigration.kt:252`；原版 `Dialog.ShowPrompt` 的 Yes ⇒ true）。
pub fn auto_accept(_title: &str, _message: &str) -> bool {
    true
}

/// 原版 `save` 打头的 sav 档通配（`SaveFolderMigration.kt:255-263`；Config.cs:563/:579）。
///
/// `*` 可匹配空串 ⇒ 最短命中是 `save.sav`；比较不分大小写（Windows 目录语义）。
pub fn matches_save_pattern(name: &str) -> bool {
    let n = name.to_lowercase();
    n.encode_utf16().count() >= "save.sav".len()
        && n.starts_with("save")
        && n.ends_with(".sav")
}

/// 孤儿 GC 的出口面（`SaveFolderMigration.kt:384-392`）：`migrate` 真正挂 GC 的四条出口。
pub fn runs_orphan_gc(outcome: MigrationOutcome) -> bool {
    matches!(
        outcome,
        MigrationOutcome::Completed
            | MigrationOutcome::MoveFailed
            | MigrationOutcome::FolderAlreadyExists
            | MigrationOutcome::NothingToMove
    )
}

fn move_failed(moved: Vec<String>, failed: String) -> MigrationResult {
    MigrationResult {
        outcome: MigrationOutcome::MoveFailed,
        moved,
        failed_file: Some(failed),
        notice: Some(MigrationDialog::new(
            TITLE_DATA_TRANSFER_FAILURE,
            MES_FAILED_MOVE_SAV_FILES,
        )),
        io_errors: Vec::new(),
    }
}

fn attach_io_diagnostics(io: &dyn SaveFolderIo, mut result: MigrationResult) -> MigrationResult {
    result.io_errors.extend(io.take_io_diagnostics());
    result
}

/// 迁移相位收尾：先跑孤儿侧车 GC post-step，再**原样**交出迁移结局
/// （`SaveFolderMigration.kt:418-426`）。
fn after_migration_phase(
    io: &dyn SaveFolderIo,
    config: &SaveFolderConfig,
    result: MigrationResult,
    sidecar_gc_gate: Option<&dyn Fn() -> bool>,
) -> MigrationResult {
    if sidecar_gc_gate.is_some_and(|gate| gate()) {
        gc_orphan_sidecar_companions(io, config);
    }
    attach_io_diagnostics(io, result)
}

/// 配对随迁（裁定 1；`SaveFolderMigration.kt:440-447`）：本体搬进 sav 之后，把它的六件伴生
/// 逐件随迁到同一落点前缀。只在**本体搬成功之后**调用 ⇒ 本体缺失的伴生件永远不会被这一步碰。
/// 不进 [`MigrationResult::moved`]（moved 是原版搬运清单）；随迁失败原地保留。
fn move_companions_of(io: &dyn SaveFolderIo, body: &str, config: &SaveFolderConfig) {
    for companion in companion_paths(body) {
        let _ = try_move_companion(io, &companion, config);
    }
}

/// true = 无需搬（伴生件缺席 = 正常态）或已搬成；false = 搬失败（留原地）
/// （`SaveFolderMigration.kt:450-451`）。
fn try_move_companion(io: &dyn SaveFolderIo, companion: &str, config: &SaveFolderConfig) -> bool {
    !io.exists(companion)
        || io.move_to_file(companion, &format!("{}{}", config.save_folder_prefix, companion))
}

/// 孤儿侧车 GC post-step（`SaveFolderMigration.kt:466-483`）。
///
/// 判据 = 本体缺失 && 伴生件在场：「本体缺失」同时看两处 —— 根下没有 **且** 生效目录
/// （`save_folder_prefix + 本体名`）也没有；只搬了本体、侧车随迁失败留在根的那一半仍有本体可配，
/// 不删。删除失败原地保留；不抛、不改迁移结局。
pub fn gc_orphan_sidecar_companions(io: &dyn SaveFolderIo, config: &SaveFolderConfig) {
    let orphans: Vec<String> = io
        .root_file_names()
        .into_iter()
        .filter(|name| {
            let Some(body) = companion_body_of(name) else {
                return false;
            };
            is_logical_save_body(&body)
                && !io.exists(&body)
                && !io.exists(&format!("{}{}", config.save_folder_prefix, body))
        })
        .collect();
    for name in orphans {
        let _ = io.delete(&name);
    }
}

/// 跑一次迁移判定（`SaveFolderMigration.kt:299-375` 的六步，逐条带 Config.cs 行号）。
///
/// - `io`: 目录能力；`None` 对应 Kotlin `io !is SaveFolderIo` ⇒ `IoNotFolderCapable` 且不碰任何字节。
/// - `config`: 开关为假 → `SwitchOff`（Config.cs:478-481）。
/// - `prompt`: 原版 `Dialog.ShowPrompt`（Config.cs:564），只在根下有东西可搬时才被调用。
/// - `sidecar_gc_gate`: 孤儿 GC 的关态门；`None` / 返回 false = 关态。
pub fn migrate(
    io: Option<&dyn SaveFolderIo>,
    config: &SaveFolderConfig,
    prompt: &dyn Fn(&str, &str) -> bool,
    sidecar_gc_gate: Option<&dyn Fn() -> bool>,
) -> MigrationResult {
    // Config.cs:478-481 + :482 —— 开关为假时连目录都不建。
    if !config.use_save_folder {
        return MigrationResult::simple(MigrationOutcome::SwitchOff);
    }
    let Some(io) = io else {
        return MigrationResult::simple(MigrationOutcome::IoNotFolderCapable);
    };

    // Config.cs:482 —— 目录已存在 ⇒ 整段跳过（幂等）；常态出口也要清纯孤儿。
    if io.save_folder_exists() {
        return after_migration_phase(
            io,
            config,
            MigrationResult::simple(MigrationOutcome::FolderAlreadyExists),
            sidecar_gc_gate,
        );
    }

    // Config.cs:553-561 —— 建目录失败只弹框、不搬。
    if !io.create_save_folder() {
        return attach_io_diagnostics(io, MigrationResult {
            outcome: MigrationOutcome::FolderCreateFailed,
            moved: Vec::new(),
            failed_file: None,
            notice: Some(MigrationDialog::new(
                TITLE_FOLDER_CREATION_FAILURE,
                MES_FAILED_CREATE_SAV_FOLDER,
            )),
            io_errors: Vec::new(),
        });
    }

    // Config.cs:562-563 —— 有没有东西可搬（global 精确名 + save 通配）。
    let has_global = io.exists(GLOBAL_FILE);
    let candidates = io.root_save_file_names();
    // Config.cs:564-567 —— 没东西 ⇒ 静默 return；有东西才弹框，选 No ⇒ 目录留着、文件不动。
    if !has_global && candidates.is_empty() {
        return after_migration_phase(
            io,
            config,
            MigrationResult::simple(MigrationOutcome::NothingToMove),
            sidecar_gc_gate,
        );
    }
    if !prompt(TITLE_DATA_TRANSFER, MES_SAV_FOLDER_CREATED) {
        return attach_io_diagnostics(io, MigrationResult::simple(MigrationOutcome::Declined));
    }
    // Config.cs:568-572 —— 弹框期间目录被人删掉。
    if !io.save_folder_exists() {
        return attach_io_diagnostics(io, MigrationResult {
            outcome: MigrationOutcome::FolderMissing,
            moved: Vec::new(),
            failed_file: None,
            notice: Some(MigrationDialog::new(
                TITLE_DATA_TRANSFER_FAILURE,
                MES_MISSING_SAV_FOLDER,
            )),
            io_errors: Vec::new(),
        });
    }

    // Config.cs:573-585 —— 一个 try 包住整批：global 先、再重新枚举逐条搬。
    let mut moved: Vec<String> = Vec::new();
    if has_global {
        if !io.move_to_file(GLOBAL_FILE, &config.global_path()) {
            return after_migration_phase(
                io,
                config,
                move_failed(moved, GLOBAL_FILE.to_string()),
                sidecar_gc_gate,
            );
        }
        moved.push(format!("{}{}", config.save_folder_prefix, GLOBAL_FILE));
        move_companions_of(io, GLOBAL_FILE, config);
    }
    for name in io.root_save_file_names() {
        let dest = format!("{}{}", config.save_folder_prefix, name);
        if !io.move_to_file(&name, &dest) {
            return after_migration_phase(io, config, move_failed(moved, name), sidecar_gc_gate);
        }
        moved.push(dest);
        move_companions_of(io, &name, config);
    }
    after_migration_phase(
        io,
        config,
        MigrationResult {
            outcome: MigrationOutcome::Completed,
            moved,
            failed_file: None,
            notice: None,
            io_errors: Vec::new(),
        },
        sidecar_gc_gate,
    )
}

/// 生产口径的根目录 IO：落点注入 `<gameRoot>`，实现 [`SaveFileIo`] + [`SaveFolderIo`]
/// （对应 Kotlin `RootedSaveFileIo` 在迁移面用到的子集，`SaveFolderMigration.kt:13-14`）。
///
/// 路径形态与 `FsSavePort` 一致：相对根的文件名或 `sav/<name>` 前缀路径；其余错误一律落成
/// `false`（与 .NET / Kotlin 侧 `runCatching` 的布尔出口同形）。
#[derive(Debug)]
pub struct RootedMigrationIo {
    root: PathBuf,
    diagnostics: Arc<Mutex<Vec<MigrationIoIssue>>>,
}

impl Clone for RootedMigrationIo {
    fn clone(&self) -> Self {
        // 克隆得到独立诊断缓冲，不继承原实例尚未取走的错误。
        Self::new(self.root.clone())
    }
}

impl RootedMigrationIo {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            diagnostics: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn resolve(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn record(&self, operation: &'static str, path: &Path, error: &std::io::Error) {
        if let Ok(mut diagnostics) = self.diagnostics.lock() {
            diagnostics.push(MigrationIoIssue {
                operation,
                path: path.to_string_lossy().into_owned(),
                message: error.to_string(),
            });
        }
    }

    fn record_name(&self, path: &Path) {
        if let Ok(mut diagnostics) = self.diagnostics.lock() {
            diagnostics.push(MigrationIoIssue {
                operation: "file_name",
                path: path.to_string_lossy().into_owned(),
                message: "文件名不是 UTF-8，无法映射为迁移逻辑名".to_string(),
            });
        }
    }

    /// 顶层普通文件名清单（排序求可复现）；NotFound 属正常空目录，其余错误留诊断。
    fn list_files(&self, dir: &Path) -> Vec<String> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => {
                self.record("read_dir", dir, &error);
                return Vec::new();
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.record("read_dir_entry", dir, &error);
                    continue;
                }
            };
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_file() => {}
                Ok(_) => continue,
                Err(error) => {
                    self.record("file_type", &path, &error);
                    continue;
                }
            }
            match entry.file_name().into_string() {
                Ok(name) => names.push(name),
                Err(_) => self.record_name(&path),
            }
        }
        names.sort();
        names
    }
}

impl SaveFileIo for RootedMigrationIo {
    fn exists(&self, rel: &str) -> bool {
        let path = self.resolve(rel);
        match fs::metadata(&path) {
            Ok(metadata) => metadata.is_file(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                self.record("metadata", &path, &error);
                false
            }
        }
    }

    fn delete(&self, rel: &str) -> bool {
        let path = self.resolve(rel);
        match fs::remove_file(&path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                self.record("delete", &path, &error);
                false
            }
        }
    }
}

impl SaveFolderIo for RootedMigrationIo {
    fn save_folder_exists(&self) -> bool {
        let path = self.resolve(SAV_FOLDER);
        match fs::metadata(&path) {
            Ok(metadata) => metadata.is_dir(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                self.record("metadata", &path, &error);
                false
            }
        }
    }

    fn create_save_folder(&self) -> bool {
        let path = self.resolve(SAV_FOLDER);
        match fs::create_dir_all(&path) {
            Ok(()) => true,
            Err(error) => {
                self.record("create_dir_all", &path, &error);
                false
            }
        }
    }

    fn root_save_file_names(&self) -> Vec<String> {
        self.list_files(&self.root)
            .into_iter()
            .filter(|name| matches_save_pattern(name))
            .collect()
    }

    fn root_file_names(&self) -> Vec<String> {
        self.list_files(&self.root)
    }

    fn move_to_file(&self, from_rel: &str, to_rel: &str) -> bool {
        let from = self.resolve(from_rel);
        let to = self.resolve(to_rel);
        match fs::metadata(&from) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(error) => {
                self.record("metadata", &from, &error);
                return false;
            }
        }
        match fs::metadata(&to) {
            Ok(_) => return false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                self.record("metadata", &to, &error);
                return false;
            }
        }
        if let Some(parent) = to.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                self.record("create_dir_all", parent, &error);
                return false;
            }
        }
        match fs::rename(&from, &to) {
            Ok(()) => true,
            Err(error) => {
                self.record("rename", &to, &error);
                false
            }
        }
    }

    fn take_io_diagnostics(&self) -> Vec<MigrationIoIssue> {
        match self.diagnostics.lock() {
            Ok(mut diagnostics) => std::mem::take(&mut *diagnostics),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }
}
