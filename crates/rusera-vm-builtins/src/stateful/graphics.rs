//! graphics 域内建：逐名参数入口 + 端口方法分派。
//!
//! 参数个数由 `invoke_stateful` 统一按活注册表 `check_arity` 校验；逐名调用对应
//! `GraphicsPort` 方法（默认缺端口 Unsupported，宿主实现后即可接管）。
use crate::stateful::{missing_port, StatefulContext};
use rusera_vm_types::{ErbError, Value};

/// 宿主 `HostGraphicsState` 实际实现的 GraphicsPort 名（含 `CBGSETCIMG` 到
/// `cbgsetsprite` 的真实别名）。本表不计仍在 trait 默认 `Unsupported` 的方法，
/// 否则覆盖数虚高、调用者会误以为宿主支持这些名字。没有注入端口时仍在取端口
/// 处报 `missing_port`，绝不假装成功。
pub const DISPATCHED_NAMES: &[&str] = &[
    "BITMAP_CACHE_ENABLE",
    "CBGCLEAR",
    "CBGCLEARBUTTON",
    "CBGREMOVEBMAP",
    "CBGREMOVERANGE",
    "CBGSETBMAPG",
    "CBGSETBUTTONSPRITE",
    "CBGSETG",
    "CBGSETCIMG",
    "CBGSETSPRITE",
    "GCLEAR",
    "GCREATE",
    "GCREATED",
    "GCREATEFROMFILE",
    "GDISPOSE",
    "GDRAWG",
    "GDRAWLINE",
    "GDRAWSPRITE",
    "GETANIMETIMER",
    "GFILLRECTANGLE",
    "GGETBRUSH",
    "GGETCOLOR",
    "GGETPEN",
    "GGETPENWIDTH",
    "GHEIGHT",
    "GSETBRUSH",
    "GSETCOLOR",
    "GSETPEN",
    "GWIDTH",
    "SETANIMETIMER",
];

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let p = match ctx.hosts.graphics() {
        Some(p) => p,
        None => return Err(missing_port(name, "GraphicsPort")),
    };
    match name {
        "BITMAP_CACHE_ENABLE" => p.bitmap_cache_enable(args),
        "CBGCLEAR" => p.cbgclear(args),
        "CBGCLEARBUTTON" => p.cbgclearbutton(args),
        "CBGREMOVEBMAP" => p.cbgremovebmap(args),
        "CBGREMOVERANGE" => p.cbgremoverange(args),
        "CBGSETBMAPG" => p.cbgsetbmapg(args),
        "CBGSETBUTTONSPRITE" => p.cbgsetbuttonsprite(args),
        "CBGSETG" => p.cbgsetg(args),
        "CBGSETCIMG" => p.cbgsetsprite(args),
        "CBGSETSPRITE" => p.cbgsetsprite(args),
        "CHKFONT" => p.chkfont(args),
        "CLIENTHEIGHT" => p.clientheight(args),
        "CLIENTWIDTH" => p.clientwidth(args),
        "GCLEAR" => p.gclear(args),
        "GCREATE" => p.gcreate(args),
        "GCREATED" => p.gcreated(args),
        "GCREATEFROMFILE" => p.gcreatefromfile(args),
        "GDASHSTYLE" => p.gdashstyle(args),
        "GDISPOSE" => p.gdispose(args),
        "GDRAWG" => p.gdrawg(args),
        "GDRAWGWITHMASK" => p.gdrawgwithmask(args),
        "GDRAWGWITHROTATE" => p.gdrawgwithrotate(args),
        "GDRAWLINE" => p.gdrawline(args),
        "GDRAWSPRITE" => p.gdrawsprite(args),
        "GDRAWTEXT" => p.gdrawtext(args),
        "GETANIMETIMER" => p.getanimetimer(args),
        "GFILLRECTANGLE" => p.gfillrectangle(args),
        "GGETBRUSH" => p.ggetbrush(args),
        "GGETCOLOR" => p.ggetcolor(args),
        "GGETFONT" => p.ggetfont(args),
        "GGETFONTSIZE" => p.ggetfontsize(args),
        "GGETFONTSTYLE" => p.ggetfontstyle(args),
        "GGETPEN" => p.ggetpen(args),
        "GGETPENWIDTH" => p.ggetpenwidth(args),
        "GGETTEXTSIZE" => p.ggettextsize(args),
        "GHEIGHT" => p.gheight(args),
        "GSETBRUSH" => p.gsetbrush(args),
        "GSETCOLOR" => p.gsetcolor(args),
        "GSETFONT" => p.gsetfont(args),
        "GSETPEN" => p.gsetpen(args),
        "GWIDTH" => p.gwidth(args),
        "MOVETEXTBOX" => p.movetextbox(args),
        "RESUMETEXTBOX" => p.resumetextbox(args),
        "SETANIMETIMER" => p.setanimetimer(args),
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::graphics::invoke",
            detail: format!("unexpected builtin {other}"),
        }),
    }
}
