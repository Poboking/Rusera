//! 确定性输入 FIFO 队列（[`InputQueue`]）。
//!
//! 语义锚：
//! - FIFO + 有界 + 「满了挤最旧、新事件恒被留下」：`core-vm/.../core/proc/LateInputQueue.kt:115-134`
//!   （`offer` 在同类满时 `removeAt(oldest)` 并计 `overflow`，随后恒 `addLast` 新事件）。
//! - 队首按提出顺序逐条取出：`LateInputQueue.kt:143-157`（`drain` 从 `removeFirst` 起）。
//! - 上限/清空：`LateInputQueue.kt:160`（`clear`）；容量为每类 2、滞留 250 ms 只是 Kotlin
//!   晚输入层的调参（`:194-197`），本队列是通用单 FIFO，容量由调用方给，不内置 TTL。
//!
//! 溢出策略两种，缺省 [`OverflowPolicy::DropOldest`]（Kotlin 锚）：
//! - `DropOldest`：队满时挤掉最旧一条，新事件入队（[`Enqueue::DisplacedOldest`]）。
//! - `DropNewest`：队满时丢弃新事件，队内先到的事件不变（[`Enqueue::Rejected`]）。
//!
//! 容量 0 视为禁用缓冲：所有 `push` 都 [`Enqueue::Rejected`] 并计 `dropped_newest`。
//!
//! `wait_for` 是**只看不取**的查询（按 FIFO 顺序找第一条满足谓词的事件）；它不重排、不消费。
//! 消费必须经 [`InputQueue::pop`] 按 FIFO 逐条出队；谓词匹配到后方事件并不代表前方不匹配
//! 的事件可以跳过。

use std::collections::VecDeque;

use crate::event::InputEvent;

/// 队满时的溢出策略。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OverflowPolicy {
    /// 挤掉最旧一条为新事件腾位（Kotlin `LateInputQueue.kt:124-132` 口径）。
    #[default]
    DropOldest,
    /// 丢弃新事件（背压，队内先到者不变）。
    DropNewest,
}

/// [`InputQueue::push`] 的结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Enqueue {
    /// 入队且未触发溢出。
    Enqueued,
    /// 入队，同时按 `DropOldest` 挤掉了最旧的一条。
    DisplacedOldest,
    /// 未入队：队满且 `DropNewest`，或容量为 0。
    Rejected,
}

/// 有界确定性 FIFO 输入队列。
#[derive(Clone, Debug)]
pub struct InputQueue {
    capacity: usize,
    policy: OverflowPolicy,
    buf: VecDeque<InputEvent>,
    dropped_oldest: u64,
    dropped_newest: u64,
}

impl InputQueue {
    /// 容量 `capacity`、缺省策略 [`OverflowPolicy::DropOldest`]。
    pub fn new(capacity: usize) -> Self {
        Self::with_policy(capacity, OverflowPolicy::DropOldest)
    }

    pub fn with_policy(capacity: usize, policy: OverflowPolicy) -> Self {
        Self {
            capacity,
            policy,
            buf: VecDeque::with_capacity(capacity),
            dropped_oldest: 0,
            dropped_newest: 0,
        }
    }

    /// 水位上限（条数）。
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn policy(&self) -> OverflowPolicy {
        self.policy
    }

    /// 当前水位。
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 到达水位上限（容量 0 时恒为 `true`）。
    pub fn is_full(&self) -> bool {
        self.buf.len() >= self.capacity
    }

    /// 被 `DropOldest` 挤掉的最旧事件累计数（诊断面）。
    pub fn dropped_oldest(&self) -> u64 {
        self.dropped_oldest
    }

    /// 被 `DropNewest` / 容量 0 丢弃的新事件累计数（诊断面）。
    pub fn dropped_newest(&self) -> u64 {
        self.dropped_newest
    }

    /// 入队一条事件；溢出行为见类型文档与 [`OverflowPolicy`]。
    pub fn push(&mut self, event: InputEvent) -> Enqueue {
        if self.capacity == 0 {
            self.dropped_newest += 1;
            return Enqueue::Rejected;
        }
        if self.buf.len() >= self.capacity {
            match self.policy {
                OverflowPolicy::DropOldest => {
                    self.buf.pop_front();
                    self.dropped_oldest += 1;
                    self.buf.push_back(event);
                    Enqueue::DisplacedOldest
                }
                OverflowPolicy::DropNewest => {
                    self.dropped_newest += 1;
                    Enqueue::Rejected
                }
            }
        } else {
            self.buf.push_back(event);
            Enqueue::Enqueued
        }
    }

    /// 队首（最旧且未消费）的事件，只读。
    pub fn peek(&self) -> Option<&InputEvent> {
        self.buf.front()
    }

    /// 按 FIFO 取出一条（最旧者）。
    pub fn pop(&mut self) -> Option<InputEvent> {
        self.buf.pop_front()
    }

    /// 按 FIFO 顺序取出全部事件并清空。
    pub fn drain(&mut self) -> Vec<InputEvent> {
        self.buf.drain(..).collect()
    }

    /// 清空；返回被丢弃的条数。
    pub fn clear(&mut self) -> usize {
        let n = self.buf.len();
        self.buf.clear();
        n
    }

    /// 只读查询：按 FIFO 顺序返回第一条满足 `pred` 的事件；不消费、不重排、不跳过前序事件。
    pub fn wait_for<F>(&self, mut pred: F) -> Option<&InputEvent>
    where
        F: FnMut(&InputEvent) -> bool,
    {
        self.buf.iter().find(|ev| pred(ev))
    }

    /// 只读遍历（FIFO 顺序）。
    pub fn iter(&self) -> impl Iterator<Item = &InputEvent> {
        self.buf.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{ElementState, InputEvent, MouseButton};

    fn ev(i: u32) -> InputEvent {
        InputEvent::Resized {
            width: i,
            height: 0,
        }
    }

    fn click(i: u32) -> InputEvent {
        InputEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Other(i as u16),
        }
    }

    fn tag(e: &InputEvent) -> u32 {
        match e {
            InputEvent::Resized { width, .. } => *width,
            other => panic!("期望 Resized 标记，实到 {other:?}"),
        }
    }

    #[test]
    fn fifo_push_pop_preserves_order() {
        let mut q = InputQueue::new(8);
        for i in 1..=3 {
            assert_eq!(q.push(ev(i)), Enqueue::Enqueued);
        }
        assert_eq!(q.len(), 3);
        assert!(!q.is_empty());
        assert!(!q.is_full());
        assert_eq!(q.peek().map(tag), Some(1));
        assert_eq!(q.pop().as_ref().map(tag), Some(1));
        assert_eq!(q.pop().as_ref().map(tag), Some(2));
        assert_eq!(q.pop().as_ref().map(tag), Some(3));
        assert_eq!(q.pop(), None);
        assert!(q.is_empty());
        assert_eq!(q.dropped_oldest(), 0);
        assert_eq!(q.dropped_newest(), 0);

        // FIFO 只保留 pop 单入口取下一条。
        assert_eq!(q.push(ev(4)), Enqueue::Enqueued);
        assert_eq!(q.push(ev(5)), Enqueue::Enqueued);
        assert_eq!(q.pop().as_ref().map(tag), Some(4));
        assert_eq!(q.pop().as_ref().map(tag), Some(5));
        assert_eq!(q.pop(), None);
    }

    #[test]
    fn drop_oldest_default_matches_late_input_queue() {
        let mut q = InputQueue::new(2);
        assert_eq!(q.policy(), OverflowPolicy::DropOldest);
        assert_eq!(q.push(ev(1)), Enqueue::Enqueued);
        assert_eq!(q.push(ev(2)), Enqueue::Enqueued);
        assert!(q.is_full());
        // 第三笔挤掉最旧的 1，新笔恒被留下（LateInputQueue.kt:124-132）
        assert_eq!(q.push(ev(3)), Enqueue::DisplacedOldest);
        assert_eq!(q.len(), 2);
        assert_eq!(q.dropped_oldest(), 1);
        assert_eq!(q.dropped_newest(), 0);
        assert_eq!(q.iter().map(tag).collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(q.drain().iter().map(tag).collect::<Vec<_>>(), vec![2, 3]);
        assert!(q.is_empty());
    }

    #[test]
    fn drop_newest_rejects_new_when_full() {
        let mut q = InputQueue::with_policy(2, OverflowPolicy::DropNewest);
        assert_eq!(q.push(ev(1)), Enqueue::Enqueued);
        assert_eq!(q.push(ev(2)), Enqueue::Enqueued);
        assert_eq!(q.push(ev(3)), Enqueue::Rejected);
        assert_eq!(q.push(ev(4)), Enqueue::Rejected);
        assert_eq!(q.dropped_newest(), 2);
        assert_eq!(q.dropped_oldest(), 0);
        assert_eq!(q.iter().map(tag).collect::<Vec<_>>(), vec![1, 2]);
        // 腾出一位后可再入队
        assert_eq!(q.pop().as_ref().map(tag), Some(1));
        assert_eq!(q.push(ev(5)), Enqueue::Enqueued);
        assert_eq!(q.iter().map(tag).collect::<Vec<_>>(), vec![2, 5]);
    }

    #[test]
    fn clear_returns_removed_count_and_empties() {
        let mut q = InputQueue::new(4);
        q.push(ev(1));
        q.push(ev(2));
        assert_eq!(q.clear(), 2);
        assert_eq!(q.clear(), 0);
        assert!(q.is_empty());
        assert_eq!(q.pop(), None);
        // 计数不受 clear 影响
        assert_eq!(q.dropped_oldest(), 0);
        assert_eq!(q.dropped_newest(), 0);
    }

    #[test]
    fn capacity_zero_rejects_all_pushes() {
        let mut q = InputQueue::new(0);
        assert!(q.is_full());
        assert_eq!(q.push(ev(1)), Enqueue::Rejected);
        assert_eq!(q.push(ev(2)), Enqueue::Rejected);
        assert_eq!(q.len(), 0);
        assert_eq!(q.dropped_newest(), 2);
        assert_eq!(q.pop(), None);
        assert_eq!(q.wait_for(|_| true), None);
    }

    #[test]
    fn wait_for_peeks_without_consuming() {
        let mut q = InputQueue::new(8);
        q.push(ev(1));
        q.push(click(2));
        q.push(ev(3));

        // 找第一条匹配：只看不取
        let found = q.wait_for(|e| matches!(e, InputEvent::MouseInput { .. }));
        assert_eq!(found, Some(&click(2)));
        assert_eq!(q.len(), 3);
        // 再查一次结果稳定（非消费性）
        assert_eq!(
            q.wait_for(|e| matches!(e, InputEvent::MouseInput { .. })),
            Some(&click(2))
        );
        // 前序事件仍在队首，pop 依旧 FIFO
        assert_eq!(q.pop().as_ref().map(tag), Some(1));
        assert_eq!(q.pop(), Some(click(2)));
        assert_eq!(q.pop().as_ref().map(tag), Some(3));
    }

    #[test]
    fn wait_for_respects_fifo_order_with_multiple_matches() {
        let mut q = InputQueue::new(8);
        q.push(ev(1));
        q.push(ev(5));
        q.push(ev(9));
        // 多个匹配时取最早入队的那个
        let found = q.wait_for(|e| matches!(e, InputEvent::Resized { width, .. } if *width >= 5));
        assert_eq!(found.map(tag), Some(5));
        // 无匹配 → None
        assert_eq!(
            q.wait_for(|e| matches!(e, InputEvent::Resized { width, .. } if *width > 100)),
            None
        );
    }
}
