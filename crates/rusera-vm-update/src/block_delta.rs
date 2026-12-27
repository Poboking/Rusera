//! 块级差量（P2-13，U8）清单读数：`assets-blockdelta-file/-size/-sha256`。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/BlockDeltaManifest.kt`。
//! 判式与 `UpdateManifest.read_artifact` 逐字同口径（文件名走 `UpdatePolicy::is_artifact_file_name`、
//! 字节数走 1..4GiB、摘要走 `UpdatePolicy::normalize_sha`）。整组缺席返回 `(None, None)`，
//! 缺半组/形状不对返回 `(None, problem)`，绝不因可选组让通道哑掉。

use std::collections::HashMap;

use crate::model::Artifact;
use crate::policy::UpdatePolicy;

/// 清单键名：与发布侧 `devtools/emit_update.py` 写出行逐字同值。锚 `BlockDeltaManifest.kt:26-28`。
pub const KEY_FILE: &str = "assets-blockdelta-file";
pub const KEY_SIZE: &str = "assets-blockdelta-size";
pub const KEY_SHA: &str = "assets-blockdelta-sha256";

/// 一次读取的结果。锚 `BlockDeltaManifest.kt:37-39`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockDeltaRead {
    pub artifact: Option<Artifact>,
    pub problem: Option<String>,
}

impl BlockDeltaRead {
    pub fn is_present(&self) -> bool {
        self.artifact.is_some()
    }
}

/// 块级差量清单读取入口（对应 Kotlin `object BlockDeltaManifest`）。
pub struct BlockDeltaManifest;

impl BlockDeltaManifest {
    /// 从键值表读可选组。锚 `BlockDeltaManifest.kt:42-59`。
    pub fn parse(values: &HashMap<String, String>) -> BlockDeltaRead {
        let keys = [KEY_FILE, KEY_SIZE, KEY_SHA];
        let present: Vec<&&str> = keys.iter().filter(|&&k| values.get(k).is_some()).collect();
        if present.is_empty() {
            return BlockDeltaRead::default();
        }
        if present.len() != keys.len() {
            let missing: Vec<&str> = keys
                .iter()
                .filter(|&&k| values.get(k).is_none())
                .copied()
                .collect();
            return BlockDeltaRead {
                artifact: None,
                problem: Some(format!(
                    "可选组 assets-blockdelta 声明不完整，缺：{}",
                    missing.join(" ")
                )),
            };
        }
        let file_name = values.get(KEY_FILE).map(String::as_str).unwrap_or("");
        if !UpdatePolicy::is_artifact_file_name(file_name) {
            return BlockDeltaRead {
                artifact: None,
                problem: Some(format!(
                    "{KEY_FILE} 不是合法文件名（只许 A-Za-z0-9._+-，不许带路径）：{file_name}"
                )),
            };
        }
        let size_raw = values.get(KEY_SIZE).map(String::as_str).unwrap_or("");
        let size = size_raw
            .parse::<i64>()
            .ok()
            .filter(|v| *v > 0 && *v <= crate::manifest::UpdateManifest::MAX_ARTIFACT_BYTES);
        let Some(size) = size else {
            return BlockDeltaRead {
                artifact: None,
                problem: Some(format!(
                    "{KEY_SIZE} 不在 1 … {} 区间：{size_raw}",
                    crate::manifest::UpdateManifest::MAX_ARTIFACT_BYTES
                )),
            };
        };
        let sha_raw = values.get(KEY_SHA).map(String::as_str);
        let Some(sha) = UpdatePolicy::normalize_sha(sha_raw) else {
            return BlockDeltaRead {
                artifact: None,
                problem: Some(format!("{KEY_SHA} 不是 64 位十六进制：{}", sha_raw.unwrap_or(""))),
            };
        };
        BlockDeltaRead {
            artifact: Some(Artifact::new(file_name, size, sha)),
            problem: None,
        }
    }

    /// 清单原文版：按行切「键 值」，只收本三键。锚 `BlockDeltaManifest.kt:65-76`。
    pub fn parse_manifest(text: &str) -> BlockDeltaRead {
        let mut values = HashMap::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || !line.contains(' ') {
                continue;
            }
            let space = line.find(' ').unwrap();
            let key = &line[..space];
            if key == KEY_FILE || key == KEY_SIZE || key == KEY_SHA {
                values.insert(key.to_string(), line[space + 1..].trim().to_string());
            }
        }
        Self::parse(&values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha() -> String {
        "a".repeat(64)
    }

    #[test]
    fn absent_group_is_not_error() {
        let values = HashMap::new();
        let read = BlockDeltaManifest::parse(&values);
        assert!(read.artifact.is_none() && read.problem.is_none());
    }

    #[test]
    fn complete_group_parses() {
        let mut values = HashMap::new();
        values.insert(KEY_FILE.into(), "bd.zip".into());
        values.insert(KEY_SIZE.into(), "104857".into());
        values.insert(KEY_SHA.into(), sha());
        let read = BlockDeltaManifest::parse(&values);
        assert!(read.is_present());
        let art = read.artifact.unwrap();
        assert_eq!(art.file_name, "bd.zip");
        assert_eq!(art.size_bytes, 104857);
        assert_eq!(art.sha256_hex, sha());
    }

    #[test]
    fn half_group_reports_problem_without_artifact() {
        let mut values = HashMap::new();
        values.insert(KEY_FILE.into(), "bd.zip".into());
        let read = BlockDeltaManifest::parse(&values);
        assert!(read.artifact.is_none());
        assert!(read.problem.unwrap().contains("声明不完整"));
    }
}
