//! `core/host/async/VmCommand.kt:16-42` 等价：唯一允许跨越线程边界的结果形态 + 邮箱。
//!
//! 工作线程只把「要发生什么」封装成 [`VmCommand`]，不直接读写 VariableStore/控制台；
//! 应用时机由 VM 线程在语句边界决定，顺序 = 入队顺序（`VmCommand.kt:7-10`）。
//!
//! Rust 同步内核把 Kotlin `fun interface VmCommand`（lambda）落为 [`VmCommand`] trait
//! （`Box<dyn VmCommand>`），[`VmMailbox`] 是有界、非阻塞入队、VM 线程有序 drain 的邮箱
//! （对应 `VmCommandSink` + core-async `VmMailbox` 的可映射部分）。
//!
//! **显式剩余**：Kotlin [`VmApplyContext`] 暴露 `ConsoleSink` + `VariableStore`；Rust 侧
//! 这两个面尚未在本 crate 齐备，本批先暴露已落地的 [`AsyncStreamSink`] 与最小
//! [`RuntimeAux`]，待 ConsoleSink/VariableStore 端口落地后追加字段（不造孤儿 trait）。

use std::collections::VecDeque;

use crate::host_logic::async_dispatcher::AsyncStreamSink;
use crate::host_logic::runtime_aux::RuntimeAux;

/// 一条在 VM 线程应用的命令（`VmCommand.kt:16-18`）。
pub trait VmCommand: Send {
    fn apply(self: Box<Self>, ctx: &mut VmApplyContext<'_>);
}

/// 命令执行面：只暴露 VM 线程上合法的东西（`VmCommand.kt:21-27`）。
pub struct VmApplyContext<'a> {
    /// 应用这一刻的会话代际；命令可据此再确认「我还是当前这一局」。
    pub generation: i64,
    pub stream: Option<Box<dyn AsyncStreamSink>>,
    pub aux: Option<&'a mut RuntimeAux>,
}

impl<'a> VmApplyContext<'a> {
    pub fn new(generation: i64) -> Self {
        Self {
            generation,
            stream: None,
            aux: None,
        }
    }
}

/// 命令邮箱入口；`post` 永不阻塞，队列满/已关闭返回 `false`（`VmCommand.kt:35-37`）。
pub trait VmCommandSink: Send {
    fn post(&mut self, cmd: Box<dyn VmCommand>, generation: i64) -> bool;
}

/// 缺省实现：headless/未接异步时的空转面（`VmCommand.kt:40-42`）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopVmCommandSink;

impl VmCommandSink for NoopVmCommandSink {
    fn post(&mut self, _cmd: Box<dyn VmCommand>, _generation: i64) -> bool {
        false
    }
}

/// 有界命令邮箱（core-async `VmMailbox` 的同步内核等价；背压表现在生产者侧）。
pub struct VmMailbox {
    queue: VecDeque<(i64, Box<dyn VmCommand>)>,
    capacity: usize,
}

impl VmMailbox {
    /// 单次泵最多应用条数（`AsyncDispatcher.kt:19` 的 MAX_PER_DRAIN=64）。
    pub const MAX_PER_DRAIN: usize = 64;
    pub const DEFAULT_CAPACITY: usize = 256;

    pub fn new(capacity: usize) -> Self {
        // 与 HostEventRing/MemorySnapshotLog（Kotlin require）统一：非法容量立刻断言失败，
        // 不再静默钳到 1 掩盖调用方错误。
        assert!(capacity > 0, "容量必须为正: {capacity}");
        Self {
            queue: VecDeque::new(),
            capacity,
        }
    }

    /// 非阻塞入队；满则返回 `false` 并丢弃（`VmCommand.kt:32-34`）。
    pub fn post(&mut self, cmd: Box<dyn VmCommand>, generation: i64) -> bool {
        if self.queue.len() >= self.capacity {
            return false;
        }
        self.queue.push_back((generation, cmd));
        true
    }

    /// VM 线程按入队顺序应用最多 `max` 条；返回实际应用条数（`AsyncDispatcher.kt:18-19`）。
    pub fn drain(&mut self, ctx: &mut VmApplyContext<'_>, max: usize) -> u32 {
        let n = max.min(self.queue.len());
        let mut applied = 0u32;
        for _ in 0..n {
            if let Some((generation, cmd)) = self.queue.pop_front() {
                ctx.generation = generation;
                cmd.apply(ctx);
                applied += 1;
            }
        }
        applied
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

#[cfg(test)]
mod host_p4_capacity_style_tests {
    use super::*;

    #[test]
    #[should_panic(expected = "容量必须为正")]
    fn zero_capacity_is_rejected_like_host_event_and_memory_snapshot() {
        let _ = VmMailbox::new(0);
    }
}
