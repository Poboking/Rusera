//! VM 指令级嵌套调用被函数钩子接管后的返回快照。
//! 移植自 core/code/HookedCallReturn.kt:22-25（`VmHost.dispatchNestedHookCall` 载体）。
//!
//! 只在确有声明槽时构造；无接线/无槽时宿主返回 `None`，VM 照常建帧执行（零分配旁路）。
//! 三态枚举直接区分整数返回、字符串返回、字符串显式 null，不再用 (int, Option<String>)
//! 双字段表达互斥通道；字符串 null 由消费侧折成空串（对齐原版掉尾 `ReturnF(null)`）。

/// 嵌套钩子调用的返回快照：整数 / 字符串 / 字符串 null 三态互斥。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookedCallReturn {
    /// 整数通道返回值。
    Int(i64),
    /// 字符串通道返回。
    Str(String),
    /// 字符串通道显式 null（消费侧折 `""`）。
    StrNull,
}

impl HookedCallReturn {
    /// 整数通道返回。
    pub fn int(value: i64) -> Self {
        Self::Int(value)
    }

    /// 字符串通道返回。
    pub fn str(value: impl Into<String>) -> Self {
        Self::Str(value.into())
    }

    /// 是否走字符串通道（含显式字符串 null；整数通道为 false）。
    pub fn is_str_channel(&self) -> bool {
        matches!(self, Self::Str(_) | Self::StrNull)
    }

    /// 整数通道值；字符串通道（含 null）返回 `None`。
    pub fn int_value(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            Self::Str(_) | Self::StrNull => None,
        }
    }

    /// 字符串通道值；整数返回 `None`、显式字符串 null 返回 `Some(None)`。
    pub fn str_value(&self) -> Option<Option<&str>> {
        match self {
            Self::Int(_) => None,
            Self::Str(s) => Some(Some(s)),
            Self::StrNull => Some(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_disjoint_three_state() {
        let i = HookedCallReturn::int(42);
        assert!(matches!(i, HookedCallReturn::Int(42)));
        assert_eq!(i.int_value(), Some(42));
        assert!(!i.is_str_channel());
        assert_eq!(i.str_value(), None);

        let s = HookedCallReturn::str("x");
        assert!(matches!(s, HookedCallReturn::Str(ref text) if text == "x"));
        assert_eq!(s.int_value(), None);
        assert_eq!(s.str_value(), Some(Some("x")));
        assert!(s.is_str_channel());

        let n = HookedCallReturn::StrNull;
        assert_eq!(n, HookedCallReturn::StrNull);
        assert_eq!(n.int_value(), None);
        assert_eq!(n.str_value(), Some(None));
        assert!(n.is_str_channel());
        assert_ne!(n, HookedCallReturn::int(0));
    }
}
