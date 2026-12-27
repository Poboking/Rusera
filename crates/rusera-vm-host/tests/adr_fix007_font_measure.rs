//! ADR-FIX-007：ConfigPort 有效字号（GETCONFIG/callback 同源）+ 字体像素 measure 注入 API。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rusera_vm_host::HostBundle;
use rusera_vm_ports::host_state::{FontMeasurePort, TextMeasureRequest};

#[test]
fn effective_font_size_default_and_table_share_getconfig_path() {
    let mut host = HostBundle::new();
    assert_eq!(host.effective_font_size(), 18);
    host.set_config_int("FontSize", 24);
    assert_eq!(host.effective_font_size(), 24);
    // GETCONFIG 读到同一份值（只读查询本身不写表）。
    let via_getconfig = host
        .invoke_stateful_named("GETCONFIG", &[Some(rusera_vm_types::Value::Str(rusera_vm_types::ErbStr::from_str("FONTSIZE")))])
        .expect("GETCONFIG(FONTSIZE)");
    assert_eq!(via_getconfig, rusera_vm_types::Value::Int(24));
}

#[test]
fn effective_font_size_supports_mutable_callback_host() {
    let mut host = HostBundle::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let mut next = 26i64;
    host.set_config_callback(move |key| {
        if key == &rusera_vm_types::ErbStr::from_str("FONTSIZE") {
            calls2.fetch_add(1, Ordering::SeqCst);
            next += 4;
            Some(rusera_vm_ports::host_state::ConfigTerm::Int(next))
        } else {
            None
        }
    });
    assert_eq!(host.effective_font_size(), 30);
    assert_eq!(host.effective_font_size(), 34);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "live callback queried on every read");
}

#[test]
fn font_measure_port_is_injectable_optional_and_preserves_request_fields() {
    let mut host = HostBundle::new();
    assert!(!host.has_font_measure_port());
    assert!(host.font_measure_port().is_none());
    let req = TextMeasureRequest {
        text: "AB".into(),
        text_units: "AB".encode_utf16().collect(),
        font_name: "Noto Sans".into(),
        font_size_px: 24,
        style_mask: 1 | 8,
        char_space: 2,
    };
    // 未接线是可观测的 None，不是 0 宽。
    assert_eq!(host.measure_text_run(&req), None);

    let mut seen = Vec::new();
    host.set_font_measure_callback(move |r| {
        seen.push(r.clone());
        // 真实字体量宽替身：字号 * 码点数 + 样式位 + 字距。
        Some(r.font_size_px * r.text.chars().count() as i64 + i64::from(r.style_mask) + r.char_space)
    });
    assert!(host.has_font_measure_port());
    assert_eq!(host.measure_text_run(&req), Some(59));
    assert_eq!(host.font_measure_port().unwrap().measure_text_run(&TextMeasureRequest { text: String::new(), text_units: Vec::new(), ..req.clone() }), Some(11));

    // 实现自定义 trait 端口也可注入；None 结果原样透出。
    struct NoGlyph;
    impl FontMeasurePort for NoGlyph {
        fn measure_text_run(&mut self, _request: &TextMeasureRequest) -> Option<i64> {
            None
        }
    }
    host.set_font_measure_port(Some(Box::new(NoGlyph)));
    assert_eq!(host.measure_text_run(&req), None);
    host.clear_font_measure();
    assert!(!host.has_font_measure_port());
    assert_eq!(host.measure_text_run(&req), None);
}

#[test]
fn measure_request_carries_utf16_units_losslessly_for_pairs_and_lone_surrogates() {
    let mut host = HostBundle::new();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = Arc::clone(&seen);
    host.set_font_measure_callback(move |req| {
        seen2.lock().unwrap().push(req.clone());
        // 量宽实现只读权威 units，绝不依赖 lossy 的 text 字段。
        Some(req.text_units.len() as i64 * 10)
    });
    // 合法 surrogate pair：😀 = D83D DE00，两 unit 与 UTF-8 投影一致。
    let pair = TextMeasureRequest::from_units(
        vec![0xD83D, 0xDE00],
        "Noto".into(),
        24,
        0,
        0,
    );
    assert_eq!(pair.text, "😀");
    assert_eq!(host.measure_text_run(&pair), Some(20));
    // 孤立高代理 + ASCII：无损进端口，兼容投影为 U+FFFD + A。
    let lone = TextMeasureRequest::from_units(
        vec![0xD800, b'A' as u16],
        "Noto".into(),
        24,
        2,
        1,
    );
    assert_eq!(lone.text_units, vec![0xD800, b'A' as u16]);
    assert_eq!(lone.text, "\u{FFFD}A");
    assert_eq!(lone.text, String::from_utf16_lossy(&lone.text_units));
    assert_eq!(host.measure_text_run(&lone), Some(20));
    let got = seen.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].text_units, pair.text_units);
    assert_eq!(got[1].text_units, lone.text_units);
    assert_eq!(got[1].text, lone.text);
}
