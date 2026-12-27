//! 离散按键事件后端的纯状态机（源 `core/fn/KeyEventInputState.kt`，228 行）。
//!
//! 复刻两个读数位（照 Win32 `GetKeyState` 文档语义，`FunctionMethodCreator.cs:7837`）：
//! - bit15（按下）：`keyState < 0` ⇒ GETKEY 报 1；
//! - bit0（沿变位）：自上次查询后被按下过；按下后第一次查询为 1、之后回 0。
//!   core 侧 `keyStateOf` 把 `(keyState and 1) + 1` 存进 `keytoggle` 与上次读数比较，
//!   一次按下产生两次触发（沿变本身 + 沿变回落 2→1），本模块照复刻，不「顺手修好」（ADR-005）。
//!
//! 短按不丢：按下又抬起发生在两次轮询之间时，`edge` 仍存记到下一次查询，之后归零。
//!
//! ## 执行期点击意图（CHARA_MOVEMENT 长链丢点击）
//! 宿主把执行期被闸丢弃的按钮文本经 [`KeyEventInputState::note_click_intent`] 记进**单槽**
//! （最新覆盖，不排队列），在读点收走：
//! - 沿变被查询且是 VK_LBUTTON / VK_RETURN 时解析（[`KeyEventInputState::key_state`]）；
//! - 镜像仍握着这笔值 ⇒ 直接作废（消费方读到同一份文本，再补写会二次触发）；
//! - 镜像已被覆写 ⇒ 左键读点保留，由紧随其后的 VK_RETURN 读点经 [`InputMirrorPort`] 补写。
//!
//! 意图与原版按键沿变同寿命：下一次读点或 [`KeyEventInputState::clear`] 收走，不引入墙钟、
//! 不进输入队列（不影响 INPUT 系 RESULT/RESULTS 槽）。这是对原版 Running/Initializing 期间
//! 按回车直接丢弃文本（`EmueraConsole.cs:1374-1377`）的**刻意偏离**，仅限画面按钮落点。
//!
//! ## 接线缺口（需组长接线，不在本 crate 越界）
//! - 本模块是纯状态机；真机 `InputPort`（`rusera-vm-ports::host_state::InputPort`）适配、
//!   `rusera-vm-input` 事件归一、`GameHost.dispatchKey`/`fireVirtualKeyEdge` 写侧与
//!   `QueueInputSink.onWaitEntered` 作废钩子均在 host/runtime/input lane（禁改面）。
//! - 激活态：Kotlin 用 `activeProvider: () -> Boolean`（`EmueraConsole.IsActive`，
//!   `EmueraConsole.cs:258-268`，未激活 GETKEY 族返回 0，`:7816-7819`）；本模块留
//!   [`KeyEventInputState::set_active`] 由适配层在每次 `key_state` 前同步，避免反向依赖 host。
//!
//! 线程：Kotlin 写侧 UI 线程 / 读侧 VM 线程，经 `LockPort` 互斥。Rust 侧把纯状态
//!（按键槽 + 点击意图 + 激活态）与宿主镜像端口拆成两把锁：端口 `read/write` 回调期间只持有
//! 镜像锁，绝不持有状态锁，故回调可安全重入普通状态读写；意图带单调 id，消费只清除本次
//! 快照对应的意图，不会误删期间新记下的点击。锁中毒统一取回内部状态继续服务。

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

/// Win32 虚拟键码：鼠标左键（`AndroidKeyCodes.kt:74`）。
pub const VK_LBUTTON: i32 = 0x01;
/// Win32 虚拟键码：回车（`AndroidKeyCodes.kt:76`）。
pub const VK_RETURN: i32 = 0x0D;

/// 按下（bit15）+ 沿变位（bit0）；`short` 0x8001 符号扩展后的 i32 形（`KeyEventInputState.kt:223`）。
const DOWN_TOGGLED: i32 = -32767;
/// 仅按下（bit15，沿变位已回落）；`short` 0x8000 符号扩展后的 i32 形（`:226`）。
const DOWN_ONLY: i32 = -32768;

/// 文本框镜像端口（宿主编排）：读 = `GETTEXTBOX` 数据源，写 = 覆盖镜像。
///
/// 只服务执行期点击意图的补写；真机由 `GameHost` 绑到会话 `ConsoleTextBox`，未绑定时
/// 读写退化为空操作，意图仍按沿变寿命被收走，只是无处落笔。
///
/// **重入约定**：`read`/`write` 可调用 [`KeyEventInputState`] 的普通状态读写
///（如 `set_active`/`set_pointing_input`）；不得在回调内再次触发镜像访问
///（`key_state` 读点、`set_mirror`、`clear`）——镜像锁在本次 I/O 期间保持独占，重入会自锁。
pub trait InputMirrorPort: Send {
    fn read(&self) -> String;
    fn write(&mut self, text: &str);
}

/// 每键的「物理按下」与「未读沿变」两位；只在键存在时分配（`KeyEventInputState.kt:84-87`）。
#[derive(Clone, Copy, Debug, Default)]
struct KeySlot {
    physical: bool,
    edge: bool,
}

#[derive(Clone, Debug)]
struct PendingClick {
    id: u64,
    text: String,
}

/// 锁内可变状态（Kotlin 三把锁域归一到同一实例锁）。
struct Inner {
    active: bool,
    keys: HashMap<i32, KeySlot>,
    click_intent: Option<PendingClick>,
    next_intent_id: u64,
    mouse_x: i32,
    mouse_y: i32,
    pointing_input: Option<String>,
}

/// 离散按键事件后端状态机（纯 core，无 Android API、无静态可变全局）。
pub struct KeyEventInputState {
    inner: Mutex<Inner>,
    /// 宿主镜像端口单独一把锁：回调可发生在状态锁之外；I/O 之间仍串行。
    mirror: Mutex<Option<Box<dyn InputMirrorPort>>>,
}

impl Default for KeyEventInputState {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyEventInputState {
    /// 缺省恒为已激活（Kotlin `activeProvider = { true }`）。
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                active: true,
                keys: HashMap::new(),
                click_intent: None,
                next_intent_id: 0,
                mouse_x: 0,
                mouse_y: 0,
                pointing_input: None,
            }),
            mirror: Mutex::new(None),
        }
    }

    /// 取锁并在中毒时取回内部状态：宿主端口回调 panic 不能把状态机永久锁死。
    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn lock_mirror(&self) -> MutexGuard<'_, Option<Box<dyn InputMirrorPort>>> {
        match self.mirror.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 同步窗口激活态（`EmueraConsole.IsActive`）；适配层在 GETKEY 读点前调用。
    pub fn set_active(&self, active: bool) {
        self.lock_inner().active = active;
    }

    /// 当前激活态（`InputState.isActive`）。
    pub fn is_active(&self) -> bool {
        self.lock_inner().active
    }

    /// 指针位置（原版 `Console.GetMousePosition()`，`FunctionMethodCreator.cs:7857-7861`）。
    pub fn set_mouse_position(&self, x: i32, y: i32) {
        let mut g = self.lock_inner();
        g.mouse_x = x;
        g.mouse_y = y;
    }

    pub fn mouse_x(&self) -> i32 {
        self.lock_inner().mouse_x
    }

    pub fn mouse_y(&self) -> i32 {
        self.lock_inner().mouse_y
    }

    /// MOUSEB 数据源：当前指针指向的按钮输入串；`None` = 无指向。
    pub fn set_pointing_input(&self, input: Option<String>) {
        self.lock_inner().pointing_input = input;
    }

    pub fn pointing_input(&self) -> Option<String> {
        self.lock_inner().pointing_input.clone()
    }

    /// 绑定文本框镜像端口；`None` = 未接线（补写退化为空操作）。宿主装配期写。
    pub fn set_mirror(&self, mirror: Option<Box<dyn InputMirrorPort>>) {
        *self.lock_mirror() = mirror;
    }

    /// 一次按下（`virtual_key` = Win32 虚拟键码，映射表由宿主负责，不做二次解释）。
    pub fn on_key_down(&self, virtual_key: i32) {
        let mut g = self.lock_inner();
        let slot = g.keys.entry(virtual_key).or_default();
        slot.physical = true;
        slot.edge = true;
    }

    /// 一次抬起；此前的按下若尚未被查询过，仍会在下一次查询报出（短按不丢）。
    pub fn on_key_up(&self, virtual_key: i32) {
        let mut g = self.lock_inner();
        if let Some(slot) = g.keys.get_mut(&virtual_key) {
            slot.physical = false;
        }
    }

    /// 记一笔执行期点击（单槽覆盖；空值不记——它不携带落点，补写空串还会清掉脚本
    /// 自己 SETTEXTBOX 写的状态串，`KeyEventInputState.kt:134-137`）。
    pub fn note_click_intent(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut g = self.lock_inner();
        g.next_intent_id = g.next_intent_id.wrapping_add(1);
        g.click_intent = Some(PendingClick { id: g.next_intent_id, text: text.to_string() });
    }

    /// 作废待交付的点击意图（新提交到达、BEGIN 复位时用）。
    pub fn clear_click_intent(&self) {
        self.lock_inner().click_intent = None;
    }

    /// BEGIN 复位/切屏时清空，避免残留按下位跨过一局生效。
    pub fn clear(&self) {
        let mut g = self.lock_inner();
        for slot in g.keys.values_mut() {
            slot.physical = false;
            slot.edge = false;
        }
        g.click_intent = None;
    }

    /// 原版 `GetKeyState` 的 short 读数（符号扩展成 i32）：
    /// 按下且有沿变 = -32767、仅按下 = -32768、未按下 = 0。
    ///
    /// 存记的 `edge` 在被报出的这一次清除，所以「按下→查询→抬起→再查询」不会把已抬起的键
    /// 谎报成按住。激活态由适配层/内建在调用前判（`InputPort::is_active` 短路），本方法不判。
    pub fn key_state(&self, virtual_key: i32) -> i32 {
        let (result, fresh) = {
            let mut g = self.lock_inner();
            let Some(slot) = g.keys.get_mut(&virtual_key) else {
                return 0;
            };
            let fresh = slot.edge;
            if !slot.physical && !fresh {
                return 0;
            }
            slot.edge = false;
            let result = if fresh { DOWN_TOGGLED } else { DOWN_ONLY };
            (result, fresh)
        };
        // 读点解析执行期点击意图：状态锁已释放，端口 I/O 不占状态临界区。
        if fresh {
            match virtual_key {
                VK_RETURN => self.resolve_click_intent(true),
                VK_LBUTTON => self.resolve_click_intent(false),
                _ => {}
            }
        }
        result
    }

    /// 在读点解析执行期点击意图（调用方 `key_state` 已先释放状态锁）。
    ///
    /// `enter_read = true` = VK_RETURN 读点（镜像被覆写时补写回去）；`false` = VK_LBUTTON
    /// 读点（只作废「镜像已握着」的情形、不补写；镜像被覆写时保留给回车读点）。
    fn resolve_click_intent(&self, enter_read: bool) {
        // 先锁镜像再短暂读状态快照；端口 read/write 期间只持镜像锁，不持状态锁。
        let mut mirror = self.lock_mirror();
        let Some(pending) = self.lock_inner().click_intent.clone() else {
            return;
        };
        // 镜像还握着这笔值：无论左键支还是回车支，读文本的消费方拿到的就是它，再补写会在
        // 下一轮制造第二次触发（地图屏会直接「同点两下」甚至退出）。
        if let Some(port) = mirror.as_ref() {
            if port.read() == pending.text {
                self.clear_intent_if(pending.id);
                return;
            }
        }
        // 左键读点不动这笔意图：左键支读 MOUSEB()（不是镜像），镜像被覆写说明它多半读不到值；
        // 留给紧随其后的回车读点补写（QoL 轮询屏先查左键、再查回车）。在这里清掉会把兜底吞掉。
        if !enter_read {
            return;
        }
        // 镜像已被覆写（或未接线）：以补写为准——紧接着的 GETTEXTBOX 必须看到这笔点击。
        // 未接线时 write 是空操作，意图只能作废（无处落笔）。
        if let Some(port) = mirror.as_mut() {
            port.write(&pending.text);
        }
        // 写成功后再按 id 消费；期间新记下的点击不被旧快照误删。
        self.clear_intent_if(pending.id);
    }

    /// 仅当当前点击仍是 `id` 对应快照时清除；返回是否匹配。新点击到达后旧解析不得误删。
    fn clear_intent_if(&self, id: u64) -> bool {
        let mut g = self.lock_inner();
        if g.click_intent.as_ref().map(|p| p.id) == Some(id) {
            g.click_intent = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// 测试用镜像端口：可预置 read 返回值，记录 write。
    struct FakeMirror {
        read_value: String,
        writes: Vec<String>,
    }

    impl InputMirrorPort for std::sync::Mutex<FakeMirror> {
        fn read(&self) -> String {
            self.lock().unwrap().read_value.clone()
        }
        fn write(&mut self, text: &str) {
            self.lock().unwrap().writes.push(text.to_string());
        }
    }

    /// 让 `Arc<Mutex<FakeMirror>>` 也能当镜像端口（状态机持有 `Box<dyn InputMirrorPort>`）。
    struct ArcMirror(Arc<std::sync::Mutex<FakeMirror>>);

    impl InputMirrorPort for ArcMirror {
        fn read(&self) -> String {
            self.0.lock().unwrap().read_value.clone()
        }
        fn write(&mut self, text: &str) {
            self.0.lock().unwrap().writes.push(text.to_string());
        }
    }

    fn mirror_with(read: &str) -> Arc<std::sync::Mutex<FakeMirror>> {
        Arc::new(std::sync::Mutex::new(FakeMirror {
            read_value: read.to_string(),
            writes: Vec::new(),
        }))
    }

    #[test]
    fn down_edge_then_held_then_up_is_zero() {
        let s = KeyEventInputState::new();
        s.on_key_down(VK_RETURN);
        assert_eq!(s.key_state(VK_RETURN), DOWN_TOGGLED); // 按下 + 沿变
        assert_eq!(s.key_state(VK_RETURN), DOWN_ONLY); // 仍按住，沿变已回落
        s.on_key_up(VK_RETURN);
        assert_eq!(s.key_state(VK_RETURN), 0); // 已抬起且无新沿变
    }

    #[test]
    fn short_press_between_polls_is_not_lost() {
        let s = KeyEventInputState::new();
        s.on_key_down(VK_RETURN);
        s.on_key_up(VK_RETURN);
        // 按下后从未查询：edge 仍在，第一次查询报沿变（短按不丢）。
        assert_eq!(s.key_state(VK_RETURN), DOWN_TOGGLED);
        assert_eq!(s.key_state(VK_RETURN), 0);
    }

    #[test]
    fn click_intent_consumed_when_mirror_holds_same_value() {
        let s = KeyEventInputState::new();
        let mirror = mirror_with("CLICK");
        s.set_mirror(Some(Box::new(ArcMirror(mirror.clone()))));
        s.note_click_intent("CLICK");
        // 左键读点：镜像握着同值 ⇒ 直接作废，不补写。
        s.on_key_down(VK_LBUTTON);
        assert_eq!(s.key_state(VK_LBUTTON), DOWN_TOGGLED);
        assert!(mirror.lock().unwrap().writes.is_empty());
        // 意图已收走：回车读点不再补写。
        s.on_key_down(VK_RETURN);
        let _ = s.key_state(VK_RETURN);
        assert!(mirror.lock().unwrap().writes.is_empty());
    }

    #[test]
    fn overwritten_mirror_left_kept_then_return_writes_back() {
        let s = KeyEventInputState::new();
        let mirror = mirror_with("SCRIPT-SET");
        s.set_mirror(Some(Box::new(ArcMirror(mirror.clone()))));
        s.note_click_intent("CLICK");
        // 左键读点：镜像已被脚本覆写，意图保留，不补写。
        s.on_key_down(VK_LBUTTON);
        let _ = s.key_state(VK_LBUTTON);
        assert!(mirror.lock().unwrap().writes.is_empty());
        // 紧随其后的回车读点：补写回镜像。
        s.on_key_down(VK_RETURN);
        let _ = s.key_state(VK_RETURN);
        assert_eq!(mirror.lock().unwrap().writes, vec!["CLICK".to_string()]);
    }

    #[test]
    fn empty_intent_ignored_and_clear_resets() {
        let s = KeyEventInputState::new();
        s.note_click_intent("");
        s.on_key_down(VK_RETURN);
        assert_eq!(s.key_state(VK_RETURN), DOWN_TOGGLED); // 按键沿变照常
        s.on_key_up(VK_RETURN);
        s.note_click_intent("X");
        s.clear();
        s.on_key_down(VK_RETURN);
        assert_eq!(s.key_state(VK_RETURN), DOWN_TOGGLED); // clear 后新按下仍报
    }

    #[test]
    fn mirror_panic_recovers_from_poison_and_preserves_pending_click() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct PanicOnceMirror {
            reads: AtomicUsize,
            writes: Arc<std::sync::Mutex<Vec<String>>>,
        }
        impl InputMirrorPort for PanicOnceMirror {
            fn read(&self) -> String {
                if self.reads.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("simulated host mirror panic");
                }
                "SCRIPT-VALUE".to_string()
            }
            fn write(&mut self, text: &str) {
                self.writes.lock().unwrap().push(text.to_string());
            }
        }

        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = KeyEventInputState::new();
        s.set_mirror(Some(Box::new(PanicOnceMirror {
            reads: AtomicUsize::new(0),
            writes: writes.clone(),
        })));
        s.note_click_intent("CLICK");
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            s.on_key_down(VK_RETURN);
            let _ = s.key_state(VK_RETURN);
        }));
        assert!(failed.is_err());
        // 镜像锁已中毒，但状态不丢；下一次读点取回锁并补写。
        s.on_key_down(VK_RETURN);
        assert_eq!(s.key_state(VK_RETURN), DOWN_TOGGLED);
        assert_eq!(*writes.lock().unwrap(), vec!["CLICK".to_string()]);
        // 已消费，再按一次不会再重复写。
        s.on_key_down(VK_RETURN);
        let _ = s.key_state(VK_RETURN);
        assert_eq!(writes.lock().unwrap().len(), 1);
    }

    #[test]
    fn mirror_callback_can_reenter_plain_state_without_deadlock() {
        struct ReentrantMirror {
            state: std::sync::Weak<KeyEventInputState>,
            writes: Arc<std::sync::Mutex<Vec<String>>>,
        }
        impl InputMirrorPort for ReentrantMirror {
            fn read(&self) -> String {
                if let Some(state) = self.state.upgrade() {
                    state.set_active(false);
                    state.set_pointing_input(Some("during-read".to_string()));
                }
                "SCRIPT-VALUE".to_string()
            }
            fn write(&mut self, text: &str) {
                if let Some(state) = self.state.upgrade() {
                    state.set_mouse_position(7, 8);
                }
                self.writes.lock().unwrap().push(text.to_string());
            }
        }

        let state = Arc::new(KeyEventInputState::new());
        let writes = Arc::new(std::sync::Mutex::new(Vec::new()));
        state.set_mirror(Some(Box::new(ReentrantMirror {
            state: Arc::downgrade(&state),
            writes: writes.clone(),
        })));
        state.note_click_intent("CLICK");
        state.on_key_down(VK_RETURN);
        assert_eq!(state.key_state(VK_RETURN), DOWN_TOGGLED);
        assert!(!state.is_active());
        assert_eq!(state.pointing_input().as_deref(), Some("during-read"));
        assert_eq!((state.mouse_x(), state.mouse_y()), (7, 8));
        assert_eq!(*writes.lock().unwrap(), vec!["CLICK".to_string()]);
    }
}
