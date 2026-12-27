use rusera_vm_builtins::stateful::{
    invoke_stateful, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_ports::host_state::{CharCsvIntField, CharCsvStrField, CharacterPort};
use rusera_vm_tables::BuiltinId;
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

fn id(name: &str) -> BuiltinId {
    rusera_vm_builtins::resolve_id(name).unwrap_or_else(|| panic!("resolve {name}"))
}
fn int(n: i64) -> Option<Value> { Some(Value::Int(n)) }

struct FakeChar {
    sp: bool,
    non_sp: i64,
    sp_idx: i64,
    exist: bool,
    strings: Vec<Option<ErbStr>>,
    cstr: Vec<Option<ErbStr>>,
    ints: Vec<i64>,
    calls: Vec<String>,
}
impl Default for FakeChar {
    fn default() -> Self {
        Self { sp: false, non_sp: 2, sp_idx: 7, exist: true, strings: vec![], cstr: vec![], ints: vec![], calls: vec![] }
    }
}
impl CharacterPort for FakeChar {
    fn sp_chara_enabled(&mut self) -> bool { self.sp }
    fn get_chara(&mut self, no: i64, want_sp: i64) -> Result<i64, ErbError> {
        self.calls.push(format!("GETCHARA:{no}:{want_sp}"));
        Ok(if want_sp != 0 { self.sp_idx } else { self.non_sp })
    }
    fn get_spchara(&mut self, no: i64) -> Result<i64, ErbError> {
        self.calls.push(format!("GETSPCHARA:{no}"));
        Ok(self.sp_idx)
    }
    fn exist_csv(&mut self, no: i64, _is_sp: i64) -> Result<bool, ErbError> {
        self.calls.push(format!("EXISTCSV:{no}"));
        Ok(self.exist)
    }
    fn csv_str(&mut self, field: CharCsvStrField, no: i64, _is_sp: i64) -> Result<Option<ErbStr>, ErbError> {
        self.calls.push(format!("{field:?}:{no}"));
        Ok(self.strings.get(no as usize).cloned().flatten())
    }
    fn csv_cstr(&mut self, no: i64, idx: i64, _is_sp: i64) -> Result<ErbStr, ErbError> {
        self.calls.push(format!("CSTR:{no}:{idx}"));
        Ok(self.cstr.get(idx as usize).cloned().flatten().unwrap_or_else(ErbStr::empty))
    }
    fn csv_int(&mut self, field: CharCsvIntField, no: i64, idx: i64, _is_sp: i64) -> Result<i64, ErbError> {
        self.calls.push(format!("{field:?}:{no}:{idx}"));
        Ok(self.ints.get(idx as usize).copied().unwrap_or(0))
    }
}
fn call(fs: &mut FakeChar, state: &mut StatefulState, name: &str, args: &[Option<Value>]) -> Result<Value, ErbError> {
    let mut ctx = StatefulContext::new(Hosts::builder().character(fs).build(), state);
    invoke_stateful(id(name), args, &mut ctx)
}
fn code_msg(e: ErbError) -> String {
    match e { ErbError::Code { kind, message, .. } => format!("{kind:?}:{message}"), other => format!("{other:?}") }
}

#[test]
fn character_sp_gate_and_getchara_fallback() {
    let mut state = StatefulState::new();
    let mut fs = FakeChar { non_sp: -1, sp_idx: 9, ..Default::default() };
    let err = call(&mut fs, &mut state, "CSVNAME", &[int(1), int(1)]).unwrap_err();
    let msg = code_msg(err);
    assert!(msg.contains("SPCharacterFeatureDisabled") || msg.contains("标准设置下"), "{msg}");
    let err = call(&mut fs, &mut state, "GETSPCHARA", &[int(1)]).unwrap_err();
    let msg = code_msg(err);
    assert!(msg.contains("标准设置下"), "{msg}");
    assert_eq!(call(&mut fs, &mut state, "GETCHARA", &[int(5)]).unwrap(), Value::Int(-1));
    assert_eq!(call(&mut fs, &mut state, "GETCHARA", &[int(5), int(1)]).unwrap(), Value::Int(-1));
    fs.sp = true;
    assert_eq!(call(&mut fs, &mut state, "GETCHARA", &[int(5), int(1)]).unwrap(), Value::Int(9));
    assert_eq!(call(&mut fs, &mut state, "GETCHARA", &[int(5), int(0)]).unwrap(), Value::Int(-1));
    assert_eq!(call(&mut fs, &mut state, "GETSPCHARA", &[int(5)]).unwrap(), Value::Int(9));
}

#[test]
fn character_csv_accessors_decode_fields_and_exist() {
    let mut state = StatefulState::new();
    let mut fs = FakeChar {
        strings: vec![Some(ErbStr::from_str("NameN"))],
        cstr: vec![Some(ErbStr::from_str("C0"))],
        ints: vec![11, 22, 33],
        ..Default::default()
    };
    assert_eq!(call(&mut fs, &mut state, "CSVNAME", &[int(0)]).unwrap(), Value::Str(ErbStr::from_str("NameN")));
    assert_eq!(call(&mut fs, &mut state, "CSVNICKNAME", &[int(0)]).unwrap(), Value::Str(ErbStr::from_str("NameN")));
    assert_eq!(call(&mut fs, &mut state, "CSVCSTR", &[int(0), int(0)]).unwrap(), Value::Str(ErbStr::from_str("C0")));
    assert_eq!(call(&mut fs, &mut state, "CSVBASE", &[int(0), int(1)]).unwrap(), Value::Int(22));
    assert_eq!(call(&mut fs, &mut state, "CSVJUEL", &[int(0), int(2)]).unwrap(), Value::Int(33));
    assert_eq!(call(&mut fs, &mut state, "EXISTCSV", &[int(0)]).unwrap(), Value::Int(1));
    let err = call(&mut fs, &mut state, "CSVNAME", &[int(1)]).unwrap_err();
    assert!(code_msg(err).contains("引用未定义的角色"));
}

#[test]
fn character_missing_port_and_ref_aware_are_not_faked() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    match invoke_stateful(id("CSVNAME"), &[int(0)], &mut ctx) {
        Err(ErbError::Code { kind: CodeErrorKind::Unsupported, message, .. }) => {
            assert!(message.to_string().contains("CharacterPort"));
        }
        other => panic!("{other:?}"),
    }
    // W22-L2：FINDCHARA/FINDLASTCHARA 已移出 DEFERRED（Character 域就绪）；真实
    // ref-aware 角色扫描在 exec 层（rusera-vm-exec/src/find_chara.rs）。状态层无
    // CharacterPort 时仍 fail-closed 报缺端口，绝不假成功。
    let id_find = id("FINDCHARA");
    assert!(rusera_vm_builtins::stateful::is_implemented(id_find));
    match invoke_stateful(id_find, &[int(0), int(0)], &mut ctx) {
        Err(ErbError::Code { kind: CodeErrorKind::Unsupported, message, .. }) => {
            assert!(message.to_string().contains("CharacterPort"), "{message}");
        }
        other => panic!("expected missing-port Unsupported, got {other:?}"),
    }
}
