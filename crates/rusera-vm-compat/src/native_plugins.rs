//! 原生插件账本（源 `core/compat/NativePluginData.kt`，生成文件 `devtools/gen_native_plugins.py`）。
//!
//! 派生表（启用 id、禁用 id、禁载规则、常量覆盖）全部由 [`PLUGINS`] 账本纯函数派生，
//! 不手写第二份清单：改 `enabled` 即自动增删规则，杜绝「清单改了、禁载表没改」。

use std::collections::BTreeMap;

/// 插件配置字段（`NativePluginData.kt:72-75`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativePluginConfigField {
    pub id: &'static str,
    pub secret: bool,
}

/// 一个原生插件描述符（`NativePluginData.kt:59-70`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativePluginDescriptor {
    pub id: &'static str,
    pub display_name_key: &'static str,
    pub native_methods: &'static [&'static str],
    pub transport_id: &'static str,
    pub const_overrides: &'static [(&'static str, &'static str)],
    pub config_fields: &'static [NativePluginConfigField],
    /// 账本启用布尔（缺省 true：老构造点不传即维持「登记即启用」）。
    pub enabled: bool,
    /// 本插件拥有/适配的 ERB 路径（禁用时派生为禁载规则，启用时受保护）。
    pub erb_path_prefixes: &'static [&'static str],
}

/// 插件账本（`NativePluginData.kt:5-29`）。
pub const PLUGINS: &[NativePluginDescriptor] = &[NativePluginDescriptor {
    id: "ai-chat",
    display_name_key: "aiChatName",
    native_methods: &["ModelSet", "Chat"],
    transport_id: "openai-chat-completions",
    const_overrides: &[
        ("模型API", "native:ai-chat"),
        ("模型Key", "native:settings"),
        ("模型名称", "native:settings"),
    ],
    config_fields: &[
        NativePluginConfigField { id: "endpoint", secret: false },
        NativePluginConfigField { id: "apiKey", secret: true },
        NativePluginConfigField { id: "model", secret: false },
    ],
    enabled: true,
    erb_path_prefixes: &["DLC/AI对话补丁/"],
}];

/// 账本 enabled=true 的插件 id（`NativePluginData.kt:32`）。
pub fn enabled_ids() -> Vec<&'static str> {
    enabled_ids_of(PLUGINS)
}

/// 账本 enabled=false 的插件 id（诊断面用；`NativePluginData.kt:35`）。
pub fn disabled_ids() -> Vec<&'static str> {
    disabled_ids_of(PLUGINS)
}

/// enabled=false 插件的路径规则并集 —— erbcc 禁载的缺省规则表（`NativePluginData.kt:44-45`）。
/// `--erb-disable <文件>` 只追加非插件补丁规则，永远无法覆盖或绕过本表。
pub fn derived_erb_disable_rules() -> Vec<&'static str> {
    disable_rules_of(PLUGINS)
}

/// enabled=true 插件声明的常量覆盖并集（键大写归一）—— 哨兵闭环闸期望表
/// （`NativePluginData.kt:53-56`）。
pub fn enabled_const_overrides() -> BTreeMap<String, String> {
    const_overrides_of(PLUGINS)
}

// ---- 纯派生函数（可对合成账本单测，不依赖静态 PLUGINS）----

pub fn enabled_ids_of(plugins: &[NativePluginDescriptor]) -> Vec<&'static str> {
    plugins.iter().filter(|p| p.enabled).map(|p| p.id).collect()
}

pub fn disabled_ids_of(plugins: &[NativePluginDescriptor]) -> Vec<&'static str> {
    plugins.iter().filter(|p| !p.enabled).map(|p| p.id).collect()
}

pub fn disable_rules_of(plugins: &[NativePluginDescriptor]) -> Vec<&'static str> {
    plugins
        .iter()
        .filter(|p| !p.enabled)
        .flat_map(|p| p.erb_path_prefixes.iter().copied())
        .collect()
}

/// 返回有序映射（键升序）：调用方遍历得到的输出跨进程确定，不泄漏随机哈希序。
pub fn const_overrides_of(plugins: &[NativePluginDescriptor]) -> BTreeMap<String, String> {
    plugins
        .iter()
        .filter(|p| p.enabled)
        .flat_map(|p| p.const_overrides.iter().map(|(k, v)| (k.to_uppercase(), (*v).to_string())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_default_enabled_and_derived() {
        assert_eq!(enabled_ids(), vec!["ai-chat"]);
        assert!(disabled_ids().is_empty());
        // 唯一插件启用 ⇒ 无禁载规则。
        assert!(derived_erb_disable_rules().is_empty());
        let overrides = enabled_const_overrides();
        // 键经 Unicode 大写归一：`模型Key` → `模型KEY`（Kotlin `it.key.uppercase()` 同形）。
        assert_eq!(overrides.get("模型API").map(String::as_str), Some("native:ai-chat"));
        assert_eq!(overrides.get("模型KEY").map(String::as_str), Some("native:settings"));
        assert_eq!(overrides.get("模型名称").map(String::as_str), Some("native:settings"));
    }

    #[test]
    fn disabled_plugin_derives_rules_and_excludes_overrides() {
        let synthetic = [NativePluginDescriptor {
            id: "off",
            display_name_key: "offName",
            native_methods: &[],
            transport_id: "t",
            const_overrides: &[("K", "v")],
            config_fields: &[],
            enabled: false,
            erb_path_prefixes: &["DLC/Off/", "DLC/Off2/"],
        }];
        assert_eq!(disabled_ids_of(&synthetic), vec!["off"]);
        assert_eq!(disable_rules_of(&synthetic), vec!["DLC/Off/", "DLC/Off2/"]);
        assert!(enabled_ids_of(&synthetic).is_empty());
        assert!(const_overrides_of(&synthetic).is_empty());
    }
}

#[cfg(test)]
mod deterministic_order_tests {
    use super::*;

    #[test]
    fn const_overrides_iterate_in_sorted_key_order() {
        let keys: Vec<String> = enabled_const_overrides().into_keys().collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        // 合成账本：后声明的更小键也按排序输出（不随输入/哈希种子变化）。
        let synthetic = [
            NativePluginDescriptor {
                id: "z",
                display_name_key: "z",
                native_methods: &[],
                transport_id: "t",
                const_overrides: &[("BETA", "z"), ("ALPHA", "z")],
                config_fields: &[],
                enabled: true,
                erb_path_prefixes: &[],
            },
            NativePluginDescriptor {
                id: "a",
                display_name_key: "a",
                native_methods: &[],
                transport_id: "t",
                const_overrides: &[("GAMMA", "a")],
                config_fields: &[],
                enabled: true,
                erb_path_prefixes: &[],
            },
        ];
        let out: Vec<(String, String)> = const_overrides_of(&synthetic).into_iter().collect();
        assert_eq!(
            out,
            vec![
                ("ALPHA".to_string(), "z".to_string()),
                ("BETA".to_string(), "z".to_string()),
                ("GAMMA".to_string(), "a".to_string()),
            ]
        );
    }
}
