//! 桌面宿主启动期环境配置：探针、抓帧目录与首拍桥开关只解析一次。

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RuntimeConfig {
    pub probe_enabled: bool,
    pub shot_dir: Option<PathBuf>,
    pub begin_bridge: bool,
}

fn value_enabled(value: Option<OsString>) -> bool {
    value.is_some_and(|raw| {
        let text = raw.to_string_lossy();
        text.eq_ignore_ascii_case("1") || text.eq_ignore_ascii_case("true")
    })
}

impl RuntimeConfig {
    fn parse(mut lookup: impl FnMut(&str) -> Option<OsString>) -> Self {
        let probe_enabled = value_enabled(lookup("RUSERA_RUST_DESK_PROBE"));
        let shot_dir = lookup("RUSERA_SHOT_DIR")
            .filter(|raw| !raw.is_empty())
            .map(PathBuf::from);
        let begin_bridge = lookup("RUSERA_NO_BEGIN_BRIDGE").is_none();
        Self {
            probe_enabled,
            shot_dir,
            begin_bridge,
        }
    }
}

static RUNTIME_CONFIG: OnceLock<RuntimeConfig> = OnceLock::new();

pub(crate) fn get() -> &'static RuntimeConfig {
    RUNTIME_CONFIG.get_or_init(|| RuntimeConfig::parse(|key| std::env::var_os(key)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_with(pairs: &[(&str, &str)]) -> RuntimeConfig {
        RuntimeConfig::parse(|key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(value))
        })
    }

    #[test]
    fn parsing_is_uniform_and_defaults_to_quiet_with_return_bridge() {
        let defaults = parse_with(&[]);
        assert!(!defaults.probe_enabled);
        assert_eq!(defaults.shot_dir, None);
        assert!(defaults.begin_bridge);
        assert!(!parse_with(&[("RUSERA_RUST_DESK_PROBE", "0")]).probe_enabled);
        assert!(parse_with(&[("RUSERA_RUST_DESK_PROBE", "1")]).probe_enabled);
        assert!(parse_with(&[("RUSERA_RUST_DESK_PROBE", "TRUE")]).probe_enabled);
        let configured = parse_with(&[
            ("RUSERA_SHOT_DIR", "captures"),
            ("RUSERA_NO_BEGIN_BRIDGE", "1"),
        ]);
        assert_eq!(configured.shot_dir, Some(PathBuf::from("captures")));
        assert!(!configured.begin_bridge);
        assert_eq!(parse_with(&[("RUSERA_SHOT_DIR", "")]).shot_dir, None);
    }
}
