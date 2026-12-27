//! W28-L4 `BootHosts` 会话侧自包含装配（Kotlin `BootHosts.kt:61-198` `RootedFileOps`、
//! `:207-226` `FileReadAttempt`、`:686-694` `relativizeUnderBase`）。
//!
//! `rusera-vm-host` 本 lane 禁改（l1 正在改），本模块用 session 本地文件端口
//! （[`crate::console_host`]）落真实 `std::fs` 的根内文件操作：
//! 相对路径一律 `root.join`，绝对路径也必须落在根内（防脚本越狱）；`\` 与 `/` 都接受；
//! 列表返回相对 root、`/` 分隔路径（`FunctionMethodCreator.cs:364-372`）。
//!
//! 编码口径：默认 UTF-8 严格解码（语料配置/ERB 多为 UTF-8）；注入 exec 的
//! [`TextCodecPort`] 后走 BOM→严格 UTF-8→严格 CP932 回落（`BootHosts.kt:263-275`，
//! 解码决策在 `rusera_vm_exec::decode_with_detected_encoding`（exec `boot_hosts` 纯件））。
//! `RootedBuiltinHost` 主类（时钟/存档探测/配置链/声音目录）跨 host/exec 多 crate，
//! 不在本模块伪造，接线见最终清单。
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rusera_vm_exec::{decode_with_detected_encoding, TextCodecPort};

use crate::console_host::{BinaryWriteOps, DirectoryProbeOps, FileReadOps, FileWriteOps};

/// 固定根目录文件宿主（原版 `Program.ExeDir` 口径，`BootHosts.kt:61`）。
#[derive(Clone)]
pub struct RootedFileOps {
    root: PathBuf,
    /// 可选平台文本解码端口；`None` 时仅 UTF-8 严格解码（坏字节返回 `None`）。
    codec: Option<Arc<dyn TextCodecPort>>,
}

impl std::fmt::Debug for RootedFileOps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootedFileOps")
            .field("root", &self.root)
            .field("codec", &self.codec.is_some())
            .finish()
    }
}

impl RootedFileOps {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            codec: None,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 注入平台文本解码端口（BOM/UTF-8/CP932 回落），返回自身供链式装配。
    pub fn with_codec(mut self, codec: Arc<dyn TextCodecPort>) -> Self {
        self.codec = Some(codec);
        self
    }

    /// 运行期替换/清除解码端口（`None` 回到纯 UTF-8 严格口径）。
    pub fn set_codec(&mut self, codec: Option<Arc<dyn TextCodecPort>>) {
        self.codec = codec;
    }

    pub fn codec(&self) -> Option<&Arc<dyn TextCodecPort>> {
        self.codec.as_ref()
    }

    /// 词法规范化路径（不触碰文件系统，不解析符号链接）。
    fn normalize(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for comp in path.components() {
            match comp {
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                Component::RootDir | Component::Prefix(_) => {
                    out.push(comp.as_os_str());
                }
                Component::Normal(seg) => out.push(seg),
            }
        }
        out
    }

    /// 解析 `path` 并校验仍在根内；绝对出根 / `..` 上跳出根 → `None`
    /// （对应 Kotlin `resolvePath` 的越界闸，`BootHosts.kt:61-198`）。
    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        let p = Path::new(path);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        };
        let norm = Self::normalize(&joined);
        let root_norm = Self::normalize(&self.root);
        if norm.starts_with(&root_norm) {
            Some(norm)
        } else {
            None
        }
    }

    /// 相对 root 的 `/` 分隔路径（`BootHosts.kt:690-694`）；不在根内原样返回。
    pub fn relativize(&self, abs: &Path) -> String {
        let root_norm = Self::normalize(&self.root);
        let abs_norm = Self::normalize(abs);
        match abs_norm.strip_prefix(&root_norm) {
            Ok(rel) => rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => abs.to_string_lossy().replace('\\', "/"),
        }
    }
}

impl FileReadOps for RootedFileOps {
    fn exists(&self, path: &str) -> bool {
        self.resolve(path).map(|p| p.exists()).unwrap_or(false)
    }

    fn read_text(&self, path: &str) -> Option<String> {
        let p = self.resolve(path)?;
        let bytes = std::fs::read(&p).ok()?;
        match &self.codec {
            Some(codec) => decode_with_detected_encoding(&bytes, codec.as_ref()),
            None => String::from_utf8(bytes).ok(),
        }
    }

    fn list(&self, dir: &str, _pattern: &str, recursive: bool) -> Vec<String> {
        let Some(root_dir) = self.resolve(dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut walk = vec![root_dir];
        while let Some(d) = walk.pop() {
            let Ok(entries) = std::fs::read_dir(&d) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if recursive {
                        walk.push(path);
                    }
                } else {
                    out.push(self.relativize(&path));
                }
            }
        }
        out.sort();
        out
    }
}

impl DirectoryProbeOps for RootedFileOps {
    fn is_directory(&self, path: &str) -> bool {
        self.resolve(path).map(|p| p.is_dir()).unwrap_or(false)
    }
}

impl FileWriteOps for RootedFileOps {
    fn write_text(&mut self, path: &str, text: &str, append: bool) -> bool {
        let Some(p) = self.resolve(path) else {
            return false;
        };
        if let Some(parent) = p.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return false;
            }
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true);
        if append {
            opts.append(true);
        } else {
            opts.truncate(true);
        }
        use std::io::Write;
        match opts.open(&p) {
            Ok(mut f) => f.write_all(text.as_bytes()).is_ok(),
            Err(_) => false,
        }
    }
}

impl BinaryWriteOps for RootedFileOps {
    fn write_bytes(&mut self, path: &str, bytes: &[u8]) -> bool {
        let Some(p) = self.resolve(path) else {
            return false;
        };
        if let Some(parent) = p.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return false;
            }
        }
        std::fs::write(p, bytes).is_ok()
    }
}

/// 配置覆盖层输入（`BootHosts.kt:774-777` `mergedOverrideMap` 的层形状）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigOverrideLayer {
    /// 该层解析是否在某行中止（`abortedAtLine != null` ⇒ 整链覆盖表作废为空 Map）。
    pub aborted_at_line: Option<u32>,
    /// 该层解析出的键值覆盖（`EmueraConfigParser.toOverrideMap` 产物）。
    pub overrides: BTreeMap<String, String>,
}

/// 三层配置链合并快照（`BootHosts.kt:774-777`）。
///
/// 任一层 `aborted_at_line` 非空 ⇒ 整体返回空表（原版 aborted 层不产出覆盖，
/// 且不与其他层合并）；否则按层序折叠，后层覆盖前层（default→emuera→fixed 顺序由调用方保证）。
pub fn merged_override_map(layers: &[ConfigOverrideLayer]) -> BTreeMap<String, String> {
    if layers.iter().any(|l| l.aborted_at_line.is_some()) {
        return BTreeMap::new();
    }
    let mut out = BTreeMap::new();
    for layer in layers {
        out.extend(layer.overrides.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!(
            "rusera-w28-l4-boot-{tag}-{nanos}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn write_read_exists_and_list_relative() {
        let root = temp_root("basic");
        let mut ops = RootedFileOps::new(&root);
        assert!(ops.write_text("ERB/a.erb", "hello", false));
        assert!(ops.exists("ERB/a.erb"));
        assert_eq!(ops.read_text("ERB/a.erb").as_deref(), Some("hello"));
        assert!(ops.write_text("ERB/b.txt", "x", true));
        let files = ops.list("ERB", "*", false);
        assert!(files.contains(&"ERB/a.erb".to_string()));
        assert!(files.contains(&"ERB/b.txt".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parent_escape_rejected() {
        let root = temp_root("escape");
        let mut ops = RootedFileOps::new(&root);
        assert!(ops.resolve("../outside.txt").is_none());
        assert!(!ops.write_text("../outside.txt", "x", false));
        assert!(!ops.exists("../outside.txt"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn absolute_path_inside_root_accepted_outside_rejected() {
        let root = temp_root("abs");
        let inside = root.join("a.txt");
        let ops = RootedFileOps::new(&root);
        assert!(ops.resolve(inside.to_str().unwrap()).is_some());
        let outside = std::env::temp_dir().join("rusera-w28-l4-outside.txt");
        assert!(ops.resolve(outside.to_str().unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn merged_override_abort_empties_whole_chain() {
        let layers = vec![
            ConfigOverrideLayer {
                aborted_at_line: None,
                overrides: BTreeMap::from([("A".to_string(), "1".to_string())]),
            },
            ConfigOverrideLayer {
                aborted_at_line: Some(42),
                overrides: BTreeMap::from([("B".to_string(), "2".to_string())]),
            },
        ];
        assert!(merged_override_map(&layers).is_empty());
    }

    #[test]
    fn merged_override_later_layer_wins() {
        let layers = vec![
            ConfigOverrideLayer {
                aborted_at_line: None,
                overrides: BTreeMap::from([
                    ("A".to_string(), "1".to_string()),
                    ("B".to_string(), "0".to_string()),
                ]),
            },
            ConfigOverrideLayer {
                aborted_at_line: None,
                overrides: BTreeMap::from([("B".to_string(), "2".to_string())]),
            },
        ];
        let merged = merged_override_map(&layers);
        assert_eq!(merged.get("A").map(String::as_str), Some("1"));
        assert_eq!(merged.get("B").map(String::as_str), Some("2"));
    }

    #[test]
    fn directory_probe_and_binary_write() {
        let root = temp_root("dir");
        let mut ops = RootedFileOps::new(&root);
        assert!(ops.write_bytes("img/a.png", b"\x89PNG"));
        assert!(ops.is_directory("img"));
        assert!(!ops.is_directory("img/a.png"));
        // 二进制字节走 UTF-8 严格读可能为 None，此处仅不 panic。
        let _ = ops.read_text("img/a.png");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 假 codec：UTF-8 严格解码故意失败，CP932 回落返回固定标记，证明端口被消费。
    struct FakeCp932Codec;

    impl TextCodecPort for FakeCp932Codec {
        fn decode_strict(
            &self,
            bytes: &[u8],
            charset: rusera_vm_exec::TextCharset,
        ) -> Option<String> {
            match charset {
                rusera_vm_exec::TextCharset::Cp932 => Some(format!("CP932:{}B", bytes.len())),
                _ => None,
            }
        }

        fn decode_lenient(&self, bytes: &[u8], _charset: rusera_vm_exec::TextCharset) -> String {
            String::from_utf8_lossy(bytes).into_owned()
        }
    }

    #[test]
    fn codec_port_drives_cp932_fallback() {
        let root = temp_root("codec");
        let mut ops = RootedFileOps::new(&root);
        // 0x82 0xA0 是非法 UTF-8 序列（CP932「あ」），无 codec 时严格 UTF-8 读为 None。
        std::fs::write(root.join("cp932.txt"), [0x82u8, 0xA0]).unwrap();
        assert_eq!(ops.read_text("cp932.txt"), None);

        ops.set_codec(Some(Arc::new(FakeCp932Codec)));
        assert_eq!(ops.read_text("cp932.txt").as_deref(), Some("CP932:2B"));

        ops.set_codec(None);
        assert_eq!(ops.read_text("cp932.txt"), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
