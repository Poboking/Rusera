//! 宿主只读运行期查询的默认可配置实现（[`HostQueryPort`]）。
//!
//! `HostBundle::new()` 自带一份 `HostQueryState`：字体表默认等于历史仓内兼容表，
//! 客户区/读档/超时/调试/版本未配置时返回 `None`，由 exec 使用文档化的 headless 缺省。
//! 壳层/测试可显式配置本状态，或经 `HostBundle::set_host_query_port` 注入任意只读实现。

use std::collections::BTreeSet;

use rusera_vm_ports::host_state::{
    DebugContext, HostQueryPort, LastLoadInfo,
};

/// 可注入的只读查询快照。所有方法只读，无锁、无 `&mut`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostQueryState {
    /// 实际可用/已注册字体名集合（原样匹配脚本传入名）。
    pub fonts: BTreeSet<String>,
    /// 客户区脚本像素；`None` 或非正数表示无有效窗口尺寸。
    pub client_pixel_size: Option<(i64, i64)>,
    /// 最近读档上下文。
    pub last_load_info: Option<LastLoadInfo>,
    /// 超时标志。
    pub timeout: Option<bool>,
    /// 调试位置上下文。
    pub debug_context: Option<DebugContext>,
    /// 模拟器兼容版本字符串。
    pub emuera_version: Option<String>,
}

impl Default for HostQueryState {
    fn default() -> Self {
        Self::new()
    }
}

impl HostQueryState {
    /// headless 默认：字体表为历史兼容的两项，其余查询域显式为 `None`。
    pub fn new() -> Self {
        let fonts = ["黑体", "Saitamaar"]
            .into_iter()
            .map(str::to_string)
            .collect();
        Self {
            fonts,
            client_pixel_size: None,
            last_load_info: None,
            timeout: None,
            debug_context: None,
            emuera_version: None,
        }
    }

    /// 以给定字体集合构造（其他查询域为空）。
    pub fn with_fonts<I, S>(mut self, fonts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.fonts = fonts.into_iter().map(Into::into).collect();
        self
    }

    /// 登记一个实际可用字体。
    pub fn register_font(&mut self, name: impl Into<String>) {
        self.fonts.insert(name.into());
    }

    /// 清空已注册字体表（此后 `font_available` 全为 false）。
    pub fn clear_fonts(&mut self) {
        self.fonts.clear();
    }

    /// 设置客户区脚本像素；宽或高非正时视为无有效尺寸（返回 `None`）。
    pub fn with_client_pixel_size(mut self, width: i64, height: i64) -> Self {
        self.client_pixel_size = (width > 0 && height > 0).then_some((width, height));
        self
    }

    pub fn with_last_load_info(mut self, info: LastLoadInfo) -> Self {
        self.last_load_info = Some(info);
        self
    }

    pub fn with_timeout(mut self, timeout: bool) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn with_debug_context(mut self, context: DebugContext) -> Self {
        self.debug_context = Some(context);
        self
    }

    pub fn with_emuera_version(mut self, version: impl Into<String>) -> Self {
        self.emuera_version = Some(version.into());
        self
    }
}

impl HostQueryPort for HostQueryState {
    fn font_available(&self, name: &str) -> bool {
        self.fonts.contains(name)
    }

    fn client_pixel_size(&self) -> Option<(i64, i64)> {
        self.client_pixel_size
            .filter(|(width, height)| *width > 0 && *height > 0)
    }

    fn last_load_info(&self) -> Option<LastLoadInfo> {
        self.last_load_info.clone()
    }

    fn is_timeout(&self) -> Option<bool> {
        self.timeout
    }

    fn debug_context(&self) -> Option<DebugContext> {
        self.debug_context.clone()
    }

    fn emuera_version(&self) -> Option<String> {
        self.emuera_version.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_types::ErbStr;

    #[test]
    fn default_state_keeps_legacy_font_table_and_unset_runtime_contexts() {
        let q = HostQueryState::new();
        assert!(q.font_available("黑体"));
        assert!(q.font_available("Saitamaar"));
        assert!(!q.font_available("custom"));
        assert_eq!(q.client_pixel_size(), None);
        assert_eq!(q.last_load_info(), None);
        assert_eq!(q.is_timeout(), None);
        assert_eq!(q.debug_context(), None);
        assert_eq!(q.emuera_version(), None);
    }

    #[test]
    fn explicit_state_drives_every_query_domain() {
        let q = HostQueryState::new()
            .with_fonts(["custom", "户部宋体"])
            .with_client_pixel_size(1234, 777)
            .with_last_load_info(LastLoadInfo {
                version: 42,
                number: 7,
                text: ErbStr::from_str("slot7"),
            })
            .with_timeout(true)
            .with_debug_context(DebugContext {
                line: 321,
                file: ErbStr::from_str("debug.ERB"),
                function: ErbStr::from_str("DEBUG_FN"),
            })
            .with_emuera_version("9.999.test");
        assert!(q.font_available("custom"));
        assert!(q.font_available("户部宋体"));
        assert!(!q.font_available("黑体"));
        assert_eq!(q.client_pixel_size(), Some((1234, 777)));
        assert_eq!(q.last_load_info().unwrap().number, 7);
        assert_eq!(q.is_timeout(), Some(true));
        assert_eq!(q.debug_context().unwrap().line, 321);
        assert_eq!(q.emuera_version().as_deref(), Some("9.999.test"));
        assert_eq!(q.with_client_pixel_size(0, 800).client_pixel_size(), None);
    }

    #[test]
    fn host_bundle_owns_default_query_and_supports_override_and_uninstall() {
        let mut host = crate::HostBundle::new();
        assert!(host.host_query_port().unwrap().font_available("黑体"));
        assert_eq!(host.host_query_port().unwrap().client_pixel_size(), None);
        host.set_host_query_state(
            HostQueryState::new()
                .with_fonts(["only"])
                .with_client_pixel_size(640, 480),
        );
        assert!(host.host_query_port().unwrap().font_available("only"));
        assert!(!host.host_query_port().unwrap().font_available("黑体"));
        assert_eq!(host.host_query_port().unwrap().client_pixel_size(), Some((640, 480)));
        host.set_host_query_port(None);
        assert!(host.host_query_port().is_none());
    }
}
