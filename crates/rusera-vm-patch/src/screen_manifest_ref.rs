//! Kotlin→Rust 移植：`patch/ScreenManifestRef.kt`（`RT2MANIFEST/9` 的 `screens` 段侧车指针）。
//!
//! 只记录文件名与内容摘要，不内嵌屏声明：读侧按 `fileName` 读同目录侧车、按 `sha256` 校验
//! 字节内容，再交给 `ScreenManifestCodec` 解码。文件名必须与包名绑定（`<packageId>.screens`），
//! 摘要必须是 64 位小写十六进制（不接受大写、短写或空白）。
//! 锚：`core-vm/.../core/patch/ScreenManifestRef.kt:13`。

/// 屏声明侧车指针（`RT2MANIFEST/9` 的 `screens` 段，恒 2 行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenManifestRef {
    /// 侧车文件名（必须以 `.screens` 收口）。
    pub file_name: String,
    /// 侧车内容 SHA-256（64 位小写十六进制）。
    pub sha256: String,
}

impl ScreenManifestRef {
    /// 侧车固定后缀（与 `RT2SCREENS/1` 落盘命名一致）。
    pub const SUFFIX: &'static str = ".screens";

    /// 构造并 fail-closed 校验；任一不变量违反返回规范 [`crate::model::ModelError`]。
    pub fn new(file_name: impl Into<String>, sha256: impl Into<String>) -> Result<Self, crate::model::ModelError> {
        let file_name = file_name.into();
        let sha256 = sha256.into();
        if file_name.is_empty() {
            return Err(crate::model::ModelError("screens 段文件名不能为空".to_string()));
        }
        if !file_name.ends_with(Self::SUFFIX) {
            return Err(crate::model::ModelError(format!(
                "screens 段文件名必须以 {} 收口：{file_name}",
                Self::SUFFIX
            )));
        }
        if !crate::header::is_lower_hex_sha256(&sha256) {
            return Err(crate::model::ModelError(format!("screens 段 sha256 必须是 64 位小写十六进制：{sha256}")));
        }
        Ok(ScreenManifestRef { file_name, sha256 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn valid_ref() {
        let r = ScreenManifestRef::new("pkg.screens", VALID_SHA).unwrap();
        assert_eq!(r.file_name, "pkg.screens");
        assert_eq!(r.sha256, VALID_SHA);
    }

    #[test]
    fn rejects_empty_name() {
        assert!(ScreenManifestRef::new("", VALID_SHA).is_err());
    }

    #[test]
    fn rejects_wrong_suffix() {
        assert!(ScreenManifestRef::new("pkg.txt", VALID_SHA).is_err());
    }

    #[test]
    fn rejects_bad_sha() {
        assert!(ScreenManifestRef::new("pkg.screens", "short").is_err());
        assert!(ScreenManifestRef::new("pkg.screens", &VALID_SHA.to_uppercase()).is_err());
        let mut bad = VALID_SHA.to_string();
        bad.replace_range(0..1, "g");
        assert!(ScreenManifestRef::new("pkg.screens", bad).is_err());
    }
}
