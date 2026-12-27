//! `音频、宿主调用族`。
//!
//! 从 `Lower::lower_stmt` 的 `StmtBody::NoFields` 分派按职责机械迁出；
//! 每个臂的校验、错误文案、输出顺序与原实现逐字一致。helper 按值接管
//! `Vec<PendingStmt>`，仅移动三字头，不克隆、不装箱、不引入新分配。

use crate::invalid;
use crate::stmt_kind::W19Kind;
use crate::unsupported;
use crate::AdapterError;
use crate::Arena;
use crate::ArgBody;
use crate::CallArgSpec;
use crate::Lower;
use crate::LowerSink;
use crate::PendingSite;
use crate::PendingStmt;
use crate::StrLookup;
use crate::NO_EXPR;
use crate::OP_STOP_BGM;
use crate::OP_STOP_SOUND;
use crate::OP_W19_LONG;
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    #[inline]
    pub(super) fn handles_host(name: &str) -> bool {
        matches!(
            name,
            "STOPBGM"
                | "STOPSOUND"
                | "PLAYSOUND"
                | "SETSOUNDVOLUME"
                | "PLAYBGM"
                | "CALLSHARP"
                | "SETBGMVOLUME"
        )
    }

    /// `音频、宿主调用族` 的唯一入口；调用方已用 `handles_host` 判定归属。
    #[inline]
    pub(super) fn lower_host(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        _sstr: StrLookup<'_>,
        mut out: Vec<PendingStmt>,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        match name {
            // A3：STOPBGM / STOPSOUND（VOID 参数；C# FunctionIdentifier.cs:2654-2676,
            // :2706-2718；Kotlin StatementExecutor.kt:1221-1229 / :3937-3945）。
            "STOPBGM" | "STOPSOUND" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                if !matches!(arg.body, ArgBody::Void) {
                    return unsupported(
                        pc,
                        format!("{name} argument shape not supported: {:?}", arg.tag),
                    );
                }
                let (op, site) = if name == "STOPBGM" {
                    (OP_STOP_BGM, PendingSite::StopBgm)
                } else {
                    (OP_STOP_SOUND, PendingSite::StopSound)
                };
                out.push(PendingStmt { op, site });
            }
            "PLAYSOUND" => {
                // tag27 U32x2([fileStr, repeatOpt])；重复次数缺省 1，由 exec AudioPort 记录。
                let (fa, fb) = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::U32x2([f, r]) => Some((*f, *r)),
                    _ => None,
                }) {
                    Some(pair) => pair,
                    None => (u32::MAX, u32::MAX),
                };
                let a = if fa != u32::MAX {
                    self.lower_expr(Arena::Stmt, fa, pc)?
                } else {
                    NO_EXPR
                };
                let b = if fb != u32::MAX {
                    self.lower_expr(Arena::Stmt, fb, pc)?
                } else {
                    NO_EXPR
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::PlaySound as u8,
                        a,
                        b,
                        c: NO_EXPR,
                    },
                });
            }
            "SETSOUNDVOLUME" => {
                // tag2 One(vol)；音量端口未接，exec 显式 Unsupported。
                let a = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::One(n) => Some(*n),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::SetSoundVolume as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "PLAYBGM" => {
                // tag2 One(file)；BGM 出声端口未接，exec 显式 Unsupported。
                let a = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::One(n) => Some(*n),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::PlayBgm as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "CALLSHARP" => {
                // canonical 135；Kotlin StatementExecutor.kt:3025（无动态名形态）、
                // resolveSharpMethod :2897-2898；C# FunctionIdentifier.cs:1212-1234。
                // arg.tag21 SP_CALL_SHARP = Call{name(段3串池下标),args,params}；exec
                // OP_CALLSHARP/h_callsharp（w27_l1_flow.rs:96-111）复用 Site::CallByName
                // 承载常量方法名；无头宿主未接 SharpCallPort 时按未命中语义静默跳过。
                let (name_node, params) = match st.arg.as_ref().map(|a| &a.body) {
                    Some(ArgBody::Call {
                        name,
                        args: _,
                        params,
                    }) => (*name, params.as_slice()),
                    other => {
                        return invalid(
                            pc,
                            format!("CALLSHARP argument shape is not SP_CALL_SHARP: {other:?}"),
                        )
                    }
                };
                if name_node == u32::MAX {
                    return invalid(pc, "CALLSHARP missing method-name expression");
                }
                let name_expr = self.lower_expr(Arena::Stmt, name_node, pc)?;
                let mut spec_start = 0u32;
                let mut spec_len = 0u16;
                for &node in params {
                    let present = node != u32::MAX;
                    let expr = if present {
                        self.lower_expr(Arena::Stmt, node, pc)?
                    } else {
                        NO_EXPR
                    };
                    let sidx = self.emit.b.add_call_arg_spec(CallArgSpec { expr, present });
                    if spec_len == 0 {
                        spec_start = sidx;
                    }
                    spec_len = spec_len
                        .checked_add(1)
                        .ok_or_else(|| AdapterError::Invalid {
                            pc,
                            what: "CALLSHARP has more than u16::MAX arguments".into(),
                        })?;
                }
                out.push(PendingStmt {
                    op: rusera_vm_exec::OP_CALLSHARP,
                    site: PendingSite::CallByName {
                        name: name_expr,
                        spec_start,
                        spec_len,
                        dst: 0,
                        ret_str: false,
                        is_try: false,
                        is_callf: false,
                        is_jump: false,
                    },
                });
            }
            // ===== W27-L5 系统族（exec w27_l5_sys.rs kind53..61）=====
            "SETBGMVOLUME" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::SetBgmVolume as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            _ => {}
        }
        Ok(out)
    }
}
