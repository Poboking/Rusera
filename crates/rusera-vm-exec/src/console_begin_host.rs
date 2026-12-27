//! `proc/ConsoleBeginHost.kt` 的 BEGIN 宿主六端口适配器（W25-L1；兼容聚合 [`BeginHost`]）。
//!
//! 把 BEGIN 状态机的四类系统输入（标题/指令/ABLUP/商店，均为整数）接到同一条输入端口，
//! 系统行输出接到控制台端口。语义锚全部来自 `ConsoleBeginHost.kt`：
//! - 按钮值是**训练码**而非 `comAble` 下标 ⇒ `systemResultIsComAbleIndex = false`
//!   （`ConsoleBeginHost.kt:139`，连带契约见类头 KDoc）；
//! - 四个 `await*` 全部走 `wait_system_integer`（`:244-250`）；
//! - `readAnyKey` 跳过态直接放行、等前 `publishFrame`、`finally holdFrame`（`:413-435`）；
//! - `waitSystemInteger` 先清 mesSkip + 消费遗留提交，等前发布、`finally` 冻结（`:451-482`）；
//! - 默认标题版面与 `scriptVersionText` 逐字派生（`:214-242`）；
//! - 等待行身份：live token 优先，否则用 `noteWaitPageProducer` 记的本页函数身份（`:368-371`）。
//!
//! Rust 分层：JVM 的 `QueueInputSink` 阻塞锁面与 `LineBufferConsoleSink` 行缓冲在本仓分别由
//! session 的 `WaitMachine` 与 `rusera-vm-host::HostConsole` 承担；本模块只定义宿主侧**端口
//! trait**（[`BeginInputPort`] / [`BeginConsoleSink`]），由 session/host 装配实现，不造空桩。
//! `ShopHostModel` 经 [`ShopHostModelPort`] 注入并由 `BeginHostShop::shop_host_model` 原样暴露；
//! 需要商店购买链的装配方通过 [`ConsoleBeginHost::with_shop_host_model`] 接入真实模型。
// 锚：proc/ConsoleBeginHost.kt:67


use crate::begin_flow::{
    BeginHostConsole, BeginHostInput, BeginHostLifecycle, BeginHostSave, BeginHostShop,
    BeginHostTrain,
};

/// 系统等待种类（对应 Kotlin `InputRequest.InputType` + `RequestForm` 的宿主侧子集）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeginWaitKind {
    /// 整数系统输入（`InputType.INT`，`NeedValue=true`）。
    Int,
    /// 任意键确认（`RequestForm.ENTER_KEY`，`NeedValue=false`）。
    EnterKey,
}

/// BEGIN 系统输入端口（Kotlin `QueueInputSink` 的宿主等待面；session 层实现）。
pub trait BeginInputPort {
    /// 等一次整数系统输入，返回提交值（`waitInput(request).intValue`）。
    fn wait_system_integer(&mut self, script_line: i64) -> i64;
    /// 等一次任意键（`readAnyKey(anyKey=false, stopMesSkip=false)`）。
    fn read_any_key(&mut self, script_line: i64);
    /// 读一次即清的跳过标志（`consumeMesSkip`）。
    fn consume_mes_skip(&mut self) -> bool;
}

/// BEGIN 控制台端口（Kotlin `LineBufferConsoleSink` 被本宿主用到的方法子集）。
pub trait BeginConsoleSink {
    fn reset_style(&mut self);
    fn print_bar(&mut self);
    fn new_line(&mut self);
    /// `center=true` 对应 `Alignment.CENTER`，否则 `Alignment.LEFT`。
    fn set_alignment(&mut self, center: bool);
    fn print_single_line(&mut self, text: &str);
    /// `writeLine` → `console.printLine`。
    fn print_line(&mut self, text: &str);
    fn print_error(&mut self, text: &str);
    /// 末行是否临时行（`lastLineIsTemporary`）。
    fn last_line_is_temporary(&self) -> bool;
    /// 末行文本（`textOf(last)`，用于 `lastLineIsEmpty` 判空）。
    fn last_line_text(&self) -> String;
    fn delete_line(&mut self, count: usize);
    fn print_temporary_line(&mut self, text: &str);
    fn mark_generation_updated(&mut self);
    fn publish_frame(&mut self);
    fn hold_frame(&mut self);
    /// 进入一次输入等待（`noteInputWait`）；`script_line` 参与按钮世代判定。
    fn note_input_wait(&mut self, kind: BeginWaitKind, script_line: i64);
}

/// 消息跳过态槽（Kotlin `core.fn.SkipStateSlot`；装配期由 session 回填）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkipStateSlot {
    pub mes_skip: bool,
}

/// GAMEBASE.CSV 装载读数（Kotlin `core.vars.GameBaseData` 的标题版面字段子集）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameBaseData {
    pub title: String,
    pub version: i64,
    pub author: String,
    pub year: String,
    pub info: String,
}

/// 商店输入宿主模型端口（`BeginHost.shopHostModel`，`BeginFlow.kt:2018-2064`）。
///
/// 跨 L2/L4 的真模型（`StoreShopHostModel`）最后一批接入；本 trait 定义运行期所需的
/// 四个语义方法。方法取 `&self`：trait object 经 `BeginHostShop::shop_host_model` 以共享引用
/// 暴露，具体实现用内部可变性（`RefCell`/`Mutex`）完成扣款与 `RESULT` 写入。
pub trait ShopHostModelPort {
    /// `Config.MaxShopItem`（`Process.cs:2611`）：合法商品下标上界（不含）。
    fn max_shop_item(&self) -> i64;
    /// `ItemSales(no)`（`VariableEvaluator.cs:1952-1966`）：该商品是否在售。
    fn item_sales(&self, no: i64) -> bool;
    /// `BuyItem(no)`（`VariableEvaluator.cs:1968-1988`）：扣款/入库/记账；成功 true。
    fn buy_item(&self, no: i64) -> bool;
    /// 越界输入写脚本变量 `RESULT = systemResult`（`Process.cs:2636`），供 USERSHOP 分派。
    fn write_result(&self, value: i64);
}

/// BEGIN 宿主适配器（`ConsoleBeginHost.kt:67`）。
pub struct ConsoleBeginHost<'a> {
    input: &'a mut dyn BeginInputPort,
    console: &'a mut dyn BeginConsoleSink,
    com_able_default_value: i32,
    auto_save_enabled: bool,
    /// 商店输入/购买模型；经 `BeginHostShop::shop_host_model` 交给 BeginFlow（Kotlin `override val shopHostModel`）。
    shop_host_model: Option<Box<dyn ShopHostModelPort>>,
    script_line_token: Option<Box<dyn Fn() -> i64>>,
    page_script_line_identity: Option<Box<dyn Fn(&str) -> i64>>,
    save_to_hook: Option<Box<dyn Fn(i32, &str) -> Option<bool>>>,
    gamebase: GameBaseData,
    title_menu_string0: String,
    title_menu_string1: String,
    wait_after_command: bool,

    on_new_game_started_hook: Option<Box<dyn Fn()>>,
    on_save_loaded_hook: Option<Box<dyn Fn()>>,
    on_scene_changed_hook: Option<Box<dyn Fn()>>,
    skip_state_slot: Option<&'a mut SkipStateSlot>,

    wait_page_producer_key: Option<String>,
    wait_page_identity: i64,
}

impl<'a> ConsoleBeginHost<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        input: &'a mut dyn BeginInputPort,
        console: &'a mut dyn BeginConsoleSink,
        com_able_default_value: i32,
        auto_save_enabled: bool,
        shop_host_model: Option<Box<dyn ShopHostModelPort>>,
        script_line_token: Option<Box<dyn Fn() -> i64>>,
        page_script_line_identity: Option<Box<dyn Fn(&str) -> i64>>,
        save_to_hook: Option<Box<dyn Fn(i32, &str) -> Option<bool>>>,
        gamebase: GameBaseData,
        title_menu_string0: impl Into<String>,
        title_menu_string1: impl Into<String>,
        wait_after_command: bool,
    ) -> Self {
        Self {
            input,
            console,
            com_able_default_value,
            auto_save_enabled,
            shop_host_model,
            script_line_token,
            page_script_line_identity,
            save_to_hook,
            gamebase,
            title_menu_string0: title_menu_string0.into(),
            title_menu_string1: title_menu_string1.into(),
            wait_after_command,
            on_new_game_started_hook: None,
            on_save_loaded_hook: None,
            on_scene_changed_hook: None,
            skip_state_slot: None,
            wait_page_producer_key: None,
            wait_page_identity: -1,
        }
    }

    pub fn set_on_new_game_started(&mut self, hook: Option<Box<dyn Fn()>>) {
        self.on_new_game_started_hook = hook;
    }
    pub fn set_on_save_loaded(&mut self, hook: Option<Box<dyn Fn()>>) {
        self.on_save_loaded_hook = hook;
    }
    pub fn set_on_scene_changed(&mut self, hook: Option<Box<dyn Fn()>>) {
        self.on_scene_changed_hook = hook;
    }
    pub fn set_skip_state_slot(&mut self, slot: Option<&'a mut SkipStateSlot>) {
        self.skip_state_slot = slot;
    }

    /// 注入商店购买链模型；未注入时 `shop_host_model()` 返回 `None`，SHOP 等待按宿主能力缺失阻塞。
    pub fn with_shop_host_model(mut self, model: Box<dyn ShopHostModelPort>) -> Self {
        self.shop_host_model = Some(model);
        self
    }

    /// 等待入口脚本行身份（`ConsoleBeginHost.kt:368-371`）：live token 优先，否则本页身份。
    fn wait_script_line(&self) -> i64 {
        let live = self
            .script_line_token
            .as_ref()
            .map(|f| f())
            .unwrap_or(-1);
        if live >= 0 {
            live
        } else {
            self.wait_page_identity
        }
    }

    /// 等一次整数系统输入（`ConsoleBeginHost.kt:451-482`）。
    fn wait_system_integer(&mut self) -> i64 {
        // NeedValue=true：进入前清 mesSkip 并消费遗留提交标记（原版循环后清零）。
        if let Some(slot) = self.skip_state_slot.as_deref_mut() {
            slot.mes_skip = false;
        }
        let _ = self.input.consume_mes_skip();

        self.console.publish_frame();
        let script_line = self.wait_script_line();
        self.console.note_input_wait(BeginWaitKind::Int, script_line);
        let outcome = self.input.wait_system_integer(script_line);
        if let Some(slot) = self.skip_state_slot.as_deref_mut() {
            slot.mes_skip = self.input.consume_mes_skip();
        }
        self.console.hold_frame();
        outcome
    }
}

/// 转发宿主通知钩子；后端 panic 一律隔离在本层（`ConsoleBeginHost.kt:176-189` 的 `runCatching`）。
///
/// 隔离不是静默：panic 消息写 stderr 供定位，但绝不向 BEGIN 状态机传播（状态机只认 CodeEE）。
fn forward_isolated(hook: &dyn Fn()) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(hook)) {
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("non-string panic payload");
        eprintln!("[ConsoleBeginHost] isolated hook panic: {message}");
    }
}

/// `ConsoleBeginHost.kt:67` 的六个职责子 trait 实现（[`BeginHostConsole`]/[`BeginHostLifecycle`]/[`BeginHostInput`]/[`BeginHostSave`]/[`BeginHostTrain`]/[`BeginHostShop`]）：
/// 本模块是 Console 唯一实现面（固有方法不再复制一份转发），并自动满足兼容聚合 [`BeginHost`]。
impl<'a> BeginHostConsole for ConsoleBeginHost<'a> {
    /// 默认标题版面（`ConsoleBeginHost.kt:214-231`）。
    fn print_default_title(&mut self) {
        self.console.print_bar();
        self.console.new_line();
        self.console.set_alignment(true);
        let title = self.gamebase.title.clone();
        self.print_single_line(&title);
        if self.gamebase.version != 0 {
            let v = script_version_text(self.gamebase.version);
            self.print_single_line(&v);
        }
        let author = self.gamebase.author.clone();
        self.print_single_line(&author);
        let year = format!("({})", self.gamebase.year);
        self.print_single_line(&year);
        self.console.new_line();
        let info = self.gamebase.info.clone();
        self.print_single_line(&info);
        self.console.set_alignment(false);
        self.console.print_bar();
        self.console.new_line();
        let menu0 = format!("[0] {}", self.title_menu_string0);
        self.print_single_line(&menu0);
        let menu1 = format!("[1] {}", self.title_menu_string1);
        self.print_single_line(&menu1);
    }

    fn reset_style(&mut self) {
        self.console.reset_style();
    }

    fn last_line_is_temporary(&self) -> bool {
        self.console.last_line_is_temporary()
    }

    /// 末行判空（`ConsoleBeginHost.kt:305-306`）。Rust `trim` 覆盖 Unicode 空白族；
    /// 与 C# `Trim()` 的已知差异仅 U+00A0 一族不换行空格，语料临时行未见，不在此扩判。
    fn last_line_is_empty(&self) -> bool {
        self.console.last_line_text().trim().is_empty()
    }

    fn delete_line(&mut self, count: usize) {
        self.console.delete_line(count);
    }

    fn print_temporary_line(&mut self, text: &str) {
        self.console.print_temporary_line(text);
    }

    fn mark_generation_updated(&mut self) {
        self.console.mark_generation_updated();
    }

    fn write_line(&mut self, text: &str) {
        self.console.print_line(text);
    }

    fn print_error(&mut self, text: &str) {
        self.console.print_error(text);
    }

    fn print_single_line(&mut self, text: &str) {
        self.console.print_single_line(text);
    }

    /// 登记「本页来源函数」（`ConsoleBeginHost.kt:343-349`）。
    fn note_wait_page_producer(&mut self, function_key: &str) {
        self.wait_page_producer_key = Some(function_key.to_string());
        if let Some(resolver) = &self.page_script_line_identity {
            let identity = resolver(function_key);
            if identity >= 0 {
                self.wait_page_identity = identity;
            }
        }
    }

    fn wait_page_producer_key(&self) -> Option<&str> {
        self.wait_page_producer_key.as_deref()
    }

    fn unload_temp_loaded_const_image_names(&mut self) {}

    fn unload_temp_loaded_graphics_image_names(&mut self) {}
}

impl<'a> BeginHostLifecycle for ConsoleBeginHost<'a> {
    fn on_new_game_selected(&mut self) {}

    fn on_new_game_started(&mut self) {
        if let Some(hook) = &self.on_new_game_started_hook {
            forward_isolated(hook.as_ref());
        }
    }

    fn on_save_loaded(&mut self) {
        if let Some(hook) = &self.on_save_loaded_hook {
            forward_isolated(hook.as_ref());
        }
    }

    fn on_scene_changed(&mut self) {
        if let Some(hook) = &self.on_scene_changed_hook {
            forward_isolated(hook.as_ref());
        }
    }
}

impl<'a> BeginHostInput for ConsoleBeginHost<'a> {
    fn await_opening_input(&mut self) -> Option<i64> {
        Some(self.wait_system_integer())
    }

    /// 等一次任意键（`ConsoleBeginHost.kt:413-435`）；同步控制台适配器总能内联消费，恒返回 false。
    fn read_any_key(&mut self) -> bool {
        // NeedValue=false 等待：MesSkip 为真时直接放行（原版跳过循环喂空提交跑过）。
        if self.skip_state_slot.as_ref().is_some_and(|s| s.mes_skip) {
            return false;
        }
        self.console.publish_frame();
        let script_line = self.wait_script_line();
        self.console.note_input_wait(BeginWaitKind::EnterKey, script_line);
        self.input.read_any_key(script_line);
        if let Some(slot) = self.skip_state_slot.as_deref_mut() {
            slot.mes_skip = self.input.consume_mes_skip();
        }
        self.console.hold_frame();
        false
    }

    fn await_user_com_input(&mut self) -> Option<i64> {
        Some(self.wait_system_integer())
    }

    fn await_ablup_input(&mut self) -> Option<i64> {
        Some(self.wait_system_integer())
    }
}

impl<'a> BeginHostSave for ConsoleBeginHost<'a> {
    fn begin_load_game_opening(&mut self) -> bool {
        false
    }

    fn take_begin_load_slot(&mut self) -> Option<i32> {
        None
    }

    fn print_save_data_slots(&mut self, _is_save: bool) {}

    fn auto_save(&self) -> bool {
        self.auto_save_enabled
    }

    /// AUTO_SAVE 实档通道（`ConsoleBeginHost.kt:395`）；未接线返回 `None`，不伪造成功。
    fn save_to(&mut self, slot: i32, text: &str) -> Option<bool> {
        self.save_to_hook.as_ref().and_then(|h| h(slot, text))
    }
}

impl<'a> BeginHostTrain for ConsoleBeginHost<'a> {
    /// 收尾等待总闸（`ConsoleBeginHost.kt:196`）：开着就等，不看指令码/RESULT。
    fn should_wait_after_command(&self, _com_code: i32, _result: i64) -> bool {
        self.wait_after_command
    }

    fn auto_save_at_com_end(&self) -> bool {
        false
    }

    fn reset_com_able(&mut self) {}

    fn on_com_able(&mut self, _code: i32, _index: i32) {}

    fn com_able_default(&self) -> i32 {
        self.com_able_default_value
    }

    /// 按钮值是训练码而非 comAble 下标（`ConsoleBeginHost.kt:139`）。
    fn system_result_is_com_able_index(&self) -> bool {
        false
    }
}

impl<'a> BeginHostShop for ConsoleBeginHost<'a> {
    fn await_shop_input(&mut self) -> Option<i64> {
        Some(self.wait_system_integer())
    }

    fn shop_host_model(&self) -> Option<&dyn ShopHostModelPort> {
        self.shop_host_model.as_deref()
    }
}

/// `GameBase.ScriptVersionText` 逐字派生（`ConsoleBeginHost.kt:234-242`，GameBase.cs:40-60）。
pub fn script_version_text(version: i64) -> String {
    let head = format!("{}.", version / 1000);
    let tail = if version % 10 != 0 {
        format!("{:03}", version % 1000)
    } else {
        format!("{:02}", (version % 1000) / 10)
    };
    format!("{head}{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct MockConsole {
        calls: RefCell<Vec<String>>,
        last_temporary: bool,
        last_text: String,
    }
    impl BeginConsoleSink for MockConsole {
        fn reset_style(&mut self) {
            self.calls.borrow_mut().push("reset_style".into());
        }
        fn print_bar(&mut self) {
            self.calls.borrow_mut().push("bar".into());
        }
        fn new_line(&mut self) {
            self.calls.borrow_mut().push("nl".into());
        }
        fn set_alignment(&mut self, center: bool) {
            self.calls.borrow_mut().push(format!("align:{center}"));
        }
        fn print_single_line(&mut self, text: &str) {
            self.calls.borrow_mut().push(format!("single:{text}"));
        }
        fn print_line(&mut self, text: &str) {
            self.calls.borrow_mut().push(format!("line:{text}"));
        }
        fn print_error(&mut self, text: &str) {
            self.calls.borrow_mut().push(format!("error:{text}"));
        }
        fn last_line_is_temporary(&self) -> bool {
            self.last_temporary
        }
        fn last_line_text(&self) -> String {
            self.last_text.clone()
        }
        fn delete_line(&mut self, count: usize) {
            self.calls.borrow_mut().push(format!("del:{count}"));
        }
        fn print_temporary_line(&mut self, text: &str) {
            self.calls.borrow_mut().push(format!("tmp:{text}"));
        }
        fn mark_generation_updated(&mut self) {
            self.calls.borrow_mut().push("gen".into());
        }
        fn publish_frame(&mut self) {
            self.calls.borrow_mut().push("publish".into());
        }
        fn hold_frame(&mut self) {
            self.calls.borrow_mut().push("hold".into());
        }
        fn note_input_wait(&mut self, kind: BeginWaitKind, script_line: i64) {
            self.calls
                .borrow_mut()
                .push(format!("wait:{kind:?}:{script_line}"));
        }
    }

    struct MockInput {
        int_value: i64,
        read_any_calls: usize,
        consume_queue: Vec<bool>,
    }
    impl BeginInputPort for MockInput {
        fn wait_system_integer(&mut self, _script_line: i64) -> i64 {
            self.int_value
        }
        fn read_any_key(&mut self, _script_line: i64) {
            self.read_any_calls += 1;
        }
        fn consume_mes_skip(&mut self) -> bool {
            self.consume_queue.pop().unwrap_or(false)
        }
    }

    fn host<'a>(
        input: &'a mut MockInput,
        console: &'a mut MockConsole,
        wait_after: bool,
    ) -> ConsoleBeginHost<'a> {
        ConsoleBeginHost::new(
            input,
            console,
            1,
            false,
            None,
            None,
            None,
            None,
            GameBaseData {
                title: "T".into(),
                version: 123456,
                author: "A".into(),
                year: "2026".into(),
                info: "I".into(),
            },
            "最初からはじめる",
            "ロードしてはじめる",
            wait_after,
        )
    }

    #[test]
    fn version_text_matches_gamebase_derivation() {
        assert_eq!(script_version_text(123456), "123.456");
        assert_eq!(script_version_text(123450), "123.45");
        assert_eq!(script_version_text(1000), "1.00");
        assert_eq!(script_version_text(0), "0.00");
    }

    #[test]
    fn default_title_layout_and_menu_lines() {
        let mut input = MockInput { int_value: 0, read_any_calls: 0, consume_queue: vec![] };
        let mut console = MockConsole::default();
        let mut h = host(&mut input, &mut console, true);
        h.print_default_title();
        let calls = console.calls.borrow().clone();
        assert!(calls.contains(&"bar".to_string()));
        assert!(calls.contains(&"align:true".to_string()));
        assert!(calls.contains(&"single:T".to_string()));
        assert!(calls.contains(&"single:123.456".to_string()));
        assert!(calls.contains(&"single:(2026)".to_string()));
        assert!(calls.contains(&"align:false".to_string()));
        assert!(calls.contains(&"single:[0] 最初からはじめる".to_string()));
        assert!(calls.contains(&"single:[1] ロードしてはじめる".to_string()));
    }

    #[test]
    fn wait_after_command_honors_flag_and_com_able_false() {
        let mut input = MockInput { int_value: 0, read_any_calls: 0, consume_queue: vec![] };
        let mut console = MockConsole::default();
        let h = host(&mut input, &mut console, false);
        assert!(!h.should_wait_after_command(400, 1));
        assert!(!h.system_result_is_com_able_index());
        let h2 = host(&mut input, &mut console, true);
        assert!(h2.should_wait_after_command(400, 1));
    }

    #[test]
    fn wait_script_line_live_token_precedence_and_page_fallback() {
        let mut input = MockInput { int_value: 0, read_any_calls: 0, consume_queue: vec![] };
        let mut console = MockConsole::default();
        // 无 live、无 page ⇒ -1。
        let mut h = host(&mut input, &mut console, true);
        assert_eq!(h.wait_script_line(), -1);
        // 登记 page 身份。
        h.note_wait_page_producer("TITLE");
        assert_eq!(h.wait_page_producer_key(), Some("TITLE"));
        assert_eq!(h.wait_script_line(), -1); // resolver 未接，身份仍 -1
        // 接 resolver。
        let mut h2 = ConsoleBeginHost::new(
            &mut input, &mut console, 1, false, None, None,
            Some(Box::new(|_k: &str| 77i64)), None,
            GameBaseData::default(), "a", "b", true,
        );
        h2.note_wait_page_producer("TITLE");
        assert_eq!(h2.wait_script_line(), 77);
        // live token 优先于 page。
        let mut h3 = ConsoleBeginHost::new(
            &mut input, &mut console, 1, false, None,
            Some(Box::new(|| 900i64)),
            Some(Box::new(|_k: &str| 77i64)), None,
            GameBaseData::default(), "a", "b", true,
        );
        h3.note_wait_page_producer("TITLE");
        assert_eq!(h3.wait_script_line(), 900);
    }

    #[test]
    fn wait_system_integer_returns_value_and_skips_frame() {
        let mut input = MockInput { int_value: 42, read_any_calls: 0, consume_queue: vec![true] };
        let mut console = MockConsole::default();
        let mut slot = SkipStateSlot { mes_skip: true };
        let mut h = host(&mut input, &mut console, true);
        h.set_skip_state_slot(Some(&mut slot));
        let v = h.wait_system_integer();
        assert_eq!(v, 42);
        assert!(!slot.mes_skip); // 消费后写回 consume 结果 true
        let calls = console.calls.borrow().clone();
        assert!(calls.contains(&"publish".to_string()));
        assert!(calls.contains(&"wait:Int:-1".to_string()));
        assert!(calls.contains(&"hold".to_string()));
    }

    #[test]
    fn read_any_key_early_returns_when_mes_skip() {
        let mut input = MockInput { int_value: 0, read_any_calls: 0, consume_queue: vec![] };
        let mut console = MockConsole::default();
        let mut slot = SkipStateSlot { mes_skip: true };
        let mut h = host(&mut input, &mut console, true);
        h.set_skip_state_slot(Some(&mut slot));
        h.read_any_key();
        assert_eq!(input.read_any_calls, 0);
        assert!(console.calls.borrow().is_empty());
    }

    struct TestShopModel {
        bought: Rc<RefCell<Vec<i64>>>,
        written: Rc<RefCell<Vec<i64>>>,
    }

    impl ShopHostModelPort for TestShopModel {
        fn max_shop_item(&self) -> i64 {
            3
        }
        fn item_sales(&self, no: i64) -> bool {
            (0..3).contains(&no)
        }
        fn buy_item(&self, no: i64) -> bool {
            if no < 0 || no >= 3 {
                return false;
            }
            self.bought.borrow_mut().push(no);
            true
        }
        fn write_result(&self, value: i64) {
            self.written.borrow_mut().push(value);
        }
    }

    #[derive(Default)]
    struct StubCalls {
        result: i64,
        system_result: i64,
        next_com: i64,
        select_com: i64,
    }

    impl crate::begin_flow::BeginCallPort for StubCalls {
        fn call_function(&mut self, _name: &str, _force: bool, _is_event: bool) -> bool {
            false
        }
        fn result(&self) -> i64 {
            self.result
        }
        fn set_result(&mut self, value: i64) {
            self.result = value;
        }
        fn system_result(&self) -> i64 {
            self.system_result
        }
        fn set_system_result(&mut self, value: i64) {
            self.system_result = value;
        }
        fn next_com(&self) -> i64 {
            self.next_com
        }
        fn set_next_com(&mut self, value: i64) {
            self.next_com = value;
        }
        fn select_com(&self) -> i64 {
            self.select_com
        }
        fn set_select_com(&mut self, value: i64) {
            self.select_com = value;
        }
        fn is_ctrain(&self) -> bool {
            false
        }
        fn clear_commands(&mut self) -> bool {
            true
        }
        fn begin_train_reset(&mut self) {}
        fn after_show_user_com_reset(&mut self) {}
        fn after_input_com_reset(&mut self) {}
        fn after_source_check_reset(&mut self) {}
        fn train_name(&self, _code: i32) -> Option<String> {
            None
        }
        fn train_name_count(&self) -> i32 {
            0
        }
        fn pending_begin(&self) -> Option<crate::BeginType> {
            None
        }
        fn take_pending_begin(&mut self) -> Option<crate::BeginType> {
            None
        }
        fn clear_pending_begin(&mut self) {}
        /// 测试桩只跑 SHOP 场景，不建模内核 RESULT/SaveData 影子。
        fn write_kernel_menu_result(&mut self, _value: i64) {}
        fn savedata_text(&self) -> String {
            String::new()
        }
        fn set_savedata_text(&mut self, _value: String) {}
        fn commands_consumed(&self) -> bool {
            true
        }
        fn take_pending_do_train(&mut self) -> Option<i64> {
            None
        }
        fn is_begun(&self) -> bool {
            false
        }
        fn is_awaiting(&self) -> bool {
            false
        }
    }

    #[test]
    fn console_host_exposes_shop_model_to_begin_flow() {
        use crate::begin_flow::{BeginFlow, BeginHostShop};
        use crate::{BeginCallPort, SystemStateCode};

        let mut input = MockInput { int_value: 1, read_any_calls: 0, consume_queue: vec![] };
        let mut console = MockConsole::default();
        let bought = Rc::new(RefCell::new(Vec::new()));
        let written = Rc::new(RefCell::new(Vec::new()));
        let host = host(&mut input, &mut console, true).with_shop_host_model(Box::new(TestShopModel {
            bought: bought.clone(),
            written: written.clone(),
        }));
        assert_eq!(BeginHostShop::shop_host_model(&host).map(|m| m.max_shop_item()), Some(3));

        let mut flow = BeginFlow::new(StubCalls::default(), host);
        flow.enter_state(SystemStateCode::ShopWaitInput);
        let step = flow.step();
        assert_ne!(step.outcome, crate::begin_flow::StepOutcome::Blocked);
        assert!(step.blocker.is_none(), "with model must not report HOST_MISSING: {:?}", step.blocker);
        assert_eq!(step.to, SystemStateCode::ShopCallEventBuy);
        assert_eq!(flow.calls().system_result(), 1);
        let model = BeginHostShop::shop_host_model(flow.host()).expect("model retained");
        assert_eq!(model.max_shop_item(), 3);
        assert!(model.item_sales(1));
        assert_eq!(*bought.borrow(), vec![1], "BeginFlow must buy via injected model");
        assert!(written.borrow().is_empty(), "in-range buy must not use USERSHOP RESULT writeback");
    }

    #[test]
    fn console_begin_host_declares_explicit_unwired_capabilities() {
        use crate::begin_flow::BeginHostLifecycle;

        let mut input = MockInput { int_value: 0, read_any_calls: 0, consume_queue: vec![] };
        let mut console = MockConsole::default();
        let mut h = host(&mut input, &mut console, true);
        // 以下均为 ConsoleBeginHost 明确声明“不接管”的能力，不再依赖 trait 默认实现。
        BeginHostLifecycle::on_new_game_selected(&mut h);
        assert!(!h.begin_load_game_opening());
        assert_eq!(h.take_begin_load_slot(), None);
        h.print_save_data_slots(true);
        assert!(!h.auto_save_at_com_end());
        h.reset_com_able();
        h.on_com_able(1, 2);
        h.unload_temp_loaded_const_image_names();
        h.unload_temp_loaded_graphics_image_names();
    }

    #[test]
    fn hook_panics_are_isolated_and_save_to_forwards_option() {
        use crate::begin_flow::{BeginHostLifecycle, BeginHostSave};
        let mut input = MockInput { int_value: 0, read_any_calls: 0, consume_queue: vec![] };
        let mut console = MockConsole::default();
        let mut h = host(&mut input, &mut console, true);
        h.set_on_new_game_started(Some(Box::new(|| panic!("hook boom"))));
        h.set_on_save_loaded(Some(Box::new(|| panic!("save hook boom"))));
        h.set_on_scene_changed(Some(Box::new(|| panic!("scene hook boom"))));
        // 三个通知各自隔离后端 panic（Kotlin runCatching 口径），且不污染后续调用。
        BeginHostLifecycle::on_new_game_started(&mut h);
        BeginHostLifecycle::on_save_loaded(&mut h);
        BeginHostLifecycle::on_scene_changed(&mut h);
        assert!(!BeginHostSave::auto_save(&h));

        let mut input2 = MockInput { int_value: 0, read_any_calls: 0, consume_queue: vec![] };
        let mut console2 = MockConsole::default();
        let mut h2 = ConsoleBeginHost::new(
            &mut input2,
            &mut console2,
            1,
            true,
            None,
            None,
            None,
            Some(Box::new(|slot: i32, text: &str| Some(slot == 99 && text == "saved"))),
            GameBaseData::default(),
            "a",
            "b",
            true,
        );
        assert!(BeginHostSave::auto_save(&h2));
        assert_eq!(BeginHostSave::save_to(&mut h2, 99, "saved"), Some(true));
        assert_eq!(BeginHostSave::save_to(&mut h2, 1, "saved"), Some(false));
        assert_eq!(BeginHostSave::save_to(&mut h, 99, "saved"), None);
    }
}