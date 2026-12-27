//! W20-L5 P1-2：MONEYSTR 接宿主 ConfigPort 的 MoneyLabel/MoneyFirst。
//!
//! 语义权威：C# `FunctionMethodCreator.cs:3873-3921`（MoneyStrMethod）、
//! `ConfigData.cs:159-160`（出厂 `MoneyLabel="$"`、`MoneyFirst=true`）。
//! 迁移前 MONEYSTR 在 pure 层写死 `$` 前缀；本测试锁定：
//! 1. 无 ConfigPort / 键缺失时回退 C# 工厂默认（不是假成功，格式化真实执行）；
//! 2. ConfigPort 注入标签与前后位置后按配置产出；
//! 3. 路由已从 pure 迁到 stateful Config 域；
//! 4. 非法格式/参数类型仍走 CodeEE。

use rusera_vm_builtins::stateful::{
    invoke_stateful_named, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_builtins::{handler_group, resolve_id};
use rusera_vm_ports::host_state::{ConfigPort, ConfigTerm};
use rusera_vm_types::{ErbError, ErbStr, Value};

fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}
fn s(v: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(v)))
}

#[derive(Clone)]
struct FakeConfig {
    terms: Vec<(&'static str, ConfigTerm)>,
}

impl FakeConfig {
    fn new(terms: Vec<(&'static str, ConfigTerm)>) -> Self {
        Self { terms }
    }
}

impl ConfigPort for FakeConfig {
    fn config_term(&mut self, key: &ErbStr) -> Option<ConfigTerm> {
        let k = key.to_string();
        self.terms
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&k))
            .map(|(_, term)| term.clone())
    }
}

fn call<P: ConfigPort>(cfg: Option<P>, args: &[Option<Value>]) -> Result<String, ErbError> {
    let mut state = StatefulState::new();
    let mut cfg = cfg;
    let mut hosts = Hosts::default();
    if let Some(port) = cfg.as_mut() {
        hosts.set_config(Some(port as &mut dyn ConfigPort));
    }
    let mut ctx = StatefulContext::new(hosts, &mut state);
    let out = invoke_stateful_named("MONEYSTR", args, &mut ctx);
    drop(ctx);
    match out {
        Ok(Value::Str(v)) => Ok(v.to_string()),
        Ok(other) => panic!("MONEYSTR 应返回字符串，实际 {other:?}"),
        Err(e) => Err(e),
    }
}

fn expect_str<P: ConfigPort>(cfg: Option<P>, args: &[Option<Value>]) -> String {
    call(cfg, args).expect("MONEYSTR 应成功")
}

fn expect_default(args: &[Option<Value>]) -> String {
    expect_str::<FakeConfig>(None, args)
}

#[test]
fn moneystr_routes_to_stateful_config_domain() {
    let id = resolve_id("MONEYSTR").expect("MONEYSTR 在活注册表");
    // 已离开 pure 分派（否则 expr.rs 纯函数分支会绕过配置）。
    assert_eq!(handler_group(id), None, "MONEYSTR 不应再归 pure");
    let group = rusera_vm_builtins::stateful::handler_group(id);
    assert_eq!(
        group,
        Some(rusera_vm_builtins::stateful::StatefulGroup::Config),
        "MONEYSTR 应归 Config 有状态域"
    );
}

#[test]
fn moneystr_factory_defaults_without_port() {
    // 无 ConfigPort：C# 出厂默认 label="$"、MoneyFirst=true。
    assert_eq!(expect_default(&[i(1234)]), "$1234");
    assert_eq!(expect_default(&[i(-42)]), "$-42");
    assert_eq!(expect_default(&[i(1234), s("N0")]), "$1,234");
    assert_eq!(expect_default(&[i(1234), None]), "$1234");
}

#[test]
fn moneystr_label_prefix_when_money_first_true() {
    let cfg = FakeConfig::new(vec![
        ("MONEYLABEL", ConfigTerm::Str(ErbStr::from_str("￥"))),
        ("MONEYFIRST", ConfigTerm::Int(1)),
    ]);
    assert_eq!(expect_str(Some(cfg.clone()), &[i(1234)]), "￥1234");
    // 显式格式串仍生效。
    assert_eq!(
        expect_str(Some(cfg), &[i(1234), s("N0")]),
        "￥1,234"
    );
}

#[test]
fn moneystr_label_suffix_when_money_first_false() {
    let cfg = FakeConfig::new(vec![
        ("MONEYLABEL", ConfigTerm::Str(ErbStr::from_str("円"))),
        ("MONEYFIRST", ConfigTerm::Int(0)),
    ]);
    assert_eq!(expect_str(Some(cfg), &[i(1234)]), "1234円");
    // 字符串形态布尔也接受（宿主测试双写 Str 时）。
    let cfg_str = FakeConfig::new(vec![
        ("MONEYLABEL", ConfigTerm::Str(ErbStr::from_str("元"))),
        ("MONEYFIRST", ConfigTerm::Str(ErbStr::from_str("false"))),
    ]);
    assert_eq!(expect_str(Some(cfg_str), &[i(7)]), "7元");
}

#[test]
fn moneystr_missing_keys_fall_back_to_factory_defaults() {
    // 端口存在但未配置这两个键：仍回退 "$"/true，而非报错或空标签。
    let cfg = FakeConfig::new(vec![("OTHER", ConfigTerm::Int(1))]);
    assert_eq!(expect_str(Some(cfg), &[i(99)]), "$99");
}

#[test]
fn moneystr_numeric_label_is_stringified() {
    let cfg = FakeConfig::new(vec![("MONEYLABEL", ConfigTerm::Int(9))]);
    assert_eq!(expect_str(Some(cfg), &[i(3)]), "93");
}

#[test]
fn moneystr_bad_format_and_type_are_code_errors() {
    let err = call::<FakeConfig>(None, &[i(1), s("Q")]).expect_err("非法格式应报错");
    let msg = match err {
        ErbError::Code { message, .. } => message.to_string(),
        other => panic!("期望 CodeEE，实际 {other:?}"),
    };
    assert!(msg.contains("MONEYSTR"), "{msg}");

    let err = call::<FakeConfig>(None, &[s("1")]).expect_err("首参非数值应报错");
    let msg = match err {
        ErbError::Code { message, .. } => message.to_string(),
        other => panic!("期望 CodeEE，实际 {other:?}"),
    };
    assert_eq!(msg, "函数参数类型错误：需要数值");
}
