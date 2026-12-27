//! Structural regression for the seven NoFields responsibility modules.
//!
//! This pins every concrete statement spelling from the original monolithic
//! match (including aliases on continuation lines) to exactly one dispatcher.

use super::*;
use crate::ProgramBuilder;

type DispatchLower = Lower<'static, 'static, ProgramBuilder>;

#[test]
fn every_nofields_spelling_has_exactly_one_responsibility_owner() {
    let groups: [(&str, fn(&str) -> bool); 7] = [
        ("variable_ops", DispatchLower::handles_variable_ops),
        ("render", DispatchLower::handles_render),
        ("control", DispatchLower::handles_control),
        ("character", DispatchLower::handles_character),
        ("runtime_state", DispatchLower::handles_runtime_state),
        ("host", DispatchLower::handles_host),
        ("persistence", DispatchLower::handles_persistence),
    ];
    let expected: [(&str, &[&str]); 7] = [
        (
            "variable_ops",
            &[
                "TIMES",
                "CVARSET",
                "VARSET",
                "SETBIT",
                "CLEARBIT",
                "INVERTBIT",
                "SPLIT",
                "ARRAYCOPY",
                "ARRAYSHIFT",
                "ARRAYREMOVE",
                "SWAP",
                "ARRAYSORT",
                "VARI",
                "VARS",
            ],
        ),
        (
            "render",
            &[
                "CLEARLINE",
                "SETCOLOR",
                "SETBGCOLOR",
                "RESETCOLOR",
                "RESETBGCOLOR",
                "TOOLTIP_SETCOLOR",
                "TOOLTIP_SETDELAY",
                "TOOLTIP_SETDURATION",
                "TOOLTIP_SETFONT",
                "TOOLTIP_SETFONTSIZE",
                "TOOLTIP_CUSTOM",
                "TOOLTIP_FORMAT",
                "TOOLTIP_IMG",
                "PRINTBUTTON",
                "PRINTBUTTONC",
                "PRINTBUTTONLC",
                "DRAWLINE",
                "CUSTOMDRAWLINE",
                "DRAWLINEFORM",
                "HTML_PRINT",
                "FONTBOLD",
                "FONTITALIC",
                "FONTREGULAR",
                "FONTSTYLE",
                "SETFONT",
                "STRLENFORM",
                "STRLENFORMU",
                "STRLEN",
                "STRLENU",
                "TEXT_BGC_ON",
                "TEXT_BGC_OFF",
                "DEBUGPRINT",
                "DEBUGPRINTL",
                "DEBUGPRINTFORM",
                "DEBUGPRINTFORML",
                "DEBUGCLEAR",
                "SKIPDISP",
                "NOSKIP",
                "ENDNOSKIP",
                "PRINTPLAIN",
                "PRINTPLAINFORM",
                "REUSELASTLINE",
                "SETCOLORBYNAME",
                "SETIMAGELAYERL",
                "CLEARTEXTBOX",
                "HTML_PRINTC",
                "HTML_PRINTLC",
                "PRINT_RECT",
                "PRINT_SPACE",
                "BAR",
                "BARL",
                "SETBGCOLORBYNAME",
                "HTML_PRINT_ISLAND",
                "HTML_PRINT_ISLAND_CLEAR",
                "PRINT_ABL",
                "PRINT_TALENT",
                "PRINT_MARK",
                "PRINT_EXP",
                "PRINT_PALAM",
                "PRINT_ITEM",
                "PRINT_SHOPITEM",
                "SETBGIMAGE",
                "REMOVEBGIMAGE",
                "CLEARBGIMAGE",
                "PRINT_IMG",
                "SKIPLOG",
            ],
        ),
        (
            "control",
            &[
                "THROW",
                "ASSERT",
                "ALIGNMENT",
                "REDRAW",
                "WAIT",
                "FORCEWAIT",
                "WAITANYKEY",
                "INPUTANY",
                "INPUTMOUSEKEY",
                "RESETDATA",
                "BEGIN",
                "FORCE_BEGIN",
                "INPUT",
                "INPUTS",
                "ONEINPUT",
                "ONEINPUTS",
                "BINPUT",
                "BINPUTS",
                "ONEBINPUT",
                "ONEBINPUTS",
                "TINPUT",
                "TINPUTS",
                "TONEINPUT",
                "TONEINPUTS",
                "TINPUTNF",
                "TINPUTSNF",
                "TONEINPUTNF",
                "TONEINPUTSNF",
                "TWAIT",
                "AWAIT",
                "QUIT",
                "FORCE_QUIT",
                "QUIT_AND_RESTART",
                "FORCE_QUIT_AND_RESTART",
                "RETURNF",
                "RETURNFORM",
                "REF",
                "REFBYNAME",
            ],
        ),
        (
            "character",
            &[
                "ADDCHARA",
                "ADDSPCHARA",
                "ADDVOIDCHARA",
                "DELCHARA",
                "LOADCHARA",
                "SAVECHARA",
                "RESET_STAIN",
                "DOTRAIN",
                "DELALLCHARA",
                "ADDDEFCHARA",
                "UPCHECK",
                "CUPCHECK",
                "SORTCHARA",
            ],
        ),
        (
            "runtime_state",
            &[
                "DATALIST",
                "ENDLIST",
                "ENDDATA",
                "STRDATA",
                "RANDOMIZE",
                "INITRAND",
                "DUMPRAND",
                "FORCEKANA",
                "UPDATECHECK",
                "CALLTRAIN",
                "STOPCALLTRAIN",
            ],
        ),
        (
            "host",
            &[
                "STOPBGM",
                "STOPSOUND",
                "PLAYSOUND",
                "SETSOUNDVOLUME",
                "PLAYBGM",
                "CALLSHARP",
                "SETBGMVOLUME",
            ],
        ),
        (
            "persistence",
            &[
                "LOADGLOBAL",
                "SAVEGLOBAL",
                "SAVEDATA",
                "LOADDATA",
                "DELDATA",
                "LOADVAR",
                "SAVEVAR",
                "RESETGLOBAL",
                "SAVEGAME",
                "SAVELOADGAME",
                "LOADGAME",
            ],
        ),
    ];
    let mut total = 0usize;
    for (group_name, names) in expected {
        let expected_fn = groups
            .iter()
            .find_map(|(name, predicate)| (*name == group_name).then_some(*predicate))
            .expect("expected group has a dispatcher");
        for name in names {
            total += 1;
            let hits: Vec<&str> = groups
                .iter()
                .filter_map(|(group, predicate)| predicate(name).then_some(*group))
                .collect();
            assert_eq!(hits, vec![group_name], "{name}: expected exactly one owner");
            assert!(expected_fn(name));
        }
    }
    assert_eq!(
        total, 160,
        "160 original concrete spellings must stay covered"
    );
    for name in [
        "PRINTDATA",
        "PRINTDATAL",
        "PRINTDATAFORM",
        "PRINTDATA_SYNTHETIC_SUFFIX",
    ] {
        assert!(DispatchLower::handles_runtime_state(name), "{name}");
        assert_eq!(
            groups
                .iter()
                .filter(|(_, predicate)| predicate(name))
                .count(),
            1,
            "{name}: dynamic PRINTDATA suffix family is exclusively runtime_state"
        );
    }
    for name in ["", "NOT_A_STATEMENT", "PRINTDAT"] {
        assert!(
            groups.iter().all(|(_, predicate)| !predicate(name)),
            "{name}"
        );
    }
}
