//! 屏帧重载判定纯核（W28-L5r5 任务④）。
//!
//! [`crate::identity::ScreenKeyBuilder::build`] 已把一屏行投影成结构/内容指纹；本模块在其
//! 之上补**重载决策**：比较上一帧与新帧的 [`ScreenKey`]，给出「是否需要重建屏帧」的最小分类。
//! 纯函数、无时钟/IO/静态全局，宿主（present/desktop，本 lane 禁改）把两帧 key 喂入即可。
//!
//! 语义说明：`ScreenIdentity.kt` 只定义指纹构建（`ScreenIdentity.kt:190-327`），生产帧重载的
//! 防抖/可见性/动画策略在宿主壳层；本判定是 Rust 侧自包含的**键差分类核**，不声称与某段
//! Kotlin 重载策略逐行同形（TODO(verify)：与 present/desktop 实际 reload 触发条件对拍后
//! 再收敛 reason 粒度）。

use crate::identity::ScreenKey;

/// 帧重载原因（按判定优先级排序；`reload=false` 仅 [`FrameReloadReason::Unchanged`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameReloadReason {
    /// 无历史帧（首帧必建）。
    Initial,
    /// 函数键变化（切屏/切功能）。
    FunctionChanged,
    /// 结构指纹变化（行形状/控件布局变化，需重建视图树）。
    StructureChanged,
    /// 仅内容指纹变化（同结构，刷新文本/控件值即可）。
    ContentChanged,
    /// 强制重载（宿主显式 invalidate）。
    Forced,
    /// 结构与内容均未变（不重载）。
    Unchanged,
}

impl FrameReloadReason {
    pub fn reload(self) -> bool {
        !matches!(self, FrameReloadReason::Unchanged)
    }
}

/// 重载决策结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameReloadDecision {
    pub reload: bool,
    pub reason: FrameReloadReason,
}

/// 比较上一帧 `prev` 与新帧 `next`，`force=true` 时无条件重载。
///
/// 判定顺序：强制 → 首帧 → 函数键 → 结构指纹 → 内容指纹 → 未变。
pub fn decide_frame_reload(
    prev: Option<&ScreenKey>,
    next: &ScreenKey,
    force: bool,
) -> FrameReloadDecision {
    let reason = if force {
        FrameReloadReason::Forced
    } else {
        match prev {
            None => FrameReloadReason::Initial,
            Some(prev) if prev.function != next.function => FrameReloadReason::FunctionChanged,
            Some(prev) if prev.shape_hash != next.shape_hash => FrameReloadReason::StructureChanged,
            Some(prev) if prev.content_hash != next.content_hash => FrameReloadReason::ContentChanged,
            Some(_) => FrameReloadReason::Unchanged,
        }
    };
    FrameReloadDecision { reload: reason.reload(), reason }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ScreenKeyBuilder;
    use std::collections::HashSet;

    fn key(function: &str, texts: &[&str]) -> ScreenKey {
        let owned: Vec<String> = texts.iter().map(|s| s.to_string()).collect();
        ScreenKeyBuilder::build_texts(function, &owned, &HashSet::new())
    }

    #[test]
    fn initial_force_and_function_change() {
        let next = key("SHOP", &["体力: 1"]);
        assert_eq!(decide_frame_reload(None, &next, false).reason, FrameReloadReason::Initial);
        assert!(decide_frame_reload(None, &next, false).reload);
        assert_eq!(decide_frame_reload(Some(&next), &next, true).reason, FrameReloadReason::Forced);

        let other = key("BATTLE", &["体力: 1"]);
        assert_eq!(
            decide_frame_reload(Some(&next), &other, false).reason,
            FrameReloadReason::FunctionChanged
        );
    }

    #[test]
    fn structure_content_and_unchanged() {
        let a = key("SHOP", &["体力: 1", "────"]);
        // 同结构、数值被归一化 → 内容指纹也稳定（ScreenIdentity 掩码口径）→ Unchanged。
        let a2 = key("SHOP", &["体力: 2", "────"]);
        assert_eq!(decide_frame_reload(Some(&a), &a2, false).reason, FrameReloadReason::Unchanged);

        // 改标签文本（未掩码）→ 结构同、内容变。
        let b = key("SHOP", &["气力: 1", "────"]);
        assert_eq!(decide_frame_reload(Some(&a), &b, false).reason, FrameReloadReason::ContentChanged);

        // 加一行分隔线 → 行形状序列变化 → 结构变。
        let c = key("SHOP", &["体力: 1", "────", "────"]);
        assert_eq!(
            decide_frame_reload(Some(&a), &c, false).reason,
            FrameReloadReason::StructureChanged
        );
    }
}
