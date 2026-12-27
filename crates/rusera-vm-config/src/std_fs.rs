//! Legacy std-backed filesystem adapter and Android factory defaults.
//!
//! Compatibility only: new code should receive a [`crate::config_io::ConfigFsPort`]
//! and platform defaults from the composition layer. Keeping this adapter out
//! of the parser/settings cores makes the remaining migration boundary explicit.

use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config_io::ConfigFsPort;
#[cfg(test)]
use crate::key::ConfigKey;
#[cfg(test)]
use crate::value::ConfigValue;

#[derive(Clone, Copy, Debug, Default)]
pub struct StdConfigFs;

impl ConfigFsPort for StdConfigFs {
    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn read(&self, path: &Path) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("读取 {} 失败: {e}", path.display())),
        }
    }

    fn write_bom_atomic(&self, path: &Path, text: &str) -> Result<(), String> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut bytes: Vec<u8> = Vec::with_capacity(text.len() + 3);
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        bytes.extend_from_slice(text.as_bytes());
        let parent = path
            .parent()
            .ok_or_else(|| "emuera.config has no parent dir".to_string())?;
        let tmp = parent.join(format!(
            ".emuera.config.{}.{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let write_result = (|| -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("write {}: {}", tmp.display(), e));
        }
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("rename to {}: {}", path.display(), e)
        })?;
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

/// Test-only legacy Android calibration formerly hard-coded in the kernel.
#[cfg(test)]
pub const LEGACY_ANDROID_DEFAULTS: [(ConfigKey, i32); 1] =
    [(ConfigKey::InfiniteLoopAlertTime, 360_000)];

#[cfg(test)]
pub fn legacy_android_platform_default(key: ConfigKey) -> Option<ConfigValue> {
    LEGACY_ANDROID_DEFAULTS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| ConfigValue::IntValue(*v))
}
