//! 观测式 `FlatStmtSource` 包装：内核每次 `op(pc)` 取指都被记录成可消费事件队列，
//! 供 trace / 单步 / 断点 / 覆盖率使用；内核 `dispatch_step` 复用顶层取到的 op，
//! 同一语句的一次执行只产生一次 `op(pc)` 观测。
//!
//! 去噪规则（对齐 vm.rs/dispatch.rs 的真实取指行为）：
//! - 顶层 run 循环每次迭代取指 `op(pc)` 一次 → 记一条 `OpEvent`；
//! - `h_compound` 在处理器内先 `site(pc)` 再 `op(pc)` 作类型自检 → 紧跟在同 pc `site()` 之后、
//!   且 op 为 `OP_ADD_ASSIGN..=OP_DIV_ASSIGN` 的那次 `op(pc)` 视为 peek，不记事件；
//! - 其余 `site()` 调用（各语句处理器取站点）只清 pending_site，不影响取指计数；
//! - 调用栈由 pc→owner 与 CALL/RETURN 事件重建，不再记录无人消费的函数名解析队列。

use std::cell::RefCell;
use std::rc::Rc;

use rusera_vm_exec::{FlatSourceHooks, FlatStmtSource, Site, StmtIdx, OP_ADD_ASSIGN, OP_DIV_ASSIGN};

/// 一条被观测到的取指事件（pc + opcode）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpEvent {
    pub pc: u32,
    pub op: u8,
}

/// 取指事件队列：`Vec` + 读游标，避免 `VecDeque` 每步的头尾搬移与重复分配。
/// `take_ops_into` 会在清空后把游标归零；单步热路径每个 op 的取出仍是 O(1)。
#[derive(Default)]
struct State {
    queue: Vec<OpEvent>,
    head: usize,
    pending_site: Option<u32>,
}

/// 包住任意 `FlatStmtSource`，把 `op`/`resolve_function` 观测流暴露给调试消费者。
#[derive(Clone)]
pub struct TracingImage<S> {
    inner: S,
    state: Rc<RefCell<State>>,
}

impl<S: FlatStmtSource> TracingImage<S> {
    pub fn new(inner: S) -> Self {
        TracingImage {
            inner,
            state: Rc::new(RefCell::new(State::default())),
        }
    }

    /// 内层映像（取元数据 / site 时直接调 `FlatStmtSource`，不触发观测）。
    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// 取走自上次调用以来观测到的全部取指事件（先进先出）。
    pub fn take_ops(&self) -> Vec<OpEvent> {
        let mut out = Vec::new();
        self.take_ops_into(&mut out);
        out
    }

    /// 将新取指事件搬进调用方复用的缓冲（清空后重填），热路径不再每轮分配 Vec。
    pub fn take_ops_into(&self, out: &mut Vec<OpEvent>) {
        let mut st = self.state.borrow_mut();
        out.clear();
        if st.head < st.queue.len() {
            out.extend_from_slice(&st.queue[st.head..]);
        }
        st.queue.clear();
        st.head = 0;
    }

    /// 队列里尚未被消费的取指事件数（测试用）。
    pub fn pending_ops(&self) -> usize {
        let st = self.state.borrow();
        st.queue.len() - st.head
    }
}

impl<S: FlatStmtSource> FlatSourceHooks for TracingImage<S> {
    type Inner = S;

    #[inline]
    fn inner(&self) -> &S {
        &self.inner
    }

    #[inline]
    fn inner_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    fn op(&self, pc: StmtIdx) -> u8 {
        let op = self.inner.op(pc);
        let mut st = self.state.borrow_mut();
        let is_peek =
            st.pending_site.take() == Some(pc) && (OP_ADD_ASSIGN..=OP_DIV_ASSIGN).contains(&op);
        if !is_peek {
            st.queue.push(OpEvent { pc, op });
        }
        op
    }

    fn site(&self, pc: StmtIdx) -> Site {
        let s = self.inner.site(pc);
        self.state.borrow_mut().pending_site = Some(pc);
        s
    }
}
