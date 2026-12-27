//! Methods 注册纯数据：Audio / CharaFile / Save / DebugMisc 四组的名字 + 返回类型 + 参数区间。
//!
//! 来源：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/fn/` 各 `registerXxxMethods` 里的
//! `BuiltinMethod("NAME", returnType, minArgs, maxArgs)` 声明（行号见每条注释）。
//! 本模块**只存注册元数据**，不含求值闭包；真正的注册闭包须改 `rusera-vm-builtins`/`exec`
//! （本 lane 禁改），由 l2 接线时按 [`MethodSignature`] 做 arity/类型闸并挂求值核。
//!
//! 口径：`min_args`/`max_args` 与 Kotlin 注册实参一致（`BuiltinMethod` 第 3、4 参）；
//! 可选参（如 `GETSOUNDORBGMINFO` 第 2 参、`OUTPUTLOG` 第 2 参）体现在区间上界。
//! `evalRef`/`omitStart` 等注册行为标志不进本表（属注册器配置，非函数签名）。

/// 注册返回类型（Kotlin `OperandType.INT` / `STR`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MethodReturn {
    Int,
    Str,
}

/// 一条方法注册签名（纯数据，无闭包）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodSignature {
    pub name: &'static str,
    pub returns: MethodReturn,
    pub min_args: u8,
    pub max_args: u8,
}

impl MethodSignature {
    /// 实参个数是否落在注册区间（含端点）。
    pub fn arity_matches(self, argc: usize) -> bool {
        argc >= self.min_args as usize && argc <= self.max_args as usize
    }
}

/// 四组方法归属（对应 Kotlin 四个 `registerXxxMethods`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MethodGroup {
    Audio,
    CharaFile,
    Save,
    DebugMisc,
}

impl MethodGroup {
    pub fn token(self) -> &'static str {
        match self {
            MethodGroup::Audio => "AUDIO",
            MethodGroup::CharaFile => "CHARAFILE",
            MethodGroup::Save => "SAVE",
            MethodGroup::DebugMisc => "DEBUGMISC",
        }
    }
}

/// AudioMethods.kt:132-134（`registerAudioMethods`）。
pub const AUDIO_METHODS: &[MethodSignature] = &[
    MethodSignature { name: "GETSOUNDORBGMINFO", returns: MethodReturn::Int, min_args: 1, max_args: 2 },
    MethodSignature { name: "SOUNDCONTROL", returns: MethodReturn::Int, min_args: 2, max_args: 4 },
    MethodSignature { name: "BGMCONTROL", returns: MethodReturn::Int, min_args: 1, max_args: 3 },
];

/// CharaFileMethods.kt:79,111（`registerCharaFileMethods`）。
pub const CHARA_FILE_METHODS: &[MethodSignature] = &[
    MethodSignature { name: "FIND_CHARADATA", returns: MethodReturn::Int, min_args: 0, max_args: 1 },
    MethodSignature { name: "CHKCHARADATA", returns: MethodReturn::Int, min_args: 1, max_args: 1 },
];

/// SaveMethods.kt:46,101（`registerSaveMethods`；SAVEDATA/LOADDATA 等在文件系统接线侧注册）。
pub const SAVE_METHODS: &[MethodSignature] = &[
    MethodSignature { name: "CHKDATA", returns: MethodReturn::Int, min_args: 1, max_args: 1 },
    MethodSignature { name: "SAVENOS", returns: MethodReturn::Int, min_args: 0, max_args: 0 },
];

/// DebugMiscMethods.kt:80,84,92,106,124,141,149（`registerDebugMiscMethods`）。
pub const DEBUG_MISC_METHODS: &[MethodSignature] = &[
    MethodSignature { name: "GETTEXTBOX", returns: MethodReturn::Str, min_args: 0, max_args: 0 },
    MethodSignature { name: "SETTEXTBOX", returns: MethodReturn::Int, min_args: 1, max_args: 1 },
    MethodSignature { name: "MOVETEXTBOX", returns: MethodReturn::Int, min_args: 3, max_args: 3 },
    MethodSignature { name: "RESUMETEXTBOX", returns: MethodReturn::Int, min_args: 3, max_args: 3 },
    MethodSignature { name: "OUTPUTLOG", returns: MethodReturn::Int, min_args: 0, max_args: 2 },
    MethodSignature { name: "GETLINESTR", returns: MethodReturn::Str, min_args: 1, max_args: 1 },
    MethodSignature { name: "BITMAP_CACHE_ENABLE", returns: MethodReturn::Int, min_args: 1, max_args: 1 },
];

/// 取某组的全部签名。
pub fn group_methods(group: MethodGroup) -> &'static [MethodSignature] {
    match group {
        MethodGroup::Audio => AUDIO_METHODS,
        MethodGroup::CharaFile => CHARA_FILE_METHODS,
        MethodGroup::Save => SAVE_METHODS,
        MethodGroup::DebugMisc => DEBUG_MISC_METHODS,
    }
}

/// 在指定组内按名字（大小写敏感，与注册名一致）查签名。
pub fn find_method(group: MethodGroup, name: &str) -> Option<&'static MethodSignature> {
    group_methods(group).iter().find(|m| m.name == name)
}

/// 跨四组按名字查（注册器全局查重时用）。
pub fn find_method_any(name: &str) -> Option<(MethodGroup, &'static MethodSignature)> {
    [MethodGroup::Audio, MethodGroup::CharaFile, MethodGroup::Save, MethodGroup::DebugMisc]
        .into_iter()
        .find_map(|g| find_method(g, name).map(|m| (g, m)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_consistent_and_arity_gate() {
        for group in [
            MethodGroup::Audio,
            MethodGroup::CharaFile,
            MethodGroup::Save,
            MethodGroup::DebugMisc,
        ] {
            let methods = group_methods(group);
            assert!(!methods.is_empty(), "{group:?} 不应为空");
            let mut names = Vec::new();
            for m in methods {
                assert!(m.min_args <= m.max_args, "{} 参数区间倒置", m.name);
                assert!(names.is_empty() || !names.contains(&m.name), "{} 组内重名", m.name);
                names.push(m.name);
            }
        }
        // 关键 arity 口径。
        assert!(find_method(MethodGroup::Audio, "SOUNDCONTROL").unwrap().arity_matches(2));
        assert!(find_method(MethodGroup::Audio, "SOUNDCONTROL").unwrap().arity_matches(4));
        assert!(!find_method(MethodGroup::Audio, "SOUNDCONTROL").unwrap().arity_matches(1));
        assert!(find_method(MethodGroup::DebugMisc, "GETTEXTBOX").unwrap().arity_matches(0));
        assert!(!find_method(MethodGroup::DebugMisc, "GETTEXTBOX").unwrap().arity_matches(1));
        // 跨组查找与未知名。
        assert_eq!(find_method_any("CHKDATA").map(|(g, _)| g), Some(MethodGroup::Save));
        assert!(find_method_any("NOT_A_METHOD").is_none());
    }
}
