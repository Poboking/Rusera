//! 配置端口（`ConfigPort`）：固定表 + 可选回调，最小可观测实现。
//!
//! 语义锚：
//! - `Creator.Method.cs:6800-6851`（GETCONFIG/GETCONFIGS）：未知配置名 → `InvalidConfigName`；
//!   返回形态 `ConfigTerm::{Int, Str}` 对应 C# `SingleLongTerm`/`SingleStrTerm`。
//! - `Emuera/Runtime/Config/ConfigData.cs:500+`（`GetConfigValueInERB`）：查表前
//!   `key = key.ToUpper(CultureInfo.InvariantCulture)`，键名大小写不敏感。
//!
//! 约定：
//! - 内建端口 trait 只收 `&ErbStr` 键；本宿主对固定表做 ASCII 大写归一化
//!   （配置名均为 ASCII 标识符），查找时 `table` 优先，未命中再走回调；
//! - 回调收到调用方传入的原始键（不做大小写改写），由回调自行决定匹配策略；
//! - 不依赖 `rusera-vm-config`（w2-config lane 的配置模型由组长在更上层适配）。

use std::collections::HashMap;
use std::fmt;

use rusera_vm_ports::host_state::{ConfigPort, ConfigTerm};
use rusera_vm_types::ErbStr;

type ConfigCallback = Box<dyn FnMut(&ErbStr) -> Option<ConfigTerm> + Send + 'static>;

/// 可注入的配置来源：`table` 固定表优先，未命中再调 `callback`。
pub struct HostConfig {
    table: HashMap<ErbStr, ConfigTerm>,
    callback: Option<ConfigCallback>,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            table: HashMap::new(),
            callback: None,
        }
    }
}

impl fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostConfig")
            .field("table", &self.table)
            .field("has_callback", &self.callback.is_some())
            .finish()
    }
}

/// 键归一为 ASCII 大写（a-z 减 0x20），保留其余 UTF-16 码元。
/// 与原版 `ToUpper(InvariantCulture)` 的全 Unicode 映射不同；当前配置键全为 ASCII 无实害，
/// 非 ASCII 键名属已知偏差，不能据此宣称与 C# 全量大小写折叠等价。
fn normalize_key(key: &ErbStr) -> ErbStr {
    let mut units: Vec<u16> = key.units().to_vec();
    for unit in &mut units {
        if (0x61..=0x7A).contains(unit) {
            *unit -= 0x20;
        }
    }
    ErbStr::from_units(&units)
}

fn key_of(key: &str) -> ErbStr {
    normalize_key(&ErbStr::from_str(key))
}

impl HostConfig {
    pub fn new() -> Self {
        Self::default()
    }

    /// 写入固定表条目（键名按 ASCII 大写归一化）。
    pub fn set(&mut self, key: &str, term: ConfigTerm) {
        self.table.insert(key_of(key), term);
    }

    /// 写入整数配置项（GETCONFIG 命中）。
    pub fn set_int(&mut self, key: &str, value: i64) {
        self.set(key, ConfigTerm::Int(value));
    }

    /// 写入字符串配置项（GETCONFIGS 命中）。
    pub fn set_str(&mut self, key: &str, value: &str) {
        self.set(key, ConfigTerm::Str(ErbStr::from_str(value)));
    }

    /// 删除固定表条目。
    pub fn remove(&mut self, key: &str) -> Option<ConfigTerm> {
        self.table.remove(&key_of(key))
    }

    /// 清空固定表（保留回调）。
    pub fn clear(&mut self) {
        self.table.clear();
    }

    /// 只读查固定表条目（不触发回调）。
    pub fn get_table(&self, key: &str) -> Option<&ConfigTerm> {
        self.table.get(&key_of(key))
    }

    /// 固定表条目数。
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// 固定表是否为空。
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// 安装/替换回调闭包。
    pub fn set_callback<F>(&mut self, callback: F)
    where
        F: FnMut(&ErbStr) -> Option<ConfigTerm> + Send + 'static,
    {
        self.callback = Some(Box::new(callback));
    }

    /// 移除回调闭包。
    pub fn clear_callback(&mut self) {
        self.callback = None;
    }

    /// 是否安装了回调。
    pub fn has_callback(&self) -> bool {
        self.callback.is_some()
    }
}

impl ConfigPort for HostConfig {
    fn config_term(&mut self, key: &ErbStr) -> Option<ConfigTerm> {
        let normalized = normalize_key(key);
        if let Some(term) = self.table.get(&normalized) {
            return Some(term.clone());
        }
        match self.callback.as_mut() {
            // 回调与固定表同一键口径：先 ASCII 大写归一（GETCONFIG 路径大小写不敏感）。
            Some(callback) => callback(&normalized),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_empty() {
        let mut config = HostConfig::new();
        assert!(config.is_empty());
        assert_eq!(config.len(), 0);
        assert!(!config.has_callback());
        assert_eq!(config.config_term(&ErbStr::from_str("AUTO_CONFIG")), None);
    }

    #[test]
    fn table_lookup_is_ascii_case_insensitive() {
        let mut config = HostConfig::new();
        config.set_int("Auto_Config", 3);
        config.set_str("TITLE", "eraTW");

        assert_eq!(config.len(), 2);
        assert_eq!(
            config.config_term(&ErbStr::from_str("AUTO_CONFIG")),
            Some(ConfigTerm::Int(3))
        );
        assert_eq!(
            config.config_term(&ErbStr::from_str("auto_config")),
            Some(ConfigTerm::Int(3))
        );
        assert_eq!(
            config.config_term(&ErbStr::from_str("title")),
            Some(ConfigTerm::Str(ErbStr::from_str("eraTW")))
        );
        assert_eq!(config.get_table("auto_config"), Some(&ConfigTerm::Int(3)));
        assert_eq!(config.config_term(&ErbStr::from_str("MISSING")), None);

        assert_eq!(config.remove("auto_config"), Some(ConfigTerm::Int(3)));
        assert_eq!(config.config_term(&ErbStr::from_str("AUTO_CONFIG")), None);
        config.clear();
        assert!(config.is_empty());
    }

    #[test]
    fn callback_is_fallback_and_table_wins() {
        let mut config = HostConfig::new();
        config.set_callback(|key| {
            if key == &ErbStr::from_str("DYN") {
                Some(ConfigTerm::Int(5))
            } else if key == &ErbStr::from_str("BOTH") {
                Some(ConfigTerm::Int(1))
            } else {
                None
            }
        });
        assert!(config.has_callback());
        assert_eq!(
            config.config_term(&ErbStr::from_str("DYN")),
            Some(ConfigTerm::Int(5))
        );
        // 回调与固定表同口径：收到 ASCII 大写归一后的键，小写查询同样命中 DYN。
        assert_eq!(
            config.config_term(&ErbStr::from_str("dyn")),
            Some(ConfigTerm::Int(5))
        );

        config.set_int("BOTH", 9);
        assert_eq!(
            config.config_term(&ErbStr::from_str("BOTH")),
            Some(ConfigTerm::Int(9))
        );
        config.remove("BOTH");
        assert_eq!(
            config.config_term(&ErbStr::from_str("BOTH")),
            Some(ConfigTerm::Int(1))
        );

        config.clear_callback();
        assert!(!config.has_callback());
        assert_eq!(config.config_term(&ErbStr::from_str("DYN")), None);
    }
}

#[cfg(test)]
mod adr_fix007_tests {
    use super::*;

    #[test]
    fn effective_font_size_reads_getconfig_table_case_insensitively() {
        let mut config = HostConfig::new();
        assert_eq!(config.effective_font_size(), 18);
        config.set_int("FontSize", 24);
        assert_eq!(config.effective_font_size(), 24);
        // 只读查询不写表、不改条目数。
        assert_eq!(config.len(), 1);
        // 字符串形态也按整数解析；非法/非正回落缺省 18。
        config.set_str("FONTSIZE", " 26 ");
        assert_eq!(config.effective_font_size(), 26);
        config.set_str("FONTSIZE", "not-a-number");
        assert_eq!(config.effective_font_size(), 18);
        config.set_int("FONTSIZE", 0);
        assert_eq!(config.effective_font_size(), 18);
        assert_eq!(ConfigPort::effective_font_size(&mut config), 18);
    }

    #[test]
    fn effective_font_size_uses_live_mutable_callback_when_table_misses() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let calls = Arc::new(AtomicUsize::new(0));
        let calls2 = calls.clone();
        let mut config = HostConfig::new();
        let mut size = 20i64;
        config.set_callback(move |key| {
            if key == &ErbStr::from_str("FONTSIZE") {
                calls2.fetch_add(1, Ordering::SeqCst);
                size += 2;
                Some(ConfigTerm::Int(size))
            } else {
                None
            }
        });
        assert_eq!(config.effective_font_size(), 22);
        assert_eq!(config.effective_font_size(), 24, "mutable callback must be queried each time");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // 固定表命中优先，不再落到回调。
        config.set_int("FontSize", 30);
        assert_eq!(config.effective_font_size(), 30);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
