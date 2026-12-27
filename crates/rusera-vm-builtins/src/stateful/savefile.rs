use crate::stateful::{
    as_int, as_str, missing_port, opt_int, raw_code_err, req_int, req_str, required, str_value,
    StatefulContext,
};
use rusera_vm_ports::host_state::{SaveFilePort, SaveFileTarget};
use rusera_vm_types::{ErbError, ErbStr, Value};

fn port<'a>(ctx: &'a mut StatefulContext<'_>, name: &str) -> Result<&'a mut dyn SaveFilePort, ErbError> {
    match ctx.hosts.save_file() {
        Some(p) => Ok(p),
        None => Err(missing_port(name, "SaveFilePort")),
    }
}

fn target_arg(args: &[Option<Value>], i: usize, name: &str) -> Result<Result<SaveFileTarget, ()>, ErbError> {
    let v = required(args, i, name)?;
    match v {
        Value::Int(n) => {
            if *n < 0 || *n > i32::MAX as i64 {
                Ok(Err(()))
            } else {
                Ok(Ok(SaveFileTarget::Index(*n)))
            }
        }
        Value::Str(s) => Ok(Ok(SaveFileTarget::Path(s.clone()))),
        _ => match as_int(v) {
            Ok(_) => unreachable!("as_int accepted a non-Int value"),
            Err(e) => Err(e),
        },
    }
}

fn write_results_str(
    ctx: &mut StatefulContext<'_>,
    name: &str,
    index: i64,
    value: &ErbStr,
) -> Result<(), ErbError> {
    let r = ctx
        .hosts
        .result()
        .ok_or_else(|| missing_port(name, "ResultPort"))?;
    let len = r.results_str_len()?;
    if index >= 0 && (index as usize) < len {
        r.set_result_str1d(index, value)?;
    }
    Ok(())
}

fn strip_bom_and_cr(s: &ErbStr) -> ErbStr {
    let mut units = s.units();
    if units.first() == Some(&0xFEFF) {
        units = &units[1..];
    }
    let out: Vec<u16> = units.iter().copied().filter(|u| *u != 0x000D).collect();
    ErbStr::from_units(&out)
}

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "CHKDATA" => {
            let no = req_int(args, 0, "CHKDATA")?;
            if no < 0 {
                return Err(raw_code_err(format!(
                    "CHKDATA函数: 第1个参数被是负值({no})"
                )));
            }
            if no > i32::MAX as i64 {
                return Err(raw_code_err(format!("CHKDATA函数: 第1个参数({no})过大")));
            }
            let res = port(ctx, name)?.check_save_data(no)?;
            write_results_str(ctx, name, 0, &res.message)?;
            Ok(Value::Int(res.state))
        }
        "SAVENOS" => {
            let p = ctx.hosts.save_file();
            match p {
                Some(p) => Ok(Value::Int(p.save_nos()?)),
                None => Err(missing_port(name, "SaveFilePort")),
            }
        }
        "EXISTFILE" => {
            let path = req_str(args, 0, name)?.clone();
            let exists = port(ctx, name)?.exist_file(&path)?;
            Ok(Value::Int(if exists { 1 } else { 0 }))
        }
        "SAVETEXT" => {
            let text = req_str(args, 0, name)?.clone();
            let target = match target_arg(args, 1, name)? {
                Ok(t) => t,
                Err(()) => return Ok(Value::Int(0)),
            };
            let force = opt_int(args, 2)?.unwrap_or(0) != 0;
            if args.get(3).and_then(|v| v.as_ref()).is_some() {
                if let Some(v) = args.get(3).and_then(|v| v.as_ref()) {
                    as_int(v)?;
                }
            }
            let ok = port(ctx, name)?.save_text(&text, target, force)?;
            Ok(Value::Int(if ok { 1 } else { 0 }))
        }
        "LOADTEXT" => {
            let target = match target_arg(args, 0, name)? {
                Ok(t) => t,
                Err(()) => return Ok(str_value(ErbStr::empty())),
            };
            let force = opt_int(args, 1)?.unwrap_or(0) != 0;
            if args.get(2).and_then(|v| v.as_ref()).is_some() {
                if let Some(v) = args.get(2).and_then(|v| v.as_ref()) {
                    as_int(v)?;
                }
            }
            let text = port(ctx, name)?.load_text(target, force)?;
            Ok(str_value(strip_bom_and_cr(&text)))
        }
        "FIND_CHARADATA" => {
            let pattern = match args.first().and_then(|v| v.as_ref()) {
                None => ErbStr::from_str("*"),
                Some(v) => as_str(v)?.clone(),
            };
            let names = port(ctx, name)?.find_chara_data(&pattern)?;
            let total = names.len() as i64;
            let len = ctx
                .hosts
                .result()
                .ok_or_else(|| missing_port(name, "ResultPort"))?
                .results_str_len()?;
            for (i, nm) in names.iter().take(len).enumerate() {
                write_results_str(ctx, name, i as i64, nm)?;
            }
            Ok(Value::Int(total))
        }
        "CHKCHARADATA" => {
            let nm = req_str(args, 0, name)?.clone();
            let res = port(ctx, name)?.check_chara_data(&nm)?;
            write_results_str(ctx, name, 0, &res.message)?;
            Ok(Value::Int(res.state))
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::savefile::invoke",
            detail: format!("unexpected savefile builtin {other}"),
        }),
    }
}
