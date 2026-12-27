//! Kotlin→Rust 移植：`mod/ModPermission.kt`（作者在 manifest.json `permissions` 自述的能力位）。
//!
//! 只登记、不强制：本枚举仅用于设置页展示「作者声明会用到什么」，不参与任何装载判定。
//! 声明缺失 = [`DeclaredPermissions::EMPTY`]；未知名字原样保留在 `unknown`（前向兼容）。
//! 锚：`core-vm/.../core/mod/ModPermission.kt:33`（枚举）、`:98`（parseDeclared）。

use std::collections::HashSet;

/// 作者自述能力位（线上名小写连字符形；解析时做大小写/下划线归一）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModPermission {
    /// 联网（宿主 `android.permission.INTERNET`）。
    Network,
    /// 读网络状态（`ACCESS_NETWORK_STATE`）。
    NetworkState,
    /// 发通知（`POST_NOTIFICATIONS`）。
    Notifications,
    /// 前台服务（`FOREGROUND_SERVICE` / `FOREGROUND_SERVICE_DATA_SYNC` 同一面）。
    ForegroundService,
    /// 触发安装（`REQUEST_INSTALL_PACKAGES`）。
    InstallPackages,
    /// 读写宿主文件（mod-api `StorageApi`）。
    Files,
    /// 读写游戏状态（`GameStateApi`）。
    GameState,
    /// 角色实体（`EntityApi`）。
    Entity,
    /// 独立随机流（`RandomApi`）。
    Random,
    /// 音频（`AudioApi`）。
    Audio,
    /// 界面接管（`UiApi`）。
    UiSurface,
}

impl ModPermission {
    /// 一次声明最多登记多少条（防作者把整段日志贴进 permissions）。
    pub const MAX_DECLARED: usize = 64;
    /// 单个名字最多保留多少字符；超出截成「前 63 字 + …」。
    pub const MAX_TOKEN_CHARS: usize = 64;

    /// manifest.json 里作者写的线上名（小写连字符）。
    pub fn wire_name(self) -> &'static str {
        match self {
            ModPermission::Network => "network",
            ModPermission::NetworkState => "network-state",
            ModPermission::Notifications => "notifications",
            ModPermission::ForegroundService => "foreground-service",
            ModPermission::InstallPackages => "install-packages",
            ModPermission::Files => "files",
            ModPermission::GameState => "game-state",
            ModPermission::Entity => "entity",
            ModPermission::Random => "random",
            ModPermission::Audio => "audio",
            ModPermission::UiSurface => "ui-surface",
        }
    }

    /// 线上名归一：去空白、转小写、下划线当连字符（`NETWORK_STATE` ≡ `network-state`）。
    pub fn normalize(wire_name: &str) -> String {
        wire_name.trim().to_lowercase().replace('_', "-")
    }

    /// 归一后的线上名 → 枚举；未知返回 `None`（不是错误，由调用方留原文）。
    pub fn of_wire(wire_name: &str) -> Option<Self> {
        let normalized = Self::normalize(wire_name);
        Self::ALL.iter().copied().find(|p| p.wire_name() == normalized)
    }

    const ALL: [ModPermission; 11] = [
        ModPermission::Network,
        ModPermission::NetworkState,
        ModPermission::Notifications,
        ModPermission::ForegroundService,
        ModPermission::InstallPackages,
        ModPermission::Files,
        ModPermission::GameState,
        ModPermission::Entity,
        ModPermission::Random,
        ModPermission::Audio,
        ModPermission::UiSurface,
    ];
}

/// 一个包自述的能力声明解析结果（只展示，不参与判定）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeclaredPermissions {
    /// 认得的能力位（按声明顺序去重）。
    pub known: Vec<ModPermission>,
    /// 认不得的名字原文（按声明顺序去重，多为更新引擎才认识的名字）。
    pub unknown: Vec<String>,
}

impl DeclaredPermissions {
    /// 未声明（两条列表都空）。
    pub const EMPTY: Self = Self {
        known: Vec::new(),
        unknown: Vec::new(),
    };

    /// 未声明（known/unknown 均空）。
    pub fn is_empty(&self) -> bool {
        self.known.is_empty() && self.unknown.is_empty()
    }

    /// 解析一份声明：数组每项可为单名，也可为空白/逗号/分号分隔的整串。
    ///
    /// 纪律（全部「不拒载」）：不抛异常、不因未知/超限报错；已知名按序去重进 `known`，
    /// 未知名去重后原样进 `unknown`，空项丢弃。非字符串 JSON 节点由调用方先滤掉。
    /// 锚：`ModPermission.kt:98`。
    pub fn parse_declared(entries: &[String]) -> Self {
        let mut known: Vec<ModPermission> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut total = 0usize;

        // 先摊平成名字清单（数组项本身也可能是分隔串），单层遍历。
        let tokens: Vec<&str> = entries
            .iter()
            .flat_map(|raw| raw.split(|c: char| c.is_whitespace() || c == ',' || c == ';'))
            .map(str::trim)
            .collect();

        for token in tokens {
            let kept = clamp_token(token);
            let key = ModPermission::normalize(&kept);
            let fresh = total < ModPermission::MAX_DECLARED
                && !key.is_empty()
                && seen.insert(key.clone());
            if !fresh {
                continue;
            }
            total += 1;
            match ModPermission::of_wire(&key) {
                Some(hit) => known.push(hit),
                None => unknown.push(kept),
            }
        }

        DeclaredPermissions { known, unknown }
    }
}

/// 单个名字超长截断：保留可辨认前缀 + 省略号，长度封顶 [`ModPermission::MAX_TOKEN_CHARS`]。
fn clamp_token(token: &str) -> String {
    if token.encode_utf16().count() > ModPermission::MAX_TOKEN_CHARS {
        let head: String = token.chars().take(ModPermission::MAX_TOKEN_CHARS - 1).collect();
        format!("{head}…")
    } else {
        token.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_lookup() {
        assert_eq!(ModPermission::normalize("  NETWORK_STATE "), "network-state");
        assert_eq!(ModPermission::normalize("network_state"), "network-state");
        assert_eq!(ModPermission::of_wire("NETWORK_STATE"), Some(ModPermission::NetworkState));
        assert_eq!(ModPermission::of_wire("network-state"), Some(ModPermission::NetworkState));
        assert_eq!(ModPermission::of_wire("future-cap"), None);
    }

    #[test]
    fn parse_flattens_dedupes_and_keeps_unknown() {
        let parsed = DeclaredPermissions::parse_declared(&[
            "NETWORK_STATE, network; files".to_string(),
            "NETWORK".to_string(),
            "future-cap".to_string(),
            "future-cap".to_string(),
            "  ".to_string(),
        ]);
        assert_eq!(
            parsed.known,
            vec![ModPermission::NetworkState, ModPermission::Network, ModPermission::Files]
        );
        assert_eq!(parsed.unknown, vec!["future-cap".to_string()]);
        assert!(!parsed.is_empty());
    }

    #[test]
    fn cap_and_clamp_are_silent() {
        let entries: Vec<String> = (0..ModPermission::MAX_DECLARED + 10)
            .map(|i| format!("perm-{i}"))
            .collect();
        let parsed = DeclaredPermissions::parse_declared(&entries);
        assert_eq!(parsed.known.len() + parsed.unknown.len(), ModPermission::MAX_DECLARED);

        let long = "a".repeat(ModPermission::MAX_TOKEN_CHARS + 20);
        let clamped = clamp_token(&long);
        assert_eq!(clamped.encode_utf16().count(), ModPermission::MAX_TOKEN_CHARS);
        assert!(clamped.ends_with('…'));
    }

    #[test]
    fn empty_is_empty() {
        assert!(DeclaredPermissions::parse_declared(&[]).is_empty());
        assert!(DeclaredPermissions::EMPTY.is_empty());
    }
}
