//! 槽头探测（`SaveDataProbe` / `SaveFormat.peek*`）的定向回归。
//!
//! 真实存档样本来自 `tests/data/save_full/real/`；断言口径见
//! `SaveRoundTripAuditTest.kt:530-649`、`SaveDataProbe.kt:109-256`。

use std::path::PathBuf;

use rusera_vm_save::probe::{
    candidate_paths, check, check_bytes, peek, peek_header, save_name, SaveDataState, SaveFileKind,
    MES_CORRUPTED, MES_DIFFERENT_GAME, MES_DIFFERENT_VERSION, MES_LOAD_ERROR, MES_NOT_FOUND,
};
use rusera_vm_save::{decode_binary, encode, GameBaseData, Limits, Save, SaveString};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("save_full")
        .join("real")
        .join(name)
}

fn read_fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("real save fixture")
}

fn rewrite_unique_code(bytes: &[u8], code: i64) -> Vec<u8> {
    let mut save = decode_binary(bytes, Limits::default()).expect("decode real save");
    save.unique_code = code;
    encode(&Save::Binary(save))
}

#[test]
fn real_save_header_and_four_branches() {
    let bytes = read_fixture("save00.sav");
    let decoded = decode_binary(&bytes, Limits::default()).expect("real save decodes");
    let description = decoded.description.to_string_lossy();
    let real_code = decoded.unique_code;
    assert_ne!(real_code, 0, "real save must carry a non-zero uniqueCode");

    let head = peek(&bytes).expect("peek ok");
    assert!(head.binary && head.gzip);
    assert_eq!(head.version, 1808);
    assert_eq!(head.file_type, SaveFileKind::Normal);
    assert_eq!(head.unique_code, real_code);
    assert_eq!(head.script_version, decoded.script_version);
    assert_eq!(head.text, description);
    assert_eq!(peek_header(&bytes).as_ref(), Some(&head), "header-only peek must agree");

    let gb = GameBaseData::new(real_code, 0);
    // OK：与 SaveRoundTripAuditTest 同口径，状态 OK 且描述文本 = 档内描述。
    let ok = check_bytes(&bytes, SaveFileKind::Normal, &gb, None, false);
    assert_eq!(ok.state, SaveDataState::Ok);
    assert_eq!(ok.mes, description);
    let ok_header = check_bytes(&bytes, SaveFileKind::Normal, &gb, None, true);
    assert_eq!(ok_header, ok);
    assert_eq!(ok.state.code(), 0);

    // 类型不符：二进制档槽类型不等于请求类型 → ETC_ERROR。
    let wrong_slot = check_bytes(&bytes, SaveFileKind::Global, &gb, None, false);
    assert_eq!(wrong_slot.state, SaveDataState::EtcError);
    assert_eq!(wrong_slot.mes, MES_CORRUPTED);

    // uniqueCode 不符 → GAME_ERROR。
    let other_game = GameBaseData::new(1, 0);
    let game = check_bytes(&bytes, SaveFileKind::Normal, &other_game, None, false);
    assert_eq!(game.state, SaveDataState::GameError);
    assert_eq!(game.mes, MES_DIFFERENT_GAME);

    // 豁免键在「存档侧 uniqueCode == 0」，不在游戏侧（GameBase.cs:60-67）。
    let zero_game = GameBaseData::new(0, 0);
    let game_zero = check_bytes(&bytes, SaveFileKind::Normal, &zero_game, None, false);
    assert_eq!(game_zero.state, SaveDataState::GameError);

    let rewritten = rewrite_unique_code(&bytes, 0);
    let ok_zero = check_bytes(&rewritten, SaveFileKind::Normal, &other_game, None, false);
    assert_eq!(ok_zero.state, SaveDataState::Ok);
    assert_eq!(ok_zero.mes, description);
}

#[test]
fn real_save_version_gate_branch() {
    let bytes = read_fixture("save03.sav");
    let decoded = decode_binary(&bytes, Limits::default()).expect("real save decodes");
    let code = decoded.unique_code;
    let target = decoded.script_version;

    // 定义版本、allow_version > target 且 version != target → VIRSION_ERROR。
    let gb = GameBaseData::new(code, target + 5)
        .with_allow_version(target + 1)
        .with_version_defined(Some(true));
    let check = check_bytes(&bytes, SaveFileKind::Normal, &gb, None, false);
    assert_eq!(check.state, SaveDataState::VersionError);
    assert_eq!(check.mes, MES_DIFFERENT_VERSION);
    assert_eq!(check.state.code(), 3);

    // allow_version <= target → 放行。
    let lenient = GameBaseData::new(code, target + 5)
        .with_allow_version(target)
        .with_version_defined(Some(true));
    assert_eq!(
        check_bytes(&bytes, SaveFileKind::Normal, &lenient, None, false).state,
        SaveDataState::Ok
    );
}

#[test]
fn text_save_peek_and_check() {
    // 旧文本档前三行：uniqueCode / scriptVersion / 描述，后续行忽略。
    let text = b"7153\r\n7\r\nhello desc\r\nextra line\r\n";
    let head = peek(text).expect("text save peeks");
    assert!(!head.binary && !head.gzip);
    assert_eq!(head.version, 0);
    assert_eq!(head.file_type, SaveFileKind::Normal);
    assert_eq!(head.unique_code, 7153);
    assert_eq!(head.script_version, 7);
    assert_eq!(head.text, "hello desc");
    assert_eq!(peek_header(text).as_ref(), Some(&head));

    // 纯文本档不做槽类型检查：GLOBAL 槽也能读到。
    let gb = GameBaseData::new(7153, 0);
    let ok = check_bytes(text, SaveFileKind::Global, &gb, None, false);
    assert_eq!(ok.state, SaveDataState::Ok);
    assert_eq!(ok.mes, "hello desc");

    // 不足三行 → 档头不成立 → ETC_ERROR。
    let short = b"7153\n7\n";
    assert!(peek(short).is_none());
    let bad = check_bytes(short, SaveFileKind::Normal, &gb, None, false);
    assert_eq!(bad.state, SaveDataState::EtcError);
    assert_eq!(bad.mes, MES_CORRUPTED);
}

#[test]
fn corrupt_bytes_are_etc_error() {
    let gb = GameBaseData::new(7153, 0);
    for garbage in [&b"\x00\x01\x02"[..], &b""[..], &b"not a save at all"[..]] {
        assert!(peek(garbage).is_none());
        let result = check_bytes(garbage, SaveFileKind::Normal, &gb, None, false);
        assert_eq!(result.state, SaveDataState::EtcError);
        assert_eq!(result.mes, MES_CORRUPTED);
    }
    // 版本号不符的容器壳同样不认。
    let mut bytes = read_fixture("save00.sav");
    bytes[8] = 0;
    assert!(peek(&bytes).is_none());
    assert!(peek_header(&bytes).is_none());
}

#[test]
fn peek_header_reads_prefix_without_touching_gzip_trailer() {
    let mut bytes = read_fixture("save03.sav");
    let original = peek(&bytes).expect("baseline peek");
    // 破坏 gzip 尾部 CRC：整档解码失败，但档头探测只读前缀仍应成功。
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    assert!(peek(&bytes).is_none());
    assert_eq!(peek_header(&bytes), Some(original));
    let gb = GameBaseData::new(
        decode_binary(&read_fixture("save03.sav"), Limits::default())
            .unwrap()
            .unique_code,
        0,
    );
    let header_only = check_bytes(&bytes, SaveFileKind::Normal, &gb, None, true);
    assert_eq!(header_only.state, SaveDataState::Ok);
    let full = check_bytes(&bytes, SaveFileKind::Normal, &gb, None, false);
    assert_eq!(full.state, SaveDataState::EtcError);
}

#[test]
fn check_candidate_paths_and_io_errors() {
    assert_eq!(save_name(0), "save00.sav");
    assert_eq!(save_name(3), "save03.sav");
    assert_eq!(save_name(1000), "save1000.sav");

    assert_eq!(
        candidate_paths("D:/game/data/", SaveFileKind::Normal, 3, None),
        vec!["save03.sav".to_string(), "sav/save03.sav".to_string()]
    );
    assert_eq!(
        candidate_paths("D:/game/data", SaveFileKind::Global, 0, Some(true)),
        vec!["sav/global.sav".to_string()]
    );
    assert_eq!(
        candidate_paths("D:/game/data", SaveFileKind::Global, 0, Some(false)),
        vec!["global.sav".to_string()]
    );
    assert_eq!(
        candidate_paths("D:/game/data", SaveFileKind::Var, 12, None),
        vec!["D:/game/data/var_12.dat".to_string()]
    );
    assert_eq!(
        candidate_paths("D:/game/data", SaveFileKind::CharVar, 2, Some(true)),
        vec!["D:/game/data/chara_02.dat".to_string()]
    );

    let bytes = read_fixture("save00.sav");
    let code = decode_binary(&bytes, Limits::default()).unwrap().unique_code;
    let gb = GameBaseData::new(code, 0);
    let paths = candidate_paths("D:/game/data", SaveFileKind::Normal, 0, None);

    // 全不存在 → FILENOTFOUND / "----"。
    let missing = check(&paths, |_| false, |_| None, SaveFileKind::Normal, &gb, None, false);
    assert_eq!(missing.state, SaveDataState::FileNotFound);
    assert_eq!(missing.mes, MES_NOT_FOUND);
    assert_eq!(missing.state.code(), 1);

    // 第一个候选存在但读取失败 → ETC_ERROR / "加载时发生错误"（不再兜底后续候选）。
    let fail_first = check(
        &paths,
        |p| p == "save00.sav",
        |_| None,
        SaveFileKind::Normal,
        &gb,
        None,
        false,
    );
    assert_eq!(fail_first.state, SaveDataState::EtcError);
    assert_eq!(fail_first.mes, MES_LOAD_ERROR);

    // 根目录候选不存在、sav 子目录命中 → OK。
    let nested = check(
        &paths,
        |p| p == "sav/save00.sav",
        |p| (p == "sav/save00.sav").then(|| bytes.clone()),
        SaveFileKind::Normal,
        &gb,
        None,
        false,
    );
    assert_eq!(nested.state, SaveDataState::Ok);
    assert_eq!(nested.mes, decode_binary(&bytes, Limits::default()).unwrap().description.to_string_lossy());
}

#[test]
fn real_save_folder_header_agrees_with_full_peek() {
    for name in ["save00.sav", "save01.sav", "save02.sav", "save03.sav", "save1000.sav", "global.sav"] {
        let bytes = read_fixture(name);
        let full = peek(&bytes).unwrap_or_else(|| panic!("{name} peeks"));
        let head = peek_header(&bytes).unwrap_or_else(|| panic!("{name} header peeks"));
        assert_eq!(head, full, "{name}");
        let slot = if name == "global.sav" {
            SaveFileKind::Global
        } else {
            SaveFileKind::Normal
        };
        let gb = GameBaseData::new(full.unique_code, 0);
        let result = check_bytes(&bytes, slot, &gb, None, true);
        assert_eq!(result.state, SaveDataState::Ok, "{name}");
        assert_eq!(result.mes, full.text, "{name}");
        let _ = SaveString::from_str("");
    }
}
