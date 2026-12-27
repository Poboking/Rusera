//! 跨版本读档门（`GameBaseGate.kt` → `GameBase.cs:60-80`）。
//!
//! 读侧三个入口（`CHKDATA`、`LOADDATA`/`LOADGLOBAL`、`LOADCHARA`）共用同一口径：
//! - `uniqueCodeEqualTo`：存档侧写 0 时豁免，否则必须与 `ScriptUniqueCode` 相等；
//! - `checkVersion`：三条放行条件依次判定。

/// `GameBaseData` 的存档校验所需字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameBaseData {
    /// `ScriptUniqueCode`（`GameBase.cs`）。
    pub game_code: i64,
    /// `ScriptVersion`（`バージョン` 解析出的数值；解析失败为 0）。
    pub version: i64,
    /// `ScriptCompatibleMinVersion`（`バージョン違い認める`；缺省 -1）。
    pub allow_version: i64,
    /// `ScriptVersionDefined`：`バージョン` 行有没有写、能不能解析出数字。
    /// `None` = 调用方未单独交出，退回 `version != 0` 近似。
    pub version_defined: Option<bool>,
}

impl GameBaseData {
    /// 缺省 `allow_version = -1`、`version_defined = None`。
    pub fn new(game_code: i64, version: i64) -> Self {
        Self {
            game_code,
            version,
            allow_version: -1,
            version_defined: None,
        }
    }

    pub fn with_allow_version(mut self, allow_version: i64) -> Self {
        self.allow_version = allow_version;
        self
    }

    pub fn with_version_defined(mut self, version_defined: Option<bool>) -> Self {
        self.version_defined = version_defined;
        self
    }
}

/// `GameBase.UniqueCodeEqualTo`（`GameBase.cs:60-67`）。
pub fn unique_code_equal_to(game_base: &GameBaseData, target: i64) -> bool {
    target == 0 || target == game_base.game_code
}

/// `GameBase.CheckVersion`（`GameBase.cs:69-80`）。
///
/// 1. `!ScriptVersionDefined && target != 1000` → 通过（对旧档宽容）；
/// 2. `ScriptCompatibleMinVersion <= target` → 通过；
/// 3. `ScriptVersion == target`。
pub fn check_version(
    game_base: &GameBaseData,
    target: i64,
    script_version_defined: Option<bool>,
) -> bool {
    let defined = script_version_defined
        .or(game_base.version_defined)
        .unwrap_or(game_base.version != 0);
    if !defined && target != 1000 {
        return true;
    }
    if game_base.allow_version <= target {
        return true;
    }
    game_base.version == target
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_code_zero_exempt() {
        let gb = GameBaseData::new(0x1234_5678, 1);
        assert!(unique_code_equal_to(&gb, 0));
        assert!(unique_code_equal_to(&gb, 0x1234_5678));
        assert!(!unique_code_equal_to(&gb, 0x1234_5679));
    }

    #[test]
    fn version_gate_three_branches() {
        // 1) undefined version + target != 1000 → pass
        let gb = GameBaseData::new(1, 0);
        assert!(check_version(&gb, 5, None));
        // target 1000 is the historical sentinel that branch 1 does not exempt.
        let gb = gb.with_allow_version(2000);
        assert!(!check_version(&gb, 1000, None));
        assert!(check_version(&gb, 5, None));

        // defined via explicit flag even though version == 0
        let gb = GameBaseData::new(1, 0)
            .with_version_defined(Some(true))
            .with_allow_version(10);
        assert!(!check_version(&gb, 5, None));
        assert!(check_version(&gb, 0, None));
        assert!(check_version(&gb, 10, None));

        // 2) allow_version <= target → pass regardless of version
        let gb = GameBaseData::new(1, 3).with_allow_version(2);
        assert!(check_version(&gb, 2, Some(true)));
        assert!(check_version(&gb, 5, Some(true)));
        assert!(!check_version(&gb, 1, Some(true)));

        // 3) exact version match
        let gb = GameBaseData::new(1, 3).with_allow_version(2);
        assert!(check_version(&gb, 3, Some(true)));

        // default allow_version = -1 makes branch 2 always true for non-negative targets
        let gb = GameBaseData::new(1, 3);
        assert!(check_version(&gb, 2, Some(true)));
        assert!(check_version(&gb, 3, Some(true)));
    }
}
