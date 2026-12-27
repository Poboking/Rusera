//! 「本页函数流水」环形缓冲（移植 `diag/PageFunctionTrail.kt`）。
//!
//! 最近 N 次**进帧**的 ERB 函数下标（观察面，非语义）。容量必须 2 的幂，环形写用掩码
//! （Kotlin `:60-65`）。热路径只存 `program.functions` 下标，名字解析推迟到 [`PageFunctionTrail::readout`]
//! （Kotlin `:25-28`）。实例挂宿主（`Vm.pageTrail`），无静态可变全局（Kotlin `:55-56`）。
//!
//! 线程模型差异：Kotlin 用 `@Volatile` 支持跨线程尽力读；Rust 所有权下 `record/clear/bind` 取
//! `&mut self`、`readout` 取 `&self`，宿主跨线程共享时包 `Mutex`。读侧禁抛：解析器 panic/异常
//! 降级为 `#<下标>`（Kotlin `:146-154`）。

use std::panic::{catch_unwind, AssertUnwindSafe};

/// 默认容量 64 次进帧（Kotlin `:69`）。
pub const DEFAULT_CAPACITY: usize = 64;

/// 进帧函数下标环形流水（Kotlin `class PageFunctionTrail`，`:58`）。
pub struct PageFunctionTrail {
    ring: Vec<i32>,
    mask: usize,
    next: usize,
    count: usize,
    resolver: Option<Box<dyn Fn(i32) -> Option<String> + Send + Sync>>,
}

impl PageFunctionTrail {
    /// 构造；容量必须为正且 2 的幂（Kotlin `:60-65`）。
    pub fn new(capacity: usize) -> Result<Self, String> {
        if capacity == 0 || capacity & (capacity - 1) != 0 {
            return Err(format!("容量必须是 2 的幂（{capacity}）：环形写入用掩码不用取模"));
        }
        Ok(Self {
            ring: vec![0; capacity],
            mask: capacity - 1,
            next: 0,
            count: 0,
            resolver: None,
        })
    }

    /// 当前有效条数（封顶容量，Kotlin `:90`）。
    pub fn size(&self) -> usize {
        self.count
    }

    /// 绑定名字解析器（装配期一次；Kotlin `:93-95`）。
    pub fn bind_name_resolver<F>(&mut self, resolver: F)
    where
        F: Fn(i32) -> Option<String> + Send + Sync + 'static,
    {
        self.resolver = Some(Box::new(resolver));
    }

    /// 记录一次进帧（热路径唯一入口，Kotlin `:104-110`）。不校验下标合法性。
    pub fn record(&mut self, func_index: i32) {
        let n = self.next;
        self.ring[n] = func_index;
        self.next = (n + 1) & self.mask;
        if self.count < self.ring.len() {
            self.count += 1;
        }
    }

    /// 页边界清零（Kotlin `:117-120`）。
    pub fn clear(&mut self) {
        self.next = 0;
        self.count = 0;
    }

    /// 读数：最旧 → 最新单行串，形如 `A → B`；空流水返回空串（Kotlin `:130-144`）。
    pub fn readout(&self) -> String {
        let c = self.count;
        if c == 0 {
            return String::new();
        }
        let n = self.next;
        // c 永不大于环长：未满从 0 起，已满 next 即最旧槽（n 已在 [0,len) 内，无需再 &mask）。
        let from = if c == self.ring.len() { n } else { 0 };
        let mut sb = String::with_capacity(c * 16);
        for i in 0..c {
            if i > 0 {
                sb.push_str(" → ");
            }
            let idx = self.ring[(from + i) & self.mask];
            sb.push_str(&self.resolve_name(idx));
        }
        sb
    }

    fn resolve_name(&self, idx: i32) -> String {
        let Some(resolver) = &self.resolver else {
            return format!("#{idx}");
        };
        let result = catch_unwind(AssertUnwindSafe(|| resolver(idx)));
        match result {
            Ok(Some(name)) if !name.is_empty() => name,
            _ => format!("#{idx}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_oldest_to_newest_and_overwrites() {
        let mut trail = PageFunctionTrail::new(4).unwrap();
        for i in 0..6 {
            trail.record(i);
        }
        assert_eq!(trail.size(), 4);
        assert_eq!(trail.readout(), "#2 → #3 → #4 → #5");
    }

    #[test]
    fn resolver_and_clear() {
        let mut trail = PageFunctionTrail::new(2).unwrap();
        trail.bind_name_resolver(|i| if i == 1 { Some("ERH_MAIN".into()) } else { None });
        trail.record(0);
        trail.record(1);
        assert_eq!(trail.readout(), "#0 → ERH_MAIN");
        trail.clear();
        assert_eq!(trail.size(), 0);
        assert_eq!(trail.readout(), "");
    }
}
