//! 句柄注册表：C ABI 句柄改为**单调递增、永不复用**的不透明整数 token（以 `*mut RuseraKernel` 形式
//! 在 ABI 边界传递，但绝不解引用该指针指向的内存）。
//!
//! 设计目标（根除 UAF / ABA / 跨线程 abort 野指针）：
//! - `open` 分配唯一 token 并把 `RuseraKernel` 放进 `Arc<HandleSlot>` 存入全局表；`close` 只做
//!   表内移除（非所有者线程调用仍按契约 no-op）。一旦移除，任何并发或后续的 `call`/`drain`/
//!   `last_error`/`abort` 都查不到 token，直接返回 `STATUS_INVALID_HANDLE`（或 no-op），
//!   不会读已释放堆内存；伪造指针（不在表内）同样在查表阶段被拒，根本不读调用方内存。
//! - 已发出的在途调用持有自己的 `Arc<HandleSlot>` 引用计数：即便极端并发下 close 与 call 重叠，
//!   `RuseraKernel` 也要等最后一个 `Arc` 释放后才析构，杜绝 UAF。token 永不复用，杜绝 ABA。
//! - `inner: UnsafeCell<RuseraKernel>` 仅允许 `slot.owner == current_thread()` 且持有 `in_call`
//!   原子重入闸的执行流访问（`last_error` 同线程非重入下只读拷贝）。跨线程 `abort` 只从
//!   `abort_target`（`RwLock<Arc<AtomicBool>>`）克隆内部 `Arc<AtomicBool>` 并锁外 `store(true)`，
//!   完全不触碰 `RuseraKernel` 内存，即使 VM 已析构也安全（`Arc` 保住原子布尔本身）。

use std::cell::{RefCell, UnsafeCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread::ThreadId;

use crate::handle::RuseraKernel;

pub struct HandleSlot {
    pub owner: ThreadId,
    pub closed: AtomicBool,
    pub in_call: AtomicBool,
    inner: UnsafeCell<RuseraKernel>,
    pub abort_target: Arc<RwLock<Arc<AtomicBool>>>,
}

// Safety: `inner` 的读写仅在 `owner` 线程且通过 `in_call` / 非重入检查后发生（见模块文档）；
// 其余字段均为原子或锁保护，`HandleSlot` 可被任意线程持 `Arc` 引用。
unsafe impl Send for HandleSlot {}
unsafe impl Sync for HandleSlot {}

impl HandleSlot {
    /// 在受保护的内部访问闭包里使用 `RuseraKernel`。调用方负责保证 `owner` 与重入/只读约束。
    ///
    /// 返回的闭包结果不得借用 `inner`（Rust 生命周期 HRTB 强制），确保引用不逃逸出闭包。
    pub fn with_inner<T>(&self, f: impl FnOnce(&mut RuseraKernel) -> T) -> T {
        // Safety: 由调用方保证仅 owner 线程在互斥条件满足时进入；本函数生命周期 HRTB 禁止引用逃逸。
        f(unsafe { &mut *self.inner.get() })
    }

    /// 跨线程 abort 只克隆独立原子布尔；读锁即使曾中毒也取回内部值继续工作。
    pub fn abort_flag_clone(&self) -> Arc<AtomicBool> {
        self.abort_target
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

fn registry() -> &'static RwLock<HashMap<usize, Arc<HandleSlot>>> {
    static REG: OnceLock<RwLock<HashMap<usize, Arc<HandleSlot>>>> = OnceLock::new();
    REG.get_or_init(|| RwLock::new(HashMap::new()))
}

fn next_token() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x1000);
    loop {
        let t = NEXT.fetch_add(1, Ordering::Relaxed);
        // 0 保留为失败哨兵；usize::MAX 永不作为有效句柄，回绕也绝不复用仍在用的 key。
        if t != 0 && t != usize::MAX {
            let map = registry()
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !map.contains_key(&t) {
                return t;
            }
        }
    }
}

/// 线程退出兜底：owner 没显式 close 时由 TLS 析构从注册表摘掉其全部 token，
/// 最后一个 `Arc<HandleSlot>` 释放后自然析构 `RuseraKernel`（含 VM、mmap 与堆）。
struct OwnerExitGuard(ThreadId);

impl Drop for OwnerExitGuard {
    fn drop(&mut self) {
        let owner = self.0;
        let removed: Vec<Arc<HandleSlot>> = {
            let mut map = registry()
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let keys: Vec<usize> = map
                .iter()
                .filter(|(_, slot)| slot.owner == owner)
                .map(|(key, _)| *key)
                .collect();
            let mut removed = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(slot) = map.remove(&key) {
                    removed.push(slot);
                }
            }
            removed
        };
        for slot in &removed {
            slot.closed.store(true, Ordering::Release);
        }
        // 锁外释放最后的 Arc：可能在 owner 线程里析构 VM/mmap，不能占着注册表写锁。
        drop(removed);
    }
}

thread_local! {
    static OWNER_EXIT_GUARD: RefCell<Option<OwnerExitGuard>> = const { RefCell::new(None) };
}

fn ensure_owner_exit_guard(owner: ThreadId) {
    let _ = OWNER_EXIT_GUARD.try_with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(OwnerExitGuard(owner));
        }
    });
}

pub fn insert(h: RuseraKernel) -> *mut RuseraKernel {
    let token = next_token();
    let owner = h.owner;
    ensure_owner_exit_guard(owner);
    let abort_target = h.abort_target.clone();
    let slot = Arc::new(HandleSlot {
        owner,
        closed: AtomicBool::new(false),
        in_call: AtomicBool::new(false),
        inner: UnsafeCell::new(h),
        abort_target,
    });
    // 注册表变更都是单条 insert/remove；即使持锁期间有 panic，恢复内表仍可继续发号，
    // 不允许中毒把 next_token 变成无限循环或永久拒绝开新句柄。
    registry()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(token, slot);
    token as *mut RuseraKernel
}

pub fn lookup(k: *mut RuseraKernel) -> Option<Arc<HandleSlot>> {
    if k.is_null() {
        return None;
    }
    registry()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&(k as usize))
        .cloned()
}

pub fn remove(k: *mut RuseraKernel) -> Option<Arc<HandleSlot>> {
    if k.is_null() {
        return None;
    }
    registry()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&(k as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cfg() -> rusera_kernel_wire::KernelConfig {
        rusera_kernel_wire::KernelConfig {
            log_level: 0,
            heap_soft_limit_bytes: 0,
            window_max_blocks: 0,
            flags: 0,
            log_path: None,
            game_root: None,
        }
    }

    #[test]
    fn tokens_are_unique_and_removal_invalidates_without_deref() {
        let p1 = insert(RuseraKernel::new(&cfg()));
        let p2 = insert(RuseraKernel::new(&cfg()));
        assert_ne!(p1, p2);
        assert!(!p1.is_null() && !p2.is_null());
        assert!(lookup(p1).is_some());
        drop(remove(p1));
        assert!(lookup(p1).is_none());
        // 即使 token 数值对应已被释放的地址空间，lookup 也只做整数 key 查表、绝不解引用。
        let fake = 0x1234_5678usize as *mut RuseraKernel;
        assert!(lookup(fake).is_none());
        drop(remove(p2));
    }

    #[test]
    fn abort_target_clone_survives_handle_drop() {
        let h = RuseraKernel::new(&cfg());
        let target = h.abort_target.clone();
        let inner_arc = {
            let mut g = target.write().unwrap();
            let new_flag = Arc::new(AtomicBool::new(false));
            *g = new_flag.clone();
            new_flag
        };
        let p = insert(h);
        let slot = lookup(p).unwrap();
        let flag = slot.abort_target.read().unwrap().clone();
        assert!(Arc::ptr_eq(&flag, &inner_arc));
        // 模拟跨线程 abort 线程与 close 并发：flag 由独立 Arc 持有，close 后写入依然合法。
        let removed = remove(p).unwrap();
        removed.closed.store(true, Ordering::Release);
        drop(removed);
        drop(slot);
        flag.store(true, Ordering::Relaxed);
        assert!(inner_arc.load(Ordering::Relaxed));
    }

    #[test]
    fn poisoned_registry_recovers_and_never_spins() {
        let r = std::panic::catch_unwind(|| {
            let _g = registry().write().unwrap();
            panic!("intentional registry poison");
        });
        assert!(r.is_err());
        assert!(registry().is_poisoned());
        let p1 = insert(RuseraKernel::new(&cfg()));
        let p2 = insert(RuseraKernel::new(&cfg()));
        assert_ne!(p1, p2, "token counter must advance after poison recovery");
        assert!(lookup(p1).is_some());
        drop(remove(p1));
        drop(remove(p2));
        assert!(lookup(p1).is_none());
    }

    #[test]
    fn owner_thread_exit_removes_handle_without_close() {
        let (tx, rx) = std::sync::mpsc::channel();
        let join = std::thread::spawn(move || {
            let h = RuseraKernel::new(&cfg());
            let token = insert(h);
            tx.send(token as usize).expect("send token");
        });
        let token = rx.recv().expect("receive token") as *mut RuseraKernel;
        join.join().expect("owner thread exits normally");
        assert!(
            lookup(token).is_none(),
            "owner exit must remove unclosed token"
        );
    }
}
