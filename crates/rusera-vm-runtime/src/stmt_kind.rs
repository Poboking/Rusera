//! Typed discriminants and constructors for merged statement sites.
//!
//! `W19Kind` mirrors the executor's `long_statements::long_kind` registry; `W21Kind`
//! mirrors `extended_statements::kind`. `W21Op` carries only the operands meaningful to each
//! statement, so lowering never fills positional placeholders by hand.

use super::{PendingSite, PendingStmt, W21L4Payload, OP_W21_L4};
use rusera_vm_exec::{ExprIdx, VarRef, NO_EXPR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum W19Kind {
    DelChara = 1,
    LoadChara = 2,
    SaveChara = 3,
    ResetStain = 4,
    Dotrain = 5,
    SetImageLayerL = 6,
    Randomize = 7,
    InitRand = 8,
    DumpRand = 9,
    Quit = 10,
    PlaySound = 11,
    SetSoundVolume = 12,
    PlayBgm = 13,
    CallSharp = 14,
    ClearTextBox = 15,
    PrintRect = 16,
    PrintSpace = 17,
    DelAllChara = 26,
    Ref = 27,
    AddDefChara = 28,
    Upcheck = 29,
    Cupcheck = 30,
    SortChara = 31,
    Bar = 40,
    Barl = 41,
    SetBgColorByName = 42,
    HtmlIsland = 43,
    HtmlIslandClear = 44,
    PrintAbl = 45,
    PrintPalam = 46,
    PrintItem = 47,
    PrintShopItem = 48,
    SetBgImage = 49,
    RemoveBgImage = 50,
    ClearBgImage = 51,
    PrintImg = 52,
    SetBgmVolume = 53,
    SkipLog = 54,
    ForceKana = 55,
    UpdateCheck = 56,
    CallTrain = 57,
    StopCallTrain = 58,
    ForceQuit = 59,
    QuitAndRestart = 60,
    ForceQuitAndRestart = 61,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum W21Kind {
    AddCopyChara = 1,
    CopyChara = 2,
    SwapChara = 3,
    PickupChara = 4,
    PutForm = 5,
    VarSize = 6,
    Power = 7,
    HtmlTagSplit = 8,
    DisableInputMacro = 9,
    EnableInputMacro = 10,
    SequenceInput = 11,
    DtColumnOptions = 12,
    CallStr = 13,
}

/// Statement-specific W21 payload. Private placeholder columns are filled once
/// here, never at individual lowering call sites.
#[derive(Clone, Debug)]
pub(crate) enum W21Op {
    AddCopyChara {
        source: ExprIdx,
    },
    CopyChara {
        source: ExprIdx,
        target: ExprIdx,
    },
    SwapChara {
        first: ExprIdx,
        second: ExprIdx,
    },
    PickupChara {
        args: Box<[ExprIdx]>,
        count: u8,
    },
    PutForm {
        text: ExprIdx,
    },
    VarSize {
        name: ExprIdx,
    },
    Power {
        dst: VarRef,
        x: ExprIdx,
        y: ExprIdx,
    },
    HtmlTagSplit {
        target: ExprIdx,
        array_name: ExprIdx,
        count_dst: Option<VarRef>,
    },
    DisableInputMacro,
    EnableInputMacro,
    SequenceInput {
        sequence: ExprIdx,
    },
    DtColumnOptions {
        table: ExprIdx,
        column: ExprIdx,
        args: Box<[ExprIdx]>,
        count: u8,
    },
    CallStr {
        name: ExprIdx,
        flags: u32,
        hit_dst: VarRef,
    },
}

impl From<W21Op> for PendingStmt {
    fn from(op: W21Op) -> Self {
        let mut a = NO_EXPR;
        let mut b = NO_EXPR;
        let c = NO_EXPR;
        let mut d = 0u32;
        let mut dst = VarRef::GlobalInt(0);
        let mut dst2 = VarRef::GlobalInt(0);
        let mut args: Box<[ExprIdx]> = Vec::new().into_boxed_slice();
        let mut arg_count = 0u8;
        let kind = match op {
            W21Op::AddCopyChara { source } => {
                a = source;
                W21Kind::AddCopyChara
            }
            W21Op::CopyChara { source, target } => {
                a = source;
                b = target;
                W21Kind::CopyChara
            }
            W21Op::SwapChara { first, second } => {
                a = first;
                b = second;
                W21Kind::SwapChara
            }
            W21Op::PickupChara {
                args: values,
                count,
            } => {
                args = values;
                arg_count = count;
                W21Kind::PickupChara
            }
            W21Op::PutForm { text } => {
                a = text;
                W21Kind::PutForm
            }
            W21Op::VarSize { name } => {
                a = name;
                W21Kind::VarSize
            }
            W21Op::Power { dst: target, x, y } => {
                dst = target;
                a = x;
                b = y;
                W21Kind::Power
            }
            W21Op::HtmlTagSplit {
                target,
                array_name,
                count_dst,
            } => {
                a = target;
                b = array_name;
                if let Some(target) = count_dst {
                    dst2 = target;
                    d = 1;
                }
                W21Kind::HtmlTagSplit
            }
            W21Op::DisableInputMacro => W21Kind::DisableInputMacro,
            W21Op::EnableInputMacro => W21Kind::EnableInputMacro,
            W21Op::SequenceInput { sequence } => {
                a = sequence;
                W21Kind::SequenceInput
            }
            W21Op::DtColumnOptions {
                table,
                column,
                args: values,
                count,
            } => {
                a = table;
                b = column;
                args = values;
                arg_count = count;
                W21Kind::DtColumnOptions
            }
            W21Op::CallStr {
                name,
                flags,
                hit_dst,
            } => {
                a = name;
                d = flags;
                dst = hit_dst;
                W21Kind::CallStr
            }
        };
        PendingStmt {
            op: OP_W21_L4,
            site: PendingSite::W21L4(Box::new(W21L4Payload {
                kind: kind as u8,
                a,
                b,
                c,
                d,
                dst,
                dst2,
                args,
                arg_count,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn w21_constructor_populates_only_declared_operands() {
        let stmt = PendingStmt::from(W21Op::Power {
            dst: VarRef::GlobalInt(9),
            x: 11,
            y: 12,
        });
        match stmt.site {
            PendingSite::W21L4(payload) => {
                let payload = *payload;
                let W21L4Payload {
                    kind,
                    a,
                    b,
                    c,
                    d,
                    dst,
                    dst2,
                    args,
                    arg_count,
                } = payload;
                assert_eq!(kind, W21Kind::Power as u8);
                assert_eq!(
                    (a, b, c, d, dst, dst2, arg_count),
                    (
                        11,
                        12,
                        NO_EXPR,
                        0,
                        VarRef::GlobalInt(9),
                        VarRef::GlobalInt(0),
                        0
                    )
                );
                assert!(args.is_empty());
            }
            other => panic!("wrong site: {other:?}"),
        }
    }

    #[test]
    fn w21_html_tag_split_encodes_optional_count_target_once() {
        let stmt: PendingStmt = W21Op::HtmlTagSplit {
            target: 1,
            array_name: 2,
            count_dst: Some(VarRef::GlobalInt(7)),
        }
        .into();
        match stmt.site {
            PendingSite::W21L4(payload) => {
                let W21L4Payload { kind, d, dst2, .. } = *payload;
                assert_eq!(kind, W21Kind::HtmlTagSplit as u8);
                assert_eq!((d, dst2), (1, VarRef::GlobalInt(7)));
            }
            other => panic!("wrong site: {other:?}"),
        }
    }

    #[test]
    fn w21_variadic_payload_keeps_exact_argument_count_without_fixed_capacity() {
        let pending: PendingStmt = W21Op::PickupChara {
            args: Box::new([11, 22, 33]),
            count: 3,
        }
        .into();
        let PendingSite::W21L4(payload) = pending.site else {
            panic!("expected W21L4 payload");
        };
        assert_eq!(payload.kind, W21Kind::PickupChara as u8);
        assert_eq!(payload.args.as_ref(), &[11, 22, 33]);
        assert_eq!(payload.args.len(), 3);
        assert_eq!(payload.arg_count, 3);

        let pending: PendingStmt = W21Op::DtColumnOptions {
            table: 7,
            column: 8,
            args: Box::new([]),
            count: 0,
        }
        .into();
        let PendingSite::W21L4(payload) = pending.site else {
            panic!("expected W21L4 payload");
        };
        assert_eq!(payload.kind, W21Kind::DtColumnOptions as u8);
        assert!(payload.args.is_empty());
        assert_eq!(payload.arg_count, 0);
        assert_eq!((payload.a, payload.b), (7, 8));
    }
}
