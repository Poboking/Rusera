//! W28-L4 session 侧 host 端口装配（消费 l1 合入的 `CharaDisplayStore` /
//! `AsyncWaitCore`，以及 r15 的标题读档 SavePort 绑定与 gotoTitle reset 缝）。
//!
//! 这些组件未作为字段进入 `rusera_vm_host::HostBundle`，故由 [`SessionHostPorts`] 持有、经
//! `Session::session_ports(_mut)` 暴露给 desktop/present 渲染层与异步驱动；kernel 侧经
//! `kernel_adapters::wire_kernel_ports` 注入（PRINT_ABL/PALAM → CharaDisplay、
//! CALLSHARP 观察 → AsyncCallPort）。CALLSHARP 同步宿主端口已由
//! exec `h_callsharp_w28` 接通；异步等待泵（AsyncWaitCore 生产 arm/挂起恢复）仍待 host/ports
//! 异步 SharpCall 契约（禁改面），本文件不造假泵。
//!
//! 语义锚：
//! - `CharaDisplayStore`：host `chara_display.rs:70-152`（PRINT_ABL/TALENT/MARK/EXP/PALAM 投影）；
//! - `AsyncWaitCore`：host `host_logic/async_wait.rs:72-162`（双截止 + 取消令牌纯决策核）；
//! - `SavePort`：`rusera-vm-ports/src/save.rs:49-57`（槽位字节端口，FsSavePort/headless 内存端口）；
//! - `GameDataResetPort`：gotoTitle 的 `store.resetData` 接缝（C# `ProcessRuntime.kt` gotoTitle 段）。
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusera_vm_host::host_logic::async_dispatcher::AsyncStreamSink;
use rusera_vm_host::{
    AsyncWaitCore, AsyncWaitOutcome, CharaDataKind, CharaDisplaySnapshot, CharaDisplayStore,
    CharaPalamEntry, CharaStatEntry,
};
use rusera_vm_ports::save::SavePort;
use rusera_vm_save::text::{TextExtensionSegments, TextReadOptions};
use rusera_vm_save::GameBaseData;
use rusera_vm_store::VariableStore;

/// W28-L4 r15：标题读档 / BeginFlow 自动存档共用的持久 [`SavePort`] 注入绑定。
///
/// - `port`：宿主字节端口（生产 `FsSavePort`，headless 测试内存端口）；
/// - `title_load_slot`：开屏菜单 Choice(1) 直连读档槽位（`Session::tick_opening_menu`）；
/// - `game_base`：读档门控（UniqueCode/版本）所用 GAMEBASE 常量。
///
/// BeginFlow AUTO_SAVE（exec `end_auto_save_call_save_info_step`）经 `SessionBeginHost::save_to`
/// 把 exec 预序列化文本直写 `port`，不经过 SaveBridge 抓取；标题读档则走
/// `Session::load_from_slot_with_kernel` 的完整 SaveBridge 门控/apply。
pub struct SessionSaveBinding {
    pub port: Box<dyn SavePort>,
    pub title_load_slot: i32,
    pub game_base: GameBaseData,
    /// 文本 Normal 槽位读侧段集（PC 4.981 须显式 [`TextExtensionSegments::Float9`]，
    /// Kotlin `SaveTextFormat.kt:629`）；`None` = save crate 默认 Classic6（4.980 口径）。
    /// binary 槽位忽略本字段（`load_slot` binary 分支不读选项）。
    pub text_read_options: Option<TextReadOptions>,
}

impl SessionSaveBinding {
    /// W28-L4 r16：生产文件存档绑定（l5 r15 `FsSavePort` 直接实现 [`SavePort`]）。
    ///
    /// `FsSaveFacade` 是备份轮转/全局档/旧档迁移/崩溃恢复的组合门面，**未**实现 `SavePort`
    /// （其槽位端口私有），故标题读档与 BeginFlow AUTO_SAVE 共用的 `Box<dyn SavePort>` 用
    /// `rusera_vm_save::fs_port::FsSavePort`；门面的备份/恢复能力由宿主另接。
    /// `save_root` 为游戏存档根（realturn `--game-root` / desktop `--game-dir` / Android 私有目录）。
    ///
    /// W28-L4 r18：PC 4.981 文本档读侧默认显式 Float9（段集不由档内标记自动探测，
    /// 标记行两版同字面量，`SaveTextFormat.kt:99,717-718`）；宿主读 4.980 Classic6 档或
    /// 纯 binary 档时用 [`Self::with_text_read_options`] 覆盖。
    pub fn fs(
        save_root: impl Into<PathBuf>,
        title_load_slot: i32,
        game_base: GameBaseData,
    ) -> Self {
        Self {
            port: Box::new(rusera_vm_save::fs_port::FsSavePort::new(save_root)),
            title_load_slot,
            game_base,
            text_read_options: Some(Self::pc4981_float9_read_options()),
        }
    }

    /// 覆盖文本读侧段集：`Some(opts)` 显式指定（如 Classic6），`None` 回退 save crate 默认。
    pub fn with_text_read_options(mut self, options: Option<TextReadOptions>) -> Self {
        self.text_read_options = options;
        self
    }

    /// PC 4.981 文本档默认读选项：Float9 段集，小数/分组分隔符沿用 save crate 默认（`.`/`,`）。
    pub fn pc4981_float9_read_options() -> TextReadOptions {
        TextReadOptions {
            segments: TextExtensionSegments::Float9,
            ..TextReadOptions::default()
        }
    }
}

/// W28-L4 r15：gotoTitle 系统变量面 reset 接缝。
///
/// C# `gotoTitle` 调 `store.resetData`（`ProcessRuntime.kt:6744`）清空系统变量/角色表/
/// 数组；`rusera-vm-store`（store.rs）归 l2 且本 lane 禁改，故 session 定义端口 trait 并在
/// `Session::goto_title` 调用，真实适配由宿主装配（l1/desktop）或 l2 提供。`store` 由
/// `Session::goto_title` 传入当前内核变量表，端口自身不持有 store 引用（trait 对象 `'static`）。
pub trait GameDataResetPort: Send {
    fn reset_game_data(&mut self, store: &mut VariableStore) -> Result<(), String>;
}

/// W28-L4 r17：gotoTitle 变量面 reset 的 session 侧默认实现。
///
/// l2 r13 已合入 [`VariableStore::reset_data`]（内部按序 `reset_local_values` →
/// `reset_values` → `clear_characters` → `compact_string_pool`，对齐 Kotlin
/// `store.resetData`，`ProcessRuntime.kt:6744`），故这里直接委托；本适配器不碰 store.rs。
/// EM 数据池、全局存档等跨 save/runtime 面仍由宿主/后续波次在 `GameDataResetPort`
/// 注入实现中补齐。
pub struct ComposedStoreReset;

impl GameDataResetPort for ComposedStoreReset {
    fn reset_game_data(&mut self, store: &mut VariableStore) -> Result<(), String> {
        store.reset_data();
        Ok(())
    }
}

/// W28-L4 r16：gotoTitle 宿主清场钩子（Kotlin `ProcessRuntime.kt:6727-6738`）。
///
/// 缺省全部 no-op：session 只定义拥有的接缝，真实实现由 host/desktop（l1，禁改面）注入。
/// 调用顺序对齐 Kotlin：clearDisplay → UnloadGraphicList → setRedraw(REDRAW_NORMAL) → resetStyle。
pub trait GotoTitleHostHooks: Send {
    /// 整屏清显示（ConsoleSink.clearDisplay；区别于 HostConsole 行缓冲 `clear_lines`）。
    fn clear_display(&mut self) {}
    /// 卸载图形列表（遍历 gList 释放；Kotlin `unloadGraphicListForGotoTitle`）。
    fn unload_graphic_list(&mut self) {}
    /// 恢复常规重绘模式（`consoleBridge.setRedraw(REDRAW_NORMAL)`）。
    fn set_redraw_normal(&mut self) {}
    /// 复位控制台样式（`setUseUserStyle(false)` + `resetStyle`）。
    fn reset_style(&mut self) {}
}

/// Session 持有的 l1 host 组件集合（每会话一份；随会话关闭/读档重置）。
///
/// `chara` 用 `Arc<Mutex>` 与 exec kernel 的投影适配器共享同一 store（kernel 经
/// `kernel_adapters` 注入，PRINT_ABL/PALAM 派发时写入）；`sharp_call_log` 同理
/// 供 CALLSHARP 观察适配器写入。
pub struct SessionHostPorts {
    chara: Arc<Mutex<CharaDisplayStore>>,
    async_wait: Option<AsyncWaitCore>,
    sharp_call_log: Arc<Mutex<Vec<String>>>,
    /// BeginFlow 宿主整数输入槽（标题菜单/指令/ABLUP/商店）。
    ///
    /// 事件驱动 session 不阻塞在 `BeginHost::await_*`：泵运行时槽内有已提交值则取走，
    /// 否则宿主返回 `None` 让状态机落 `AwaitInput/Blocked`，session 进入 WaitInput；
    /// 真实提交经 [`Session::submit_begin_input`] 写入（跨 tick 恢复的持久 BeginFlow 是下一棒）。
    begin_input: Arc<Mutex<Option<i64>>>,
    /// W28-L4 r15：标题读档 / BeginFlow 自动存档共用的 SavePort 绑定（`None` = 无实档通道，
    /// 开屏菜单 Choice(1) 保持 `LoadGameRequested` 事件 seam，BeginFlow saveTo 诚实返回 `None`）。
    save_binding: Option<SessionSaveBinding>,
    /// W28-L4 r15：gotoTitle 系统变量面 reset 接缝（l2 `store.resetData` 适配；`None` = 用
    /// [`ComposedStoreReset`] 默认组合实现）。
    game_data_reset: Option<Box<dyn GameDataResetPort>>,
    /// W28-L4 r16：gotoTitle 宿主控制台/图形清场钩子（`None` = 全 no-op）。
    goto_title_hooks: Option<Box<dyn GotoTitleHostHooks>>,
}

impl SessionHostPorts {
    /// 绑定宿主已持有的角色显示存储。禁止在 session 侧另建一份默认 store：
    /// exec 发布、宿主读取必须指向同一 `Arc`。
    pub fn from_arc(chara: Arc<Mutex<CharaDisplayStore>>) -> Self {
        Self {
            chara,
            async_wait: None,
            sharp_call_log: Arc::new(Mutex::new(Vec::new())),
            begin_input: Arc::new(Mutex::new(None)),
            save_binding: None,
            game_data_reset: None,
            goto_title_hooks: None,
        }
    }

    #[cfg(test)]
    fn for_test() -> Self {
        Self::from_arc(Arc::new(Mutex::new(CharaDisplayStore::new())))
    }

    // ---- CharaDisplayStore（PRINT_* 显示投影；kernel 与 session 共享）----

    /// 共享 store 句柄（供 exec kernel 适配器注入）。
    pub fn chara_arc(&self) -> Arc<Mutex<CharaDisplayStore>> {
        self.chara.clone()
    }

    /// 发布 ABL/TALENT/MARK/EXP 一族快照，返回发布代次。
    pub fn publish_chara_stat(
        &mut self,
        target: i64,
        kind: CharaDataKind,
        raw_line: impl Into<String>,
        stats: Vec<CharaStatEntry>,
    ) -> u64 {
        self.chara
            .lock()
            .expect("chara lock")
            .publish_stat(target, kind, raw_line, stats)
    }

    /// 发布 PALAM 快照，返回发布代次。
    pub fn publish_chara_palam(
        &mut self,
        target: i64,
        raw_line: impl Into<String>,
        palam: Vec<CharaPalamEntry>,
    ) -> u64 {
        self.chara
            .lock()
            .expect("chara lock")
            .publish_palam(target, raw_line, palam)
    }

    /// 取某角色某族最新快照（克隆，避免跨锁引用）。
    pub fn chara_snapshot(&self, target: i64, kind: CharaDataKind) -> Option<CharaDisplaySnapshot> {
        self.chara
            .lock()
            .expect("chara lock")
            .get(target, kind)
            .cloned()
    }

    pub fn chara_for_target(&self, target: i64) -> Vec<CharaDisplaySnapshot> {
        self.chara
            .lock()
            .expect("chara lock")
            .latest_for_target(target)
            .into_iter()
            .cloned()
            .collect()
    }

    pub fn clear_chara_target(&mut self, target: i64) {
        self.chara.lock().expect("chara lock").clear_target(target);
    }

    pub fn clear_chara(&mut self) {
        self.chara.lock().expect("chara lock").clear();
    }

    // ---- BeginFlow 宿主整数输入槽（标题/指令/ABLUP/商店）----

    /// 共享输入槽句柄（SessionBeginHost 泵内消费）。
    pub fn begin_input_arc(&self) -> Arc<Mutex<Option<i64>>> {
        self.begin_input.clone()
    }

    /// 提交一次 BeginFlow 宿主整数输入（供事件循环/测试投喂）。
    pub fn set_begin_input(&mut self, value: i64) {
        *self.begin_input.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
    }

    /// 取走待消费的 BeginFlow 输入（无则 `None`）。
    pub fn take_begin_input(&mut self) -> Option<i64> {
        self.begin_input
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    // ---- 标题读档 / BeginFlow 自动存档 SavePort 绑定（r15）----

    /// 注入/替换 SavePort 绑定（`None` 移除；移除后开屏菜单回事件 seam、BeginFlow saveTo 阻断）。
    pub fn set_save_binding(&mut self, binding: Option<SessionSaveBinding>) {
        self.save_binding = binding;
    }

    pub fn save_binding(&self) -> Option<&SessionSaveBinding> {
        self.save_binding.as_ref()
    }

    pub fn save_binding_mut(&mut self) -> Option<&mut SessionSaveBinding> {
        self.save_binding.as_mut()
    }

    /// 取出绑定（标题读档泵内为避开 `&mut self.kernel` 借用冲突，先 take 出 owned 再放回）。
    pub fn take_save_binding(&mut self) -> Option<SessionSaveBinding> {
        self.save_binding.take()
    }

    /// 取绑定内端口 Box 的可变引用（供 BeginFlow 泵注入 `SessionBeginHost`；经 `DerefMut`
    /// 调 `SavePort`，用 `&mut Box` 规避 `&mut dyn` 的寿命不变性）。
    pub fn save_port_mut(&mut self) -> Option<&mut Box<dyn SavePort>> {
        self.save_binding.as_mut().map(|b| &mut b.port)
    }

    // ---- gotoTitle 系统变量面 reset 接缝（r15）----

    pub fn set_game_data_reset(&mut self, port: Option<Box<dyn GameDataResetPort>>) {
        self.game_data_reset = port;
    }

    pub fn game_data_reset_mut(&mut self) -> Option<&mut Box<dyn GameDataResetPort>> {
        self.game_data_reset.as_mut()
    }

    // ---- gotoTitle 宿主清场钩子（r16）----

    pub fn set_goto_title_hooks(&mut self, hooks: Option<Box<dyn GotoTitleHostHooks>>) {
        self.goto_title_hooks = hooks;
    }

    pub fn goto_title_hooks_mut(&mut self) -> Option<&mut Box<dyn GotoTitleHostHooks>> {
        self.goto_title_hooks.as_mut()
    }

    // ---- CALLSHARP 观察日志（异步等待协议落地前的 kernel→session 缝）----

    pub fn sharp_call_log_arc(&self) -> Arc<Mutex<Vec<String>>> {
        self.sharp_call_log.clone()
    }

    /// 取出并清空本轮 CALLSHARP 调用名记录（session 事件循环可据此武装 AsyncWaitCore）。
    pub fn drain_sharp_calls(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.sharp_call_log.lock().expect("sharp log lock"))
    }

    // ---- AsyncWaitCore（CALLSHARP 等待点决策核）----

    pub fn set_async_wait(&mut self, core: Option<AsyncWaitCore>) {
        self.async_wait = core;
    }

    pub fn async_wait(&self) -> Option<&AsyncWaitCore> {
        self.async_wait.as_ref()
    }

    pub fn async_wait_mut(&mut self) -> Option<&mut AsyncWaitCore> {
        self.async_wait.as_mut()
    }

    /// 无事件轮询驱动（host `AsyncWaitCore::tick`）：取消/双截止超时返回终态，否则 `None`。
    ///
    /// `sink` 由调用方提供（生产为流式控制台出口，测试为 `NoopStreamSink`）；
    /// `diagnostic` 收非取消超时诊断行（`TIMEOUT_DIAGNOSTIC_PREFIX`）。
    pub fn tick_async_wait<S>(
        &mut self,
        host_wall_now_ms: u64,
        now_mono_ns: u64,
        sink: &mut S,
        diagnostic: &mut impl FnMut(&str),
    ) -> Option<AsyncWaitOutcome>
    where
        S: AsyncStreamSink,
    {
        self.async_wait
            .as_mut()?
            .tick(host_wall_now_ms, now_mono_ns, sink, diagnostic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_host::host_logic::async_dispatcher::NoopStreamSink;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn chara_publish_and_clear_roundtrip() {
        let mut ports = SessionHostPorts::for_test();
        let g = ports.publish_chara_stat(
            3,
            CharaDataKind::Abl,
            "力LV10 ".to_string(),
            vec![CharaStatEntry {
                name: "力".into(),
                value: 10,
                display: "力LV10 ".into(),
            }],
        );
        assert_eq!(g, 1);
        let snap = ports.chara_snapshot(3, CharaDataKind::Abl).unwrap();
        assert_eq!(snap.raw_line, "力LV10 ");
        assert_eq!(snap.stats[0].value, 10);
        assert_eq!(ports.chara_for_target(3).len(), 1);
        ports.clear_chara_target(3);
        assert!(ports.chara_snapshot(3, CharaDataKind::Abl).is_none());
    }

    #[test]
    fn session_ports_bind_the_host_consoles_single_chara_store() {
        let mut console = rusera_vm_host::HostConsole::new();
        let ports = SessionHostPorts::from_arc(console.chara_display_arc());
        console.publish_chara_stat(
            3,
            CharaDataKind::Abl,
            "力LV10 ".to_string(),
            vec![CharaStatEntry {
                name: "力".into(),
                value: 10,
                display: "力LV10 ".into(),
            }],
        );
        let visible = ports.chara_snapshot(3, CharaDataKind::Abl);
        assert_eq!(
            visible.as_ref().map(|s| s.raw_line.as_str()),
            Some("力LV10 ")
        );
    }

    #[test]
    fn async_wait_timeout_tick_returns_failed() {
        let mut ports = SessionHostPorts::for_test();
        ports.set_async_wait(Some(AsyncWaitCore::new(1000, 0, 0)));
        let mut sink = NoopStreamSink;
        let mut diag = Vec::new();
        // 截止前：无终态。
        assert!(ports
            .tick_async_wait(500, 500_000_000, &mut sink, &mut |m| diag
                .push(m.to_string()))
            .is_none());
        // 墙钟越过 1000ms：超时终态 + 诊断行。
        let outcome = ports.tick_async_wait(1001, 1_001_000_000, &mut sink, &mut |m| {
            diag.push(m.to_string())
        });
        assert!(matches!(
            outcome,
            Some(AsyncWaitOutcome::Failed {
                cancelled: false,
                ..
            })
        ));
        assert!(diag.iter().any(|m| m.contains("异步调用超时")));
    }

    #[test]
    fn fs_binding_roundtrips_slot_bytes() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("rusera-w28-l4-fs-{nanos}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp save root");
        let mut binding = SessionSaveBinding::fs(&dir, 7, GameBaseData::new(12345, 261116));
        binding.port.save_slot(7, b"w28-l4-r16").expect("save slot");
        let got = binding
            .port
            .load_slot(7)
            .expect("load slot")
            .expect("slot present");
        assert_eq!(got, b"w28-l4-r16");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poisoned_begin_input_mutex_stays_usable() {
        let mut ports = SessionHostPorts::for_test();
        ports.set_begin_input(17);
        let shared = ports.begin_input_arc();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = shared.lock().expect("lock before poison");
            panic!("intentional mutex poison");
        }));
        assert!(shared.is_poisoned());
        assert_eq!(
            ports.take_begin_input(),
            Some(17),
            "poison must not be treated as empty"
        );
        ports.set_begin_input(23);
        assert_eq!(ports.take_begin_input(), Some(23));
    }
}
