//! L31-P3-7：session 默认 HostQueryPort、活屏幕、字体表、运行期上下文与显式覆盖。
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

use rusera_vm_config::EffectiveConfig;
use rusera_vm_exec::{
    ExprIdx, FlatImage, FuncMeta, OP_RETURN, OP_WAIT_INPUT, ProgramBuilder, ScriptScreenState, Site,
};
use rusera_vm_host::HostQueryState;
use rusera_vm_ports::host_state::{DebugContext, HostQueryPort, LastLoadInfo};
use rusera_vm_session::{
    ConsoleBuiltinHostConfig, ConsoleScreenQuery, InputEvent, Session, SessionHostQuery,
    SessionOptions,
};
use rusera_vm_types::ErbStr;

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

/// SYSTEM_TITLE 先等一次输入，让测试有机会在真实查询前注入状态；随后 RETURN expr。
fn wait_then(build: impl FnOnce(&mut ProgramBuilder) -> ExprIdx) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    let expr = build(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr });
    b.finish().expect("valid host-query session image")
}

fn wait_builtin(name: &str, arg: Option<&str>) -> Session<FlatImage> {
    let image = wait_then(|b| match arg {
        Some(s) => {
            let a = b.str_const(s);
            b.add_func_call(name, &[a])
        }
        None => b.add_func_call(name, &[]),
    });
    let s = Session::from_image(image, SessionOptions::default()).expect("session opens");
    assert_eq!(s.state(), rusera_vm_session::SessionState::WaitInput);
    s
}

fn resume_i64(mut s: Session<FlatImage>) -> i64 {
    resume_i64_ref(&mut s)
}

fn resume_i64_ref(s: &mut Session<FlatImage>) -> i64 {
    s.submit_input(InputEvent::Line("go".to_string()));
    let report = s.tick(1).expect("resume to RETURN");
    assert_eq!(report.state, rusera_vm_session::SessionState::Finished);
    report.returned.expect("returned integer")
}

fn wait_sys_int(name: &str) -> Session<FlatImage> {
    let image = wait_then(|b| {
        let rec = b.add_sys_ref(name, &[]);
        b.var_expr(rusera_vm_exec::VarRef::SysInt(rec))
    });
    Session::from_image(image, SessionOptions::default()).expect("int pseudo session")
}

fn wait_sys_str_eq(name: &str, expected: &str) -> Session<FlatImage> {
    let image = wait_then(|b| {
        let rec = b.add_sys_ref(name, &[]);
        let sys = b.var_expr(rusera_vm_exec::VarRef::SysStr(rec));
        let lit = b.str_const(expected);
        b.add_expr(rusera_vm_exec::EXPR_EQ, sys, lit)
    });
    Session::from_image(image, SessionOptions::default()).expect("str pseudo session")
}

fn load_info() -> LastLoadInfo {
    LastLoadInfo {
        version: 42,
        number: 7,
        text: ErbStr::from_str("state-slot7"),
    }
}

fn debug_context() -> DebugContext {
    DebugContext {
        line: 321,
        file: ErbStr::from_str("state.ERB"),
        function: ErbStr::from_str("STATE_FN"),
    }
}

fn fill_injected_state(handle: &SessionHostQuery) {
    handle.set_last_load_info(Some(load_info()));
    handle.set_timeout(Some(true));
    handle.set_debug_context(Some(debug_context()));
    handle.set_emuera_version(Some("4.981.session-injected".to_string()));
}

#[test]
fn default_session_installs_adapter_and_real_exec_reads_default_console_size() {
    let s = wait_builtin("CLIENTWIDTH", None);
    {
        let port = s.host().host_query_port().expect("session default adapter installed");
        assert!(port.font_available("黑体"));
        assert!(port.font_available("Saitamaar"));
        assert!(!port.font_available("missing-font"));
        assert_eq!(port.client_pixel_size(), Some((760, 461)));
        assert!(port.last_load_info().is_none());
        assert_eq!(port.is_timeout(), None);
        assert!(port.debug_context().is_none());
        assert!(port.emuera_version().is_none());
    }
    let snap = s.host_query_snapshot();
    assert_eq!(snap.client_pixel_size, Some((760, 461)));
    assert_eq!(snap.last_load_info, None);
    // 实跑 exec 内置：读的是 session 适配器/ConsoleBuiltinHost 出厂折算，不再是 COMPAT 1863。
    assert_eq!(resume_i64(s), 760);
    assert_eq!(resume_i64(wait_builtin("CLIENTHEIGHT", None)), 461);
}

#[test]
fn default_session_runtime_context_is_none_and_exec_keeps_compat_fallback() {
    assert_eq!(resume_i64(wait_sys_int("LASTLOAD_VERSION")), -1);
    assert_eq!(resume_i64(wait_sys_int("LASTLOAD_NO")), -1);
    assert_eq!(resume_i64(wait_sys_str_eq("LASTLOAD_TEXT", "")), 1);
    assert_eq!(resume_i64(wait_sys_int("ISTIMEOUT")), 0);
    assert_eq!(resume_i64(wait_sys_int("__LINE__")), 0);
    assert_eq!(resume_i64(wait_sys_str_eq("__FILE__", "")), 1);
    assert_eq!(resume_i64(wait_sys_str_eq("__FUNCTION__", "")), 1);
    assert_eq!(resume_i64(wait_sys_str_eq("EMUERA_VERSION", "1.824.0.0")), 1);
}

#[test]
fn live_script_screen_state_updates_console_size_and_real_exec_atomically() {
    let mut s = wait_builtin("CLIENTWIDTH", None);
    let screen = Arc::new(ScriptScreenState::new(1200, 800, 32));
    s.set_screen_state(Some(screen.clone()));
    // ConsoleBuiltinHost 默认脚本字号 18：1200*18/32=675，800*18/32=450。
    assert_eq!(
        s.host().host_query_port().unwrap().client_pixel_size(),
        Some((675, 450))
    );
    assert_eq!(resume_i64_ref(&mut s), 675);

    // 同一 Arc 的原子量更新立即反映到端口；无重新注入/缓存失效步骤。
    screen.update(1600, 960, Some(36));
    assert_eq!(
        s.host().host_query_port().unwrap().client_pixel_size(),
        Some((800, 480))
    );
    assert_eq!(s.host_query_snapshot().client_pixel_size, Some((800, 480)));
    let mut h = wait_builtin("CLIENTHEIGHT", None);
    h.set_screen_state(Some(screen));
    assert_eq!(resume_i64(h), 480);
}

#[test]
fn console_screen_query_shared_with_session_scales_and_tracks_replacement() {
    let mut s = wait_builtin("CLIENTHEIGHT", None);
    let cfg = ConsoleBuiltinHostConfig {
        font_size: 24,
        device_font_pixel_size: 36,
        ..ConsoleBuiltinHostConfig::default()
    };
    let query = ConsoleScreenQuery::new(cfg);
    let live = Arc::new(ScriptScreenState::new(1500, 900, 36));
    query.set_screen_state(Some(live.clone()));
    s.attach_console_screen_query(query.clone());
    // ceil(1500*24/36)=1000；900*24/36=600。
    assert_eq!(
        s.host().host_query_port().unwrap().client_pixel_size(),
        Some((1000, 600))
    );
    assert_eq!(resume_i64_ref(&mut s), 600);
    live.update(1800, 1200, Some(36));
    assert_eq!(
        s.host().host_query_port().unwrap().client_pixel_size(),
        Some((1200, 800))
    );
    query.set_screen_state(None);
    // 无活屏幕回到同一 ConsoleBuiltinHostConfig 的配置折算。
    assert_eq!((query.client_width_script_px(), query.client_height_script_px()), (507, 308));
}

#[test]
fn effective_font_config_is_registered_and_host_query_fonts_are_injectable() {
    let mut map = HashMap::new();
    // 键用导出的 ConfigSpec.en_label（解析器大小写不敏感），不是 ConfigKey 枚举名。
    map.insert("Font name".to_string(), "霞鹜文楷".to_string());
    map.insert("Font size".to_string(), "24".to_string());
    let effective = EffectiveConfig::from_config_map(&map);
    assert_eq!(effective.font_name(), "霞鹜文楷");
    assert_eq!(effective.font_size, 24);
    let image = wait_then(|b| {
        let a = b.str_const("霞鹜文楷");
        b.add_func_call("CHKFONT", &[a])
    });
    let opts = SessionOptions {
        effective_config: Some(effective),
        ..SessionOptions::default()
    };
    let s = Session::from_image(image, opts).expect("effective font session");
    let port = s.host().host_query_port().unwrap();
    assert!(port.font_available("霞鹜文楷"), "FONT NAME 生效配置必须登记");
    assert!(port.font_available("黑体"));
    assert!(!port.font_available("not-installed"));
    assert_eq!(resume_i64(s), 1);

    let mut s = wait_builtin("CHKFONT", Some("平台实测字体"));
    let handle = s.host_query_handle();
    handle.set_fonts(["平台实测字体"]);
    {
        let port = s.host().host_query_port().unwrap();
        assert!(port.font_available("平台实测字体"));
        assert!(!port.font_available("黑体"), "set_fonts 是真实可用表替换");
    }
    assert_eq!(resume_i64(s), 1);
    // 新 session 回到默认表，未登记的平台字体明确不可用（不是恒 true）。
    assert_eq!(resume_i64(wait_builtin("CHKFONT", Some("平台实测字体"))), 0);
}

#[test]
fn session_injected_load_timeout_debug_version_drive_port_and_real_exec() {
    let s = wait_sys_int("LASTLOAD_VERSION");
    fill_injected_state(&s.host_query_handle());
    {
        let port = s.host().host_query_port().unwrap();
        assert_eq!(port.last_load_info(), Some(load_info()));
        assert_eq!(port.is_timeout(), Some(true));
        assert_eq!(port.debug_context(), Some(debug_context()));
        assert_eq!(port.emuera_version().as_deref(), Some("4.981.session-injected"));
    }
    assert_eq!(resume_i64(s), 42);
    let s = wait_sys_int("LASTLOAD_NO");
    fill_injected_state(&s.host_query_handle());
    assert_eq!(resume_i64(s), 7);
    let s = wait_sys_int("ISTIMEOUT");
    fill_injected_state(&s.host_query_handle());
    assert_eq!(resume_i64(s), 1);
    let s = wait_sys_int("__LINE__");
    fill_injected_state(&s.host_query_handle());
    assert_eq!(resume_i64(s), 321);
    for (name, expected) in [
        ("LASTLOAD_TEXT", "state-slot7"),
        ("__FILE__", "state.ERB"),
        ("__FUNCTION__", "STATE_FN"),
        ("EMUERA_VERSION", "4.981.session-injected"),
    ] {
        let s = wait_sys_str_eq(name, expected);
        fill_injected_state(&s.host_query_handle());
        assert_eq!(resume_i64(s), 1, "{name} real exec exact value");
    }
}

#[test]
fn explicit_host_query_state_override_wins_over_session_adapter() {
    let custom = HostQueryState::new()
        .with_fonts(["state-only"])
        .with_client_pixel_size(321, 222)
        .with_last_load_info(load_info())
        .with_timeout(true)
        .with_debug_context(debug_context())
        .with_emuera_version("7.7.state");
    let mut s = wait_builtin("CLIENTWIDTH", None);
    s.host_mut().set_host_query_state(custom);
    {
        let port = s.host().host_query_port().unwrap();
        assert!(port.font_available("state-only"));
        assert!(!port.font_available("黑体"));
        assert_eq!(port.client_pixel_size(), Some((321, 222)));
        assert_eq!(port.emuera_version().as_deref(), Some("7.7.state"));
    }
    // 显式状态覆盖后，改 session 默认适配器不应穿透覆盖。
    s.host_query_handle().set_fonts(["adapter-only"]);
    let port = s.host().host_query_port().unwrap();
    assert!(port.font_available("state-only"));
    assert!(!port.font_available("adapter-only"));
    assert_eq!(resume_i64(s), 321);

    // install_host 在默认适配器之后运行，构造期显式覆盖同样优先。
    let image = wait_then(|b| {
        let a = b.str_const("installed-only");
        b.add_func_call("CHKFONT", &[a])
    });
    let state = HostQueryState::new()
        .with_fonts(["installed-only"])
        .with_client_pixel_size(455, 333);
    let s = Session::from_image_with_global_game_save_and_host(
        image,
        SessionOptions::default(),
        None,
        None,
        |host| host.set_host_query_state(state),
    )
    .expect("install_host override session");
    let port = s.host().host_query_port().unwrap();
    assert!(port.font_available("installed-only"));
    assert_eq!(port.client_pixel_size(), Some((455, 333)));
    assert_eq!(resume_i64(s), 1);
}

struct CustomPort;

impl HostQueryPort for CustomPort {
    fn font_available(&self, name: &str) -> bool {
        name == "port-only"
    }
    fn client_pixel_size(&self) -> Option<(i64, i64)> {
        Some((432, 210))
    }
    fn last_load_info(&self) -> Option<LastLoadInfo> {
        Some(LastLoadInfo {
            version: 11,
            number: 3,
            text: ErbStr::from_str("port-slot3"),
        })
    }
    fn is_timeout(&self) -> Option<bool> {
        Some(false)
    }
    fn debug_context(&self) -> Option<DebugContext> {
        Some(DebugContext {
            line: 65,
            file: ErbStr::from_str("port.ERB"),
            function: ErbStr::from_str("PORT_FN"),
        })
    }
    fn emuera_version(&self) -> Option<String> {
        Some("9.8.7.port".to_string())
    }
}

#[test]
fn explicit_custom_host_query_port_override_drives_real_exec() {
    let mut s = wait_builtin("CLIENTHEIGHT", None);
    s.host_mut().set_host_query_port(Some(Box::new(CustomPort)));
    {
        let port = s.host().host_query_port().unwrap();
        assert!(port.font_available("port-only"));
        assert!(!port.font_available("黑体"));
        assert_eq!(port.client_pixel_size(), Some((432, 210)));
        assert_eq!(port.last_load_info().unwrap().version, 11);
        assert_eq!(port.is_timeout(), Some(false));
        assert_eq!(port.debug_context().unwrap().function, ErbStr::from_str("PORT_FN"));
        assert_eq!(port.emuera_version().as_deref(), Some("9.8.7.port"));
    }
    assert_eq!(resume_i64(s), 210);
}

#[test]
fn removing_session_port_keeps_exec_compat_defaults() {
    let mut s = wait_builtin("CLIENTWIDTH", None);
    s.host_mut().set_host_query_port(None);
    assert!(s.host().host_query_port().is_none());
    assert_eq!(resume_i64(s), 1863);
    let mut s = wait_sys_str_eq("EMUERA_VERSION", "1.824.0.0");
    s.host_mut().set_host_query_port(None);
    assert_eq!(resume_i64(s), 1);
}
