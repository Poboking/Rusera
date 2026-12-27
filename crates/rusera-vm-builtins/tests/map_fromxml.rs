//! W26-L2 MAP_FROMXML 端到端冒烟（Kotlin fn/MapDataTableMethods.kt:563-586）。
//!
//! 经 stateful 活分派（map.rs `invoke` → datatable.rs `parse_map_xml_pairs`），
//! 覆盖：往返写入、合并不清空、缺表返 0、解析错 CodeEE、非 map 根 no-op、残缺 `<p>` 跳过。
#![forbid(unsafe_code)]

use rusera_vm_builtins::stateful::{
    invoke_stateful_named, is_implemented, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_builtins::resolve_id;
use rusera_vm_types::{ErbError, ErbStr, Value};

fn s(v: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(v)))
}
fn call(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    invoke_stateful_named(name, args, ctx)
}

fn int_of(r: Result<Value, ErbError>) -> i64 {
    match r {
        Ok(Value::Int(v)) => v,
        Ok(_) => panic!("expected Int"),
        Err(e) => panic!("expected Int, got {e:?}"),
    }
}

fn str_of(r: Result<Value, ErbError>) -> String {
    match r {
        Ok(Value::Str(v)) => v.to_string(),
        Ok(_) => panic!("expected Str"),
        Err(e) => panic!("expected Str, got {e:?}"),
    }
}

fn code_msg(r: Result<Value, ErbError>) -> String {
    match r {
        Err(ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected Code error, got {other:?}"),
    }
}

#[test]
fn map_fromxml_roundtrip_and_merge() {
    let mut state = StatefulState::new();
    let hosts = Hosts::default();
    let mut ctx = StatefulContext::new(hosts, &mut state);

    assert_eq!(int_of(call("MAP_CREATE", &[s("m")], &mut ctx)), 1);
    // 预置旧键 old=keep，验证合并不清空。
    assert_eq!(int_of(call("MAP_SET", &[s("m"), s("old"), s("keep")], &mut ctx)), 1);

    let xml = "<map><p><k>a</k><v>1</v></p><p><k>b</k><v>2</v></p><p><k>old</k><v>new</v></p></map>";
    assert_eq!(int_of(call("MAP_FROMXML", &[s("m"), s(xml)], &mut ctx)), 1);

    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("a")], &mut ctx)), "1");
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("b")], &mut ctx)), "2");
    // 同键覆盖为新值。
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("old")], &mut ctx)), "new");
    // 合并：未在 XML 中出现的旧键保留（此处 old 被覆盖，另加一个未动键验证）。
    assert_eq!(int_of(call("MAP_SET", &[s("m"), s("untouched"), s("x")], &mut ctx)), 1);
    let xml2 = "<map><p><k>a</k><v>9</v></p></map>";
    assert_eq!(int_of(call("MAP_FROMXML", &[s("m"), s(xml2)], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("a")], &mut ctx)), "9");
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("untouched")], &mut ctx)), "x");
    assert_eq!(int_of(call("MAP_SIZE", &[s("m")], &mut ctx)), 4);
}

#[test]
fn map_fromxml_missing_map_returns_zero_before_parse() {
    let mut state = StatefulState::new();
    let hosts = Hosts::default();
    let mut ctx = StatefulContext::new(hosts, &mut state);
    // 缺表：即使 XML 非法也先返 0（Kotlin :564 先判存在）。
    assert_eq!(
        int_of(call("MAP_FROMXML", &[s("nope"), s("<map><p>")], &mut ctx)),
        0
    );
}

#[test]
fn map_fromxml_parse_error_is_codeee() {
    let mut state = StatefulState::new();
    let hosts = Hosts::default();
    let mut ctx = StatefulContext::new(hosts, &mut state);
    assert_eq!(int_of(call("MAP_CREATE", &[s("m")], &mut ctx)), 1);
    let msg = code_msg(call("MAP_FROMXML", &[s("m"), s("<map><p>")], &mut ctx));
    assert!(msg.contains("MAP_FROMXML函数"), "{msg}");
    assert!(msg.contains("解析错误"), "{msg}");
}

#[test]
fn map_fromxml_nonmap_root_and_malformed_p() {
    let mut state = StatefulState::new();
    let hosts = Hosts::default();
    let mut ctx = StatefulContext::new(hosts, &mut state);
    assert_eq!(int_of(call("MAP_CREATE", &[s("m")], &mut ctx)), 1);
    assert_eq!(int_of(call("MAP_SET", &[s("m"), s("k"), s("v")], &mut ctx)), 1);

    // 非 map 根：成功 no-op 返 1，既有条目不动（Kotlin :578）。
    assert_eq!(int_of(call("MAP_FROMXML", &[s("m"), s("<other/>")], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("k")], &mut ctx)), "v");

    // 残缺 <p>（缺 <v>）跳过；合法 <p> 仍收录。
    let xml = "<map><p><k>bad</k></p><p><k>ok</k><v>yes</v></p></map>";
    assert_eq!(int_of(call("MAP_FROMXML", &[s("m"), s(xml)], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("bad")], &mut ctx)), "");
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("ok")], &mut ctx)), "yes");
}

#[test]
fn map_fromxml_is_implemented() {
    let id = resolve_id("MAP_FROMXML").expect("MAP_FROMXML in registry");
    assert!(is_implemented(id));
}

#[test]
fn map_fromxml_preserves_valid_surrogate_pairs_and_rejects_lone_surrogates() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    assert_eq!(int_of(call("MAP_CREATE", &[s("m")], &mut ctx)), 1);
    let valid = "<map><p><k>😀</k><v>🌍</v></p></map>";
    assert_eq!(int_of(call("MAP_FROMXML", &[s("m"), s(valid)], &mut ctx)), 1);
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("😀")], &mut ctx)), "🌍");
    assert_eq!(int_of(call("MAP_SET", &[s("m"), s("sentinel"), s("keep")], &mut ctx)), 1);
    let mut bad_units: Vec<u16> = "<map><p><k>".encode_utf16().collect();
    bad_units.push(0xD800);
    bad_units.extend("</k><v>x</v></p></map>".encode_utf16());
    let bad = Some(Value::Str(ErbStr::from_units(&bad_units)));
    let msg = code_msg(call("MAP_FROMXML", &[s("m"), bad], &mut ctx));
    assert!(msg.contains("MAP_FROMXML函数"), "{msg}");
    assert!(msg.contains("未配对的 UTF-16 代理项"), "{msg}");
    assert_eq!(int_of(call("MAP_SIZE", &[s("m")], &mut ctx)), 2);
    assert_eq!(str_of(call("MAP_GET", &[s("m"), s("sentinel")], &mut ctx)), "keep");
}
