//! 设置错误/诊断的宿主 UI 文案渲染（L19-P3-7）。
//!
//! `rusera-vm-config` 只产出 `reason/detail/key/requested/effective` 等结构化事实；
//! 本模块是独立的兼容文案边界：
//! - [`SettingsUiLanguage`] 三语独立渲染，供 Rust 桌面壳、测试或其他宿主使用；
//! - `Ja` 的拒绝明细逐字保持旧 `SettingsSession` / FFI v1 `message` 槽的原文，Android 现有
//!   `SettingsStrings.rejectReason/rejectDetail` 可按原方式把原因码与明细映射为三语；
//! - [`localize_settings_diagnostics`] 把诊断首条告警键渲染回旧 wire 的字符串字段。
//!
//! 内核 crate 不含此表；新增语言/措辞只改这一层。

use rusera_vm_config::effective::{
    FONT_SIZE_FLOOR, MAX_LOG_FLOOR, SAVE_DATA_NOS_CEILING, SAVE_DATA_NOS_FLOOR,
};
use rusera_vm_config::item::LangKey;
use rusera_vm_config::key::ConfigKey;
use rusera_vm_config::settings::SettingsLoadDiagnostics;
use rusera_vm_config::settings_model::{
    SettingsRejectDetail, SettingsSetResult, SettingsTextIssue,
};

/// Rust 宿主/兼容边界使用的界面语言；与 Android `SettingsLanguage` 概念对齐，独立无依赖。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsUiLanguage {
    ZhCn,
    En,
    Ja,
}

/// 解析告警键的按语言渲染；`Ja` 保持旧 `LangKey.jpText` 原文（不是 FFI 设置明细方言）。
pub fn lang_key_text(key: LangKey, language: SettingsUiLanguage) -> &'static str {
    match (key, language) {
        (LangKey::NotExistColorSpecifier, SettingsUiLanguage::Ja) => "色指定子が存在しません",
        (LangKey::NotExistColorSpecifier, SettingsUiLanguage::ZhCn) => "颜色说明符不存在",
        (LangKey::NotExistColorSpecifier, SettingsUiLanguage::En) => {
            "The color specifier does not exist."
        }
        (LangKey::ContainsNonNumericCharacters, SettingsUiLanguage::Ja) => {
            "数値以外の文字が含まれています"
        }
        (LangKey::ContainsNonNumericCharacters, SettingsUiLanguage::ZhCn) => {
            "包含非数字字符"
        }
        (LangKey::ContainsNonNumericCharacters, SettingsUiLanguage::En) => {
            "The value contains non-numeric characters."
        }
        (LangKey::InvalidSpecification, SettingsUiLanguage::Ja) => "指定子が不正です",
        (LangKey::InvalidSpecification, SettingsUiLanguage::ZhCn) => "指定的值无效",
        (LangKey::InvalidSpecification, SettingsUiLanguage::En) => {
            "The specified value is invalid."
        }
    }
}

fn invalid_text_text(issue: SettingsTextIssue, language: SettingsUiLanguage) -> &'static str {
    match (issue, language) {
        (SettingsTextIssue::InvalidSpecification, SettingsUiLanguage::Ja) => "不正な指定です",
        (SettingsTextIssue::InvalidSpecification, SettingsUiLanguage::ZhCn) => "指定的值无效",
        (SettingsTextIssue::InvalidSpecification, SettingsUiLanguage::En) => {
            "The value is not valid for this setting."
        }
        (SettingsTextIssue::NonNumeric, SettingsUiLanguage::Ja) => {
            "数字でない文字が含まれています"
        }
        (SettingsTextIssue::NonNumeric, SettingsUiLanguage::ZhCn) => "包含非数字字符",
        (SettingsTextIssue::NonNumeric, SettingsUiLanguage::En) => {
            "The value contains non-numeric characters."
        }
        (SettingsTextIssue::InvalidColorSpecifier, SettingsUiLanguage::Ja) => {
            "値をColor指定子として認識できません"
        }
        (SettingsTextIssue::InvalidColorSpecifier, SettingsUiLanguage::ZhCn) => {
            "无法将值识别为颜色说明符"
        }
        (SettingsTextIssue::InvalidColorSpecifier, SettingsUiLanguage::En) => {
            "The value is not a recognized color specifier."
        }
        // 兼容旧 SettingsSession / Android rejectDetail 的原文；新语言正常翻译。
        (SettingsTextIssue::ContainsNewline, SettingsUiLanguage::Ja) => {
            "配置值不能包含换行符"
        }
        (SettingsTextIssue::ContainsNewline, SettingsUiLanguage::ZhCn) => {
            "配置值不能包含换行符"
        }
        (SettingsTextIssue::ContainsNewline, SettingsUiLanguage::En) => {
            "The value cannot contain line breaks."
        }
        (SettingsTextIssue::Unclassified, SettingsUiLanguage::Ja) => "不正な指定です",
        (SettingsTextIssue::Unclassified, SettingsUiLanguage::ZhCn) => "指定的值无效",
        (SettingsTextIssue::Unclassified, SettingsUiLanguage::En) => {
            "The value is invalid."
        }
    }
}

/// 结构化拒绝明细 → 指定语言文案。`Ja` 与旧 FFI `message` 明细逐字相同以兼容 Android。
pub fn reject_detail_text(detail: &SettingsRejectDetail, language: SettingsUiLanguage) -> String {
    match detail {
        SettingsRejectDetail::UnknownId => match language {
            SettingsUiLanguage::Ja => "設定項目が見つかりません",
            SettingsUiLanguage::ZhCn => "找不到设置项",
            SettingsUiLanguage::En => "Setting not found.",
        }
        .to_string(),
        SettingsRejectDetail::ReadOnlyGroup => match language {
            SettingsUiLanguage::Ja => {
                "この設定はemuera.configに保存できません（読み取り専用グループ）"
            }
            SettingsUiLanguage::ZhCn => "此设置仅可读取，不能保存到 emuera.config。",
            SettingsUiLanguage::En => {
                "This setting is read-only and cannot be saved to emuera.config."
            }
        }
        .to_string(),
        SettingsRejectDetail::Fixed { .. } => match language {
            SettingsUiLanguage::Ja => "この項目は固定されているため変更できません",
            SettingsUiLanguage::ZhCn => "此设置已被固定，无法更改。",
            SettingsUiLanguage::En => "This setting is fixed and cannot be changed.",
        }
        .to_string(),
        SettingsRejectDetail::TypeMismatch { .. } => match language {
            SettingsUiLanguage::Ja => "設定項目の型が一致しません",
            SettingsUiLanguage::ZhCn => "设置项类型不匹配。",
            SettingsUiLanguage::En => "The value type does not match this setting.",
        }
        .to_string(),
        SettingsRejectDetail::InvalidText { issue } => invalid_text_text(*issue, language).to_string(),
        SettingsRejectDetail::EmptyText => match language {
            SettingsUiLanguage::Ja => "空の値は設定できません",
            SettingsUiLanguage::ZhCn => "不能设置为空值。",
            SettingsUiLanguage::En => "The value cannot be empty.",
        }
        .to_string(),
        SettingsRejectDetail::OutOfRange {
            key,
            requested,
            min,
            max,
        } => match language {
            SettingsUiLanguage::Ja => {
                if *key == Some(ConfigKey::FontSize) && *requested < i64::from(FONT_SIZE_FLOOR) {
                    return "フォントサイズが小さすぎます(8が下限)".to_string();
                }
                if *key == Some(ConfigKey::SaveDataNos) && *requested < i64::from(SAVE_DATA_NOS_FLOOR) {
                    return "表示するセーブデータ数が少なすぎます(20が下限)".to_string();
                }
                if *key == Some(ConfigKey::SaveDataNos) && *requested > i64::from(SAVE_DATA_NOS_CEILING) {
                    return "表示するセーブデータ数が多すぎます(80が上限)".to_string();
                }
                if *key == Some(ConfigKey::MaxLog) && *requested < i64::from(MAX_LOG_FLOOR) {
                    return "ログ表示行数が少なすぎます(500が下限)".to_string();
                }
                format!("設定値が範囲外です({min}..{max})")
            }
            SettingsUiLanguage::ZhCn => {
                if *key == Some(ConfigKey::FontSize) && *requested < i64::from(FONT_SIZE_FLOOR) {
                    return "字体大小过小（下限为 8）。".to_string();
                }
                if *key == Some(ConfigKey::SaveDataNos) && *requested < i64::from(SAVE_DATA_NOS_FLOOR) {
                    return "显示存档数过少（下限为 20）。".to_string();
                }
                if *key == Some(ConfigKey::SaveDataNos) && *requested > i64::from(SAVE_DATA_NOS_CEILING) {
                    return "显示存档数过多（上限为 80）。".to_string();
                }
                if *key == Some(ConfigKey::MaxLog) && *requested < i64::from(MAX_LOG_FLOOR) {
                    return "日志显示行数过少（下限为 500）。".to_string();
                }
                format!("设置值超出范围（{min}..{max}）。")
            }
            SettingsUiLanguage::En => {
                if *key == Some(ConfigKey::FontSize) && *requested < i64::from(FONT_SIZE_FLOOR) {
                    return "Font size is too small (minimum is 8).".to_string();
                }
                if *key == Some(ConfigKey::SaveDataNos) && *requested < i64::from(SAVE_DATA_NOS_FLOOR) {
                    return "Too few save slots are displayed (minimum is 20).".to_string();
                }
                if *key == Some(ConfigKey::SaveDataNos) && *requested > i64::from(SAVE_DATA_NOS_CEILING) {
                    return "Too many save slots are displayed (maximum is 80).".to_string();
                }
                if *key == Some(ConfigKey::MaxLog) && *requested < i64::from(MAX_LOG_FLOOR) {
                    return "Too few log lines are displayed (minimum is 500).".to_string();
                }
                format!("The setting value is out of range ({min}..{max}).")
            }
        },
    }
}

/// 仅 Rejected 返回明细文案；Applied 返回 `None`。FFI 以 `Ja` 调用保持旧 v1 wire 语料。
pub fn rejected_detail_text(
    result: &SettingsSetResult,
    language: SettingsUiLanguage,
) -> Option<String> {
    match result {
        SettingsSetResult::Rejected { detail, .. } => Some(reject_detail_text(detail, language)),
        SettingsSetResult::Applied { .. } => None,
    }
}

/// 把结构化首条告警键渲染进 wire 兼容字符串字段（不改变强类型键）。
pub fn localize_settings_diagnostics(
    diagnostics: &mut SettingsLoadDiagnostics,
    language: SettingsUiLanguage,
) {
    if let Some(key) = diagnostics.first_warning_key {
        diagnostics.first_warning = lang_key_text(key, language).to_string();
    }
}
