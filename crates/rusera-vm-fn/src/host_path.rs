//! LOADTEXT/SAVETEXT 与 BARSTR 的宿主路径/配置纯助手（源 `core/fn/HostMethods.kt:363-459`）。
//!
//! 这些函数只吃 `configOverrides` 映射与路径字符串，不碰文件 IO；实际读写由
//! `rusera-vm-builtins` 的 savefile/host `FileOps` 承载（已在 stateful/savefile.rs）。

use std::collections::HashMap;

use crate::config_lookup;

/// 去掉开头的 U+FEFF BOM（`HostMethods.kt:363-364`）。
pub fn strip_leading_bom(s: &str) -> &str {
    if s.starts_with('\u{feff}') {
        &s[3..] // U+FEFF 在 UTF-8 占 3 字节
    } else {
        s
    }
}

/// Utils.GetValidPath（`Utils.cs:473-488`，`HostMethods.kt:373-376`）：
/// `/`→`\`、剔除 `..\`、拒绝根路径（返回 `None`）。空串合法，原样返回。
pub fn get_valid_path(path: &str) -> Option<String> {
    let p = path.replace('/', "\\").replace("..\\", "");
    if crate::debug_text::is_absolute_path(&p) {
        None
    } else {
        Some(p)
    }
}

/// Config.ValidExtension 缺省值（`HostMethods.kt:379`，`ConfigData.cs:122-127`）。
pub const DEFAULT_VALID_EXTENSIONS: &[&str] = &["txt"];

/// 扩展名白名单配置键的两种标签形（大写后比较，`HostMethods.kt:387-390`）。
const VALID_EXTENSION_KEYS: &[&str] = &[
    "VALID EXTENSIONS FOR LOADTEXT AND SAVETEXT",
    "LOADTEXTとSAVETEXTで使える拡張子",
];

/// 扩展名白名单（LOADTEXT/SAVETEXT 共用，`HostMethods.kt:404-412`）。
///
/// 键 Trim 后大写化比较；值按 `,` 切、逐段 Trim 并转小写。空值/键缺失 ⇒ 缺省 `["txt"]`。
pub fn valid_extensions(entries: &HashMap<String, String>) -> Vec<String> {
    let Some(raw) = config_lookup::lookup(entries, VALID_EXTENSION_KEYS) else {
        return DEFAULT_VALID_EXTENSIONS.iter().map(|s| s.to_string()).collect();
    };
    let text = raw.trim();
    if text.is_empty() {
        return DEFAULT_VALID_EXTENSIONS.iter().map(|s| s.to_string()).collect();
    }
    text.split(',')
        .map(|segment| segment.trim().to_lowercase())
        .filter(|segment| !segment.is_empty())
        .collect()
}

const BAR_CHAR1_KEYS: &[&str] = &["BAR文字1", "BAR CHARACTER 1"];
const BAR_CHAR2_KEYS: &[&str] = &["BAR文字2", "BAR CHARACTER 2"];

/// BARSTR 两个填充字符（`HostMethods.kt:425-426`，出厂 `'*'` / `'.'`）。
pub fn bar_chars(entries: &HashMap<String, String>) -> (char, char) {
    (
        config_char(entries, BAR_CHAR1_KEYS, '*'),
        config_char(entries, BAR_CHAR2_KEYS, '.'),
    )
}

/// 单键取值（`HostMethods.kt:432-439`）：Trim 后必须恰好一个字符，否则保留 fallback。
fn config_char(entries: &HashMap<String, String>, keys: &[&str], fallback: char) -> char {
    let Some(raw) = config_lookup::lookup(entries, keys) else {
        return fallback;
    };
    let text = raw.trim();
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c,
        _ => fallback,
    }
}

/// 路径扩展名（小写、不含点）；无点文件名 → `""`（`HostMethods.kt:442-446`）。
/// 只按 Windows 反斜杠切目录（与 Kotlin 一致，不处理 `/`）。
pub fn ext_of(path: &str) -> String {
    let name = path.rsplit_once('\\').map_or(path, |(_, name)| name);
    match name.rfind('.') {
        Some(dot) => name[dot + 1..].to_lowercase(),
        None => String::new(),
    }
}

/// SAVETEXT 的 `Path.ChangeExtension(text, "txt")`（`HostMethods.kt:449-456`）：
/// 白名单外（或无扩展名）换成 `.txt`。
pub fn ensure_txt_extension(path: &str, valid: &[String]) -> String {
    if has_valid_extension(path, valid) {
        return path.to_string();
    }
    let sep = path.rfind('\\').map(|i| i + 1).unwrap_or(0);
    let name = &path[sep..];
    let dot = name.rfind('.');
    let stem = match dot {
        Some(d) => &path[..sep + d],
        None => path,
    };
    format!("{stem}.txt")
}

/// LOADTEXT 白名单校验（`HostMethods.kt:459`）：无扩展名或不在白名单 → false。
pub fn has_valid_extension(path: &str, valid: &[String]) -> bool {
    valid.contains(&ext_of(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_and_valid_path() {
        assert_eq!(strip_leading_bom("\u{feff}abc"), "abc");
        assert_eq!(strip_leading_bom("abc"), "abc");
        assert_eq!(get_valid_path("a/b\\c").unwrap(), "a\\b\\c");
        assert_eq!(get_valid_path("..\\x"), Some("x".to_string()));
        assert!(get_valid_path("\\abs").is_none());
        assert!(get_valid_path("C:\\x").is_none());
        assert_eq!(get_valid_path(""), Some(String::new()));
    }

    #[test]
    fn extensions_and_txt_ensure() {
        assert_eq!(ext_of("a\\b.TXT"), "txt");
        assert_eq!(ext_of("noext"), "");
        let valid = vec!["txt".to_string(), "csv".to_string()];
        assert!(has_valid_extension("a.txt", &valid));
        assert!(!has_valid_extension("a.exe", &valid));
        assert!(!has_valid_extension("noext", &valid));
        assert_eq!(ensure_txt_extension("a\\b.exe", &valid), "a\\b.txt");
        assert_eq!(ensure_txt_extension("a.txt", &valid), "a.txt");
    }

    #[test]
    fn config_maps_and_bar_chars() {
        let mut m = HashMap::new();
        m.insert("VALID EXTENSIONS FOR LOADTEXT AND SAVETEXT".to_string(), "txt, CSV".to_string());
        assert_eq!(valid_extensions(&m), vec!["txt", "csv"]);
        // 空段不得进入白名单，否则无扩展名文件会以 ext="" 通过校验。
        let with_empty = HashMap::from([(
            "valid extensions for loadtext and savetext".to_string(),
            "txt, , csv,".to_string(),
        )]);
        let filtered = valid_extensions(&with_empty);
        assert_eq!(filtered, vec!["txt", "csv"]);
        assert!(!has_valid_extension("noext", &filtered));
        let empty = HashMap::new();
        assert_eq!(valid_extensions(&empty), vec!["txt"]);

        let mut bars = HashMap::new();
        bars.insert("BAR CHARACTER 1".to_string(), "=".to_string());
        assert_eq!(bar_chars(&bars), ('=', '.'));
        assert_eq!(bar_chars(&HashMap::new()), ('*', '.'));
    }

    #[test]
    fn synonym_config_lookup_is_deterministic_and_candidate_ordered() {
        let english_first = HashMap::from([
            (" LOADTEXTとSAVETEXTで使える拡張子 ".to_string(), "csv".to_string()),
            (" allow extensions ".to_string(), "ignored".to_string()),
            ("valid extensions for loadtext and savetext".to_string(), "txt".to_string()),
        ]);
        // 两键都只经大小写/空白归一命中：英文候选排在前，固定取 txt。
        assert_eq!(valid_extensions(&english_first), vec!["txt"]);
        let both = HashMap::from([
            ("LOADTEXTとSAVETEXTで使える拡張子".to_string(), "csv".to_string()),
            ("VALID EXTENSIONS FOR LOADTEXT AND SAVETEXT".to_string(), "txt".to_string()),
        ]);
        assert_eq!(valid_extensions(&both), vec!["txt"]);
        let case_variants = HashMap::from([
            ("bar character 1".to_string(), "=".to_string()),
            (" Bar Character 1 ".to_string(), "!".to_string()),
        ]);
        // 两者都只大小写不同：取原始键字典序最小（空格开头）的那项。
        assert_eq!(bar_chars(&case_variants), ('!', '.'));
    }
}
