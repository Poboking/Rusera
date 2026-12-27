//! 角色显示数据家族（`PRINT_ABL/TALENT/MARK/EXP/PALAM`）的**全仓唯一语义枚举**。
//!
//! 分层依据：该五族分类同时被 host（`CharaDisplayStore` 键/快照）、exec 端口
//! （`publish_chara_stat`）与呈现侧（`rusera-present` 面板标题/布局、desktop 适配）
//! 消费。把权威定义放在最低公共端口层 `rusera-vm-ports`，host 与 present 只做
//! re-export（present 保留 `CharaPanelFamily` 别名），避免两份枚举漂移，也避免
//! present ↔ host 相互依赖。
//!
//! 变体顺序/语义/派生与原 host `CharaDataKind`、present `CharaPanelFamily` 完全一致；
//! `Default` 仍为 [`CharaDataKind::Abl`]（`CharaDisplaySnapshot::default().kind` 语义不变）。

/// `PRINT_ABL/TALENT/MARK/EXP/PALAM` 五族显示数据类别。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CharaDataKind {
    /// PRINT_ABL：名字 + "LV" + 值 + 空格。
    #[default]
    Abl,
    /// PRINT_TALENT：`[名字]`。
    Talent,
    /// PRINT_MARK：同 ABL 形态。
    Mark,
    /// PRINT_EXP：名字 + 值 + 空格（无 LV）。
    Exp,
    /// PRINT_PALAM：名字 + 进度条 + 右对齐数值。
    Palam,
}

impl CharaDataKind {
    /// 五族规范顺序（host 快照家族 / present 标题表 / 测试穷举的唯一顺序）。
    pub const ALL: [Self; 5] = [Self::Abl, Self::Talent, Self::Mark, Self::Exp, Self::Palam];

    /// 族名缺省标题（宿主/面板未显式给标题时的可读回落）。
    ///
    /// 该行为原在 `rusera-present::CharaPanelFamily::default_title`（其枚举现为本类型的
    /// re-export 别名，固有方法随类型归位到定义 crate）；文案保持原样：
    /// 能力 / 才能 / 刻印 / 经验 / 参数。
    pub fn default_title(self) -> &'static str {
        match self {
            Self::Abl => "能力",
            Self::Talent => "才能",
            Self::Mark => "刻印",
            Self::Exp => "经验",
            Self::Palam => "参数",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CharaDataKind;

    #[test]
    fn all_variants_default_and_titles_are_stable() {
        assert_eq!(CharaDataKind::default(), CharaDataKind::Abl);
        assert_eq!(
            CharaDataKind::ALL,
            [
                CharaDataKind::Abl,
                CharaDataKind::Talent,
                CharaDataKind::Mark,
                CharaDataKind::Exp,
                CharaDataKind::Palam,
            ]
        );
        let expected = ["能力", "才能", "刻印", "经验", "参数"];
        for (kind, title) in CharaDataKind::ALL.into_iter().zip(expected) {
            assert_eq!(kind.default_title(), title, "{kind:?}");
        }
        // 所有变体互异（Hash/Eq 可用且不串族）。
        let set: std::collections::HashSet<CharaDataKind> =
            CharaDataKind::ALL.into_iter().collect();
        assert_eq!(set.len(), 5);
    }
}
