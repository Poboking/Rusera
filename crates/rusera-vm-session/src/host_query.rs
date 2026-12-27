//! Session 的只读运行期查询端口：屏幕活状态与可注入运行期上下文。
//!
//! - 屏幕：共享 [`ConsoleScreenQuery`]，与 `ConsoleBuiltinHost` 的
//!   `client_width_script_px/client_height_script_px` 使用同一实现与同一活屏幕槽；
//!   `ScriptScreenState` 宽高为原子量，`RefCell` 只短暂保护替换 Arc 指针。
//! - 字体：默认取 HostQueryState 的出厂可用表，并由 Session 追加生效配置的
//!   `FONT NAME`；session 不知道桌面/平台真实加载结果时由宿主经
//!   `set_host_query_fonts/register_host_query_font` 注入实际探测列表。
//! - 读档/超时/调试/版本：session 当前没有跨流程可唯一回溯的规范记录，
//!   初值全部 None（不造数据）；宿主在真实事件边界经本句柄注入，None 继续让 exec
//!   回落 COMPAT_*。也可在 HostBundle 上显式 set_host_query_state/port 完全覆盖。

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;

use rusera_vm_exec::ScriptScreenState;
use rusera_vm_host::HostQueryState;
use rusera_vm_ports::host_state::{DebugContext, HostQueryPort, LastLoadInfo};

use crate::ConsoleScreenQuery;

/// Session 持有并与 HostBundle 共享的查询句柄；Clone 共享同一可注入状态。
#[derive(Clone)]
pub struct SessionHostQuery {
    inner: Arc<RefCell<SessionHostQueryState>>,
}

struct SessionHostQueryState {
    fonts: BTreeSet<String>,
    last_load_info: Option<LastLoadInfo>,
    timeout: Option<bool>,
    debug_context: Option<DebugContext>,
    emuera_version: Option<String>,
    screen: ConsoleScreenQuery,
}

impl SessionHostQuery {
    pub fn new(screen: ConsoleScreenQuery) -> Self {
        Self {
            inner: Arc::new(RefCell::new(SessionHostQueryState {
                fonts: HostQueryState::new().fonts,
                last_load_info: None,
                timeout: None,
                debug_context: None,
                emuera_version: None,
                screen,
            })),
        }
    }

    /// 以显式 HostQueryState 的字体/运行期字段初始化；屏幕仍由共享活屏幕句柄提供。
    pub fn from_state(screen: ConsoleScreenQuery, state: HostQueryState) -> Self {
        Self {
            inner: Arc::new(RefCell::new(SessionHostQueryState {
                fonts: state.fonts,
                last_load_info: state.last_load_info,
                timeout: state.timeout,
                debug_context: state.debug_context,
                emuera_version: state.emuera_version,
                screen,
            })),
        }
    }

    /// 当前适配器值的快照（屏幕列取实时 ConsoleBuiltinHost 同源读数）。
    pub fn snapshot(&self) -> HostQueryState {
        let state = self.inner.borrow();
        HostQueryState {
            fonts: state.fonts.clone(),
            client_pixel_size: Some((
                state.screen.client_width_script_px(),
                state.screen.client_height_script_px(),
            )),
            last_load_info: state.last_load_info.clone(),
            timeout: state.timeout,
            debug_context: state.debug_context.clone(),
            emuera_version: state.emuera_version.clone(),
        }
    }

    /// 覆盖字体/读档/超时/调试/版本；屏幕仍以共享 console 活状态为准。
    pub fn set_state(&self, state: HostQueryState) {
        let mut current = self.inner.borrow_mut();
        current.fonts = state.fonts;
        current.last_load_info = state.last_load_info;
        current.timeout = state.timeout;
        current.debug_context = state.debug_context;
        current.emuera_version = state.emuera_version;
    }

    pub fn set_fonts<I, S>(&self, fonts: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.inner.borrow_mut().fonts = fonts.into_iter().map(Into::into).collect();
    }

    pub fn register_font(&self, name: impl Into<String>) {
        self.inner.borrow_mut().fonts.insert(name.into());
    }

    pub fn clear_fonts(&self) {
        self.inner.borrow_mut().fonts.clear();
    }

    pub fn fonts(&self) -> Vec<String> {
        self.inner.borrow().fonts.iter().cloned().collect()
    }

    pub fn set_last_load_info(&self, info: Option<LastLoadInfo>) {
        self.inner.borrow_mut().last_load_info = info;
    }

    pub fn set_timeout(&self, timeout: Option<bool>) {
        self.inner.borrow_mut().timeout = timeout;
    }

    pub fn set_debug_context(&self, context: Option<DebugContext>) {
        self.inner.borrow_mut().debug_context = context;
    }

    pub fn set_emuera_version(&self, version: Option<String>) {
        self.inner.borrow_mut().emuera_version = version;
    }

    pub fn screen_query(&self) -> ConsoleScreenQuery {
        self.inner.borrow().screen.clone()
    }

    pub fn set_screen_query(&self, screen: ConsoleScreenQuery) {
        self.inner.borrow_mut().screen = screen;
    }

    pub fn set_screen_state(&self, screen: Option<Arc<ScriptScreenState>>) {
        self.screen_query().set_screen_state(screen);
    }
}

impl HostQueryPort for SessionHostQuery {
    fn font_available(&self, name: &str) -> bool {
        self.inner.borrow().fonts.contains(name)
    }

    fn client_pixel_size(&self) -> Option<(i64, i64)> {
        let state = self.inner.borrow();
        Some((
            state.screen.client_width_script_px(),
            state.screen.client_height_script_px(),
        ))
    }

    fn last_load_info(&self) -> Option<LastLoadInfo> {
        self.inner.borrow().last_load_info.clone()
    }

    fn is_timeout(&self) -> Option<bool> {
        self.inner.borrow().timeout
    }

    fn debug_context(&self) -> Option<DebugContext> {
        self.inner.borrow().debug_context.clone()
    }

    fn emuera_version(&self) -> Option<String> {
        self.inner.borrow().emuera_version.clone()
    }
}
