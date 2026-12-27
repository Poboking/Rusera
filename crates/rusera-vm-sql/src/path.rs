//! 连接串 → 沙箱路径解析：照 `sqlite-adapter/src/jvmMain/kotlin/com/rusera/port/sqlite/SqlitePathLayout.kt`
//! 的 `resolve` / `dataSourceOf` / `isMemory` / `looksAbsolute` 实现（`SqlitePathLayout.kt:74-148`）。
use std::path::{Component, Path, PathBuf};

/// 解析结果：内存库或写根下的目标文件 + 可选种子。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenTarget {
    Memory,
    File {
        target: PathBuf,
        seed: Option<PathBuf>,
    },
}

fn is_memory(value: &str) -> bool {
    let token = value.trim();
    token.is_empty()
        || token.eq_ignore_ascii_case(":memory:")
        || token.eq_ignore_ascii_case("file::memory:")
}

/// `SqlitePathLayout.kt:108-121` `dataSourceOf`。
fn data_source_of(raw: &str) -> Result<String, String> {
    if !raw.contains('=') {
        return Ok(raw.to_string());
    }
    let mut value: Option<String> = None;
    for segment in raw.split(';') {
        let Some(eq) = segment.find('=') else {
            continue;
        };
        let key: String = segment[..eq]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        if key == "datasource" || key == "filename" {
            value = Some(segment[eq + 1..].trim().to_string());
        }
    }
    value.ok_or_else(|| format!("SQLite 连接串缺少 Data Source/Filename：{raw}"))
}

/// `looksAbsolute`：Unix 根 / Windows 盘符 / 平台 `is_absolute`。
fn looks_absolute(path: &str) -> bool {
    if path.starts_with('/') {
        return true;
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'/'
    {
        return true;
    }
    Path::new(path).is_absolute()
}

/// `Path.of(text).normalize()` 的纯词法实现（统一 `/`）。
fn normalize_relative(text: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in Path::new(text).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                // 只折叠普通名字；遇到路径开头或已有 `..` 时保留 `..`（PathBuf::pop 会把
                // 单独的 `..` 组件也弹掉，不能直接用）。
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// `base.resolve(rel).normalize()`：把 base 与相对路径词法拼接并折叠 `..`。
fn join_normalized(base: &Path, rel: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = base.components().collect();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(_) | Component::RootDir | Component::Prefix(_) => parts.push(comp),
            Component::ParentDir => {
                // 不跨过根/前缀
                match parts.last() {
                    Some(Component::Normal(_)) => {
                        parts.pop();
                    }
                    Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                    _ => parts.push(comp),
                }
            }
        }
    }
    let mut out = PathBuf::new();
    for p in parts {
        out.push(p.as_os_str());
    }
    out
}

/// 解析一条连接串。错误文案逐字对齐 `SqlitePathLayout.kt:81-88`。
pub(crate) fn resolve(
    connection_string: &str,
    seed_root: &Path,
    write_root: &Path,
) -> Result<OpenTarget, String> {
    let raw = connection_string.trim();
    if is_memory(raw) {
        return Ok(OpenTarget::Memory);
    }
    let data_source = data_source_of(raw)?;
    if is_memory(&data_source) {
        return Ok(OpenTarget::Memory);
    }
    let relative = data_source.trim().replace('\\', "/");
    if looks_absolute(&relative) {
        return Err(format!("SQLite 数据源不允许绝对路径：{data_source}"));
    }
    let relative_path = normalize_relative(&relative);
    let target = join_normalized(write_root, &relative_path);
    if !target.starts_with(write_root) {
        return Err(format!(
            "SQLite 数据源越出写根：{data_source} -> {}",
            target.display()
        ));
    }
    let seed_candidate = join_normalized(seed_root, &relative_path);
    let seed = if seed_candidate.starts_with(seed_root) && seed_candidate.is_file() {
        Some(seed_candidate)
    } else {
        None
    };
    Ok(OpenTarget::File { target, seed })
}

/// 纯词法归一（去掉 `.` 段、折叠 `..`），用于构造端口时固定根路径。
pub(crate) fn normalize_root(path: &Path) -> PathBuf {
    join_normalized(path, Path::new("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_forms() {
        let s = Path::new("seed");
        let w = Path::new("write");
        for cs in [
            "",
            "   ",
            ":memory:",
            ":MEMORY:",
            "file::memory:",
            "Data Source=",
            "Data Source=:memory:",
            "Filename=file::memory:",
        ] {
            assert_eq!(resolve(cs, s, w).unwrap(), OpenTarget::Memory, "cs={cs}");
        }
    }

    #[test]
    fn data_source_and_filename_last_wins() {
        let s = Path::new("game");
        let w = Path::new("game/sql");
        let t = resolve(
            "Data Source=a.db; Mode=ReadWrite; Filename=plugins/qol_data.db",
            s,
            w,
        )
        .unwrap();
        assert_eq!(
            t,
            OpenTarget::File {
                target: PathBuf::from("game/sql/plugins/qol_data.db"),
                seed: None,
            }
        );
    }

    #[test]
    fn bare_path_and_backslash() {
        let s = Path::new("game");
        let w = Path::new("game/sql");
        let t = resolve("plugins\\qol_data.db", s, w).unwrap();
        assert_eq!(
            t,
            OpenTarget::File {
                target: PathBuf::from("game/sql/plugins/qol_data.db"),
                seed: None,
            }
        );
    }

    #[test]
    fn rejects_absolute_drive_and_escape() {
        let s = Path::new("game");
        let w = Path::new("game/sql");
        assert_eq!(
            resolve("Data Source=C:/x.db", s, w).unwrap_err(),
            "SQLite 数据源不允许绝对路径：C:/x.db"
        );
        assert_eq!(
            resolve("Data Source=/etc/x.db", s, w).unwrap_err(),
            "SQLite 数据源不允许绝对路径：/etc/x.db"
        );
        let err = resolve("Data Source=../../x.db", s, w).unwrap_err();
        assert!(err.starts_with("SQLite 数据源越出写根：../../x.db ->"), "{err}");
    }

    #[test]
    fn missing_key_message() {
        assert_eq!(
            resolve("Mode=ReadWrite", Path::new("g"), Path::new("g/sql")).unwrap_err(),
            "SQLite 连接串缺少 Data Source/Filename：Mode=ReadWrite"
        );
    }

    #[test]
    fn seed_only_when_regular_file_in_seed_root() {
        let base = std::env::temp_dir().join(format!(
            "rusera-vm-sql-path-test-{}",
            std::process::id()
        ));
        let seed = base.join("seed");
        let write = base.join("write");
        std::fs::create_dir_all(seed.join("plugins")).unwrap();
        std::fs::create_dir_all(&write).unwrap();
        std::fs::write(seed.join("plugins/q.db"), b"x").unwrap();
        let t = resolve("Data Source=plugins/q.db", &seed, &write).unwrap();
        assert_eq!(
            t,
            OpenTarget::File {
                target: write.join("plugins/q.db"),
                seed: Some(seed.join("plugins/q.db")),
            }
        );
        let missing = resolve("Data Source=plugins/none.db", &seed, &write).unwrap();
        assert_eq!(
            missing,
            OpenTarget::File {
                target: write.join("plugins/none.db"),
                seed: None,
            }
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
