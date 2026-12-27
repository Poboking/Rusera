//! W26-L5 `mod/MilestoneRegistry.kt` 定向单测（实体遍历 / 失败隔离 / 包级摘除）。
use std::cell::RefCell;
use std::rc::Rc;

use rusera_vm_mod::{MilestoneApiAdapter, MilestoneHandler, MilestoneHost, MilestoneRegistry};

struct FakeHost {
    count: i32,
    entities: Vec<u64>,
}

impl MilestoneHost for FakeHost {
    fn chara_count(&self) -> i32 {
        self.count
    }
    fn entity_at(&self, chara_no: i32) -> u64 {
        self.entities.get(chara_no as usize).copied().unwrap_or(0)
    }
}

#[derive(Default)]
struct RecordHandler {
    calls: Rc<RefCell<Vec<(i32, i64, u64)>>>,
}

impl MilestoneHandler for RecordHandler {
    fn on_daily(&self, _package_id: &str, chara_no: i32, day: i64, entity: u64) -> Result<(), String> {
        self.calls.borrow_mut().push((chara_no, day, entity));
        Ok(())
    }
}

struct FailHandler;
impl MilestoneHandler for FailHandler {
    fn on_daily(&self, _package_id: &str, _chara: i32, _day: i64, _entity: u64) -> Result<(), String> {
        Err("boom".to_string())
    }
}

#[test]
fn sweep_dispatches_only_projected_entities_and_isolates_failures() {
    let host = FakeHost { count: 3, entities: vec![100, 0, 200] };
    let calls = Rc::new(RefCell::new(Vec::new()));
    let logs = Rc::new(RefCell::new(Vec::new()));

    let mut reg = MilestoneRegistry::new();
    let calls_clone = calls.clone();
    let logs_clone = logs.clone();
    reg.log_sink = Some(Box::new(move |m| logs_clone.borrow_mut().push(m.to_string())));
    reg.register("pkgA", Box::new(RecordHandler { calls: calls_clone }));
    reg.register("pkgA", Box::new(FailHandler));

    let dispatched = reg.sweep(&host, 7);
    assert_eq!(dispatched, 4); // 2 个已投射实体 × 2 handler
    assert_eq!(
        *calls.borrow(),
        vec![(0, 7, 100), (2, 7, 200)]
    );
    assert_eq!(logs.borrow().len(), 2, "失败 handler 每实体记一条 WARN 但不中断");
}

#[test]
fn no_handlers_or_no_entities_short_circuit() {
    let host = FakeHost { count: 3, entities: vec![1, 2, 3] };
    let reg = MilestoneRegistry::new();
    assert_eq!(reg.sweep(&host, 1), 0);

    let mut reg2 = MilestoneRegistry::new();
    reg2.register("p", Box::new(FailHandler));
    let empty_host = FakeHost { count: 2, entities: vec![0, 0] };
    assert_eq!(reg2.sweep(&empty_host, 1), 0);
}

#[test]
fn unregister_by_id_and_evict_package() {
    let host = FakeHost { count: 1, entities: vec![11] };
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut reg = MilestoneRegistry::new();
    let id_a = reg.register("pkgA", Box::new(RecordHandler { calls: calls.clone() }));
    reg.register("pkgB", Box::new(RecordHandler { calls: calls.clone() }));

    assert!(reg.unregister(id_a));
    assert_eq!(reg.sweep(&host, 1), 1); // 只剩 pkgB
    assert_eq!(calls.borrow().len(), 1);

    assert_eq!(reg.evict_package("pkgB"), 1);
    assert!(!reg.has_handlers());
    assert_eq!(reg.sweep(&host, 1), 0);
}

#[test]
fn api_adapter_tags_registration_with_package() {
    let mut reg = MilestoneRegistry::new();
    {
        let mut adapter = MilestoneApiAdapter::new(&mut reg, "pkgX");
        let id = adapter.on_daily(Box::new(FailHandler));
        assert!(id > 0);
    }
    assert_eq!(reg.evict_package("pkgX"), 1);
}
