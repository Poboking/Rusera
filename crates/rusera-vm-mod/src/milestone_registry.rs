//! Kotlin→Rust 移植：`mod/MilestoneRegistry.kt`。
//!
//! 实体里程碑遍历器（FAMILY-READY M5 实体里程碑波；会话级一份、全链共享、纯 JVM 无静态
//! 可变全局）。[`MilestoneRegistry::sweep`] = 每日一次的实体遍历：枚举角色表 → 经宿主
//! 投射口取 EntityId（未投射的角色跳过，不发明身份）→ 对每个实体按注册序调全部 handler。
//! 日变判定与会话节拍归宿主（sweep 由宿主在 DAY 变化后的页边界调一次）；本类只在被叫到时
//! 做一轮、不做自己的定时。
//!
//! 失败隔离与开销（`MilestoneRegistry.kt:21-25`）：单 handler 返回 Err 记 WARN 并继续下一个
//! handler / 下一个实体——一个 mod 的 bug 不许掐掉别的 mod 的日拍观察；无注册 handler 时
//! sweep 直接返回 0（先闸后建：连角色枚举都不发生）；角色未投射时同样零成本。
//!
//! 与 Kotlin 的差异（注入缝，非桩）：`VariableStore.charaSlotProjector` / `MilestoneHandler`
//! （modapi）属 core 变量库与 mod-api 面，本边界 crate 以 [`MilestoneHost`] /
//! [`MilestoneHandler`] 两个最小 trait 承接；`MilestoneApiAdapter` 保留按包作用域委托。
//!
//! 锚：`MilestoneRegistry.kt:27-86`（注册表/sweep/evict）、`:92-99`（ApiAdapter）。

/// 宿主实体投射面（`MilestoneRegistry.kt:60-66` 的 `store.characters.count` +
/// `charaSlotProjector.entityAt` 最小子集）。
pub trait MilestoneHost {
    /// 角色表行数（CHARANUM）；读不到由宿主返回 0。
    fn chara_count(&self) -> i32;
    /// 角色号 → 投射实体位域句柄；未投射 / 读不到 = 0（跳过，不发明身份）。
    fn entity_at(&self, chara_no: i32) -> u64;
}

/// 一个 mod 注册的每日里程碑 handler（`MilestoneRegistry.kt:32` 的 `MilestoneHandler`）。
pub trait MilestoneHandler {
    /// 对一个已投射实体执行日拍；返回 Err 时注册表记 WARN 并隔离，不中断其余派发。
    fn on_daily(&self, package_id: &str, chara_no: i32, day: i64, entity: u64)
        -> Result<(), String>;
}

/// 一条注册项（`MilestoneRegistry.kt:32` 的 `Sink`）。
struct MilestoneSink {
    id: u64,
    package_id: String,
    handler: Box<dyn MilestoneHandler>,
}

/// 实体里程碑注册表（`MilestoneRegistry.kt:27-86`）。
pub struct MilestoneRegistry {
    handlers: Vec<MilestoneSink>,
    next_id: u64,
    /// 失败隔离的日志面（宿主装配注入；缺省静默，`MilestoneRegistry.kt:30`）。
    pub log_sink: Option<Box<dyn Fn(&str)>>,
}

impl Default for MilestoneRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl MilestoneRegistry {
    pub fn new() -> Self {
        Self {
            handlers: Vec::new(),
            next_id: 1,
            log_sink: None,
        }
    }

    /// 是否有任何注册（宿主可据此跳过日变判定外的重活，`MilestoneRegistry.kt:37`）。
    pub fn has_handlers(&self) -> bool {
        !self.handlers.is_empty()
    }

    /// 注册一个每日 handler；返回撤销句柄 id（幂等；只摘本次注册项，不误删同包后续注册，
    /// `MilestoneRegistry.kt:44-52`）。
    pub fn register(&mut self, package_id: impl Into<String>, handler: Box<dyn MilestoneHandler>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.handlers.push(MilestoneSink {
            id,
            package_id: package_id.into(),
            handler,
        });
        id
    }

    /// 按注册 id 撤销（`MilestoneRegistry.kt:47-50` 的 `Registration.unregister`）。
    pub fn unregister(&mut self, id: u64) -> bool {
        let before = self.handlers.len();
        self.handlers.retain(|s| s.id != id);
        self.handlers.len() != before
    }

    /// 跑一轮遍历：对每个「已投射实体」的角色号按注册序调全部 handler
    /// （`MilestoneRegistry.kt:59-80`）。
    ///
    /// @return 实际派发的（实体 × handler）次数（0 = 无注册/无实体，零成本旁路）。
    pub fn sweep(&self, host: &dyn MilestoneHost, day: i64) -> u64 {
        if self.handlers.is_empty() {
            return 0;
        }
        let count = host.chara_count().max(0);
        let mut dispatched = 0_u64;
        for chara in 0..count {
            let entity = host.entity_at(chara);
            if entity == 0 {
                continue; // 未投射的角色跳过，不发明身份
            }
            // 快照注册序：handler 内部不应改注册表；与 Kotlin `handlers.toList()` 同口径。
            for sink in &self.handlers {
                match sink.handler.on_daily(&sink.package_id, chara, day, entity) {
                    Ok(()) => {}
                    Err(cause) => {
                        if let Some(log) = &self.log_sink {
                            log(&format!(
                                "[{}][WARN] milestone 日拍 handler 异常已隔离 chara={chara} day={day} cause={cause}",
                                sink.package_id
                            ));
                        }
                    }
                }
                dispatched += 1;
            }
        }
        dispatched
    }

    /// 摘除一个包的全部 handler（包卸载兜底；注册 id 已能逐项撤，`MilestoneRegistry.kt:83-85`）。
    pub fn evict_package(&mut self, package_id: &str) -> usize {
        let before = self.handlers.len();
        self.handlers.retain(|s| s.package_id != package_id);
        before - self.handlers.len()
    }
}

/// 里程碑作者面适配器（按包作用域，`MilestoneRegistry.kt:92-99`）：`context.milestones`
/// 的实现，委托会话级 [`MilestoneRegistry`] 并盖上归属包。
pub struct MilestoneApiAdapter<'a> {
    registry: &'a mut MilestoneRegistry,
    package_id: String,
}

impl<'a> MilestoneApiAdapter<'a> {
    pub fn new(registry: &'a mut MilestoneRegistry, package_id: impl Into<String>) -> Self {
        Self {
            registry,
            package_id: package_id.into(),
        }
    }

    /// 注册本包的每日 handler，返回撤销句柄。
    pub fn on_daily(&mut self, handler: Box<dyn MilestoneHandler>) -> u64 {
        self.registry.register(self.package_id.clone(), handler)
    }
}
