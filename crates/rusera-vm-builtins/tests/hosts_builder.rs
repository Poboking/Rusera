//! L17-P4-7：Hosts 域分组、Builder 与兼容 Default/访问器的借用语义回归。
#![forbid(unsafe_code)]

use rusera_vm_builtins::stateful::{
    HostInteractionPorts, HostPersistencePorts, HostPresentationPorts, HostQueryPorts,
    HostRuntimePorts, Hosts, HostVariablePorts,
};
use rusera_vm_ports::host_state::{
    ClockPort, ConfigPort, ConfigTerm, DebugPort, EntityPort, HostDateTime, HostQueryPort,
    ResultPort, RngPort,
};
use rusera_vm_types::{ErbError, ErbStr, Value};

struct TestClock {
    reads: i64,
}

impl ClockPort for TestClock {
    fn now_local(&mut self) -> HostDateTime {
        self.reads += 1;
        HostDateTime {
            year: 2026,
            month: 12,
            day: 27,
            hour: 5,
            minute: 30,
            second: 1,
            millisecond: 2,
            ticks: 7,
        }
    }
}

struct TestRng {
    draws: i64,
}

impl RngPort for TestRng {
    fn next_rand(&mut self, bound: i64) -> i64 {
        self.draws += 1;
        bound - 1
    }

    fn next_real(&mut self) -> f64 {
        0.25
    }
}

struct TestConfig {
    reads: i64,
}

impl ConfigPort for TestConfig {
    fn config_term(&mut self, _key: &ErbStr) -> Option<ConfigTerm> {
        self.reads += 1;
        Some(ConfigTerm::Int(640_000))
    }
}

struct TestDebug {
    logs: i64,
}

impl DebugPort for TestDebug {
    fn doing_function(&mut self) -> ErbStr {
        ErbStr::empty()
    }

    fn memory_usage(&mut self) -> Option<i64> {
        Some(1024)
    }

    fn clear_memory(&mut self) -> Option<i64> {
        None
    }

    fn output_log(&mut self, _filename: &ErbStr, _hide_info: bool) {
        self.logs += 1;
    }
}

struct TestEntity {
    creates: i64,
}

impl EntityPort for TestEntity {
    fn entity_create(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.creates += 1;
        Ok(Value::Int(1))
    }
}

#[derive(Default)]
struct TestResult {
    last: i64,
}

impl ResultPort for TestResult {
    fn set_result_int(&mut self, value: i64) {
        self.last = value;
    }
}

struct TestQuery;

impl HostQueryPort for TestQuery {
    fn font_available(&self, name: &str) -> bool {
        name == "custom-font"
    }

    fn client_pixel_size(&self) -> Option<(i64, i64)> {
        Some((1234, 777))
    }
}

#[test]
fn default_is_all_empty_and_every_legacy_port_name_is_an_accessor() {
    let mut hosts = Hosts::default();
    assert!(hosts.clock_ref().is_none());
    assert!(hosts.rng_ref().is_none());
    assert!(hosts.process_ref().is_none());
    assert!(hosts.config_ref().is_none());
    assert!(hosts.debug_ref().is_none());
    assert!(hosts.input_ref().is_none());
    assert!(hosts.console_ref().is_none());
    assert!(hosts.audio_ref().is_none());
    assert!(hosts.result_ref().is_none());
    assert!(hosts.style_ref().is_none());
    assert!(hosts.entity_ref().is_none());
    assert!(hosts.sprite_ref().is_none());
    assert!(hosts.graphics_ref().is_none());
    assert!(hosts.sql_ref().is_none());
    assert!(hosts.save_file_ref().is_none());
    assert!(hosts.character_ref().is_none());
    assert!(hosts.variable_store_ref().is_none());

    // 可变访问器同样对空槽返回 None，不制造占位实现。
    assert!(hosts.clock().is_none());
    assert!(hosts.rng().is_none());
    assert!(hosts.process().is_none());
    assert!(hosts.config().is_none());
    assert!(hosts.debug().is_none());
    assert!(hosts.input().is_none());
    assert!(hosts.console().is_none());
    assert!(hosts.audio().is_none());
    assert!(hosts.result().is_none());
    assert!(hosts.style().is_none());
    assert!(hosts.entity().is_none());
    assert!(hosts.sprite().is_none());
    assert!(hosts.graphics().is_none());
    assert!(hosts.sql().is_none());
    assert!(hosts.save_file().is_none());
    assert!(hosts.character().is_none());
    assert!(hosts.variable_store().is_none());
}

#[test]
fn builder_chains_ports_from_multiple_domains_and_groups_allow_simultaneous_borrows() {
    let mut clock = TestClock { reads: 0 };
    let mut rng = TestRng { draws: 0 };
    let mut config = TestConfig { reads: 0 };
    let mut debug = TestDebug { logs: 0 };
    let mut entity = TestEntity { creates: 0 };
    let mut result = TestResult::default();
    let mut hosts = Hosts::builder()
        .clock(&mut clock)
        .rng(&mut rng)
        .config(&mut config)
        .debug(&mut debug)
        .entity(&mut entity)
        .result(&mut result)
        .build();

    // 同一 runtime 组内四个可变端口可同时借用；跨组也互不排斥。
    let runtime = &mut hosts.runtime;
    let clock_port = runtime.clock.as_deref_mut().expect("clock");
    let rng_port = runtime.rng.as_deref_mut().expect("rng");
    let config_port = runtime.config.as_deref_mut().expect("config");
    let debug_port = runtime.debug.as_deref_mut().expect("debug");
    assert_eq!(clock_port.now_local().year, 2026);
    assert_eq!(rng_port.next_rand(8), 7);
    assert_eq!(
        config_port.config_term(&ErbStr::from_str("FONTSIZE")),
        Some(ConfigTerm::Int(640_000))
    );
    dbg_port_log(debug_port);

    let presentation = &mut hosts.presentation;
    let entity_port = presentation.entity.as_deref_mut().expect("entity");
    let result_port = presentation.result.as_deref_mut().expect("result");
    assert_eq!(entity_port.entity_create(&[]).unwrap(), Value::Int(1));
    result_port.set_result_int(42);

    // 跨域同时持有引用：runtime 的 debug 与 presentation 的 entity/result 在此前均已
    // 同时存活并使用，证明分组没有把不同域错误合并成一个整包借用。
    assert_eq!(debug_port.memory_usage(), Some(1024));
    assert_eq!(result_port.results_str_len().unwrap_err().display_text(), "code:Unsupported: 有状态内建 results_str_len：宿主端口 ResultPort 未注入");

    assert!(hosts.result_ref().is_some());
    let err = hosts.result().unwrap().results_str_len().unwrap_err();
    assert!(matches!(
        err,
        ErbError::Code {
            kind: rusera_vm_types::CodeErrorKind::Unsupported,
            ..
        }
    ));
    hosts.result().unwrap().set_result_int(9);

    assert_eq!(clock.reads, 1);
    assert_eq!(rng.draws, 1);
    assert_eq!(config.reads, 1);
    assert_eq!(debug.logs, 1);
    assert_eq!(entity.creates, 1);
    assert_eq!(result.last, 9);
}

fn dbg_port_log(port: &mut dyn DebugPort) {
    port.output_log(&ErbStr::from_str("probe.log"), true);
}

#[test]
fn domain_setters_and_compatibility_setter_can_build_the_same_hosts() {
    let mut clock = TestClock { reads: 0 };
    let mut result = TestResult::default();
    let mut hosts = Hosts::builder()
        .runtime(HostRuntimePorts {
            clock: Some(&mut clock),
            ..Default::default()
        })
        .interaction(HostInteractionPorts::default())
        .presentation(HostPresentationPorts {
            result: Some(&mut result),
            ..Default::default()
        })
        .persistence(HostPersistencePorts::default())
        .variable(HostVariablePorts::default())
        .build();
    assert_eq!(hosts.runtime.clock.as_deref_mut().unwrap().now_local().year, 2026);
    hosts.result().unwrap().set_result_int(5);

    let mut legacy = Hosts::default();
    let mut clock2 = TestClock { reads: 0 };
    legacy.set_clock(Some(&mut clock2));
    assert_eq!(legacy.clock().unwrap().now_local().year, 2026);
    legacy.set_clock(None);
    assert!(legacy.clock_ref().is_none());
    drop(legacy);
    drop(hosts);
    assert_eq!(clock2.reads, 1);
    assert_eq!(result.last, 5);
}

#[test]
fn query_domain_is_read_only_optional_and_supports_builder_and_group_setters() {
    let query = TestQuery;
    let mut hosts = Hosts::default();
    assert!(hosts.host_query_ref().is_none());
    hosts.set_host_query(Some(&query));
    assert!(hosts.host_query_ref().unwrap().font_available("custom-font"));
    assert_eq!(hosts.host_query_ref().unwrap().client_pixel_size(), Some((1234, 777)));
    hosts.set_host_query(None);
    assert!(hosts.host_query_ref().is_none());

    let chained = Hosts::builder().host_query(&query).build();
    assert!(chained.host_query_ref().is_some());
    let grouped = Hosts::builder()
        .query(HostQueryPorts { host_query: Some(&query) })
        .build();
    assert!(grouped.host_query_ref().unwrap().font_available("custom-font"));
    assert!(!grouped.host_query_ref().unwrap().font_available("黑体"));
    let empty = Hosts::builder().host_query_opt(None).build();
    assert!(empty.host_query_ref().is_none());
}
