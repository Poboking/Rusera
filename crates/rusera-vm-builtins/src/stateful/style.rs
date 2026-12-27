//! 控制台样式查询内建（`StyleState` 域 11 名）。
//!
//! Kotlin 锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/fn/ConsoleQueryMethods.kt`
//! （`registerConsoleQuery`，StyleState 段；`BuiltinContext.style` 的
//! `consoleStyle == null` 文案）。C# 锚（函数本体在
//! `reference/emuera-cs/MinorShift.Emuera.GameData.Function/FunctionMethodCreator.cs`）：
//!
//! - `GetColorMethod` 3648-3664 → GETCOLOR（`fore ?: defFore`）/ GETDEFCOLOR（`defFore`）
//! - `GetBGColorMethod` 3681-3697 → GETBGCOLOR（`back ?: defBack`）/ GETDEFBGCOLOR（`defBack`）
//! - `GetFocusColorMethod` 3666-3679 → GETFOCUSCOLOR（`focus`）
//! - `GetStyleMethod` 3699-3730 → GETSTYLE（Bold=1|Italic=2|Strikeout=4|Underline=8 位掩码原值）
//! - `GetFontMethod` 3732-3745 → GETFONT（当前字体名）
//! - `CurrentAlignMethod` 3770-3791 → CURRENTALIGN（0=LEFT、1=CENTER、其余=RIGHT）
//! - `CurrentRedrawMethod` 3793-3806 → CURRENTREDRAW（`redraw != 0` → 1，否则 0）
//! - `GetPrintCPerLineMethod` 3922-3935 → PRINTCPERLINE（Config.PrintCPerLine，ConfigData.cs:63 默认 3）
//! - `GetPrintCLengthMethod` 3937-3950 → PRINTCLENGTH（Config.PrintCLength，ConfigData.cs:64 默认 25）
//!
//! 颜色统一编码为 `r shl 16 or g shl 8 or b`（等价 `Color.ToArgb() & 0xFFFFFF`）。
//! 前 9 项要求宿主 `console_style()` 非 `None`；后 2 项不经样式快照。

use crate::stateful::{raw_code_err, str_value, unsupported, StatefulContext};
use rusera_vm_ports::host_state::{ConsoleStyleSnapshot, StyleStatePort};
use rusera_vm_types::{ErbError, ErbStr, Value};

fn encode_rgb(rgb: [u8; 3]) -> i64 {
    ((rgb[0] as i64) << 16) | ((rgb[1] as i64) << 8) | (rgb[2] as i64)
}

/// 唯一取 StyleStatePort 助手：未注入统一报 Unsupported 文案。
fn port<'a>(
    ctx: &'a mut StatefulContext<'_>,
    name: &str,
) -> Result<&'a mut dyn StyleStatePort, ErbError> {
    match ctx.hosts.style() {
        Some(p) => Ok(p),
        None => Err(unsupported(name, "宿主端口 StyleStatePort 未注入")),
    }
}

fn style(
    name: &str,
    ctx: &mut StatefulContext<'_>,
) -> Result<ConsoleStyleSnapshot, ErbError> {
    port(ctx, name)?.console_style().ok_or_else(|| {
        raw_code_err(format!(
            "函数 {name} 需要宿主接线控制台样式（consoleStyle == null）"
        ))
    })
}

pub(crate) fn invoke(
    name: &str,
    _args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "GETCOLOR" => {
            let s = style(name, ctx)?;
            Ok(Value::Int(encode_rgb(s.fore.unwrap_or(s.def_fore))))
        }
        "GETDEFCOLOR" => {
            let s = style(name, ctx)?;
            Ok(Value::Int(encode_rgb(s.def_fore)))
        }
        "GETBGCOLOR" => {
            let s = style(name, ctx)?;
            Ok(Value::Int(encode_rgb(s.back.unwrap_or(s.def_back))))
        }
        "GETDEFBGCOLOR" => {
            let s = style(name, ctx)?;
            Ok(Value::Int(encode_rgb(s.def_back)))
        }
        "GETFOCUSCOLOR" => {
            let s = style(name, ctx)?;
            Ok(Value::Int(encode_rgb(s.focus)))
        }
        "GETSTYLE" => {
            let s = style(name, ctx)?;
            Ok(Value::Int(s.font_style_mask))
        }
        "GETFONT" => {
            let s = style(name, ctx)?;
            Ok(str_value(s.font_name))
        }
        "CURRENTALIGN" => {
            let s = style(name, ctx)?;
            let text = match s.alignment {
                0 => "LEFT",
                1 => "CENTER",
                _ => "RIGHT",
            };
            Ok(str_value(ErbStr::from_str(text)))
        }
        "CURRENTREDRAW" => {
            let s = style(name, ctx)?;
            Ok(Value::Int(if s.redraw != 0 { 1 } else { 0 }))
        }
        "PRINTCPERLINE" => {
            Ok(Value::Int(port(ctx, name)?.print_c_per_line()))
        }
        "PRINTCLENGTH" => {
            Ok(Value::Int(port(ctx, name)?.print_c_length()))
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::style::invoke",
            detail: format!("unexpected style builtin {other}"),
        }),
    }
}
