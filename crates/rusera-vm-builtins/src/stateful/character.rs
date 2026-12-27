use crate::stateful::{missing_port, opt_int, raw_code_err, req_int, str_value, StatefulContext};
use rusera_vm_ports::host_state::{CharCsvIntField, CharCsvStrField, CharacterPort};
use rusera_vm_types::{ErbError, Value};

const SP_CHARACTER_FEATURE_DISABLED: &str =
    "不能在标准设置下使用SP角色相关功能(请启用兼容性设置「使用SP角色」)";

fn port<'a>(
    ctx: &'a mut StatefulContext<'_>,
    name: &str,
) -> Result<&'a mut dyn CharacterPort, ErbError> {
    match ctx.hosts.character() {
        Some(p) => Ok(p),
        None => Err(missing_port(name, "CharacterPort")),
    }
}

fn sp_gate(name: &str, is_sp: i64, ctx: &mut StatefulContext<'_>) -> Result<(), ErbError> {
    let enabled = port(ctx, name)?.sp_chara_enabled();
    if !enabled && is_sp != 0 {
        return Err(raw_code_err(SP_CHARACTER_FEATURE_DISABLED.to_string()));
    }
    Ok(())
}

fn undefined_chara(name: &str, no: i64) -> ErbError {
    raw_code_err(format!("函数 {name}: 引用未定义的角色（NO {no}）"))
}

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "GETCHARA" => {
            let no = req_int(args, 0, name)?;
            // SP 关闭：第二实参不求值；SP 开启按 isSp 分支（VarMethods.kt:86-97）。
            let p = port(ctx, name)?;
            let enabled = p.sp_chara_enabled();
            if !enabled {
                Ok(Value::Int(p.get_chara(no, 0)?))
            } else {
                let want = opt_int(args, 1)?.unwrap_or(0);
                if want == 0 {
                    Ok(Value::Int(p.get_chara(no, 0)?))
                } else {
                    let non_sp = p.get_chara(no, 0)?;
                    if non_sp != -1 {
                        Ok(Value::Int(non_sp))
                    } else {
                        Ok(Value::Int(p.get_chara(no, 1)?))
                    }
                }
            }
        }
        "GETSPCHARA" => {
            let no = req_int(args, 0, name)?;
            let p = port(ctx, name)?;
            if !p.sp_chara_enabled() {
                return Err(raw_code_err(SP_CHARACTER_FEATURE_DISABLED.to_string()));
            }
            Ok(Value::Int(p.get_spchara(no)?))
        }
        "CSVNAME" | "CSVCALLNAME" | "CSVNICKNAME" | "CSVMASTERNAME" => {
            let no = req_int(args, 0, name)?;
            let is_sp = opt_int(args, 1)?.unwrap_or(0);
            sp_gate(name, is_sp, ctx)?;
            let field = match name {
                "CSVNAME" => CharCsvStrField::Name,
                "CSVCALLNAME" => CharCsvStrField::CallName,
                "CSVNICKNAME" => CharCsvStrField::Nickname,
                _ => CharCsvStrField::MasterName,
            };
            let val = port(ctx, name)?.csv_str(field, no, is_sp)?;
            match val {
                Some(s) => Ok(str_value(s)),
                None => Err(undefined_chara(name, no)),
            }
        }
        "CSVCSTR" => {
            let no = req_int(args, 0, name)?;
            let idx = req_int(args, 1, name)?;
            let is_sp = opt_int(args, 2)?.unwrap_or(0);
            sp_gate(name, is_sp, ctx)?;
            let s = port(ctx, name)?.csv_cstr(no, idx, is_sp)?;
            Ok(str_value(s))
        }
        "CSVBASE" | "CSVABL" | "CSVMARK" | "CSVEXP" | "CSVRELATION" | "CSVTALENT"
        | "CSVCFLAG" | "CSVEQUIP" | "CSVJUEL" => {
            let no = req_int(args, 0, name)?;
            let idx = req_int(args, 1, name)?;
            let is_sp = opt_int(args, 2)?.unwrap_or(0);
            sp_gate(name, is_sp, ctx)?;
            let field = match name {
                "CSVBASE" => CharCsvIntField::Base,
                "CSVABL" => CharCsvIntField::Abl,
                "CSVMARK" => CharCsvIntField::Mark,
                "CSVEXP" => CharCsvIntField::Exp,
                "CSVRELATION" => CharCsvIntField::Relation,
                "CSVTALENT" => CharCsvIntField::Talent,
                "CSVCFLAG" => CharCsvIntField::CFlag,
                "CSVEQUIP" => CharCsvIntField::Equip,
                _ => CharCsvIntField::Juel,
            };
            let v = port(ctx, name)?.csv_int(field, no, idx, is_sp)?;
            Ok(Value::Int(v))
        }
        "EXISTCSV" => {
            let no = req_int(args, 0, name)?;
            let is_sp = opt_int(args, 1)?.unwrap_or(0);
            sp_gate(name, is_sp, ctx)?;
            let exists = port(ctx, name)?.exist_csv(no, is_sp)?;
            Ok(Value::Int(if exists { 1 } else { 0 }))
        }
        "FINDCHARA" | "FINDLASTCHARA" => {
            // 首参是角色变量引用（不是值），真实 ref-aware 扫描在 exec 分派完成
            // （`rusera-vm-exec/src/find_chara.rs` → `rusera-vm-store` 角色表扫描），与
            // GETCHARA 同构：exec 特判优先于本状态层。此处保留宿主端口扩展点；
            // 端口未实现时默认 fail-closed Unsupported，绝不假成功。
            let p = port(ctx, name)?;
            p.find_chara(args)
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::character::invoke",
            detail: format!("unexpected character builtin {other}"),
        }),
    }
}
