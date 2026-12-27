//! W27-L5 收口审计探针（lead 合流后直接作为派发挂槽闸门）。
//!
//! 四件事：
//! 1. `unregistered_statement_names()` 为空（每条语句槽都在 ledger 显式登记，无 `unwrap_or` 兜底漏网）。
//! 2. 台账不存在 `缺失：语句面未挂槽` 兜底 carrier。
//! 3. 每条 `Implemented` 语句槽都能在 `DispatchTable` 找到非 `h_unsupported` 槽
//!    （`statement_slot_wired` 比较槽位函数指针）；builtins 纯函数/状态端口路由无 M0 槽，走白名单。
//! 4. `ledger_summary()` 四档闭合：pending==0，partial 精确等于登记的在册缺口清单，
//!    implemented+partial+pending+compile_only==250。
//!
//! 新 lane 翻 Implemented
//! 时把名字补进 [`DISPATCH_SLOTS`] 或 [`BUILTIN_ROUTED`]）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ledger, ledger_summary, statement_slot_wired, unregistered_statement_names, wired_slot_ops,
    Coverage, FlatImage, OP_ADDCHARA, OP_ALIGNMENT, OP_ARRAY_COPY, OP_ARRAY_REMOVE, OP_ARRAY_SHIFT,
    OP_ARRAY_SORT, OP_ASSERT, OP_ASSIGN, OP_AWAIT, OP_BEGIN, OP_BIT, OP_BREAK, OP_CALLSHARP,
    OP_CALL_TYPED, OP_CALL_TYPED_TRY, OP_CLEARLINE, OP_CONTINUE, OP_CUSTOM_DRAWLINE, OP_CVARSET,
    OP_DATA, OP_DATALIST, OP_DEL_DATA, OP_END_NOSKIP, OP_FONT_STYLE, OP_FOR, OP_GOTO, OP_HTML_PRINT,
    OP_JUMP_IF_FALSE, OP_LOAD_DATA, OP_LOAD_GLOBAL, OP_LOAD_VAR, OP_LOOP, OP_NEXT, OP_NOSKIP,
    OP_PRINT, OP_PRINT_BUTTON, OP_PRINT_DATA, OP_PRINT_PLAIN, OP_REDRAW, OP_RESETDATA, OP_RESET_COLOR,
    OP_RESET_GLOBAL, OP_RESTART, OP_RETURN, OP_RETURNF, OP_RETURNFORM, OP_REUSE_LAST_LINE, OP_SAVE_DATA,
    OP_SAVE_GLOBAL, OP_SAVE_LOAD_GAME, OP_SAVE_VAR, OP_SET_COLOR, OP_SET_COLOR_BY_NAME, OP_SET_FONT,
    OP_SET_TEXT_BG, OP_SKIP_DISP, OP_SPLIT, OP_STOP_BGM, OP_STOP_SOUND, OP_STRDATA, OP_STRLEN_FORM,
    OP_SWAP, OP_SWITCH, OP_THROW, OP_VARSET, OP_W19_LONG, OP_W21_L4, OP_WAIT_INPUT, OP_WAIT_TIME,
    OP_WEND, OP_WHILE,
};

/// canonical 语句名 → exec 内部 M0 派发槽字节（`source::OP_*`）。
/// 多路复用站点（OP_W19_LONG=100 / OP_W21_L4=220）上的多个语句名共享同一槽位，
/// 槽位本身已挂真实 handler 即视为挂槽（kind 分流在 handler 内）。
fn dispatch_slot(name: &str) -> Option<u8> {
    Some(match name {
        // ---- Flow（L1 已落）----
        "LOOP" => OP_LOOP,
        "RESTART" => OP_RESTART,
        "BREAK" => OP_BREAK,
        "CONTINUE" => OP_CONTINUE,
        "REPEAT" => OP_FOR,
        "REND" => OP_NEXT,
        "WHILE" => OP_WHILE,
        "WEND" => OP_WEND,
        // W27-L1 Flow / 异常 / 调用族
        "BEGIN" | "FORCE_BEGIN" => OP_BEGIN,
        "CALLEVENT" | "CALLF" | "CALL" => OP_CALL_TYPED,
        "TRYCALLF" => OP_CALL_TYPED_TRY,
        "RETURNF" => OP_RETURNF,
        "RETURNFORM" => OP_RETURNFORM,
        "CALLSHARP" => OP_CALLSHARP,
        "AWAIT" => OP_AWAIT,
        "GOTO" => OP_GOTO,
        "IF" | "ELSEIF" | "SIF" => OP_JUMP_IF_FALSE,
        "RETURN" => OP_RETURN,
        "SELECTCASE" => OP_SWITCH,
        // ---- Display（L2 已落）----
        "CLEARLINE" => OP_CLEARLINE,
        "CLEARTEXTBOX" => OP_W19_LONG,
        "HTML_PRINTC" | "HTML_PRINTLC" => OP_HTML_PRINT,
        // W27-L2 Display 渲染/样式/工具提示族
        "ALIGNMENT" => OP_ALIGNMENT,
        "BAR" | "CLEARBGIMAGE" | "HTML_PRINT_ISLAND" | "HTML_PRINT_ISLAND_CLEAR" | "PRINT_ABL"
        | "PRINT_IMG" | "PRINT_ITEM" | "PRINT_PALAM" | "PRINT_RECT" | "PRINT_SHOPITEM" | "PRINT_SPACE"
        | "REMOVEBGIMAGE" | "SETBGCOLORBYNAME" | "SETBGIMAGE" => OP_W19_LONG,
        "CUSTOMDRAWLINE" | "DRAWLINE" | "DRAWLINEFORM" => OP_CUSTOM_DRAWLINE,
        "FONTBOLD" | "FONTITALIC" | "FONTREGULAR" | "FONTSTYLE" => OP_FONT_STYLE,
        "HTML_PRINT" => OP_HTML_PRINT,
        "PRINTBUTTON" | "PRINTBUTTONC" => OP_PRINT_BUTTON,
        "PRINTPLAIN" => OP_PRINT_PLAIN,
        "PRINT_DATA" => OP_PRINT_DATA,
        "PRINT" => OP_PRINT,
        "REDRAW" => OP_REDRAW,
        "RESETBGCOLOR" | "SETBGCOLOR" => OP_SET_TEXT_BG,
        "RESETCOLOR" => OP_RESET_COLOR,
        "REUSELASTLINE" => OP_REUSE_LAST_LINE,
        "SETCOLOR" => OP_SET_COLOR,
        "SETCOLORBYNAME" => OP_SET_COLOR_BY_NAME,
        "SETFONT" => OP_SET_FONT,
        // ---- Variable / 角色表（L3 已落）----
        "ADDCHARA" | "ADDVOIDCHARA" => OP_ADDCHARA,
        "POWER" | "HTML_TAGSPLIT" | "ADDCOPYCHARA" | "COPYCHARA" | "PICKUPCHARA" | "SWAPCHARA"
        | "VARSIZE" => OP_W21_L4,
        // W27-L3 Variable / 数组 / 角色表族
        "ADDDEFCHARA" | "DELALLCHARA" | "REF" | "UPCHECK" | "CUPCHECK" | "SORTCHARA"
        | "RESET_STAIN" => OP_W19_LONG,
        "ARRAYCOPY" => OP_ARRAY_COPY,
        "ARRAYREMOVE" => OP_ARRAY_REMOVE,
        "ARRAYSHIFT" => OP_ARRAY_SHIFT,
        "ARRAYSORT" => OP_ARRAY_SORT,
        "CVARSET" => OP_CVARSET,
        "METHOD" | "SET" | "TIMES" | "VARI" | "VARS" => OP_ASSIGN,
        "SETBIT" => OP_BIT,
        "SPLIT" => OP_SPLIT,
        "STRLEN" => OP_STRLEN_FORM,
        "SWAP" => OP_SWAP,
        "VARSET" => OP_VARSET,
        // ---- Input / 时间等待（L4 已落）----
        "TWAIT" => OP_WAIT_TIME,
        // W27-L4 Input 族
        "BINPUT" | "BINPUTS" | "INPUT" | "INPUTANY" | "INPUTMOUSEKEY" | "INPUTS" | "ONEBINPUT"
        | "ONEBINPUTS" | "ONEINPUT" | "ONEINPUTS" | "TINPUT" | "TINPUTS" | "WAIT" | "WAITANYKEY" => {
            OP_WAIT_INPUT
        }
        "INITRAND" => OP_W19_LONG,
        // ---- Io / 存档（L4 已落）----
        "SAVELOADGAME" | "SAVEGAME" | "LOADGAME" => OP_SAVE_LOAD_GAME,
        "RESETDATA" => OP_RESETDATA,
        // ---- Io / 存档（L4 已落）----
        "SAVEDATA" => OP_SAVE_DATA,
        "LOADDATA" => OP_LOAD_DATA,
        "DELDATA" => OP_DEL_DATA,
        "SAVEGLOBAL" => OP_SAVE_GLOBAL,
        "LOADGLOBAL" => OP_LOAD_GLOBAL,
        "RESETGLOBAL" => OP_RESET_GLOBAL,
        "SAVECHARA" | "LOADCHARA" => OP_W19_LONG,
        "SAVEVAR" => OP_SAVE_VAR,
        "LOADVAR" => OP_LOAD_VAR,
        "PUTFORM" | "DT_COLUMN_OPTIONS" => OP_W21_L4,
        // ---- Data ----
        "DATA" => OP_DATA,
        "DATALIST" => OP_DATALIST,
        "STRDATA" => OP_STRDATA,
        // ---- Other / 系统 / 调试（W27-L5 本波）----
        "STOPBGM" => OP_STOP_BGM,
        "STOPSOUND" => OP_STOP_SOUND,
        "ASSERT" => OP_ASSERT,
        "THROW" => OP_THROW,
        "SKIPDISP" => OP_SKIP_DISP,
        "RANDOMIZE" => OP_W19_LONG,
        // W27-L5 18 槽（DEBUGCLEAR 改判 compile_only，不在此表）
        "CALLTRAIN" | "DOTRAIN" | "DUMPRAND" | "FORCEKANA" | "FORCE_QUIT"
        | "FORCE_QUIT_AND_RESTART" | "PLAYBGM" | "PLAYSOUND" | "QUIT" | "QUIT_AND_RESTART"
        | "SETBGMVOLUME" | "SETSOUNDVOLUME" | "SKIPLOG" | "STOPCALLTRAIN" | "UPDATECHECK" => {
            OP_W19_LONG
        }
        "ENDNOSKIP" => OP_END_NOSKIP,
        "NOSKIP" => OP_NOSKIP,
        "DEBUGPRINT" => OP_PRINT,
        _ => return None,
    })
}

/// 无 M0 派发槽的 Implemented 行：builtins 纯函数 / 状态端口路由（inventory Owner::Pure/Stateful），
/// 不经 `DispatchTable` 语句槽。新增此类路由必须在此显式白名单并注明路由面。
const BUILTIN_ROUTED: &[&str] = &[
    "ENCODETOUNI",    // builtins pure/strings.rs（inventory Owner::Pure）
    "PRINTCPERLINE",   // builtins stateful/style.rs（StyleStatePort）
    "SAVENOS",         // builtins stateful/savefile.rs（SaveFilePort.save_nos）
    "GETTIME",         // builtins stateful/time.rs（ClockPort）
];

#[test]
fn audit_unregistered_statement_names_empty() {
    let missing = unregistered_statement_names();
    assert!(
        missing.is_empty(),
        "存在未在 statement_entry 显式登记的语句槽（会走 unwrap_or 兜底）: {missing:?}"
    );
}

#[test]
fn audit_no_fallback_carrier() {
    let bad: Vec<&str> = ledger()
        .into_iter()
        .filter(|r| r.carrier.contains("缺失：语句面未挂槽"))
        .map(|r| r.name)
        .collect();
    assert!(
        bad.is_empty(),
        "台账仍有 unwrap_or 兜底 carrier（缺失：语句面未挂槽）: {bad:?}"
    );
}

#[test]
fn audit_implemented_rows_are_wired() {
    let mut unwired = Vec::new();
    let mut unmapped = Vec::new();
    for row in ledger() {
        if row.coverage != Coverage::Implemented {
            continue;
        }
        match dispatch_slot(row.name) {
            Some(op) => {
                if !statement_slot_wired::<FlatImage>(op) {
                    unwired.push((row.name, op));
                }
            }
            None => {
                if !BUILTIN_ROUTED.contains(&row.name) {
                    unmapped.push(row.name);
                }
            }
        }
    }
    assert!(
        unmapped.is_empty(),
        "Implemented 行既无 M0 槽映射也不在 builtin 白名单，需扩展本审计映射: {unmapped:?}"
    );
    assert!(
        unwired.is_empty(),
        "Implemented 语句槽的派发槽仍指向 h_unsupported 哨兵: {unwired:?}"
    );
}

/// 合流闸门：四档闭合、无 Pending，Partial 精确等于登记在册的缺口项。
#[test]
fn audit_summary_closed_world_exact_partial_set() {
    let s = ledger_summary();
    assert_eq!(
        s.implemented + s.partial + s.pending + s.compile_only,
        s.total,
        "四档之和必须等于 total（250）: {s:?}"
    );
    assert_eq!(s.total, 250, "OPCODES 共 250 行: {s:?}");
    assert_eq!(s.pending, 0, "仍有 pending 语句槽: {s:?}");
    let mut partial: Vec<&str> = ledger()
        .iter()
        .filter(|r| r.coverage == Coverage::Partial)
        .map(|r| r.name)
        .collect();
    partial.sort_unstable();
    assert_eq!(
        partial,
        vec![
            "CALLSHARP", "CALLTRAIN", "DOTRAIN", "DUMPRAND", "FORCEKANA",
            "PRINTBUTTONC", "PRINT_DATA", "PRINT_IMG", "RETURNFORM", "SAVEVAR",
        ],
        "Partial 集合变化必须同步台账与定向验证"
    );
    assert_eq!(s.partial, partial.len(), "summary partial 与逐行计数一致");
}

/// 诊断（恒过）：打印当前已挂槽 / 未挂槽与台账 pending/partial 清单，供 lead 合流核对。
#[test]
fn audit_diagnostic_dump() {
    let wired = wired_slot_ops::<FlatImage>();
    let summary = ledger_summary();
    let pending: Vec<&str> = ledger()
        .iter()
        .filter(|r| r.coverage == Coverage::Pending)
        .map(|r| r.name)
        .collect();
    let partial: Vec<&str> = ledger()
        .iter()
        .filter(|r| r.coverage == Coverage::Partial)
        .map(|r| r.name)
        .collect();
    let mut mapped_unwired = Vec::new();
    for row in ledger() {
        if let Some(op) = dispatch_slot(row.name) {
            if !statement_slot_wired::<FlatImage>(op) {
                mapped_unwired.push(format!("{}@OP{}", row.name, op));
            }
        }
    }
    eprintln!("=== W27-L5 dispatch audit diagnostic ===");
    eprintln!("summary: {summary:?}");
    eprintln!("wired M0 slots ({}): {wired:?}", wired.len());
    eprintln!("ledger Pending ({}): {pending:?}", pending.len());
    eprintln!("ledger Partial ({}): {partial:?}", partial.len());
    eprintln!("mapped-but-sentinel: {mapped_unwired:?}");
    assert!(wired.len() > 0);
}
