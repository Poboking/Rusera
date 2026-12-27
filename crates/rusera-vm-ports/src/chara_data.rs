//! 角色显示数据契约条目（PRINT_ABL/TALENT/MARK/EXP/PALAM 的结构化投影载荷）。
//!
//! 分层依据（L35-P3-5）：`CharaStatEntry` / `CharaPalamEntry` 同时出现在 exec 端口
//! `CharaDisplayPort::{publish_stat,publish_palam}`、session 适配器和 host
//! `CharaDisplayStore` 的发布接口上。把数据契约放在最低公共端口层 `rusera-vm-ports`，
//! exec 的端口 trait 只依赖 ports；host `chara_display` 仅 `pub use` 保旧公共路径
//! `rusera_vm_host::{CharaStatEntry, CharaPalamEntry}` 与 `rusera_vm_host::chara_display::*`
//! 完全不变，同时避免 exec → host 的契约类型耦合。
//!
//! 定义与原 host 版逐字段/逐派生一致（字段顺序、名称、类型、文档语义不变）：
//! - [`CharaStatEntry`]：一条 ABL/TALENT/MARK/EXP 数值显示条目；
//! - [`CharaPalamEntry`]：一条 PALAM 进度条显示行。
//!
//! 类别枚举 [`crate::CharaDataKind`] 的定义仍在 [`crate::chara_kind`]（唯一权威），
//! host 与 present 仅 re-export。

/// 一条角色数值显示条目（渲染层可据此做名字/数值分色）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharaStatEntry {
    pub name: String,
    pub value: i64,
    /// exec 核产出的该条目最终显示片段（如 `力LV10 `）。
    pub display: String,
}

/// 一条 PALAM 进度条显示行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharaPalamEntry {
    pub name: String,
    /// 已渲染的 10 格进度条（含方括号，如 `[-----.....]`）。
    pub bar: String,
    /// 右对齐宽 6 的数值文本。
    pub value_text: String,
}

#[cfg(test)]
mod tests {
    use super::{CharaPalamEntry, CharaStatEntry};

    #[test]
    fn entries_keep_fields_derives_and_semantics() {
        let stat = CharaStatEntry {
            name: "力".into(),
            value: 10,
            display: "力LV10 ".into(),
        };
        let stat2 = stat.clone();
        assert_eq!(stat, stat2);
        assert_ne!(
            stat,
            CharaStatEntry {
                value: -10,
                ..stat.clone()
            }
        );
        assert_eq!(
            format!("{:?}", stat),
            "CharaStatEntry { name: \"力\", value: 10, display: \"力LV10 \" }"
        );

        let palam = CharaPalamEntry {
            name: "体力".into(),
            bar: "[-----.....]".into(),
            value_text: "     5".into(),
        };
        let palam2 = palam.clone();
        assert_eq!(palam, palam2);
        assert_eq!(
            format!("{:?}", palam),
            "CharaPalamEntry { name: \"体力\", bar: \"[-----.....]\", value_text: \"     5\" }"
        );
    }
}
