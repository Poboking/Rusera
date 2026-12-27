//! GAMEBASE.CSV 装载（`GameBase.LoadGameBaseCsv`，C# `GameBase.cs:106-211`；
//! Kotlin `GameBaseLoader.kt` / `SymbolQueryMethods.kt` 之前置）。

use std::path::Path;

use rusera_vm_exec::GameBaseConsts;

use crate::keyword_tables::read_enabled_lines;

/// 读取 `<game_root>/CSV/GameBase.csv` 并解析 GAMEBASE_* 常量。
/// 文件缺失/不可读返回默认空 GAMEBASE（与原版空 GAMEBASE 一致）。
pub fn load_game_base(game_root: &Path) -> GameBaseConsts {
    load_game_base_with_status(game_root).0
}

/// 同 [`load_game_base`]，额外返回装载告警（编码失败/坏行等），供统一数据入口归并。
///
/// 注意：文件缺失分支保留历史口径 `GameBaseConsts::default()`（`allow_version=0`）；
/// 文件存在但无任何键时初始化为 `allow_version=-1`（与原版「读到文件但未写版本」一致）。
pub fn load_game_base_with_status(game_root: &Path) -> (GameBaseConsts, Vec<String>) {
    let mut warnings = Vec::new();
    let dir = game_root.join("CSV");
    let path = ["GameBase.csv", "gamebase.csv", "GAMEBASE.csv"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file());
    let Some(path) = path else {
        return (GameBaseConsts::default(), warnings);
    };
    let lines = read_enabled_lines(&path, "GameBase.csv", &mut warnings);
    let mut out = GameBaseConsts {
        allow_version: -1,
        ..GameBaseConsts::default()
    };
    for line in &lines {
        let cols = csv_fields(line);
        if cols.len() < 2 {
            continue;
        }
        let key = cols[0].trim();
        let value = cols[1].as_str();
        match key {
            "コード" => out.game_code = try_atoi(value).unwrap_or(0),
            "バージョン" => out.version = try_atoi(value).unwrap_or(0),
            "バージョン違い認める" => out.allow_version = try_atoi(value).unwrap_or(0),
            "最初からいるキャラ" => out.default_chara = try_atoi(value).unwrap_or(0),
            "アイテムなし" => out.no_item = try_atoi(value).unwrap_or(0),
            "タイトル" => out.title = value.to_string(),
            "作者" => out.author = value.to_string(),
            "製作年" => out.year = value.to_string(),
            "追加情報" => out.info = value.to_string(),
            "バージョン情報URL" => out.url = value.to_string(),
            "バージョン名" => out.version_name = value.to_string(),
            _ => {}
        }
    }
    (out, warnings)
}

/// 读取 `<game_root>/emuera.config` 的键值表（键按 ASCII 大写归一）；非 NotFound 的
/// 读取失败写入 `warnings`，不再静默回落空表（runtime 不再另发布打印到 stderr 的旧壳）。
pub fn load_config_map_with_diagnostics(
    game_root: &Path,
    warnings: &mut Vec<String>,
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let path = game_root.join("emuera.config");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return out,
        Err(err) => {
            warnings.push(format!(
                "{}: 读取失败（{:?}: {err}），配置表回落空表",
                path.display(),
                err.kind()
            ));
            return out;
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_uppercase();
        if !key.is_empty() {
            out.insert(key, v.trim().to_string());
        }
    }
    out
}

/// 极简 CSV 字段切分：支持双引号包裹与 `""` 转义，未加引号字段原样保留。
fn csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    let mut past_field_start = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && !past_field_start {
            in_quotes = true;
            past_field_start = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut cur));
            past_field_start = false;
        } else {
            cur.push(c);
            past_field_start = true;
        }
    }
    fields.push(cur);
    fields
}

/// C# `GameBase.tryatoi` 风格：先整体解析 long，失败才取开头连续 ASCII 数字再解析。
fn try_atoi(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if let Ok(v) = s.parse::<i64>() {
        return Some(v);
    }
    let mut end = 0usize;
    for (i, c) in s.char_indices() {
        if c.is_ascii_digit() {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    s[..end].parse::<i64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempRoot;
    use std::fs;

    #[test]
    fn missing_file_returns_default_and_no_warning() {
        let root = TempRoot::new("missing");
        let (gb, warnings) = load_game_base_with_status(root.path());
        // 缺文件分支保留历史口径：GameBaseConsts::default()（allow_version=0）。
        assert_eq!(gb, GameBaseConsts::default());
        assert_eq!(gb.allow_version, 0);
        assert!(warnings.is_empty());
        assert_eq!(load_game_base(root.path()), gb);
    }

    #[test]
    fn parses_japanese_keys_and_quoted_title() {
        let root = TempRoot::new("jp");
        root.write(
            "CSV/GameBase.csv",
            "コード,123\nバージョン,456\nバージョン違い認める,1\nタイトル,\"テストタイトル\"\n作者,作者名\n".as_bytes(),
        );
        let (gb, warnings) = load_game_base_with_status(root.path());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(gb.game_code, 123);
        assert_eq!(gb.version, 456);
        assert_eq!(gb.allow_version, 1);
        assert_eq!(gb.title, "テストタイトル");
        assert_eq!(gb.author, "作者名");
    }

    #[test]
    fn bad_encoding_warns_and_keeps_found_default() {
        let root = TempRoot::new("bad");
        root.write("CSV/GameBase.csv", &[0xFF, 0xFF, 0xFF, 0xFF]);
        let (gb, warnings) = load_game_base_with_status(root.path());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("无法识别编码"),
            "解码失败应明确区别于 IO 打开失败: {warnings:?}"
        );
        // 文件存在但解码失败：走「读到文件」分支，allow_version 初值 -1。
        assert_eq!(gb.allow_version, -1);
    }

    #[test]
    fn config_map_reports_unreadable_file_but_missing_is_silent() {
        let root = TempRoot::new("cfgmap");
        let mut warnings = Vec::new();
        assert!(load_config_map_with_diagnostics(root.path(), &mut warnings).is_empty());
        assert!(warnings.is_empty(), "NotFound 保持静默: {warnings:?}");
        fs::create_dir_all(root.path().join("emuera.config")).unwrap();
        assert!(load_config_map_with_diagnostics(root.path(), &mut warnings).is_empty());
        assert_eq!(
            warnings.len(),
            1,
            "目录冒充配置文件须报告读取失败: {warnings:?}"
        );
        assert!(
            warnings[0].contains("读取失败") && warnings[0].contains("配置表回落空表"),
            "{warnings:?}"
        );
    }

    #[test]
    fn try_atoi_prefix_accepts_only_ascii_digits() {
        assert_eq!(try_atoi("123abc"), Some(123));
        assert_eq!(try_atoi(" 42 "), Some(42));
        assert_eq!(
            try_atoi("１２３abc"),
            None,
            "全角数字不得被前缀扫描误收再解析失败"
        );
        assert_eq!(try_atoi("٣٤5"), None, "其它 Unicode 数字同口径拒绝");
        assert_eq!(try_atoi("abc"), None);
    }
}
