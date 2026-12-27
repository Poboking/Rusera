use rusera_vm_builtins::stateful::{
    invoke_stateful, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_ports::host_state::{ResultPort, SaveCheck, SaveFilePort, SaveFileTarget};
use rusera_vm_tables::BuiltinId;
use rusera_vm_types::{ErbError, ErbStr, Value};

fn id(name: &str) -> BuiltinId {
    rusera_vm_builtins::resolve_id(name).unwrap_or_else(|| panic!("resolve {name}"))
}
fn strv(s: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(s)))
}
fn int(n: i64) -> Option<Value> {
    Some(Value::Int(n))
}

struct FakeSave {
    calls: Vec<(String, String)>,
    exist: bool,
    save_ok: bool,
    text: ErbStr,
    check: Option<SaveCheck>,
    nos: i64,
    names: Vec<ErbStr>,
}

impl Default for FakeSave {
    fn default() -> Self {
        Self {
            calls: Vec::new(),
            exist: false,
            save_ok: false,
            text: ErbStr::empty(),
            check: None,
            nos: 20,
            names: Vec::new(),
        }
    }
}

impl SaveFilePort for FakeSave {
    fn exist_file(&mut self, path: &ErbStr) -> Result<bool, ErbError> {
        self.calls.push(("EXISTFILE".into(), path.to_string()));
        Ok(self.exist)
    }
    fn save_text(
        &mut self,
        text: &ErbStr,
        target: SaveFileTarget,
        force: bool,
    ) -> Result<bool, ErbError> {
        self.calls
            .push(("SAVETEXT".into(), format!("{}:{:?}:{force}", text, target)));
        Ok(self.save_ok)
    }
    fn load_text(&mut self, target: SaveFileTarget, force: bool) -> Result<ErbStr, ErbError> {
        self.calls
            .push(("LOADTEXT".into(), format!("{:?}:{force}", target)));
        Ok(self.text.clone())
    }
    fn check_save_data(&mut self, slot: i64) -> Result<SaveCheck, ErbError> {
        self.calls.push(("CHKDATA".into(), slot.to_string()));
        Ok(self.check.clone().expect("check configured"))
    }
    fn save_nos(&mut self) -> Result<i64, ErbError> {
        Ok(self.nos)
    }
    fn find_chara_data(&mut self, pattern: &ErbStr) -> Result<Vec<ErbStr>, ErbError> {
        self.calls.push(("FIND_CHARADATA".into(), pattern.to_string()));
        Ok(self.names.clone())
    }
    fn check_chara_data(&mut self, name: &ErbStr) -> Result<SaveCheck, ErbError> {
        self.calls.push(("CHKCHARADATA".into(), name.to_string()));
        Ok(self.check.clone().expect("check configured"))
    }
}

struct FakeResult {
    len: usize,
    writes: Vec<(i64, String)>,
}
impl ResultPort for FakeResult {
    fn set_result_int(&mut self, _value: i64) {}
    fn results_str_len(&mut self) -> Result<usize, ErbError> {
        Ok(self.len)
    }
    fn set_result_str1d(&mut self, index: i64, value: &ErbStr) -> Result<(), ErbError> {
        self.writes.push((index, value.to_string()));
        Ok(())
    }
}

fn call(fs: &mut FakeSave, state: &mut StatefulState, name: &str, args: &[Option<Value>]) -> Result<Value, ErbError> {
    let mut ctx = StatefulContext::new(
        Hosts::builder().save_file(fs).build(),
        state,
    );
    invoke_stateful(id(name), args, &mut ctx)
}

#[test]
fn savefile_missing_port_is_unsupported_and_deferred_enumfiles_stays_unimplemented() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    for (name, args) in [
        ("EXISTFILE", vec![strv("a.txt")]),
        ("CHKDATA", vec![int(0)]),
        ("SAVENOS", vec![]),
    ] {
        match invoke_stateful(id(name), &args, &mut ctx) {
            Err(ErbError::Code { kind: rusera_vm_types::CodeErrorKind::Unsupported, message, .. }) => {
                assert!(message.to_string().contains("SaveFilePort"), "{name}: {message}");
            }
            other => panic!("{name}: {other:?}"),
        }
    }
    let dt = id("ENUMFILES");
    assert!(!rusera_vm_builtins::stateful::is_implemented(dt));
}

#[test]
fn existfile_decodes_path_and_maps_bool() {
    let mut state = StatefulState::new();
    let mut fs = FakeSave { exist: true, ..Default::default() };
    assert_eq!(call(&mut fs, &mut state, "EXISTFILE", &[strv("sav/a.txt")]).unwrap(), Value::Int(1));
    fs.exist = false;
    assert_eq!(call(&mut fs, &mut state, "EXISTFILE", &[strv("sav/b.txt")]).unwrap(), Value::Int(0));
    assert_eq!(fs.calls[0], ("EXISTFILE".to_string(), "sav/a.txt".to_string()));
}

#[test]
fn savetext_index_bounds_skip_port_and_force_is_passed() {
    let mut state = StatefulState::new();
    let mut fs = FakeSave { save_ok: true, ..Default::default() };
    assert_eq!(call(&mut fs, &mut state, "SAVETEXT", &[strv("hi"), int(-1)]).unwrap(), Value::Int(0));
    assert_eq!(call(&mut fs, &mut state, "SAVETEXT", &[strv("hi"), int(i32::MAX as i64 + 1)]).unwrap(), Value::Int(0));
    assert!(fs.calls.is_empty(), "invalid index must not reach host");
    assert_eq!(
        call(&mut fs, &mut state, "SAVETEXT", &[strv("hi"), strv("a.txt"), int(1), None]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(fs.calls.len(), 1);
    assert!(fs.calls[0].1.contains("hi:Path"));
    assert!(fs.calls[0].1.ends_with(":true"));
    fs.save_ok = false;
    assert_eq!(call(&mut fs, &mut state, "SAVETEXT", &[strv("hi"), int(3)]).unwrap(), Value::Int(0));
}

#[test]
fn loadtext_invalid_index_returns_empty_and_strips_bom_cr() {
    let mut state = StatefulState::new();
    let mut fs = FakeSave { text: ErbStr::from_units(&[0xFEFF, 'a' as u16, 0x000D, 'b' as u16]), ..Default::default() };
    assert_eq!(call(&mut fs, &mut state, "LOADTEXT", &[int(-1)]).unwrap(), Value::Str(ErbStr::empty()));
    assert!(fs.calls.is_empty());
    assert_eq!(call(&mut fs, &mut state, "LOADTEXT", &[int(2), int(1)]).unwrap(), Value::Str(ErbStr::from_str("ab")));
    assert!(fs.calls[0].1.ends_with(":true"));
}

#[test]
fn chkdata_validates_bounds_writes_results_and_returns_state() {
    let mut state = StatefulState::new();
    let mut fs = FakeSave {
        check: Some(SaveCheck { state: 0, message: ErbStr::from_str("OK") }),
        ..Default::default()
    };
    let neg = call(&mut fs, &mut state, "CHKDATA", &[int(-2)]).unwrap_err();
    let msg = match neg { ErbError::Code { message, .. } => message.to_string(), _ => String::new() };
    assert_eq!(msg, "CHKDATA函数: 第1个参数被是负值(-2)");
    let big = call(&mut fs, &mut state, "CHKDATA", &[int(i32::MAX as i64 + 1)]).unwrap_err();
    let msg = match big { ErbError::Code { message, .. } => message.to_string(), _ => String::new() };
    assert_eq!(msg, "CHKDATA函数: 第1个参数(2147483648)过大");
    assert!(fs.calls.is_empty());

    let mut result = FakeResult { len: 0, writes: vec![] };
    let mut ctx = StatefulContext::new(
        Hosts::builder().save_file(&mut fs).result(&mut result).build(),
        &mut state,
    );
    assert_eq!(invoke_stateful(id("CHKDATA"), &[int(4)], &mut ctx).unwrap(), Value::Int(0));
    assert!(result.writes.is_empty(), "len=0 guard must skip RESULTS write");

    let mut result = FakeResult { len: 1, writes: vec![] };
    let mut ctx = StatefulContext::new(
        Hosts::builder().save_file(&mut fs).result(&mut result).build(),
        &mut state,
    );
    assert_eq!(invoke_stateful(id("CHKDATA"), &[int(4)], &mut ctx).unwrap(), Value::Int(0));
    assert_eq!(result.writes, vec![(0, "OK".to_string())]);
    assert_eq!(fs.calls.last().unwrap().clone(), ("CHKDATA".to_string(), "4".to_string()));
}

#[test]
fn savenos_chara_query_and_check_decode_args() {
    let mut state = StatefulState::new();
    let mut fs = FakeSave {
        nos: 23,
        names: vec![ErbStr::from_str("A"), ErbStr::from_str("B"), ErbStr::from_str("C")],
        check: Some(SaveCheck { state: 1, message: ErbStr::from_str("----") }),
        ..Default::default()
    };
    assert_eq!(call(&mut fs, &mut state, "SAVENOS", &[]).unwrap(), Value::Int(23));
    // RESULT 写回端口缺失时不再静默成功：FIND_CHARADATA 必须报 missing_port。
    let err = call(&mut fs, &mut state, "FIND_CHARADATA", &[strv("A*")]).unwrap_err();
    let msg = match err {
        ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
        other => format!("{other:?}"),
    };
    assert!(msg.contains("ResultPort"), "{msg}");
    // 注入 ResultPort 后正常写回 RESULTS 并返回总数。
    let mut result0 = FakeResult { len: 2, writes: vec![] };
    {
        let mut ctx = StatefulContext::new(
            Hosts::builder().save_file(&mut fs).result(&mut result0).build(),
            &mut state,
        );
        assert_eq!(
            invoke_stateful(id("FIND_CHARADATA"), &[strv("A*")], &mut ctx).unwrap(),
            Value::Int(3)
        );
    }
    assert_eq!(fs.calls.last().unwrap().1, "A*");

    let mut result = FakeResult { len: 2, writes: vec![] };
    let mut ctx = StatefulContext::new(
        Hosts::builder().save_file(&mut fs).result(&mut result).build(),
        &mut state,
    );
    assert_eq!(invoke_stateful(id("FIND_CHARADATA"), &[None], &mut ctx).unwrap(), Value::Int(3));
    assert_eq!(result.writes, vec![(0, "A".to_string()), (1, "B".to_string())]);
    assert_eq!(fs.calls.last().unwrap().1, "*");
    let mut result = FakeResult { len: 1, writes: vec![] };
    let mut ctx = StatefulContext::new(
        Hosts::builder().save_file(&mut fs).result(&mut result).build(),
        &mut state,
    );
    assert_eq!(invoke_stateful(id("CHKCHARADATA"), &[strv("A")], &mut ctx).unwrap(), Value::Int(1));
    assert_eq!(result.writes, vec![(0, "----".to_string())]);
}
