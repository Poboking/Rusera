//! W25-L4 批次 B2a 定向 smoke：RuntimeAux / SaveLoadHandoff / 取消令牌+注册表 /
//! VmMailbox / GameAsyncWiring 代际绑定。表驱动、3 例，不跑全量。

use std::sync::{Arc, Mutex};

use rusera_vm_host::host_logic::{
    async_dispatcher, AsyncCancelRegistry, AsyncDispatcher, AsyncEvent, CancellationToken,
    GameAsyncWiring, NeverCancelled, NoopAsyncDispatcher, RuntimeAux, SaveLoadHandoff,
    SessionCancellationToken, VmApplyContext, VmCommand, VmMailbox,
};

#[test]
fn runtime_aux_slots_and_save_load_handoff_one_shot() {
    let mut aux = RuntimeAux::new();
    assert_eq!(*aux.slot("xml", || 42u32).unwrap(), 42);
    // 同名已存在不重建：写 7 后再 slot 仍返回同一槽。
    *aux.slot("xml", || 0u32).unwrap() = 7;
    assert_eq!(aux.peek::<u32>("xml").unwrap(), Some(&7));
    // 类型不符报错而非静默错型。
    assert!(aux.peek::<String>("xml").is_err());

    // LOADDATA：先清函数栈信号，后系统状态 528。
    SaveLoadHandoff::request_data_loaded_on(&mut aux).unwrap();
    {
        let h = SaveLoadHandoff::of(&aux).unwrap().unwrap();
        assert!(h.function_list_cleared());
        assert_eq!(h.system_state().unwrap().0, 528);
    }
    {
        let h = SaveLoadHandoff::of_mut(&mut aux).unwrap().unwrap();
        assert_eq!(h.take_system_state().unwrap().0, 528);
        assert!(h.system_state().is_none());
        assert!(h.take_function_list_cleared());
        assert!(!h.take_function_list_cleared()); // 一次性
    }
    // SAVEGAME=256 / LOADGAME=272。
    SaveLoadHandoff::request_save_game_on(&mut aux).unwrap();
    assert_eq!(
        SaveLoadHandoff::of(&aux).unwrap().unwrap().system_state().unwrap().0,
        256
    );
    SaveLoadHandoff::request_load_game_on(&mut aux).unwrap();
    assert_eq!(
        SaveLoadHandoff::of(&aux).unwrap().unwrap().system_state().unwrap().0,
        272
    );

    aux.clear();
    assert!(aux.is_empty());
}

#[test]
fn session_token_first_wins_and_registry_guard() {
    let token = Arc::new(SessionCancellationToken::new());
    assert!(!token.is_cancelled());

    let fired = Arc::new(Mutex::new(0u32));
    let fired_clone = fired.clone();
    let sub = token.subscribe(Box::new(move || {
        *fired_clone.lock().unwrap() += 1;
    }));
    token.cancel("玩家取消".to_string());
    assert!(token.is_cancelled());
    assert_eq!(token.reason().as_deref(), Some("玩家取消"));
    token.cancel("第二次不改写".to_string()); // 先到者胜
    assert_eq!(token.reason().as_deref(), Some("玩家取消"));
    assert_eq!(*fired.lock().unwrap(), 1);
    assert!(token.throw_if_cancelled().is_err());
    drop(sub);

    // 注册表：登记 → 取消活动令牌 → 守卫 drop 后摘除。
    let registry = AsyncCancelRegistry::new();
    let active = Arc::new(SessionCancellationToken::new());
    let guard = registry.register(active.clone());
    assert!(registry.active_token().is_some());
    assert!(registry.cancel_active("玩家取消"));
    assert!(active.is_cancelled());
    drop(guard);
    assert!(registry.active_token().is_none());
    assert!(!registry.cancel_active("落空"));

    // 永不取消。
    assert!(NeverCancelled.throw_if_cancelled().is_ok());
}

struct RecordCommand(Arc<Mutex<Vec<i64>>>);

impl VmCommand for RecordCommand {
    fn apply(self: Box<Self>, ctx: &mut VmApplyContext) {
        self.0.lock().unwrap().push(ctx.generation);
    }
}

#[test]
fn vm_mailbox_fifo_bounded_and_wiring_generation_bound() {
    let mut mailbox = VmMailbox::new(2);
    let applied = Arc::new(Mutex::new(Vec::<i64>::new()));
    assert!(mailbox.post(Box::new(RecordCommand(applied.clone())), 10));
    assert!(mailbox.post(Box::new(RecordCommand(applied.clone())), 11));
    assert!(!mailbox.post(Box::new(RecordCommand(applied.clone())), 12)); // 容量 2 背压
    let mut ctx = VmApplyContext::new(0);
    assert_eq!(mailbox.drain(&mut ctx, VmMailbox::MAX_PER_DRAIN), 2);
    assert_eq!(*applied.lock().unwrap(), vec![10, 11]); // 保序 + 代际写入
    assert_eq!(mailbox.drain(&mut ctx, 64), 0);

    // GameAsyncWiring：安装代际绑定 dispatcher，bump 后 aux 槽读到同一代际。
    let mut aux = RuntimeAux::new();
    let wiring = GameAsyncWiring::new();
    wiring
        .install(&mut aux, Box::new(NoopAsyncDispatcher))
        .unwrap();
    assert_eq!(wiring.current_generation(), 0);
    assert_eq!(wiring.bump_generation("load"), 1);
    let dispatcher: &dyn AsyncDispatcher = async_dispatcher(&aux).unwrap().unwrap();
    assert_eq!(dispatcher.current_generation(), 1);
    // Noop 恒拒派发（不造桩：这是 Kotlin 既有缺省实现）。
    let mut noop = NoopAsyncDispatcher;
    assert!(!noop.dispatch(
        1,
        u64::MAX,
        Arc::new(NeverCancelled),
        Box::new(EventQueueSink),
        Box::new(|_ctx| {})
    ));
    wiring.uninstall(&mut aux);
    assert!(async_dispatcher(&aux).unwrap().is_none());
    assert_eq!(wiring.current_generation(), 0);
}

// 测试用事件 sink（避免在断言里构造 EventQueue 生命周期）。
struct EventQueueSink;
impl rusera_vm_host::host_logic::AsyncEventSink for EventQueueSink {
    fn emit(&mut self, _event: AsyncEvent) {}
}
