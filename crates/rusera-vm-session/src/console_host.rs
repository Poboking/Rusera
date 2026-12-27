//! W28-L4 `ConsoleBuiltinHost` 主流程的 session 本地端口形态
//! （Kotlin `ConsoleBuiltinHost.kt:119-418`、`WriteBlockedFileOps` `:498-558`）。
//!
//! `rusera-vm-host` 本 lane 禁改（l1 正在改），且 2026-12-22 盘点 Rust 侧尚无
//! `FileOps`/`BinaryFileOps`/`DirectoryProbeFileOps` trait，故在 session crate 内定义
//! 本地端口 trait 与装饰器；host crate 落地同名 trait 后，装配层可直接适配，本模块语义不变。
//!
//! 对齐 Kotlin 主流程的自包含部分：
//! - 写闸装饰器 [`WriteBlockedFileOps`]：读/存在/枚举/目录判定透传 delegate，
//!   写按 `writable` 二态——`None` 计数并返回 false（SAVETEXT/OUTPUTLOG 折 0，
//!   `FunctionMethodCreator.cs:8010-8014`），`Some` 转发放行目标；
//! - [`ConsoleBuiltinHostConfig`]：出厂缺省与 Kotlin `BuiltinHost` 常量逐项同值
//!   （字号 18、客户区 760×461、PRINTC 3/25，`ConfigData.cs:56-67`）；
//! - 文本框内存态复用 [`crate::ConsoleTextBox`]（`ConsoleBuiltinHost.kt:365`）。
//!
//! 跨 crate 部分（控制台样式快照、consoleLines/popPrintingLines、音频四件套、
//! configOverrides 委托、SQL 驱动、字形掩码）写进最终接线清单，不在本模块伪造。
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::Arc;

use rusera_vm_exec::{ScriptPixels, ScriptScreenState};

use crate::console_textbox::ConsoleTextBox;

// ---- 文件宿主端口（session 本地 seam；host crate 落地后可适配）----

/// 只读文件能力（对应 Kotlin `FileOps` 的读/存在/枚举面）。
pub trait FileReadOps {
    fn exists(&self, path: &str) -> bool;
    fn read_text(&self, path: &str) -> Option<String>;
    fn list(&self, dir: &str, pattern: &str, recursive: bool) -> Vec<String>;
}

/// 文本写能力（对应 Kotlin `FileOps.writeText`）。
pub trait FileWriteOps {
    fn write_text(&mut self, path: &str, text: &str, append: bool) -> bool;
}

/// 二进制写能力（对应 Kotlin `BinaryFileOps.writeBytes`，GSAVE PNG 通道）。
pub trait BinaryWriteOps {
    fn write_bytes(&mut self, path: &str, bytes: &[u8]) -> bool;
}

/// 目录判定能力位（对应 Kotlin `DirectoryProbeFileOps.isDirectory`，`FunctionMethodCreator.cs:355`）。
pub trait DirectoryProbeOps {
    fn is_directory(&self, path: &str) -> bool;
}

/// 写闸装饰器（`ConsoleBuiltinHost.kt:498-558`）。
///
/// - 读 / 存在 / 枚举 / 目录判定原样透传 `delegate`；
/// - `writable = None`：文本写与二进制写都 `blocked_writes += 1` 并返回 false
///   （与 `RootedFileOps.writeText` 失败口径一致，不制造「写成功」假推进）；
/// - `writable = Some`：文本写转发 `writable`，二进制写经 [`BinaryWriteOps`] 转发。
pub struct WriteBlockedFileOps<D, W> {
    delegate: D,
    writable: Option<W>,
    blocked_writes: u64,
}

impl<D, W> WriteBlockedFileOps<D, W>
where
    D: FileReadOps + DirectoryProbeOps,
    W: FileReadOps + FileWriteOps + BinaryWriteOps + DirectoryProbeOps,
{
    pub fn new(delegate: D, writable: Option<W>) -> Self {
        Self {
            delegate,
            writable,
            blocked_writes: 0,
        }
    }

    /// 被拒绝的写请求次数（开局报告读数；放行态下写不经过本装饰器，恒为注入前拒写数）。
    pub fn blocked_writes(&self) -> u64 {
        self.blocked_writes
    }

    pub fn delegate(&self) -> &D {
        &self.delegate
    }

    pub fn writable(&self) -> Option<&W> {
        self.writable.as_ref()
    }
}

impl<D, W> FileReadOps for WriteBlockedFileOps<D, W>
where
    D: FileReadOps + DirectoryProbeOps,
    W: FileReadOps + FileWriteOps + BinaryWriteOps + DirectoryProbeOps,
{
    fn exists(&self, path: &str) -> bool {
        self.delegate.exists(path)
    }

    fn read_text(&self, path: &str) -> Option<String> {
        self.delegate.read_text(path)
    }

    fn list(&self, dir: &str, pattern: &str, recursive: bool) -> Vec<String> {
        self.delegate.list(dir, pattern, recursive)
    }
}

impl<D, W> DirectoryProbeOps for WriteBlockedFileOps<D, W>
where
    D: FileReadOps + DirectoryProbeOps,
    W: FileReadOps + FileWriteOps + BinaryWriteOps + DirectoryProbeOps,
{
    fn is_directory(&self, path: &str) -> bool {
        self.delegate.is_directory(path)
    }
}

impl<D, W> FileWriteOps for WriteBlockedFileOps<D, W>
where
    D: FileReadOps + DirectoryProbeOps,
    W: FileReadOps + FileWriteOps + BinaryWriteOps + DirectoryProbeOps,
{
    fn write_text(&mut self, path: &str, text: &str, append: bool) -> bool {
        match self.writable.as_mut() {
            None => {
                self.blocked_writes += 1;
                false
            }
            Some(target) => target.write_text(path, text, append),
        }
    }
}

impl<D, W> BinaryWriteOps for WriteBlockedFileOps<D, W>
where
    D: FileReadOps + DirectoryProbeOps,
    W: FileReadOps + FileWriteOps + BinaryWriteOps + DirectoryProbeOps,
{
    fn write_bytes(&mut self, path: &str, bytes: &[u8]) -> bool {
        match self.writable.as_mut() {
            None => {
                self.blocked_writes += 1;
                false
            }
            Some(target) => target.write_bytes(path, bytes),
        }
    }
}

// ---- ConsoleBuiltinHost 装配（自包含读数面）----

/// `ConsoleBuiltinHost` 构造参数的 session 本地子集（`ConsoleBuiltinHost.kt:119-170`）。
///
/// 缺省逐项对齐 Kotlin `BuiltinHost` 出厂常量；生产由 `GameSession` 喂生效配置值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleBuiltinHostConfig {
    /// 游戏可执行目录（原版 `Program.ExeDir`，ERB 的上一级）。
    pub root: String,
    /// 脚本像素字号（`Config.FontSize`，缺省 18，`ConfigData.cs:66`）。
    pub font_size: i64,
    /// 设备客户区宽（缺省 760，`ConfigData.cs:56`）。
    pub client_width: i64,
    /// 设备客户区高（缺省 461，`ConfigData.cs:57,67`）。
    pub client_height: i64,
    /// 渲染层解算的设备像素字号（0 = 不折算）。
    pub device_font_pixel_size: i32,
    /// `PRINTCPERLINE()` 生效值（缺省 3，`ConfigData.cs:63`）。
    pub print_c_per_line: i64,
    /// `PRINTCLENGTH()` 生效值（缺省 25，`ConfigData.cs:64`）。
    pub print_c_length: i64,
    /// 配置回填用脚本 px 版面宽（0 = 未接线，`WindowX` 保持链读数）。
    pub window_width_script_px: i64,
    /// 可写注入口（HOST-05）；`None` = 拒写口径（golden/E2E 零差）。
    pub write_root: Option<String>,
}

impl Default for ConsoleBuiltinHostConfig {
    fn default() -> Self {
        Self {
            root: String::new(),
            font_size: 18,
            client_width: 760,
            client_height: 461,
            device_font_pixel_size: 0,
            print_c_per_line: 3,
            print_c_length: 25,
            window_width_script_px: 0,
            write_root: None,
        }
    }
}

impl ConsoleBuiltinHostConfig {
    pub fn new(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            ..Self::default()
        }
    }
}

/// 屏幕查询共享句柄：与 [`ConsoleBuiltinHost`] 使用同一份配置/活屏幕槽。
///
/// 单线程 Session/UI 回调模型用 `RefCell` 仅保护“替换 `Arc<ScriptScreenState>` 指针”；
/// 真正的宽高/设备字号仍在 `ScriptScreenState` 原子量中，读路径短暂 clone Arc 后立刻
/// 释放 `RefCell` borrow，不持锁做格式化/折算。
#[derive(Clone)]
pub struct ConsoleScreenQuery {
    inner: Arc<RefCell<ConsoleScreenQueryState>>,
}

struct ConsoleScreenQueryState {
    config: ConsoleBuiltinHostConfig,
    screen_state: Option<Arc<ScriptScreenState>>,
}

impl ConsoleScreenQuery {
    pub fn new(config: ConsoleBuiltinHostConfig) -> Self {
        Self {
            inner: Arc::new(RefCell::new(ConsoleScreenQueryState {
                config,
                screen_state: None,
            })),
        }
    }

    pub fn config(&self) -> ConsoleBuiltinHostConfig {
        self.inner.borrow().config.clone()
    }

    pub fn set_screen_state(&self, screen: Option<Arc<ScriptScreenState>>) {
        self.inner.borrow_mut().screen_state = screen;
    }

    pub fn screen_state(&self) -> Option<Arc<ScriptScreenState>> {
        self.inner.borrow().screen_state.clone()
    }

    fn script_font_size_px(config: &ConsoleBuiltinHostConfig) -> i32 {
        config.font_size.clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }

    /// 与 `ConsoleBuiltinHost::client_width_script_px` 是同一实现；有活屏幕按 LIVE-REFLOW，
    /// 否则按配置设备像素与字号折算。
    pub fn client_width_script_px(&self) -> i64 {
        let state = self.inner.borrow();
        if let Some(screen) = &state.screen_state {
            return screen.script_width_px(Self::script_font_size_px(&state.config));
        }
        ScriptPixels::to_script_px(
            state.config.client_width,
            state.config.device_font_pixel_size,
            Self::script_font_size_px(&state.config),
        )
    }

    pub fn client_height_script_px(&self) -> i64 {
        let state = self.inner.borrow();
        if let Some(screen) = &state.screen_state {
            return screen.script_height_px(Self::script_font_size_px(&state.config));
        }
        ScriptPixels::to_script_px(
            state.config.client_height,
            state.config.device_font_pixel_size,
            Self::script_font_size_px(&state.config),
        )
    }
}

/// 控制台感知宿主的 session 本地装配体（`ConsoleBuiltinHost.kt:119`）。
///
/// 只承载自包含状态：配置读数、写闸文件宿主、控制台文本框；控制台样式/显示行/音频等
/// 跨 crate 能力以端口 trait 形式后续注入（见模块文档）。
pub struct ConsoleBuiltinHost<D, W> {
    config: ConsoleBuiltinHostConfig,
    writes: WriteBlockedFileOps<D, W>,
    text_box: ConsoleTextBox,
    /// 活屏幕状态（LIVE-REFLOW；`ConsoleBuiltinHost.kt:211-221` 的 `screenState` 源）。
    /// 共享句柄可交给 Session HostQueryPort，后续 `set_screen_state` 同步可见。
    screen_state: ConsoleScreenQuery,
}

impl<D, W> ConsoleBuiltinHost<D, W>
where
    D: FileReadOps + DirectoryProbeOps,
    W: FileReadOps + FileWriteOps + BinaryWriteOps + DirectoryProbeOps,
{
    pub fn new(config: ConsoleBuiltinHostConfig, delegate: D, writable: Option<W>) -> Self {
        let screen_state = ConsoleScreenQuery::new(config.clone());
        Self {
            config,
            writes: WriteBlockedFileOps::new(delegate, writable),
            text_box: ConsoleTextBox::new(),
            screen_state,
        }
    }

    pub fn config(&self) -> &ConsoleBuiltinHostConfig {
        &self.config
    }

    pub fn writes(&self) -> &WriteBlockedFileOps<D, W> {
        &self.writes
    }

    pub fn writes_mut(&mut self) -> &mut WriteBlockedFileOps<D, W> {
        &mut self.writes
    }

    pub fn text_box(&self) -> &ConsoleTextBox {
        &self.text_box
    }

    pub fn text_box_mut(&mut self) -> &mut ConsoleTextBox {
        &mut self.text_box
    }

    /// 注入/卸下活屏幕状态（窗口尺寸回调由宿主 UI 线程写原子量）。
    pub fn set_screen_state(&mut self, screen: Option<Arc<ScriptScreenState>>) {
        self.screen_state.set_screen_state(screen);
    }

    /// 取可克隆屏幕查询句柄；注入 Session 后，双方读取同一活屏幕槽与配置。
    pub fn screen_query(&self) -> ConsoleScreenQuery {
        self.screen_state.clone()
    }

    /// `FONT_SIZE` 读数（`Config.FontSize`）。
    pub fn font_size(&self) -> i64 {
        self.config.font_size
    }

    /// `PRINTCPERLINE()` 读数（`FunctionMethodCreator.cs:3922-3950`）。
    pub fn print_c_per_line(&self) -> i64 {
        self.config.print_c_per_line
    }

    /// `PRINTCLENGTH()` 读数（`FunctionMethodCreator.cs:3937-3950`）。
    pub fn print_c_length(&self) -> i64 {
        self.config.print_c_length
    }

    /// `WINDOWWIDTHSCRIPTPX` 回填读数（R5.1，`ConsoleBuiltinHost.kt:161`）。
    pub fn window_width_script_px(&self) -> i64 {
        self.config.window_width_script_px
    }

    /// `CLIENTWIDTH()` 脚本 px 读数（`ConsoleBuiltinHost.kt:211-213`）。
    ///
    /// 注入 `ScriptScreenState` 活状态后优先读 `script_width_px(fontSize)`
    /// （LIVE-REFLOW 口径）；无活屏幕时走 `ScriptPixels::to_script_px` 回落折算
    /// （exec 单一折算源，向上取整、字号 <=0 恒等）。
    pub fn client_width_script_px(&self) -> i64 {
        self.screen_state.client_width_script_px()
    }

    /// `CLIENTHEIGHT()` 脚本 px 读数（`ConsoleBuiltinHost.kt:219-221`）。
    pub fn client_height_script_px(&self) -> i64 {
        self.screen_state.client_height_script_px()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TextBoxHost as _;
    use std::collections::HashMap;

    /// 内存文件系统桩（读/写/目录判定）。
    #[derive(Default)]
    struct MemFs {
        files: HashMap<String, String>,
        dirs: Vec<String>,
        writes: u32,
    }

    impl FileReadOps for MemFs {
        fn exists(&self, path: &str) -> bool {
            self.files.contains_key(path) || self.dirs.iter().any(|d| d == path)
        }
        fn read_text(&self, path: &str) -> Option<String> {
            self.files.get(path).cloned()
        }
        fn list(&self, dir: &str, _pattern: &str, _recursive: bool) -> Vec<String> {
            self.files
                .keys()
                .filter(|p| p.starts_with(&format!("{dir}/")))
                .cloned()
                .collect()
        }
    }

    impl DirectoryProbeOps for MemFs {
        fn is_directory(&self, path: &str) -> bool {
            self.dirs.iter().any(|d| d == path)
        }
    }

    impl FileWriteOps for MemFs {
        fn write_text(&mut self, path: &str, text: &str, _append: bool) -> bool {
            self.files.insert(path.to_string(), text.to_string());
            self.writes += 1;
            true
        }
    }

    impl BinaryWriteOps for MemFs {
        fn write_bytes(&mut self, path: &str, bytes: &[u8]) -> bool {
            self.files.insert(
                path.to_string(),
                String::from_utf8_lossy(bytes).into_owned(),
            );
            self.writes += 1;
            true
        }
    }

    fn host_with(writable: Option<MemFs>) -> ConsoleBuiltinHost<MemFs, MemFs> {
        let delegate = MemFs::default();
        ConsoleBuiltinHost::new(ConsoleBuiltinHostConfig::new("C:/game"), delegate, writable)
    }

    #[test]
    fn blocked_writes_count_and_return_false() {
        let mut host = host_with(None);
        assert!(!host.writes_mut().write_text("a.txt", "x", false));
        assert!(!host.writes_mut().write_bytes("a.png", b"x"));
        assert_eq!(host.writes().blocked_writes(), 2);
        // 读路径不受影响。
        assert!(!host.writes().exists("a.txt"));
    }

    #[test]
    fn writable_target_passes_through_and_delegate_reads() {
        let mut host = host_with(Some(MemFs::default()));
        assert!(host.writes_mut().write_text("save/a.txt", "hello", false));
        assert!(host.writes_mut().write_bytes("save/a.png", b"PNG"));
        assert_eq!(host.writes().blocked_writes(), 0);
        assert_eq!(host.writes().writable().unwrap().writes, 2);
    }

    #[test]
    fn defaults_match_kotlin_builtin_constants() {
        let host = host_with(None);
        assert_eq!(host.font_size(), 18);
        assert_eq!(host.print_c_per_line(), 3);
        assert_eq!(host.print_c_length(), 25);
        assert_eq!(host.window_width_script_px(), 0);
        // device_font=0 ⇒ 恒等回落。
        assert_eq!(host.client_width_script_px(), 760);
        assert_eq!(host.client_height_script_px(), 461);
    }

    #[test]
    fn script_px_scales_with_device_font() {
        let mut cfg = ConsoleBuiltinHostConfig::new("C:/game");
        cfg.device_font_pixel_size = 36;
        cfg.font_size = 18;
        let host = ConsoleBuiltinHost::new(cfg, MemFs::default(), None::<MemFs>);
        // 760 * 18 / 36 = 380。
        assert_eq!(host.client_width_script_px(), 380);
    }

    #[test]
    fn live_screen_state_overrides_config_fallback() {
        let mut cfg = ConsoleBuiltinHostConfig::new("C:/game");
        cfg.font_size = 18;
        let mut host = ConsoleBuiltinHost::new(cfg, MemFs::default(), None::<MemFs>);
        host.set_screen_state(Some(Arc::new(ScriptScreenState::new(760, 461, 36))));
        assert_eq!(host.client_width_script_px(), 380);
        assert_eq!(
            host.client_height_script_px(),
            ScriptPixels::to_script_px(461, 36, 18)
        );
    }

    #[test]
    fn screen_query_handle_shares_console_config_and_live_slot() {
        let mut cfg = ConsoleBuiltinHostConfig::new("C:/game");
        cfg.font_size = 20;
        cfg.device_font_pixel_size = 40;
        let mut host = ConsoleBuiltinHost::new(cfg, MemFs::default(), None::<MemFs>);
        let query = host.screen_query();
        // 无活屏幕时共享配置折算：760*20/40=380，461*20/40=ceil(230.5)=231。
        assert_eq!(query.client_width_script_px(), 380);
        assert_eq!(query.client_height_script_px(), 231);
        assert_eq!(query.client_width_script_px(), host.client_width_script_px());
        assert_eq!(query.client_height_script_px(), host.client_height_script_px());

        // ConsoleBuiltinHost 替换活屏幕后，已交付的句柄立即可见同一原子状态。
        let live = Arc::new(ScriptScreenState::new(1500, 900, 36));
        host.set_screen_state(Some(live.clone()));
        assert_eq!(query.client_width_script_px(), 834); // ceil(1500*20/36)
        assert_eq!(query.client_height_script_px(), 500);
        assert_eq!(query.client_width_script_px(), host.client_width_script_px());
        live.update(1600, 960, Some(40));
        assert_eq!(query.client_width_script_px(), 800);
        assert_eq!(query.client_height_script_px(), 480);
        assert_eq!(query.client_height_script_px(), host.client_height_script_px());

        // 反向经句柄换屏/卸下，host getter 走同一实现。
        query.set_screen_state(None);
        assert_eq!(host.client_width_script_px(), 380);
        assert_eq!(host.client_height_script_px(), 231);
    }

    #[test]
    fn text_box_owned_by_host() {
        let mut host = host_with(None);
        host.text_box_mut().set_text("abc");
        host.text_box_mut().move_text_box(1, 2, 3);
        assert_eq!(host.text_box().text(), "abc");
        assert_eq!(
            (
                host.text_box().x(),
                host.text_box().y(),
                host.text_box().width()
            ),
            (1, 2, 3)
        );
    }
}
