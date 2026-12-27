//! W28-L4 `GameSession` 装配余件的 session 内自包含部分
//! （Kotlin `GameSession.kt:2011-2339`）。
//!
//! - [`NoSaveSystemOps`]：装置专用空全局存档（`GameSession.kt:2228-2232`），
//!   实现 exec [`rusera_vm_exec::GlobalSave`] 钩子，可直接 `kernel.set_global_save`；
//! - [`relation_fold_tables`]：装载期 `GETNUM` 关系关键词折叠纯函数
//!   （`GameSession.kt:2262-2278`）；`VariableStore.relationKeywords()` 抽取在接线层；
//! - [`SessionUiConfig`]：`SessionUi`（`:2086-2110`）中已有 Rust 对应类型/出厂常量的标量袋；
//! - [`SessionIdentity`]：r7 起接 owned 真类型（[`BootMeta`] / [`ConfigStore`] /
//!   [`GameBaseConsts`]）；[`SessionAssembly`] 聚合身份/运行时/UI 三袋与 SQL 驱动端口，
//!   经既有 `HostBundle::set_sql_port` / `Session::set_identity` 装配。
//!
//! 音频（`AudioPort` = `HostAudio`）、进程环境（`ProcessPort` = `HostProcess`）、控制台/样式
//! 已由 `HostBundle::new` 装默认实现，不在此重复持有；借用型 `Program<'a>` 生命周期绑映像，
//! 经 `KernelExec::image()` / `AdaptedImage` 直读，不进 owned 身份袋。
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use rusera_vm_config::ConfigStore;
use rusera_vm_exec::{EchoInputMode, FlatStmtSource, GameBaseConsts, GlobalSave};
use rusera_vm_host::HostBundle;
use rusera_vm_ir::BootMeta;
use rusera_vm_ports::host_state::SqlPort;
use rusera_vm_store::VariableStore;

use crate::SessionOptions;

/// 只回答「没有全局存档」的最小 `SystemOps`（`GameSession.kt:2228-2232`）。
///
/// 装置专用（开局冒烟/基准读数对照基线）：`save_global` 不落盘且返回 `Ok`，
/// `load_global` 恒 `false`（本机无全局存档，对全新安装是事实）。
/// 警告：用它跑真实存档流程等于静默丢弃存档，生产路径应注入 `FileSystemOps` 实现。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoSaveSystemOps;

impl GlobalSave for NoSaveSystemOps {
    fn save_global(&mut self, _store: &VariableStore) -> Result<(), String> {
        Ok(())
    }

    fn load_global(&mut self, _store: &mut VariableStore) -> bool {
        false
    }
}

/// 关系关键词折叠表（`GameSession.kt:2262-2278`）。
///
/// - `relation_table` = `store.relationKeywords()` 快照（关键词 → 整数索引表）；
/// - `routed_keywords` = 无条件路由关键词（`RELATION_ROUTED_KEYWORDS`），每个映射到整份表；
/// - `gated_keywords` = 受 nickname 策略门控关键词（`RELATION_GATED_KEYWORDS`）：
///   `include_gated == true`（`WITH_NICKNAME_MASTERNAME`）时同样映射到整份表，
///   否则映射到**空表**（原版字典为 null 的方向：折叠 -1，不折正数、也不拒绝折叠）；
/// - 合并顺序 routed → gated，后者覆盖同名键（Kotlin `routed + extra`）。
pub fn relation_fold_tables(
    relation_table: &BTreeMap<String, i64>,
    routed_keywords: &[&str],
    gated_keywords: &[&str],
    include_gated: bool,
) -> BTreeMap<String, BTreeMap<String, i64>> {
    let mut out = BTreeMap::new();
    for key in routed_keywords {
        out.insert((*key).to_string(), relation_table.clone());
    }
    if include_gated {
        for key in gated_keywords {
            out.insert((*key).to_string(), relation_table.clone());
        }
    } else {
        let absent = BTreeMap::new();
        for key in gated_keywords {
            out.insert((*key).to_string(), absent.clone());
        }
    }
    out
}

/// `SessionUi` 自包含标量装配袋（`GameSession.kt:2086-2110`）。
///
/// 只收 Rust 侧已有对应类型或已知出厂常量的字段；控制台宽度/最大行数等 Kotlin 常量
/// 待核对 `GameSession.DEFAULT_*` 后由上层显式填入（`None` = 不覆盖）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionUiConfig {
    /// 控制台宽（字符列；`None` = 上层默认）。
    pub console_width: Option<i32>,
    /// PRINTC 行宽（0 = 用 `print_c_length`）。
    pub print_c_width: i32,
    /// 最大显示行数（`None` = 上层默认）。
    pub max_lines: Option<i32>,
    /// 帧门控开关（缺省 true，`GameSession.kt:2090`）。
    pub frame_gate_enabled: bool,
    /// 可写存档/文本根（HOST-05）；`None` = 拒写。
    pub write_root: Option<String>,
    /// 设备客户区宽（缺省 760，`ConfigData.cs:56`）。
    pub client_width_px: i64,
    /// 设备客户区高（缺省 461，`ConfigData.cs:57,67`）。
    pub client_height_px: i64,
    /// 设备像素字号（0 = 不折算）。
    pub device_font_pixel_size: i32,
    /// 配置回填脚本 px 版面宽（0 = 不回填）。
    pub window_width_script_px: i64,
    /// LIVE-REFLOW 开关（缺省 false，`GameSession.kt:2105`）。
    pub reflow_console: bool,
    /// 命令后是否等待（缺省 true，`:2107`）。
    pub wait_after_command: bool,
    /// 输入回显模式（缺省 `REPLICA`，`:2106`）。
    pub echo_input_mode: EchoInputMode,
}

impl Default for SessionUiConfig {
    fn default() -> Self {
        Self {
            // GameSession.kt:1899 DEFAULT_CONSOLE_WIDTH = 1800。
            console_width: Some(1800),
            print_c_width: 0,
            max_lines: None,
            frame_gate_enabled: true,
            write_root: None,
            client_width_px: 760,
            client_height_px: 461,
            device_font_pixel_size: 0,
            window_width_script_px: 0,
            reflow_console: false,
            wait_after_command: true,
            echo_input_mode: EchoInputMode::Replica,
        }
    }
}

/// `SessionRuntime` 构造期标量装配袋（`GameSession.kt:2057-2078`）。
///
/// 收无重类型依赖、且在 `Session` 构造期映射进 `SessionOptions`/`ExecConfig` 的字段；
/// 尚无内核消费口的字段（`max_run_millis`/`disabled_functions`）只留在本配置袋，
/// 不再复制进 `SessionOptions` 作为只写不读的死载体。
/// `configStore` 进 [`SessionIdentity`]，`sqlDriver` 进 [`SessionAssembly`] 经
/// `HostBundle::set_sql_port` 注入，`soundSink`/`env` 由 `HostBundle` 默认音频/进程端口承担，
/// `systemOps` 由 `GlobalSave`/`GameSave` 构造钩子承担，均不在此重复持有。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRuntimeConfig {
    /// 单次运行最大步数（缺省 20_000_000，`GameSession.kt:1921`）。
    pub max_steps_per_run: i64,
    /// 单次运行最大毫秒（0 = 不限，`GameSession.kt:2059`）。
    pub max_run_millis: i64,
    /// 随机种子（None = 运行期随机）。
    pub rand_seed: Option<i64>,
    /// 禁用函数名集合（缺省 `EngineFunctionPolicy.DEFAULT_DISABLED` 由装配层填）。
    pub disabled_functions: Vec<String>,
}

impl Default for SessionRuntimeConfig {
    fn default() -> Self {
        Self {
            max_steps_per_run: 20_000_000,
            max_run_millis: 0,
            rand_seed: None,
            disabled_functions: Vec::new(),
        }
    }
}

/// `SessionIdentity` 真装配袋（`GameSession.kt:2011-2055`）。
///
/// 只持有 Rust 侧已落地的 **owned** 身份类型：
/// - [`BootMeta`]：`program.meta` 侧车强类型模型（`rusera-vm-ir`，对应 Kotlin `BootMetadata`）；
/// - [`ConfigStore`]：emuera.config 全量规格存储（`rusera-vm-config`，对应 Kotlin `ConfigStore`）；
/// - [`GameBaseConsts`]：`GAMEBASE` 常量（title/version/author/year/info，exec 既有类型）。
///
/// 借用型 `Program<'a>`（ir 块内扁平 IR）生命周期绑映像，不进本 owned 袋；会话经
/// `KernelExec::image()` 或 `AdaptedImage` 直读。
#[derive(Clone, Debug, Default)]
pub struct SessionIdentity {
    /// `program.meta` 侧车模型（`None` = 测试裸映像/未装载侧车）。
    pub boot_meta: Option<BootMeta>,
    /// emuera.config 规格存储（`None` = 未装配配置真相）。
    pub config_store: Option<ConfigStore>,
    /// GAMEBASE 常量（`None` = 未注入）。
    pub game_base: Option<GameBaseConsts>,
}

impl SessionIdentity {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_boot_meta(mut self, boot_meta: BootMeta) -> Self {
        self.boot_meta = Some(boot_meta);
        self
    }

    pub fn with_config_store(mut self, config_store: ConfigStore) -> Self {
        self.config_store = Some(config_store);
        self
    }

    pub fn with_game_base(mut self, game_base: GameBaseConsts) -> Self {
        self.game_base = Some(game_base);
        self
    }

    pub fn boot_meta(&self) -> Option<&BootMeta> {
        self.boot_meta.as_ref()
    }

    pub fn config_store(&self) -> Option<&ConfigStore> {
        self.config_store.as_ref()
    }

    pub fn game_base(&self) -> Option<&GameBaseConsts> {
        self.game_base.as_ref()
    }
}

/// `GameSession` 一次性装配束（`GameSession.kt:2011-2339`）。
///
/// 聚合身份/运行时/UI 三袋与 SQL 驱动端口。音频（`AudioPort` = `HostAudio`）、进程环境
/// （`ProcessPort` = `HostProcess`）、控制台/样式已由 [`HostBundle::new`] 装默认实现，
/// 不在此重复持有；SQL 经 [`SessionAssembly::install_into_host`] 走既有
/// [`HostBundle::set_sql_port`]，身份经 [`SessionAssembly::install_into_session`] 存入 `Session`。
/// 运行时/UI 标量在构造 `Session` **之前**映射进 `SessionOptions`/`ExecConfig`（预算构造期定型），
/// 本束在构造后只负责端口与身份注入。
pub struct SessionAssembly {
    pub identity: SessionIdentity,
    pub runtime: SessionRuntimeConfig,
    pub ui: SessionUiConfig,
    pub sql: Option<Box<dyn SqlPort>>,
}

impl Default for SessionAssembly {
    fn default() -> Self {
        Self {
            identity: SessionIdentity::default(),
            runtime: SessionRuntimeConfig::default(),
            ui: SessionUiConfig::default(),
            sql: None,
        }
    }
}

impl SessionAssembly {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_identity(mut self, identity: SessionIdentity) -> Self {
        self.identity = identity;
        self
    }

    pub fn with_runtime(mut self, runtime: SessionRuntimeConfig) -> Self {
        self.runtime = runtime;
        self
    }

    pub fn with_ui(mut self, ui: SessionUiConfig) -> Self {
        self.ui = ui;
        self
    }

    pub fn with_sql(mut self, sql: Box<dyn SqlPort>) -> Self {
        self.sql = Some(sql);
        self
    }

    /// 把 SQL 驱动装进宿主（构造期 `install_host` 闭包或构造后换绑均可）。
    pub fn install_into_host(&mut self, host: &mut HostBundle) {
        host.set_sql_port(self.sql.take());
    }

    /// 构造后装配：SQL 走 `Session::set_sql_port`，身份存入 `Session`。
    pub fn install_into_session<S: FlatStmtSource>(&mut self, session: &mut crate::Session<S>) {
        if let Some(sql) = self.sql.take() {
            session.set_sql_port(Some(sql));
        }
        session.set_identity(std::mem::take(&mut self.identity));
    }

    /// 把运行时/UI 配置袋逐字段映射进 [`SessionOptions`]（构造期装配口）。
    ///
    /// - 预算：`max_steps_per_run > 0` → `max_instructions`；
    /// - 种子 → `SessionOptions.rand_seed`（构造器注入宿主 RNG）；
    /// - 毫秒上限/屏蔽函数/回显/命令后等待尚无内核消费口，只保留在本配置袋。
    ///
    /// UI 纯版面字段（控制台宽/客户区像素/帧门控/回流/写根/字号/打印宽）属 host/desktop
    /// 呈现面，保留在 [`SessionUiConfig`] 由宿主装配消费，不在此伪造内核字段。
    pub fn apply_to_options(&self, opts: &mut SessionOptions) {
        if self.runtime.max_steps_per_run > 0 {
            opts.max_instructions = self.runtime.max_steps_per_run as u64;
        }
        opts.rand_seed = self.runtime.rand_seed;
        // max_run_millis/disabled_functions/echo_input_mode/wait_after_command 在
        // Session 内核尚无消费口；不复制到 SessionOptions 制造只写不读的死字段。
        // 它们保留在 SessionRuntimeConfig/SessionUiConfig，由实际消费宿主直接读取。
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_exec::{FlatImage, FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_RETURN};
    use rusera_vm_types::{ErbError, ErbStr, Value};

    use crate::SessionOptions;

    #[test]
    fn no_save_ops_never_loads_and_saves_ok() {
        let mut ops = NoSaveSystemOps;
        let mut store = VariableStore::from_defs(Vec::new(), 0);
        assert!(!ops.load_global(&mut store));
        assert!(ops.save_global(&store).is_ok());
    }

    fn sample_table() -> BTreeMap<String, i64> {
        let mut t = BTreeMap::new();
        t.insert("アリス".to_string(), 1);
        t.insert("ボブ".to_string(), 2);
        t
    }

    #[test]
    fn relation_fold_routed_maps_to_table() {
        let table = sample_table();
        let out = relation_fold_tables(&table, &["RELATION", "NAME"], &["NICKNAME"], true);
        assert_eq!(out["RELATION"], table);
        assert_eq!(out["NAME"], table);
        assert_eq!(out["NICKNAME"], table);
    }

    #[test]
    fn relation_fold_gated_empty_when_policy_off() {
        let table = sample_table();
        let out = relation_fold_tables(&table, &["RELATION"], &["NICKNAME", "MASTERNAME"], false);
        assert_eq!(out["RELATION"], table);
        assert!(out["NICKNAME"].is_empty());
        assert!(out["MASTERNAME"].is_empty());
    }

    #[test]
    fn gated_overrides_routed_on_merge() {
        let table = sample_table();
        // 同名键同时在 routed/gated：关策略时 extra 空表覆盖 routed 整表（Kotlin `routed + extra`）。
        let out = relation_fold_tables(&table, &["NICKNAME"], &["NICKNAME"], false);
        assert!(out["NICKNAME"].is_empty());
    }

    #[test]
    fn session_ui_defaults_match_known_constants() {
        let ui = SessionUiConfig::default();
        assert_eq!(ui.console_width, Some(1800));
        assert_eq!(ui.client_width_px, 760);
        assert_eq!(ui.client_height_px, 461);
        assert!(ui.frame_gate_enabled);
        assert!(ui.wait_after_command);
        assert!(!ui.reflow_console);
        assert_eq!(ui.echo_input_mode, EchoInputMode::Replica);
    }

    #[test]
    fn session_runtime_defaults_match_known_constants() {
        let rt = SessionRuntimeConfig::default();
        assert_eq!(rt.max_steps_per_run, 20_000_000);
        assert_eq!(rt.max_run_millis, 0);
        assert_eq!(rt.rand_seed, None);
        assert!(rt.disabled_functions.is_empty());
    }

    #[test]
    fn session_identity_holds_real_owned_crate_types() {
        let game = GameBaseConsts {
            game_code: 0,
            version: 4981,
            allow_version: 0,
            default_chara: 0,
            no_item: 0,
            author: "a".to_string(),
            info: String::new(),
            year: "2026".to_string(),
            title: "eraTW".to_string(),
            url: String::new(),
            version_name: "4.981".to_string(),
        };
        let id = SessionIdentity::new()
            .with_boot_meta(BootMeta::default())
            .with_config_store(ConfigStore::new())
            .with_game_base(game);
        assert!(id.boot_meta().is_some());
        assert!(id.config_store().is_some());
        assert_eq!(id.game_base().map(|g| g.version), Some(4981));
        assert_eq!(id.game_base().map(|g| g.title.as_str()), Some("eraTW"));
        // 未装配时全 None（不伪造身份）。
        assert!(SessionIdentity::new().boot_meta().is_none());
        assert!(SessionIdentity::new().config_store().is_none());
        assert!(SessionIdentity::new().game_base().is_none());
    }

    struct MockSql;

    impl SqlPort for MockSql {
        fn invoke(&mut self, name: &str, _args: &[Option<Value>]) -> Result<Value, ErbError> {
            if name == "SQL_CONNECT" {
                Ok(Value::Int(1))
            } else {
                Err(ErbError::Code {
                    kind: rusera_vm_types::CodeErrorKind::Unsupported,
                    message: ErbStr::from_str("mock sql only handles SQL_CONNECT"),
                    line: 0,
                })
            }
        }
    }

    fn tiny_session() -> crate::Session<FlatImage> {
        let mut b = ProgramBuilder::new();
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        b.add_func(FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end: 1,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        let image = b.finish().expect("valid image");
        crate::Session::from_image(
            image,
            SessionOptions {
                entry: "MAIN".to_string(),
                ..SessionOptions::default()
            },
        )
        .expect("session")
    }

    #[test]
    fn session_assembly_installs_sql_and_identity() {
        let mut s = tiny_session();
        assert!(!s.host().has_sql_port());

        let mut assembly = SessionAssembly::new()
            .with_identity(SessionIdentity::new().with_boot_meta(BootMeta::default()))
            .with_sql(Box::new(MockSql));
        assembly.install_into_session(&mut s);
        assert!(s.host().has_sql_port(), "SQL 经装配束注入 HostBundle");
        assert!(s.identity().boot_meta().is_some());

        // 二次装配 sql=None 不卸除既有端口；identity 被替换为默认（mem::take）。
        SessionAssembly::new().install_into_session(&mut s);
        assert!(s.host().has_sql_port(), "None 不应卸除已装 SQL");
        assert!(s.identity().boot_meta().is_none());
    }

    #[test]
    fn assembly_maps_runtime_and_ui_into_session_options() {
        let assembly = SessionAssembly::new()
            .with_runtime(SessionRuntimeConfig {
                max_steps_per_run: 12_345,
                max_run_millis: 999,
                rand_seed: Some(42),
                disabled_functions: vec!["BADAPPLE".to_string()],
            })
            .with_ui(SessionUiConfig {
                echo_input_mode: EchoInputMode::Suppressed,
                wait_after_command: false,
                ..SessionUiConfig::default()
            });
        let mut opts = SessionOptions::default();
        assembly.apply_to_options(&mut opts);
        assert_eq!(opts.max_instructions, 12_345);
        assert_eq!(opts.rand_seed, Some(42));
        // 无消费口的字段不再伪装成 SessionOptions 载体；源配置仍是唯一所有者。
        assert_eq!(assembly.runtime.max_run_millis, 999);
        assert_eq!(assembly.runtime.disabled_functions, ["BADAPPLE"]);
        assert_eq!(assembly.ui.echo_input_mode, EchoInputMode::Suppressed);
        assert!(!assembly.ui.wait_after_command);
    }
}
