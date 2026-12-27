//! `ConfigKey`：全部 125 个配置键，声明序 = Kotlin `ConfigKey` 枚举 ordinal。
//!
//! 对应 Kotlin `core-vm/.../config/ConfigKey.kt`。`name()` 是 Kotlin 枚举名（也是
//! `emuera.config` 第一列可用的键名形态之一，大小写不敏感），`code()` 是写进
//! `emuera.config` 与旧 `ConfigData.cs` 的显式编号。
//!
//! 名称/编号表与 `tools/kernel-oracle/gen/config/config_keys.tsv` 逐行对齐（测试断言）；
//! TSV 由探针从 Kotlin 活枚举导出，不手抄。

/// 配置键。变体顺序必须与 Kotlin `ConfigKey` 声明顺序一致（ordinal 即下标）。
/// 变体名逐字保留 Kotlin 源名（`useLanguage` / `pbandDef` / `Ctrl_Z_Enabled`）：
/// 名称是 `emuera.config` 可识别的键名形态，大小写不敏感匹配，不可改驼峰。
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(usize)]
pub enum ConfigKey {
    IgnoreCase,
    UseRenameFile,
    UseReplaceFile,
    UseMouse,
    UseMenu,
    UseDebugCommand,
    AllowMultipleInstances,
    AutoSave,
    SizableWindow,
    TextDrawingMode,
    UseImageBuffer,
    WindowX,
    WindowY,
    MaxLog,
    PrintCPerLine,
    PrintCLength,
    FontName,
    FontSize,
    LineHeight,
    ForeColor,
    BackColor,
    FocusColor,
    LogColor,
    FPS,
    SkipFrame,
    InfiniteLoopAlertTime,
    DisplayWarningLevel,
    DisplayReport,
    ReduceArgumentOnLoad,
    IgnoreUncalledFunction,
    FunctionNotFoundWarning,
    FunctionNotCalledWarning,
    ChangeMasterNameIfDebug,
    LastKey,
    ButtonWrap,
    SearchSubdirectory,
    SortWithFilename,
    SetWindowPos,
    WindowPosX,
    WindowPosY,
    ScrollHeight,
    SaveDataNos,
    WarnBackCompatibility,
    AllowFunctionOverloading,
    WarnFunctionOverloading,
    WindowMaximixed,
    TextEditor,
    EditorType,
    EditorArgument,
    WarnNormalFunctionOverloading,
    CompatiErrorLine,
    CompatiCALLNAME,
    DebugShowWindow,
    DebugWindowTopMost,
    DebugWindowWidth,
    DebugWindowHeight,
    DebugSetWindowPos,
    DebugWindowPosX,
    DebugWindowPosY,
    UseSaveFolder,
    CompatiRAND,
    CompatiDRAWLINE,
    CompatiFunctionNoignoreCase,
    SystemAllowFullSpace,
    CompatiLinefeedAs1739,
    useLanguage,
    SystemSaveInBinary,
    CompatiFuncArgAutoConvert,
    CompatiFuncArgOptional,
    AllowLongInputByMouse,
    CompatiCallEvent,
    SystemIgnoreTripleSymbol,
    CompatiSPChara,
    TimesNotRigorousCalculation,
    SystemNoTarget,
    SystemIgnoreStringSet,
    UseLazyLoading,
    MoneyLabel,
    MoneyFirst,
    LoadLabel,
    MaxShopItem,
    DrawLineString,
    BarChar1,
    BarChar2,
    TitleMenuString0,
    TitleMenuString1,
    ComAbleDefault,
    StainDefault,
    TimeupLabel,
    ExpLvDef,
    PalamLvDef,
    pbandDef,
    RelationDef,
    UseKeyMacro,
    ForbidUpdateCheck,
    UseERD,
    VarsizeDimConfig,
    CheckDuplicateIdentifier,
    ReplaceContinuationBR,
    DisableBeforeErrorThrow,
    ValidExtension,
    ZipSaveData,
    RikaiEnabled,
    RikaiFilename,
    RikaiColorBack,
    RikaiColorText,
    RikaiUseSeparateBoxes,
    Ctrl_Z_Enabled,
    EnglishConfigOutput,
    EmueraLang,
    EmueraIcon,
    CBUseClipboard,
    CBIgnoreTags,
    CBReplaceTags,
    CBNewLinesOnly,
    CBClearBuffer,
    CBTriggerLeftClick,
    CBTriggerMiddleClick,
    CBTriggerDoubleLeftClick,
    CBTriggerAnyKeyWait,
    CBTriggerInputWait,
    CBMaxCB,
    CBBufferSize,
    CBScrollCount,
    CBMinTimer,
}

/// 全部配置键，按 ordinal 顺序。
pub const ALL_KEYS: [ConfigKey; 125] = [
    ConfigKey::IgnoreCase,
    ConfigKey::UseRenameFile,
    ConfigKey::UseReplaceFile,
    ConfigKey::UseMouse,
    ConfigKey::UseMenu,
    ConfigKey::UseDebugCommand,
    ConfigKey::AllowMultipleInstances,
    ConfigKey::AutoSave,
    ConfigKey::SizableWindow,
    ConfigKey::TextDrawingMode,
    ConfigKey::UseImageBuffer,
    ConfigKey::WindowX,
    ConfigKey::WindowY,
    ConfigKey::MaxLog,
    ConfigKey::PrintCPerLine,
    ConfigKey::PrintCLength,
    ConfigKey::FontName,
    ConfigKey::FontSize,
    ConfigKey::LineHeight,
    ConfigKey::ForeColor,
    ConfigKey::BackColor,
    ConfigKey::FocusColor,
    ConfigKey::LogColor,
    ConfigKey::FPS,
    ConfigKey::SkipFrame,
    ConfigKey::InfiniteLoopAlertTime,
    ConfigKey::DisplayWarningLevel,
    ConfigKey::DisplayReport,
    ConfigKey::ReduceArgumentOnLoad,
    ConfigKey::IgnoreUncalledFunction,
    ConfigKey::FunctionNotFoundWarning,
    ConfigKey::FunctionNotCalledWarning,
    ConfigKey::ChangeMasterNameIfDebug,
    ConfigKey::LastKey,
    ConfigKey::ButtonWrap,
    ConfigKey::SearchSubdirectory,
    ConfigKey::SortWithFilename,
    ConfigKey::SetWindowPos,
    ConfigKey::WindowPosX,
    ConfigKey::WindowPosY,
    ConfigKey::ScrollHeight,
    ConfigKey::SaveDataNos,
    ConfigKey::WarnBackCompatibility,
    ConfigKey::AllowFunctionOverloading,
    ConfigKey::WarnFunctionOverloading,
    ConfigKey::WindowMaximixed,
    ConfigKey::TextEditor,
    ConfigKey::EditorType,
    ConfigKey::EditorArgument,
    ConfigKey::WarnNormalFunctionOverloading,
    ConfigKey::CompatiErrorLine,
    ConfigKey::CompatiCALLNAME,
    ConfigKey::DebugShowWindow,
    ConfigKey::DebugWindowTopMost,
    ConfigKey::DebugWindowWidth,
    ConfigKey::DebugWindowHeight,
    ConfigKey::DebugSetWindowPos,
    ConfigKey::DebugWindowPosX,
    ConfigKey::DebugWindowPosY,
    ConfigKey::UseSaveFolder,
    ConfigKey::CompatiRAND,
    ConfigKey::CompatiDRAWLINE,
    ConfigKey::CompatiFunctionNoignoreCase,
    ConfigKey::SystemAllowFullSpace,
    ConfigKey::CompatiLinefeedAs1739,
    ConfigKey::useLanguage,
    ConfigKey::SystemSaveInBinary,
    ConfigKey::CompatiFuncArgAutoConvert,
    ConfigKey::CompatiFuncArgOptional,
    ConfigKey::AllowLongInputByMouse,
    ConfigKey::CompatiCallEvent,
    ConfigKey::SystemIgnoreTripleSymbol,
    ConfigKey::CompatiSPChara,
    ConfigKey::TimesNotRigorousCalculation,
    ConfigKey::SystemNoTarget,
    ConfigKey::SystemIgnoreStringSet,
    ConfigKey::UseLazyLoading,
    ConfigKey::MoneyLabel,
    ConfigKey::MoneyFirst,
    ConfigKey::LoadLabel,
    ConfigKey::MaxShopItem,
    ConfigKey::DrawLineString,
    ConfigKey::BarChar1,
    ConfigKey::BarChar2,
    ConfigKey::TitleMenuString0,
    ConfigKey::TitleMenuString1,
    ConfigKey::ComAbleDefault,
    ConfigKey::StainDefault,
    ConfigKey::TimeupLabel,
    ConfigKey::ExpLvDef,
    ConfigKey::PalamLvDef,
    ConfigKey::pbandDef,
    ConfigKey::RelationDef,
    ConfigKey::UseKeyMacro,
    ConfigKey::ForbidUpdateCheck,
    ConfigKey::UseERD,
    ConfigKey::VarsizeDimConfig,
    ConfigKey::CheckDuplicateIdentifier,
    ConfigKey::ReplaceContinuationBR,
    ConfigKey::DisableBeforeErrorThrow,
    ConfigKey::ValidExtension,
    ConfigKey::ZipSaveData,
    ConfigKey::RikaiEnabled,
    ConfigKey::RikaiFilename,
    ConfigKey::RikaiColorBack,
    ConfigKey::RikaiColorText,
    ConfigKey::RikaiUseSeparateBoxes,
    ConfigKey::Ctrl_Z_Enabled,
    ConfigKey::EnglishConfigOutput,
    ConfigKey::EmueraLang,
    ConfigKey::EmueraIcon,
    ConfigKey::CBUseClipboard,
    ConfigKey::CBIgnoreTags,
    ConfigKey::CBReplaceTags,
    ConfigKey::CBNewLinesOnly,
    ConfigKey::CBClearBuffer,
    ConfigKey::CBTriggerLeftClick,
    ConfigKey::CBTriggerMiddleClick,
    ConfigKey::CBTriggerDoubleLeftClick,
    ConfigKey::CBTriggerAnyKeyWait,
    ConfigKey::CBTriggerInputWait,
    ConfigKey::CBMaxCB,
    ConfigKey::CBBufferSize,
    ConfigKey::CBScrollCount,
    ConfigKey::CBMinTimer,
];

/// Kotlin 枚举名（ordinal 序）。
const KEY_NAMES: [&str; 125] = [
    "IgnoreCase",
    "UseRenameFile",
    "UseReplaceFile",
    "UseMouse",
    "UseMenu",
    "UseDebugCommand",
    "AllowMultipleInstances",
    "AutoSave",
    "SizableWindow",
    "TextDrawingMode",
    "UseImageBuffer",
    "WindowX",
    "WindowY",
    "MaxLog",
    "PrintCPerLine",
    "PrintCLength",
    "FontName",
    "FontSize",
    "LineHeight",
    "ForeColor",
    "BackColor",
    "FocusColor",
    "LogColor",
    "FPS",
    "SkipFrame",
    "InfiniteLoopAlertTime",
    "DisplayWarningLevel",
    "DisplayReport",
    "ReduceArgumentOnLoad",
    "IgnoreUncalledFunction",
    "FunctionNotFoundWarning",
    "FunctionNotCalledWarning",
    "ChangeMasterNameIfDebug",
    "LastKey",
    "ButtonWrap",
    "SearchSubdirectory",
    "SortWithFilename",
    "SetWindowPos",
    "WindowPosX",
    "WindowPosY",
    "ScrollHeight",
    "SaveDataNos",
    "WarnBackCompatibility",
    "AllowFunctionOverloading",
    "WarnFunctionOverloading",
    "WindowMaximixed",
    "TextEditor",
    "EditorType",
    "EditorArgument",
    "WarnNormalFunctionOverloading",
    "CompatiErrorLine",
    "CompatiCALLNAME",
    "DebugShowWindow",
    "DebugWindowTopMost",
    "DebugWindowWidth",
    "DebugWindowHeight",
    "DebugSetWindowPos",
    "DebugWindowPosX",
    "DebugWindowPosY",
    "UseSaveFolder",
    "CompatiRAND",
    "CompatiDRAWLINE",
    "CompatiFunctionNoignoreCase",
    "SystemAllowFullSpace",
    "CompatiLinefeedAs1739",
    "useLanguage",
    "SystemSaveInBinary",
    "CompatiFuncArgAutoConvert",
    "CompatiFuncArgOptional",
    "AllowLongInputByMouse",
    "CompatiCallEvent",
    "SystemIgnoreTripleSymbol",
    "CompatiSPChara",
    "TimesNotRigorousCalculation",
    "SystemNoTarget",
    "SystemIgnoreStringSet",
    "UseLazyLoading",
    "MoneyLabel",
    "MoneyFirst",
    "LoadLabel",
    "MaxShopItem",
    "DrawLineString",
    "BarChar1",
    "BarChar2",
    "TitleMenuString0",
    "TitleMenuString1",
    "ComAbleDefault",
    "StainDefault",
    "TimeupLabel",
    "ExpLvDef",
    "PalamLvDef",
    "pbandDef",
    "RelationDef",
    "UseKeyMacro",
    "ForbidUpdateCheck",
    "UseERD",
    "VarsizeDimConfig",
    "CheckDuplicateIdentifier",
    "ReplaceContinuationBR",
    "DisableBeforeErrorThrow",
    "ValidExtension",
    "ZipSaveData",
    "RikaiEnabled",
    "RikaiFilename",
    "RikaiColorBack",
    "RikaiColorText",
    "RikaiUseSeparateBoxes",
    "Ctrl_Z_Enabled",
    "EnglishConfigOutput",
    "EmueraLang",
    "EmueraIcon",
    "CBUseClipboard",
    "CBIgnoreTags",
    "CBReplaceTags",
    "CBNewLinesOnly",
    "CBClearBuffer",
    "CBTriggerLeftClick",
    "CBTriggerMiddleClick",
    "CBTriggerDoubleLeftClick",
    "CBTriggerAnyKeyWait",
    "CBTriggerInputWait",
    "CBMaxCB",
    "CBBufferSize",
    "CBScrollCount",
    "CBMinTimer",
];

/// 显式配置编号（`ConfigData.cs` / `emuera.config` 第一列的数字）。
pub const KEY_CODES: [i32; 125] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 30, 31, 32, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 99, 49,
    50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 73,
    74, 75, 76, 77, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114,
    115, 162, 163, 164, 165, 166, 167, 169, 200, 201, 250, 251, 252, 253, 254, 255, 256, 257, 258,
    259, 260, 261, 262, 263, 264, 265, 266, 267, 268, 269, 270, 271, 272,
];

impl ConfigKey {
    /// 全部键（ordinal 顺序）。
    pub const ALL: [ConfigKey; 125] = ALL_KEYS;

    /// Kotlin 枚举名。
    pub fn name(self) -> &'static str {
        KEY_NAMES[self as usize]
    }

    /// 显式配置编号。
    pub fn code(self) -> i32 {
        KEY_CODES[self as usize]
    }

    /// 声明序下标（= Kotlin ordinal）。
    pub fn ordinal(self) -> usize {
        self as usize
    }

    /// 按显式编号查找。
    pub fn from_code(code: i32) -> Option<ConfigKey> {
        KEY_CODES
            .iter()
            .position(|&c| c == code)
            .map(|i| ALL_KEYS[i])
    }

    /// 按 Kotlin 枚举名精确查找（大小写敏感）。
    pub fn from_name(name: &str) -> Option<ConfigKey> {
        KEY_NAMES
            .iter()
            .position(|&n| n == name)
            .map(|i| ALL_KEYS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS_TSV: &str = include_str!("../../../tools/kernel-oracle/gen/config/config_keys.tsv");

    #[test]
    fn key_table_matches_kotlin_export_row_by_row() {
        let rows: Vec<[&str; 3]> = KEYS_TSV
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let mut c = l.split('\t');
                [c.next().unwrap(), c.next().unwrap(), c.next().unwrap()]
            })
            .collect();
        assert_eq!(rows.len(), ALL_KEYS.len());
        for (row, key) in rows.iter().zip(ALL_KEYS.iter()) {
            assert_eq!(row[0].parse::<usize>().unwrap(), key.ordinal(), "ordinal {}", row[2]);
            assert_eq!(row[1].parse::<i32>().unwrap(), key.code(), "code {}", row[2]);
            assert_eq!(row[2], key.name(), "name at ordinal {}", row[0]);
        }
    }

    #[test]
    fn enum_order_matches_all_keys() {
        for (i, k) in ALL_KEYS.iter().enumerate() {
            assert_eq!(k.ordinal(), i);
            assert_eq!(ConfigKey::ALL[i], *k);
        }
    }

    #[test]
    fn from_code_and_name_round_trip() {
        for k in ALL_KEYS {
            assert_eq!(ConfigKey::from_code(k.code()), Some(k));
            assert_eq!(ConfigKey::from_name(k.name()), Some(k));
        }
        assert_eq!(ConfigKey::from_code(-1), None);
        assert_eq!(ConfigKey::from_code(273), None);
    }
}
