//! Shared materialization of lowered `PendingSite` values into exec `Site`s.
//!
//! Eager lowering (`ProgramBuilder`) and lazy lowering (`FlatImage`) use the
//! same operand layout and side-table updates. Keeping this conversion in one
//! place prevents the two paths from drifting when a site variant changes.

use super::{LowerSink, PendingSite, NO_EXPR};
use rusera_vm_exec::{
    ArrayRemoveSite, ArrayShiftSite, ArraySortSite, Site, StmtIdx, SwapSite, W21L4Site,
};

pub(crate) fn materialize_site<B: LowerSink, E>(
    pending: &PendingSite,
    sink: &mut B,
    pc: u32,
    mut resolve_target: impl FnMut(u32) -> Result<StmtIdx, E>,
    mut fail: impl FnMut(u32, &str) -> E,
) -> Result<Site, E> {
    Ok(match pending {
        PendingSite::None => Site::None,
        PendingSite::Assign { dst, expr } => Site::Assign {
            dst: dst.clone(),
            expr: *expr,
        },
        PendingSite::Jump { target } => Site::Jump {
            target: resolve_target(*target)?,
        },
        PendingSite::JumpIfFalse { expr, target } => Site::JumpIfFalse {
            expr: *expr,
            target: resolve_target(*target)?,
        },
        PendingSite::CallTyped {
            callee,
            spec_start,
            spec_len,
            dst,
            ret_str,
        } => Site::CallTyped {
            callee: *callee,
            spec_start: *spec_start,
            spec_len: *spec_len,
            dst: *dst,
            ret_str: *ret_str,
        },
        PendingSite::CallByName {
            name,
            spec_start,
            spec_len,
            dst,
            ret_str,
            is_try,
            is_callf,
            is_jump,
        } => Site::CallByName {
            name: *name,
            spec_start: *spec_start,
            spec_len: *spec_len,
            dst: *dst,
            ret_str: *ret_str,
            is_try: *is_try,
            is_callf: *is_callf,
            is_jump: *is_jump,
        },
        PendingSite::Return { expr } => Site::Return { expr: *expr },
        PendingSite::Print {
            form,
            newline,
            wait,
        } => Site::Print {
            form: *form,
            newline: *newline,
            wait: *wait,
        },
        PendingSite::PrintValue {
            expr,
            newline,
            wait,
        } => Site::PrintValue {
            expr: *expr,
            newline: *newline,
            wait: *wait,
        },
        PendingSite::PrintDefaultFore {
            form,
            newline,
            wait,
        } => Site::PrintDefaultFore {
            form: *form,
            newline: *newline,
            wait: *wait,
        },
        PendingSite::PrintValueDefaultFore {
            expr,
            newline,
            wait,
        } => Site::PrintValueDefaultFore {
            expr: *expr,
            newline: *newline,
            wait: *wait,
        },
        PendingSite::DebugPrint { form, newline } => Site::DebugPrint {
            form: *form,
            newline: *newline,
        },
        PendingSite::DebugPrintValue { expr, newline } => Site::DebugPrintValue {
            expr: *expr,
            newline: *newline,
        },
        PendingSite::WaitInput { .. } => Site::WaitInput,
        PendingSite::Input { kind, time, def } => Site::Input {
            kind: *kind,
            time: *time,
            def: *def,
        },
        PendingSite::ResetData => Site::ResetData,
        PendingSite::AddChara { expr } => Site::AddChara { expr: *expr },
        PendingSite::Begin { expr } => Site::Begin { expr: *expr },
        PendingSite::ClearLine { lines } => Site::ClearLine { lines: *lines },
        PendingSite::SetColor {
            back,
            single,
            r,
            g,
            b,
        } => Site::SetColor {
            back: *back,
            single: *single,
            r: *r,
            g: *g,
            b: *b,
        },
        PendingSite::ResetColor { back } => Site::ResetColor { back: *back },
        PendingSite::FontStyle { mode, expr } => Site::FontStyle {
            mode: *mode,
            expr: *expr,
        },
        PendingSite::SetFont { expr } => Site::SetFont { expr: *expr },
        PendingSite::StrlenForm { expr, unicode } => Site::StrlenForm {
            expr: *expr,
            unicode: *unicode,
        },
        PendingSite::Data { expr } => Site::Data { expr: *expr },
        PendingSite::DataList => Site::DataList,
        PendingSite::EndList => Site::EndList,
        PendingSite::StrData { dst } => Site::StrData { dst: dst.clone() },
        PendingSite::PrintData {
            dest,
            newline,
            wait,
            is_d,
            is_k,
        } => Site::PrintData {
            dest: dest.clone(),
            newline: *newline,
            wait: *wait,
            is_d: *is_d,
            is_k: *is_k,
        },
        PendingSite::HtmlPrint { expr, option } => Site::HtmlPrint {
            expr: *expr,
            option: *option,
        },
        PendingSite::CustomDrawLine { expr } => Site::CustomDrawLine { expr: *expr },
        PendingSite::Throw { form } => Site::Throw { form: *form },
        PendingSite::ThrowValue { expr } => Site::ThrowValue { expr: *expr },
        PendingSite::Assert { cond } => Site::Assert { cond: *cond },
        PendingSite::Alignment { expr } => Site::Alignment { expr: *expr },
        PendingSite::Redraw { expr } => Site::Redraw { expr: *expr },
        PendingSite::LoadGlobal { dst } => Site::LoadGlobal { dst: dst.clone() },
        PendingSite::SaveGlobal => Site::SaveGlobal,
        PendingSite::StopBgm => Site::StopBgm,
        PendingSite::StopSound => Site::StopSound,
        PendingSite::SetTextBg { rgb, opacity } => Site::SetTextBg {
            rgb: *rgb,
            opacity: *opacity,
        },
        PendingSite::SetArray { rec } => Site::SetArray { rec: *rec },
        PendingSite::VarSet { rec } => Site::VarSet { rec: *rec },
        PendingSite::CVarSet { rec } => Site::CVarSet { rec: *rec },
        PendingSite::PrintButton { text, word, align } => Site::PrintButton {
            text: *text,
            word: *word,
            align: *align,
        },
        PendingSite::Bit {
            dst,
            op,
            arg_no,
            expr,
        } => Site::Bit {
            dst: *dst,
            op: *op,
            arg_no: *arg_no,
            expr: *expr,
        },
        PendingSite::Split { rec } => Site::Split { rec: *rec },
        PendingSite::SkipDisp { expr } => Site::SkipDisp { expr: *expr },
        PendingSite::NoSkip => Site::NoSkip,
        PendingSite::EndNoSkip => Site::EndNoSkip,
        PendingSite::PrintPlain { expr } => Site::PrintPlain { expr: *expr },
        PendingSite::ReuseLastLine { expr } => Site::ReuseLastLine { expr: *expr },
        PendingSite::SetColorByName { expr } => Site::SetColorByName { expr: *expr },
        PendingSite::TWait { time, form } => Site::TWait {
            time: *time,
            form: *form,
        },
        PendingSite::Await { expr } => Site::Await { expr: *expr },
        PendingSite::CallTypedTry {
            callee,
            spec_start,
            spec_len,
            dst,
            ret_str,
            is_try,
        } => Site::CallTypedTry {
            callee: *callee,
            spec_start: *spec_start,
            spec_len: *spec_len,
            dst: *dst,
            ret_str: *ret_str,
            is_try: *is_try,
        },
        PendingSite::ArrayCopy { src, dst } => Site::ArrayCopy {
            src: *src,
            dst: *dst,
        },
        PendingSite::ArrayShift {
            dst,
            len,
            is_str,
            shift,
            fill,
            start,
            end,
        } => Site::ArrayShift(Box::new(ArrayShiftSite {
            dst: *dst,
            len: *len,
            is_str: *is_str,
            shift: *shift,
            fill: *fill,
            start: *start,
            end: *end,
        })),
        PendingSite::ArrayRemove {
            dst,
            len,
            is_str,
            start,
            count,
        } => Site::ArrayRemove(Box::new(ArrayRemoveSite {
            dst: *dst,
            len: *len,
            is_str: *is_str,
            start: *start,
            count: *count,
        })),
        PendingSite::Swap { a, b } => Site::Swap(Box::new(SwapSite { a: *a, b: *b })),
        PendingSite::ArraySort {
            dst,
            len,
            is_str,
            order,
            start,
            end,
        } => Site::ArraySort(Box::new(ArraySortSite {
            dst: *dst,
            len: *len,
            is_str: *is_str,
            order: *order,
            start: *start,
            end: *end,
        })),
        PendingSite::W19Long { kind, a, b, c } => Site::W19Long {
            kind: *kind,
            a: *a,
            b: *b,
            c: *c,
        },
        PendingSite::PrintImg {
            name,
            name_b,
            name_m,
            parts,
        } => {
            let packed: Vec<u32> = parts
                .iter()
                .map(|&(expr, px)| expr | ((px as u32) << 31))
                .collect();
            let parts_start = sink.push_w21l4_args(&packed);
            let parts_len =
                u8::try_from(packed.len()).map_err(|_| fail(pc, "PRINT_IMG parts exceed 255"))?;
            Site::PrintImg {
                name: *name,
                name_b: *name_b,
                name_m: *name_m,
                parts_start,
                parts_len,
            }
        }
        PendingSite::SaveData { slot, text } => Site::SaveData {
            slot: *slot,
            text: *text,
        },
        PendingSite::LoadData { slot } => Site::LoadData { slot: *slot },
        PendingSite::SaveLoadGame { save } => Site::SaveLoadGame { save: *save },
        PendingSite::ResetGlobal => Site::ResetGlobal,
        PendingSite::SaveVar { name, mes, vars } => Site::SaveVar {
            name: *name,
            mes: *mes,
            vars: *vars,
        },
        PendingSite::SaveVarList {
            name,
            mes,
            names_start,
            names_len,
        } => Site::SaveVarList {
            name: *name,
            mes: *mes,
            names_start: *names_start,
            names_len: *names_len,
        },
        PendingSite::LoadVar { name } => Site::LoadVar { name: *name },
        PendingSite::DelData { slot } => Site::DelData { slot: *slot },
        PendingSite::W21L4(payload) => {
            let payload = payload.as_ref();
            // exec 侧表仍按固定 16 槽输出，保持既有 args_start/索引与产物基线；
            // pending 本体只保留实际实参，避免每个 PendingSite 都背着 64B 容量。
            let mut args = [NO_EXPR; 16];
            let actual = payload.args.len().min(args.len());
            args[..actual].copy_from_slice(&payload.args[..actual]);
            let args_start = sink.push_w21l4_args(&args);
            let num_dst = sink.push_w21l4_num_dst(Some(payload.dst2));
            Site::W21L4(Box::new(W21L4Site {
                kind: payload.kind,
                a: payload.a,
                b: payload.b,
                c: payload.c,
                d: payload.d,
                dst: payload.dst,
                num_dst,
                args_start,
                arg_count: payload.arg_count,
            }))
        }
    })
}
