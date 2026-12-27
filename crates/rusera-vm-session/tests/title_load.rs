//! W28-L4 r15：标题读档 / gotoTitle 独占面端到端验收。
//!
//! - 开屏菜单 Choice(1) 在注入内存 [`SavePort`] 时走真实 `load_from_slot_with_kernel`
//!   （SaveBridge 门控/apply），变量恢复并回 Title 空闲；无端口时保持 `LoadGameRequested` seam。
//! - [`Session::goto_title`] 清输入/等待/场景闸，按序调 `GotoTitleHostHooks`，
//!   变量面优先注入 `GameDataResetPort`、缺省走 `ComposedStoreReset`。
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, OP_PRINT, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_ports::save::{SavePort, SavePortError, SaveSlot};
use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
use rusera_vm_save::text::{TextExtensionSegments, TextReadOptions};
use rusera_vm_save::GameBaseData;
use rusera_vm_session::{
    GameDataResetPort, GotoTitleHostHooks, InputEvent, Session, SessionEvent, SessionOptions,
    SessionSaveBinding, SessionState, WaitKind,
};

/// 合成镜像：只有 MAIN，缺 SYSTEM_TITLE → 启动落默认开屏菜单（WaitInput(OpeningMenu)）。
fn title_missing_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    let zero = b.int_const(0);
    b.add_func(FuncMeta {
        name: "MAIN".to_string(),
        entry: 0,
        end: 1,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.finish().expect("valid title-missing image")
}

fn opening_options() -> SessionOptions {
    SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 100_000,
        ..SessionOptions::default()
    }
}

fn game_base() -> GameBaseData {
    GameBaseData::new(12345, 261116).with_version_defined(Some(true))
}

fn save_meta() -> SaveMeta {
    SaveMeta {
        unique_code: 12345,
        script_version: 261116,
        description: "w28-l4-title-load".to_string(),
    }
}

/// headless 内存槽位端口（字节槽 + 单个旧文本存档）。
#[derive(Default)]
struct MemSavePort {
    slots: BTreeMap<i32, Vec<u8>>,
    text: Option<String>,
}

impl SavePort for MemSavePort {
    fn save_slot(&mut self, slot: i32, payload: &[u8]) -> Result<(), SavePortError> {
        self.slots.insert(slot, payload.to_vec());
        Ok(())
    }
    fn load_slot(&mut self, slot: i32) -> Result<Option<Vec<u8>>, SavePortError> {
        Ok(self.slots.get(&slot).cloned())
    }
    fn list_slots(&mut self) -> Result<Vec<SaveSlot>, SavePortError> {
        Ok(self
            .slots
            .iter()
            .map(|(id, bytes)| SaveSlot {
                id: *id,
                name: format!("save{id:02}.sav"),
                bytes: bytes.len() as u64,
            })
            .collect())
    }
    fn exists(&mut self, slot: i32) -> Result<bool, SavePortError> {
        Ok(self.slots.contains_key(&slot))
    }
    fn delete(&mut self, slot: i32) -> Result<bool, SavePortError> {
        Ok(self.slots.remove(&slot).is_some())
    }
    fn text_save(&mut self, text: &str) -> Result<(), SavePortError> {
        self.text = Some(text.to_string());
        Ok(())
    }
    fn text_load(&mut self) -> Result<Option<String>, SavePortError> {
        Ok(self.text.clone())
    }
}

#[test]
fn opening_menu_choice_one_loads_via_injected_memory_save_port() {
    let mut session = Session::from_image(title_missing_image(), opening_options()).unwrap();
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));

    // 1) 先在同一会话写 RESULT=4242 并存槽 7（真实 SaveBridge 编码）。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 4242)
        .expect("write RESULT");
    let mut port = MemSavePort::default();
    session
        .save_to_slot_with_kernel(
            7,
            &mut port,
            None,
            &game_base(),
            save_meta(),
            &BridgeOptions::default(),
            false,
        )
        .expect("seed save slot 7");

    // 2) 漂移变量后注入同一内存端口为标题读档绑定。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 9999)
        .expect("drift RESULT");
    session.set_save_binding(Some(SessionSaveBinding {
        port: Box::new(port),
        title_load_slot: 7,
        game_base: game_base(),
        text_read_options: None,
    }));

    // 3) 开屏菜单 Choice(1) → tick 走真实读档。
    session.submit_input(InputEvent::Choice(1));
    let report = session.tick(0).expect("opening menu load tick");
    assert_eq!(report.state, SessionState::Title);
    assert_eq!(session.state(), SessionState::Title);
    assert_eq!(session.waiting(), None);
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .expect("read RESULT after load"),
        4242
    );

    let events = session.take_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SessionEvent::SlotLoaded { slot: 7, .. })),
        "expected SlotLoaded event, got {events:?}"
    );
    assert!(!events
        .iter()
        .any(|e| matches!(e, SessionEvent::Fault { .. })));
}

#[test]
fn opening_menu_choice_one_without_port_keeps_event_seam() {
    let mut session = Session::from_image(title_missing_image(), opening_options()).unwrap();
    session.submit_input(InputEvent::Choice(1));
    let report = session.tick(0).expect("seam tick");
    // 无 SavePort：保持开屏菜单等待并发 LoadGameRequested，不伪造读档。
    assert_eq!(report.state, SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    let events = session.take_events();
    assert!(events.contains(&SessionEvent::LoadGameRequested));
    assert!(!events
        .iter()
        .any(|e| matches!(e, SessionEvent::SlotLoaded { .. })));
}

struct ResetStub(Arc<Mutex<bool>>);
impl GameDataResetPort for ResetStub {
    fn reset_game_data(
        &mut self,
        _store: &mut rusera_vm_store::VariableStore,
    ) -> Result<(), String> {
        *self.0.lock().expect("reset flag lock") = true;
        Ok(())
    }
}

struct HooksStub(Arc<Mutex<Vec<&'static str>>>);
impl GotoTitleHostHooks for HooksStub {
    fn clear_display(&mut self) {
        self.0.lock().expect("hooks lock").push("clear_display");
    }
    fn unload_graphic_list(&mut self) {
        self.0
            .lock()
            .expect("hooks lock")
            .push("unload_graphic_list");
    }
    fn set_redraw_normal(&mut self) {
        self.0.lock().expect("hooks lock").push("set_redraw_normal");
    }
    fn reset_style(&mut self) {
        self.0.lock().expect("hooks lock").push("reset_style");
    }
}

#[test]
fn goto_title_clears_transient_state_and_invokes_reset_port() {
    // 无 reset 端口：goto_title 仍清 session 瞬态并回 Title（不伪造变量面重置）。
    let mut session = Session::from_image(title_missing_image(), opening_options()).unwrap();
    assert_eq!(session.state(), SessionState::WaitInput);
    session.goto_title().expect("goto_title without reset port");
    assert_eq!(session.state(), SessionState::Title);
    assert_eq!(session.waiting(), None);

    // 注入 reset 端口 + 场景待消费 + 输入队列：goto_title 全部清理并回调 reset。
    let mut session = Session::from_image(title_missing_image(), opening_options()).unwrap();
    session.submit_input(InputEvent::Choice(1));
    session.request_scene_change();
    assert!(session.kernel().scene_gate_pending());

    let flag = Arc::new(Mutex::new(false));
    session.set_game_data_reset(Some(Box::new(ResetStub(flag.clone()))));
    session.goto_title().expect("goto_title with reset port");

    assert_eq!(session.state(), SessionState::Title);
    assert_eq!(session.waiting(), None);
    assert!(!session.kernel().scene_gate_pending());
    assert!(*flag.lock().expect("reset flag lock"));

    // 输入队列已清：下一 tick 经标题泵重入开屏菜单，且不产生 InputConsumed。
    let report = session
        .tick(0)
        .expect("title reentry tick after goto_title");
    assert_eq!(report.state, SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    let events = session.take_events();
    assert!(!events
        .iter()
        .any(|e| matches!(e, SessionEvent::InputConsumed(_))));
}

#[test]
fn goto_title_rearms_title_menu_on_next_tick() {
    let mut session = Session::from_image(title_missing_image(), opening_options()).unwrap();
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));

    session.goto_title().expect("goto_title");
    // goto_title 当拍只回 Title 空闲，不立即同步重泵。
    assert_eq!(session.state(), SessionState::Title);
    assert_eq!(session.waiting(), None);

    // 下一 tick 经现有 start_title 泵重入开屏菜单（缺 SYSTEM_TITLE → OpeningMenu）。
    let report = session.tick(0).expect("title reentry tick");
    assert_eq!(report.state, SessionState::WaitInput);
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
}

/// W28-L4r23：WAIT_INPUT 相位（kernel.phase=Running、帧/awaiting 挂起）调 goto_title
/// 后，下一 tick Title 臂 start_title 重入不得撞 CallError::InCall（l1 r18 实测缺口）。
#[test]
fn goto_title_from_wait_input_resets_exec_call_stack_for_next_title_tick() {
    // SYSTEM_TITLE 打一行后 WAIT_INPUT 挂起（kernel 调用栈仍在、phase=Running）。
    let mut b = ProgramBuilder::new();
    let form = b.template_form("title-wait", &[]);
    let seven = b.int_const(7);
    b.add_func(FuncMeta {
        name: "SYSTEM_TITLE".to_string(),
        entry: 0,
        end: 3,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    let image = b.finish().expect("valid wait image");

    let mut session = Session::from_image(image, opening_options()).unwrap();
    let first = session.tick(0).expect("first tick reaches wait");
    assert_eq!(first.state, SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));

    // WAIT_INPUT 相位 goto_title：当拍成功（hooks/reset 闭环），回 Title 待下一 tick。
    session.goto_title().expect("goto_title from WAIT_INPUT");
    assert_eq!(session.state(), SessionState::Title);
    assert_eq!(session.waiting(), None);

    // 下一 tick Title 臂经 start_title 重入 SYSTEM_TITLE：未复位 exec 调用栈会在此
    // 撞 CallError::InCall（tick Err）；复位后正常重入并再次停在 WAIT_INPUT。
    let report = session
        .tick(0)
        .expect("title reentry after goto_title must not hit InCall");
    assert_eq!(report.state, SessionState::WaitInput);
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));
}

#[test]
fn goto_title_invokes_host_hooks_in_order_and_default_resets_store() {
    let mut session = Session::from_image(title_missing_image(), opening_options()).unwrap();
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 7777)
        .expect("seed RESULT");

    let calls = Arc::new(Mutex::new(Vec::new()));
    session.set_goto_title_hooks(Some(Box::new(HooksStub(calls.clone()))));

    session.goto_title().expect("goto_title");

    // 钩子顺序对齐 Kotlin：clearDisplay → UnloadGraphicList → setRedraw → resetStyle。
    assert_eq!(
        *calls.lock().expect("hooks lock"),
        vec![
            "clear_display",
            "unload_graphic_list",
            "set_redraw_normal",
            "reset_style"
        ]
    );
    assert_eq!(session.state(), SessionState::Title);
    // 无注入 reset 端口：缺省 ComposedStoreReset 清掉全局标量（RESULT 归 g_int 银行）。
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .unwrap_or(0),
        0
    );
}

#[test]
fn fs_binding_defaults_float9_and_builder_overrides() {
    let tmp = std::env::temp_dir().join("w28-l4-session-fs-binding-r18");
    let binding = SessionSaveBinding::fs(tmp.clone(), 7, game_base());
    assert_eq!(
        binding.text_read_options,
        Some(SessionSaveBinding::pc4981_float9_read_options())
    );
    assert_eq!(
        binding.text_read_options.unwrap().segments,
        TextExtensionSegments::Float9
    );

    // builder 可显式回退 Classic6（4.980 档）或 None（save crate 默认）。
    let classic = SessionSaveBinding::fs(tmp.clone(), 7, game_base()).with_text_read_options(Some(
        TextReadOptions {
            segments: TextExtensionSegments::Classic6,
            ..TextReadOptions::default()
        },
    ));
    assert_eq!(
        classic.text_read_options.unwrap().segments,
        TextExtensionSegments::Classic6
    );

    let disabled = SessionSaveBinding::fs(tmp, 7, game_base()).with_text_read_options(None);
    assert_eq!(disabled.text_read_options, None);
}

#[test]
fn opening_menu_choice_one_loads_float9_text_save_via_binding_options() {
    let mut session = Session::from_image(title_missing_image(), opening_options()).unwrap();
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 4242)
        .expect("write RESULT");

    // 写 Float9 文本 Normal 档（system_save_in_binary=false）到内存端口。
    let mut port = MemSavePort::default();
    let float9_text = BridgeOptions {
        system_save_in_binary: false,
        text_segments: TextExtensionSegments::Float9,
        ..BridgeOptions::default()
    };
    session
        .save_to_slot_with_kernel(
            7,
            &mut port,
            None,
            &game_base(),
            save_meta(),
            &float9_text,
            false,
        )
        .expect("seed Float9 text save");

    // 漂移后注入带 Float9 读选项的标题读档绑定。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 9999)
        .expect("drift RESULT");
    session.set_save_binding(Some(SessionSaveBinding {
        port: Box::new(port),
        title_load_slot: 7,
        game_base: game_base(),
        text_read_options: Some(SessionSaveBinding::pc4981_float9_read_options()),
    }));

    session.submit_input(InputEvent::Choice(1));
    let report = session.tick(0).expect("float9 opening menu load tick");
    assert_eq!(report.state, SessionState::Title);
    assert_eq!(session.state(), SessionState::Title);
    assert_eq!(session.waiting(), None);
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .expect("read RESULT"),
        4242
    );
    let events = session.take_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SessionEvent::SlotLoaded { slot: 7, .. })),
        "expected SlotLoaded, got {events:?}"
    );
}
