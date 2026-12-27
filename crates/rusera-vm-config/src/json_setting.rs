//! `config/JsonSetting.kt`（`<gameRoot>/setting.json` 中本引擎有消费点的开关）。
//! 锚：`config/JsonSetting.kt:21`（数据）、`:49`（`parse`）、`:81`（`loadGameDir`）、`:95`（`FILE_NAME`）。
//!
//! 原版 `UseScopedVariableInstruction` 由 `FunctionIdentifier.cs:4123-4127` 决定 VARI/VARS
//! 是否注册；缺文件/缺键/坏 JSON 一律回落 C# bool 缺省 false，不阻断启动。
//!
//! 与 Kotlin 的差异仅在文件读取：Kotlin `loadFile/loadGameDir` 走 `FileSystemPort`，Rust 侧
//! 尚无该端口 trait（见 `parser.rs` 模块注释），故以 `read_text` 闭包注入；闭包返回 `None`
//! 即等价于缺文件/读失败/UTF-8 非法，统一回落缺省。纯解析 `parse` 不依赖任何端口。

/// `setting.json` 文件名（`JsonSetting.kt:95`，原版 `Program.ExeDir + "setting.json"`）。
pub const FILE_NAME: &str = "setting.json";

/// `setting.json` 里本引擎有消费点的开关（`JsonSetting.kt:21`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JsonSetting {
    /// `UseScopedVariableInstruction` 取值（`JsonSetting.kt:23`）。
    pub use_scoped_variable_instruction: bool,
    /// 该键是否在文件里显式出现过（缺文件/缺键/坏 JSON 一律 false；`JsonSetting.kt:34`）。
    pub use_scoped_variable_instruction_declared: bool,
}

impl JsonSetting {
    /// 逐键正则等价扫描：`"UseScopedVariableInstruction"\s*:\s*(true|false)`，大小写不敏感。
    /// 只认本类声明的布尔键，其余键与未知内容原样忽略（`JsonSetting.kt:49`）。
    pub fn parse(text: &str) -> Self {
        let needle = b"\"usescopedvariableinstruction\"";
        let bytes = text.as_bytes();
        let mut found_at = None;
        if bytes.len() >= needle.len() {
            for i in 0..=bytes.len() - needle.len() {
                if bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
                    found_at = Some(i + needle.len());
                    break;
                }
            }
        }
        let Some(mut p) = found_at else {
            return Self::default();
        };
        let skip_ws = |p: &mut usize| {
            while *p < bytes.len() && matches!(bytes[*p], b' ' | b'\t' | b'\r' | b'\n') {
                *p += 1;
            }
        };
        skip_ws(&mut p);
        if p >= bytes.len() || bytes[p] != b':' {
            return Self::default();
        }
        p += 1;
        skip_ws(&mut p);
        let rest = &bytes[p..];
        let value = if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(b"true") {
            true
        } else if rest.len() >= 5 && rest[..5].eq_ignore_ascii_case(b"false") {
            false
        } else {
            return Self::default();
        };
        Self {
            use_scoped_variable_instruction: value,
            use_scoped_variable_instruction_declared: true,
        }
    }

    /// `<gameRoot>/setting.json` 读取入口（`JsonSetting.kt:81`）。
    ///
    /// `read_text` 由宿主文件端口提供：返回 `Some(utf8_text)` 走 [`Self::parse`]；
    /// 返回 `None`（缺文件/非文件/读失败/UTF-8 非法）回落 [`Self::default`]。
    pub fn load_game_dir_with<F>(game_root: &str, mut read_text: F) -> Self
    where
        F: FnMut(&str) -> Option<String>,
    {
        let root = game_root.trim_end_matches(['/', '\\']);
        let path = format!("{root}/{FILE_NAME}");
        match read_text(&path) {
            Some(text) => Self::parse(&text),
            None => Self::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_true_and_marks_declared() {
        let s = JsonSetting::parse(r#"{"UseScopedVariableInstruction": true}"#);
        assert!(s.use_scoped_variable_instruction);
        assert!(s.use_scoped_variable_instruction_declared);
    }

    #[test]
    fn parses_lowercase_false_with_whitespace() {
        let s = JsonSetting::parse("  \"usescopedvariableinstruction\" : false \n");
        assert!(!s.use_scoped_variable_instruction);
        assert!(s.use_scoped_variable_instruction_declared);
    }

    #[test]
    fn absent_or_non_bool_falls_back_default() {
        assert_eq!(JsonSetting::parse("{}"), JsonSetting::default());
        assert_eq!(
            JsonSetting::parse(r#"{"UseScopedVariableInstruction": 1}"#),
            JsonSetting::default()
        );
        assert_eq!(
            JsonSetting::parse(r#"{"other": true}"#),
            JsonSetting::default()
        );
        // 坏 JSON 不阻断：缺键即缺省。
        assert_eq!(JsonSetting::parse("not json"), JsonSetting::default());
    }

    #[test]
    fn loader_uses_injected_reader_and_joins_path() {
        let mut seen = Vec::new();
        let s = JsonSetting::load_game_dir_with("D:/game-root/", |p| {
            seen.push(p.to_string());
            if p.ends_with("setting.json") {
                Some(r#"{"UseScopedVariableInstruction":true}"#.to_string())
            } else {
                None
            }
        });
        assert!(s.use_scoped_variable_instruction);
        assert!(s.use_scoped_variable_instruction_declared);
        assert_eq!(seen, vec!["D:/game-root/setting.json".to_string()]);

        let missing = JsonSetting::load_game_dir_with("D:/game-root", |_| None);
        assert_eq!(missing, JsonSetting::default());
    }
}
