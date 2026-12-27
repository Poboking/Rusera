//! Kotlin→Rust 移植：`mod/TurnPhaseClock.kt`（回合边界日级相位时钟）。
//!
//! 唯一游戏日权威仍是 `DAY`（`gInt1[0]`）；本类只从权威时间源推导日级相位，不读 `TIME`。
//! 相邻边界间 DAY 变化翻译成内建相位集合：首边界=日始；跨日=日终+日始；同日=动作点；
//! 回退（新局/读档）=只开日始。同一输入可重放（确定性）。
//! 锚：`core-vm/.../core/mod/TurnPhaseClock.kt:29`；相位常量原定义在 `patch/BuiltinPhases.kt`。

/// 内建相位名（与 Kotlin `BuiltinPhases` 字符串逐字一致）。
pub mod builtin_phases {
    /// 日始。
    pub const DAY_START: &str = "DAY_START";
    /// 日终。
    pub const DAY_END: &str = "DAY_END";
    /// 日内动作点（同一日多次边界）。
    pub const ACTION: &str = "ACTION";
}

use builtin_phases::{ACTION, DAY_END, DAY_START};

/// 回合边界相位时钟：状态挂实例，无静态可变全局。
#[derive(Clone, Debug, Default)]
pub struct TurnPhaseClock {
    /// 上一次边界观察到的 DAY；`None` = 本时间线尚未有边界。
    last_day: Option<i64>,
}

impl TurnPhaseClock {
    /// 新局 / 读档：时间线重开，下一个边界重新从日始开始。
    pub fn reset(&mut self) {
        self.last_day = None;
    }

    /// 给一个边界的游戏日算相位计划（调用即推进水位；同一日重复调用返回 `ACTION`）。
    pub fn plan(&mut self, day: i64) -> &'static [&'static str] {
        const START: &[&str] = &[DAY_START];
        const END_START: &[&str] = &[DAY_END, DAY_START];
        const ACT: &[&str] = &[ACTION];
        let previous = self.last_day;
        self.last_day = Some(day);
        match previous {
            None => START,
            Some(prev) if day > prev => END_START,
            Some(prev) if day == prev => ACT,
            // day < prev：回退（新局复位 / 读档），新时间线只开日始，不补上一时间线日终。
            Some(_) => START,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_boundary_is_day_start() {
        let mut clock = TurnPhaseClock::default();
        assert_eq!(clock.plan(1), vec![DAY_START]);
    }

    #[test]
    fn same_day_is_action() {
        let mut clock = TurnPhaseClock::default();
        clock.plan(1);
        assert_eq!(clock.plan(1), vec![ACTION]);
    }

    #[test]
    fn advance_day_emits_end_then_start() {
        let mut clock = TurnPhaseClock::default();
        clock.plan(1);
        assert_eq!(clock.plan(2), vec![DAY_END, DAY_START]);
    }

    #[test]
    fn rollback_only_opens_start_and_reset_clears() {
        let mut clock = TurnPhaseClock::default();
        clock.plan(5);
        assert_eq!(clock.plan(3), vec![DAY_START]);
        clock.reset();
        assert_eq!(clock.plan(3), vec![DAY_START]);
    }
}
