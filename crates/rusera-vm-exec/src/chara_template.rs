//! ADDCHARA / ADDDEFCHARA 角色槽模板落库（角色域；从 dispatch.rs 拆出）。
//!
//! 语义锚：Kotlin `VariableStore.addCharacter(template)`（VariableStore.kt:2268-2299）
//! 与 `CharaCsvLoader.kt:54-391`；C# `VariableEvaluator.cs:1201-1210`。
#![forbid(unsafe_code)]

use rusera_vm_ports::host_state::{CharCsvIntField, CharCsvStrField};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, ExecErrorKind};

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx};
use crate::vm::KernelExec;

pub(crate) fn h_addchara<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::AddChara { expr } => {
            let no = e.eval_int(expr)?;
            // 模板缺失必须在分配槽之前报错（Kotlin VariableStore.kt:2233-2235；
            // C# VariableEvaluator.cs:1203-1207 AddedUndefinedChara）。无 CharacterPort
            // 注入时保留旧行为：仅分配并清零空槽，不阻断无端口镜像与既有单测。
            if e.host().map_or(false, |h| h.has_character_port()) {
                let exists = e
                    .host_mut()
                    .expect("has_character_port 已确认")
                    .character_port_mut()
                    .expect("has_character_port 已确认")
                    .exist_csv(no, 0)?;
                if !exists {
                    return Err(addchara_undefined(no));
                }
            }
            let previous_active = e.system_store().active_chara_count();
            let pos = e.add_chara_slot()?;
            if let Err(err) = e.fill_addchara_template(pos, no) {
                // 模板读取/落库中途失败：撤销刚追加的槽，避免“已计数但未填完”的幽灵角色。
                e.rollback_added_chara_slot(pos, previous_active)?;
                return Err(err);
            }
        }
        _ => return Err(e.exec_error(ExecErrorKind::SiteMismatch, "addchara site mismatch")),
    }
    Ok(Action::Next)
}

/// ADDCHARA 模板缺失的 CodeEE，文案对齐 Kotlin `ADDCHARA 失败：未定义的角色 NO {no}`。
fn addchara_undefined(no: i64) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(&format!("ADDCHARA 失败：未定义的角色 NO {no}")),
        line: -1,
    }
}

/// ADDCHARA 新槽模板落值：按 CharacterPort 模板把基础变量写入角色槽。
///
/// 语义锚：Kotlin `VariableStore.addCharacter(template)`（VariableStore.kt:2268-2299）
/// 与 `CharaCsvLoader.kt:54-391`；C# `VariableEvaluator.cs:1201-1210` 与 `CharacterData` 构造。
/// 写入下标一律经 `SysVars`/`VariableStore` 的角色数组界校验（chara_int1d/chara_str1d），
/// 越界由 store 层返回 CodeEE；端口侧 csv_int/csv_cstr 也按同一 VariableSizes 校验。
/// RELATION 的 `fillRelation` 默认值（Kotlin CharacterTable.kt:347-349，config.relationDef）
/// 尚未接线：本笔只写模板显式值，缺失键端口返回 0，默认关系填充记 TODO(verify)。
impl<S: FlatStmtSource> KernelExec<S> {
    /// W27-L3 ADDDEFCHARA 复用：按 CharacterPort 模板把基础变量写入新角色槽。
    pub(crate) fn fill_addchara_template(&mut self, pos: usize, no: i64) -> Result<(), ErbError> {
        // 无端口：保留「仅空槽」旧行为，但计入可查询降级诊断，不再静默。
        if self.host().map_or(true, |h| !h.has_character_port()) {
            self.chara_template_no_port += 1;
            return Ok(());
        }

        // 预取目标变量 id 与数组长度（store 只读），避免与端口的可变借用冲突。
        #[derive(Clone, Copy)]
        struct IntTarget {
            id: u32,
            size: i64,
            field: CharCsvIntField,
            maxbase: Option<(u32, i64)>,
        }
        let mut int_targets: Vec<IntTarget> = Vec::new();
        for (var, field, also_maxbase) in [
            ("BASE", CharCsvIntField::Base, true),
            ("MARK", CharCsvIntField::Mark, false),
            ("EXP", CharCsvIntField::Exp, false),
            ("ABL", CharCsvIntField::Abl, false),
            ("TALENT", CharCsvIntField::Talent, false),
            ("RELATION", CharCsvIntField::Relation, false),
            ("CFLAG", CharCsvIntField::CFlag, false),
            ("EQUIP", CharCsvIntField::Equip, false),
            ("JUEL", CharCsvIntField::Juel, false),
        ] {
            let Some(id) = self.sys.resolve(var) else {
                self.chara_template_missing_defs += 1;
                continue;
            };
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "resolved system variable definition missing"));
            };
            let size = def.dims[0] as i64;
            let maxbase = if also_maxbase {
                match self.sys.resolve("MAXBASE") {
                    Some(mid) => {
                        let Some(mdef) = self.sys.def(mid) else {
                            return Err(self.exec_error(ExecErrorKind::Internal, "resolved MAXBASE definition missing"));
                        };
                        let msize = mdef.dims[0] as i64;
                        Some((mid, msize))
                    }
                    None => {
                        self.chara_template_missing_defs += 1;
                        None
                    }
                }
            } else {
                None
            };
            int_targets.push(IntTarget {
                id,
                size,
                field,
                maxbase,
            });
        }
        let mut str_targets: Vec<(u32, CharCsvStrField)> = Vec::new();
        for (field, var) in [
            (CharCsvStrField::Name, "NAME"),
            (CharCsvStrField::CallName, "CALLNAME"),
            (CharCsvStrField::Nickname, "NICKNAME"),
            (CharCsvStrField::MasterName, "MASTERNAME"),
        ] {
            match self.sys.resolve(var) {
                Some(id) => str_targets.push((id, field)),
                None => self.chara_template_missing_defs += 1,
            }
        }
        let no_id = self.sys.resolve("NO");
        if no_id.is_none() {
            self.chara_template_missing_defs += 1;
        }
        let cstr_target = match self.sys.resolve("CSTR") {
            Some(id) => {
                let Some(def) = self.sys.def(id) else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "resolved CSTR definition missing"));
                };
                Some((id, def.dims[0] as i64))
            }
            None => None,
        };
        if cstr_target.is_none() {
            self.chara_template_missing_defs += 1;
        }

        // 快路径：端口支持整行快照时只写显式条目（add_chara_slot 已把新槽清零，
        // 缺省整数=0、缺省字符串=空串与逐项写入等价），避免 O(全列长度) 的逐元素查询/落库。
        let snapshot = {
            let host = self.host_mut().expect("host checked");
            let port = host.character_port_mut().expect("port checked");
            port.csv_snapshot(no, 0)?
        };
        if let Some(snap) = snapshot {
            if let Some(id) = no_id {
                self.write_int_sys_def(id, &[pos as i64], no)?;
            }
            for (field, idx, v) in &snap.int_vals {
                let Some(t) = int_targets.iter().find(|t| t.field == *field) else {
                    continue;
                };
                if *idx < 0 || *idx >= t.size {
                    continue;
                }
                self.write_int_sys_def(t.id, &[pos as i64, *idx], *v)?;
                if let Some((mid, msize)) = t.maxbase {
                    if *idx < msize {
                        self.write_int_sys_def(mid, &[pos as i64, *idx], *v)?;
                    }
                }
            }
            for (id, field) in &str_targets {
                let s = match field {
                    CharCsvStrField::Name => snap.name.as_ref(),
                    CharCsvStrField::CallName => snap.callname.as_ref(),
                    CharCsvStrField::Nickname => snap.nickname.as_ref(),
                    CharCsvStrField::MasterName => snap.mastername.as_ref(),
                };
                if let Some(s) = s {
                    self.sys.write_str(*id, &[pos as i64], s.clone())?;
                }
            }
            if let Some((cstr_id, size)) = cstr_target {
                for (idx, s) in &snap.cstr {
                    if *idx >= 0 && *idx < size {
                        self.sys.write_str(cstr_id, &[pos as i64, *idx], s.clone())?;
                    }
                }
            }
            return Ok(());
        }

        // 从端口采集（端口可变借用期间不碰 self.sys）。
        let mut int_ops: Vec<(u32, i64, i64)> = Vec::new(); // (def id, 分量下标, 值)
        let mut str_ops: Vec<(u32, bool, i64, ErbStr)> = Vec::new(); // (def id, 是否 1 维, 分量, 值)
        {
            let host = self.host_mut().expect("host checked");
            let port = host.character_port_mut().expect("port checked");
            // 0 维角色字符串 NAME/CALLNAME/NICKNAME/MASTERNAME（VariableStore.kt:2272-2275）。
            for (id, field) in &str_targets {
                if let Some(s) = port.csv_str(*field, no, 0)? {
                    str_ops.push((*id, false, 0, s));
                }
            }
            // 1 维整数列：按 store 界下标逐元素取模板值；缺失键端口返回 0（Kotlin ?:0）。
            for t in &int_targets {
                for idx in 0..t.size {
                    let v = port.csv_int(t.field, no, idx, 0)?;
                    int_ops.push((t.id, idx, v));
                    // BASE 同时写 MAXBASE（Kotlin VariableStore.kt:2278-2283）。
                    if let Some((mid, msize)) = t.maxbase {
                        if idx < msize {
                            int_ops.push((mid, idx, v));
                        }
                    }
                }
            }
            // CSTR 1 维字符串列（VariableStore.kt:2295-2298）。
            if let Some((cstr_id, size)) = cstr_target {
                for idx in 0..size {
                    let s = port.csv_cstr(no, idx, 0)?;
                    str_ops.push((cstr_id, true, idx, s));
                }
            }
        }

        // 落库（经 SysVars 角色数组界校验）。
        if let Some(id) = no_id {
            self.write_int_sys_def(id, &[pos as i64], no)?;
        }
        for (id, elem, v) in int_ops {
            self.write_int_sys_def(id, &[pos as i64, elem], v)?;
        }
        for (id, rank1, elem, s) in str_ops {
            let indices = if rank1 {
                vec![pos as i64, elem]
            } else {
                vec![pos as i64]
            };
            self.sys.write_str(id, &indices, s)?;
        }
        Ok(())
    }
}
