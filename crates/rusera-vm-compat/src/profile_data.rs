//! 引擎档案数据（源 `core/compat/EngineProfileData.kt`，生成文件的 Rust 镜像）。
//!
//! 六个函数/命令名集合机械抽取到 [`crate::sets`]；本模块手写家族分派、方言、
//! 关系关键字、目标档与语料身份表（`EngineProfileData.kt:1720-1836`）。
//! 全部为不可变静态数据 + 纯函数，无静态可变全局。

use crate::family::{
    EngineDialect, EngineFamily, NicknameKeywordPolicy, RelationMasternamePolicy,
    StringCompareDialect,
};
use crate::sets::{
    contains_command, contains_function, EM_EE_COMMANDS, EM_EE_FUNCTIONS, SNAKE_COMMANDS,
    SNAKE_FUNCTIONS, V24_COMMANDS, V24_FUNCTIONS,
};

/// 家族 → 函数名集合（`EngineProfileData.kt:1720-1724`）。
pub fn functions_of(family: EngineFamily) -> &'static [&'static str] {
    match family {
        EngineFamily::Snake4981 => SNAKE_FUNCTIONS,
        EngineFamily::EmEe1824V22 => EM_EE_FUNCTIONS,
        EngineFamily::V24_1824 => V24_FUNCTIONS,
    }
}

/// 家族 → 命令名集合（`EngineProfileData.kt:1726-1730`）。
pub fn commands_of(family: EngineFamily) -> &'static [&'static str] {
    match family {
        EngineFamily::Snake4981 => SNAKE_COMMANDS,
        EngineFamily::EmEe1824V22 => EM_EE_COMMANDS,
        EngineFamily::V24_1824 => V24_COMMANDS,
    }
}

/// 热路径成员判定：走 [`crate::sets`] 的一次性排序索引二分，O(log n)。
/// `functions_of` 仍保留声明序切片供导出/遍历，不应在逐指令查询里再调 `.contains`。
pub fn is_function(family: EngineFamily, name: &str) -> bool {
    contains_function(family, name)
}

/// 命令名热路径二分判定，语义同 [`is_function`]。
pub fn is_command(family: EngineFamily, name: &str) -> bool {
    contains_command(family, name)
}

/// 家族 → 三轴方言（`EngineProfileData.kt:1732-1748`）。
pub fn dialect_of(family: EngineFamily) -> EngineDialect {
    match family {
        EngineFamily::Snake4981 => EngineDialect {
            string_compare: StringCompareDialect::Fixed,
            nickname_keywords: NicknameKeywordPolicy::NameCallnameOnly,
            relation_mastername: RelationMasternamePolicy::Excluded,
        },
        EngineFamily::EmEe1824V22 => EngineDialect {
            string_compare: StringCompareDialect::Fixed,
            nickname_keywords: NicknameKeywordPolicy::NameCallnameOnly,
            relation_mastername: RelationMasternamePolicy::Included,
        },
        EngineFamily::V24_1824 => EngineDialect {
            string_compare: StringCompareDialect::LegacyBothLt,
            nickname_keywords: NicknameKeywordPolicy::WithNicknameMasterName,
            relation_mastername: RelationMasternamePolicy::Included,
        },
    }
}

/// `RELATION` 逆引表直接路由的关键字（`EngineProfileData.kt:1750-1754`）。
pub const RELATION_ROUTED_KEYWORDS: &[&str] = &["NAME", "CALLNAME", "RELATION"];

/// `RELATION` 逆引表按方言门控的关键字（`EngineProfileData.kt:1756-1759`）。
pub const RELATION_GATED_KEYWORDS: &[&str] = &["NICKNAME", "MASTERNAME"];

/// 一个可出包/可识别的引擎目标档（`EngineProfileData.kt:1821-1828`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetSpec {
    pub profile_id: &'static str,
    pub engine: &'static str,
    pub version: &'static str,
    pub family: EngineFamily,
    pub corpus_version_id: &'static str,
    pub full_statement_coverage: bool,
}

/// 目标档表（`EngineProfileData.kt:1761-1786`）。
pub const TARGETS: &[TargetSpec] = &[
    TargetSpec {
        profile_id: "snake_4981",
        engine: "snake",
        version: "4.981",
        family: EngineFamily::Snake4981,
        corpus_version_id: "V4_981",
        full_statement_coverage: true,
    },
    TargetSpec {
        profile_id: "em_ee_1824_v22",
        engine: "em_ee",
        version: "1824+v22+EMv18+EEv57",
        family: EngineFamily::EmEe1824V22,
        corpus_version_id: "V4_981",
        full_statement_coverage: false,
    },
    TargetSpec {
        profile_id: "v24_1824",
        engine: "v24",
        version: "1824+v24",
        family: EngineFamily::V24_1824,
        corpus_version_id: "V4_981",
        full_statement_coverage: false,
    },
];

/// 缺省目标档 id（`EngineProfileData.kt:1788`）。
pub const DEFAULT_TARGET_PROFILE_ID: &str = "snake_4981";

/// 语料身份：`marker_file` 相对语料根，`None` = 无认根标记（只认目录名）。
/// （`EngineProfileData.kt:1831-1836`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CorpusSpec {
    pub id: &'static str,
    pub root_dir: &'static str,
    pub marker_file: Option<&'static str>,
    pub retired: bool,
}

/// 语料身份表（`EngineProfileData.kt:1790-1815`）。
pub const CORPORA: &[CorpusSpec] = &[
    CorpusSpec {
        id: "V4_981",
        root_dir: "eraTW4.981-261116-EAGLOV3",
        marker_file: Some("ERB/DLC/AI对话补丁/对话调用.erb"),
        retired: false,
    },
    CorpusSpec {
        id: "V4_981_261111",
        root_dir: "eraTW4.981-261111-EAGLOV3",
        marker_file: Some("ERB/DLC/AI对话补丁/对话调用.erb"),
        retired: true,
    },
    CorpusSpec {
        id: "V4_981_261017",
        root_dir: "eraTW4.981-261017-EAGLOV3",
        marker_file: Some("ERB/DLC/AI对话补丁/对话调用.erb"),
        retired: true,
    },
    CorpusSpec {
        id: "V4_980",
        root_dir: "reference-editionrusera4.980",
        marker_file: None,
        retired: true,
    },
];

/// 按语料版本 id 取身份；未知 id 返回 `None`（调用方据此显式失败，不静默回落）。
/// （`EngineProfileData.kt:1790` 的 Map 查找）
pub fn corpus_spec(id: &str) -> Option<CorpusSpec> {
    CORPORA.iter().find(|c| c.id == id).copied()
}

/// 全部语料版本 id（用于错误文案列出可用键）。
pub fn corpus_keys() -> impl Iterator<Item = &'static str> {
    CORPORA.iter().map(|c| c.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_dispatch_and_dialect() {
        assert_eq!(functions_of(EngineFamily::Snake4981).len(), SNAKE_FUNCTIONS.len());
        assert_eq!(commands_of(EngineFamily::V24_1824).len(), V24_COMMANDS.len());
        // ABS 是函数；PRINTFORM 是命令（opcode 别名），落在 COMMANDS 集而非 FUNCTIONS。
        assert!(is_function(EngineFamily::Snake4981, "ABS"));
        assert!(is_command(EngineFamily::Snake4981, "PRINTFORM"));
        assert!(!is_function(EngineFamily::Snake4981, "PRINTFORM"));
        let snake = dialect_of(EngineFamily::Snake4981);
        assert_eq!(snake.string_compare, StringCompareDialect::Fixed);
        assert_eq!(snake.nickname_keywords, NicknameKeywordPolicy::NameCallnameOnly);
        assert_eq!(snake.relation_mastername, RelationMasternamePolicy::Excluded);
        let v24 = dialect_of(EngineFamily::V24_1824);
        assert_eq!(v24.string_compare, StringCompareDialect::LegacyBothLt);
        assert_eq!(v24.relation_mastername, RelationMasternamePolicy::Included);
    }

    #[test]
    fn binary_membership_matches_every_declaration_and_preserves_export_order() {
        let families = [
            (
                EngineFamily::Snake4981,
                SNAKE_FUNCTIONS,
                SNAKE_COMMANDS,
            ),
            (
                EngineFamily::EmEe1824V22,
                EM_EE_FUNCTIONS,
                EM_EE_COMMANDS,
            ),
            (
                EngineFamily::V24_1824,
                V24_FUNCTIONS,
                V24_COMMANDS,
            ),
        ];
        for (family, functions, commands) in families {
            assert_eq!(functions_of(family), functions);
            assert_eq!(commands_of(family), commands);
            for (index, name) in functions.iter().enumerate() {
                assert_eq!(functions_of(family)[index], *name);
                assert!(is_function(family, name), "{family:?}: {name}");
                assert!(!is_function(family, &format!("{name}_MISSING")));
            }
            for (index, name) in commands.iter().enumerate() {
                assert_eq!(commands_of(family)[index], *name);
                assert!(is_command(family, name), "{family:?}: {name}");
                assert!(!is_command(family, &format!("{name}_MISSING")));
            }
            assert!(!is_function(family, "abs"));
            assert!(!is_command(family, "printform"));
            assert!(!is_function(family, ""));
            assert!(!is_command(family, ""));
        }
        // Declaration order (not sorted-index order) remains the public export order.
        assert_eq!(functions_of(EngineFamily::Snake4981)[0], "ABS");
        assert_eq!(functions_of(EngineFamily::Snake4981).last().copied(), Some("XML_TOSTR"));
    }

    #[test]
    fn targets_and_corpora_table() {
        assert_eq!(TARGETS.len(), 3);
        assert_eq!(TARGETS[0].profile_id, DEFAULT_TARGET_PROFILE_ID);
        assert!(TARGETS[0].full_statement_coverage);
        assert!(!TARGETS[1].full_statement_coverage);
        let live = corpus_spec("V4_981").expect("live corpus");
        assert_eq!(live.root_dir, "eraTW4.981-261116-EAGLOV3");
        assert_eq!(live.marker_file, Some("ERB/DLC/AI对话补丁/对话调用.erb"));
        assert!(!live.retired);
        assert!(corpus_spec("V4_980").unwrap().marker_file.is_none());
        assert!(corpus_spec("NOPE").is_none());
        assert_eq!(corpus_keys().count(), 4);
    }
}
