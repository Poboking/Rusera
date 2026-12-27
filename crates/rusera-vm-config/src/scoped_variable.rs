//! `config/ScopedVariableSwitch.kt`（`UseScopedVariableInstruction` 取值裁决）。
//!
//! 裁决表（顺序即优先级）：
//! 1. setting.json 显式声明该键 → 按文件值（true/false 都尊重）；
//! 2. 缺键 + 产物含 VARI/VARS → 代填启用并留痕（语料作者表态开，Android 出包链不随 setting.json）；
//! 3. 缺键 + 产物零 VARI/VARS → 关闭（= 原版缺省 false，值不可观测）。
//!
//! Kotlin 侧耦合 `JsonSetting` 与 `Program.scanStatementHeaders`；本模块把裁决核心与
//! 语料探测谓词抽成纯函数/纯数据，宿主装载相位把 `JsonSetting` 读数与扫描结果喂进来即可。
//! 锚：`core-vm/.../core/config/ScopedVariableSwitch.kt:88`（resolve）、`:21`（指令名谓词）。

/// 取值来源标记：`setting.json` 有该键。
pub const SOURCE_SETTING_JSON: &str = "setting.json";
/// 取值来源标记：`setting.json` 无该键但语料用到 ⇒ 代填开启（留痕）。
pub const SOURCE_CORPUS: &str = "corpus";
/// 取值来源标记：既无该键、语料也不用 ⇒ 原版缺省 false。
pub const SOURCE_DEFAULT: &str = "default";

/// 语料侧 VARI/VARS 使用情况（`ScopedVariableCorpusProbe.Usage` 的纯数据对应）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedUsage {
    /// 命中条数（一趟扫完，不早退）。
    pub count: u32,
    /// 首条命中的源行号（记录头里的源行；产物不带文件名）。
    pub first_line: u32,
    /// 首条命中的指令名（大小写按产物原样）。
    pub first_name: String,
}

impl ScopedUsage {
    /// 留痕文案短描述：`VARI/VARS 共 42 处，首见第 42 行`。
    pub fn summary(&self) -> String {
        let names = match self.first_name.as_str() {
            "VARI" | "VARS" => "VARI/VARS".to_string(),
            other => format!("{other}/VARI/VARS"),
        };
        format!("{names} 共 {} 处，首见第 {} 行", self.count, self.first_line)
    }
}

/// 裁决结果（`ScopedVariableSwitch.Resolution`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedResolution {
    /// 真正进 `SemConfig.useScopedVariableInstruction` 的值。
    pub enabled: bool,
    /// 取值来源（`setting.json` / `corpus` / `default`），进留痕用。
    pub source: &'static str,
    /// 需要宿主看得见的一条说明；不触发代填时为 `None`。
    pub notice: Option<String>,
}

/// 作用域变量声明指令名谓词（`VARI` / `VARS`，大小写不敏感）。
///
/// 只认这两条**指令**：`#DIMS VARS` 这类预处理行在产物里是 `__NULL__`，不会命中。
pub fn is_scoped_var_decl(name: &str) -> bool {
    name.eq_ignore_ascii_case("VARI") || name.eq_ignore_ascii_case("VARS")
}

/// `UseScopedVariableInstruction` 取值裁决（纯函数，顺序即优先级）。
///
/// - `declared`：setting.json 是否显式声明该键；
/// - `declared_value`：声明时的文件值（未声明时调用方传原版缺省 `false`）；
/// - `usage`：语料产物 VARI/VARS 扫描结果；`None` = 零命中。
pub fn resolve_scoped_variable(
    declared: bool,
    declared_value: bool,
    usage: Option<&ScopedUsage>,
) -> ScopedResolution {
    // ① 作者表态（真源）：写 true 就 true，写 false 就 false。
    if declared {
        return ScopedResolution {
            enabled: declared_value,
            source: SOURCE_SETTING_JSON,
            notice: None,
        };
    }
    // ② 缺键 + 产物确有 VARI/VARS：代填开启并留痕。
    if let Some(usage) = usage {
        return ScopedResolution {
            enabled: true,
            source: SOURCE_CORPUS,
            notice: Some(format!(
                "已按语料启用 UseScopedVariableInstruction（setting.json 未声明该键，{}）",
                usage.summary()
            )),
        };
    }
    // ③ 缺键 + 产物零 VARI/VARS：值不可观测，按原版缺省 false。
    ScopedResolution {
        enabled: declared_value,
        source: SOURCE_DEFAULT,
        notice: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage() -> ScopedUsage {
        ScopedUsage { count: 42, first_line: 42, first_name: "VARI".to_string() }
    }

    #[test]
    fn explicit_setting_wins_true_and_false() {
        let r = resolve_scoped_variable(true, true, Some(&usage()));
        assert_eq!(r.enabled, true);
        assert_eq!(r.source, SOURCE_SETTING_JSON);
        assert!(r.notice.is_none());

        let r = resolve_scoped_variable(true, false, Some(&usage()));
        assert_eq!(r.enabled, false);
        assert_eq!(r.source, SOURCE_SETTING_JSON);
    }

    #[test]
    fn missing_key_with_corpus_usage_enables_and_notices() {
        let r = resolve_scoped_variable(false, false, Some(&usage()));
        assert_eq!(r.enabled, true);
        assert_eq!(r.source, SOURCE_CORPUS);
        let notice = r.notice.expect("代填必须留痕");
        assert!(notice.contains("VARI/VARS 共 42 处，首见第 42 行"));
    }

    #[test]
    fn missing_key_without_usage_defaults_false() {
        let r = resolve_scoped_variable(false, false, None);
        assert_eq!(r.enabled, false);
        assert_eq!(r.source, SOURCE_DEFAULT);
        assert!(r.notice.is_none());
    }

    #[test]
    fn decl_predicate_case_insensitive() {
        assert!(is_scoped_var_decl("vari"));
        assert!(is_scoped_var_decl("VARS"));
        assert!(!is_scoped_var_decl("VARIANT"));
        assert!(!is_scoped_var_decl("__NULL__"));
    }
}

#[cfg(test)]
mod host_p4_summary_tests {
    use super::*;

    #[test]
    fn summary_uses_vari_vars_pair_without_duplicating_the_encountered_name() {
        for first in ["VARI", "VARS"] {
            let u = ScopedUsage { count: 7, first_line: 9, first_name: first.into() };
            assert_eq!(u.summary(), "VARI/VARS 共 7 处，首见第 9 行");
        }
        let other = ScopedUsage { count: 1, first_line: 2, first_name: "vari".into() };
        assert_eq!(other.summary(), "vari/VARI/VARS 共 1 处，首见第 2 行");
    }
}
