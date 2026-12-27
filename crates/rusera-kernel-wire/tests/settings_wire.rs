//! 设置面五个 op（25..29）的载荷往返与回复标签（RA-1 rall-l5）。
//!
//! 钉的是**信封与字节**这一层：op 编号、blob 搬运、`reply_tag` 映射、非法载荷拒绝。
//! 业务字节（快照/写回/计数）由 `rusera-vm-config::settings_wire` 自己的单测覆盖。

use rusera_kernel_wire::cmd::{
    op_name, Cmd, SettingsApply, SettingsDiscardReq, SettingsReset, SettingsSaveReq,
    SettingsSnapshotReq,
};
use rusera_kernel_wire::reply::{reply_tag_for_op, Reply, SettingsBlob};
use rusera_kernel_wire::{
    OP_SETTINGS_APPLY, OP_SETTINGS_DISCARD, OP_SETTINGS_RESET, OP_SETTINGS_SAVE,
    OP_SETTINGS_SNAPSHOT, REPLY_SETTINGS,
};

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[test]
fn settings_op_numbers_are_stable_and_append_only() {
    // 已有序号一个都不能改（rall-l5 契约）——25..29 是新追加段。
    assert_eq!(OP_SETTINGS_SNAPSHOT, 25);
    assert_eq!(OP_SETTINGS_APPLY, 26);
    assert_eq!(OP_SETTINGS_RESET, 27);
    assert_eq!(OP_SETTINGS_SAVE, 28);
    assert_eq!(OP_SETTINGS_DISCARD, 29);
    assert_eq!(REPLY_SETTINGS, 8);
    assert_eq!(op_name(OP_SETTINGS_SNAPSHOT), "OP_SETTINGS_SNAPSHOT");
    assert_eq!(op_name(OP_SETTINGS_APPLY), "OP_SETTINGS_APPLY");
    assert_eq!(op_name(OP_SETTINGS_RESET), "OP_SETTINGS_RESET");
    assert_eq!(op_name(OP_SETTINGS_SAVE), "OP_SETTINGS_SAVE");
    assert_eq!(op_name(OP_SETTINGS_DISCARD), "OP_SETTINGS_DISCARD");
    for op in [
        OP_SETTINGS_SNAPSHOT,
        OP_SETTINGS_APPLY,
        OP_SETTINGS_RESET,
        OP_SETTINGS_SAVE,
        OP_SETTINGS_DISCARD,
    ] {
        assert_eq!(reply_tag_for_op(op), Some(REPLY_SETTINGS));
    }
}

#[test]
fn snapshot_request_round_trips_factory_bytes() {
    let req = SettingsSnapshotReq {
        factory_config: b"FONT SIZE:18\n".to_vec(),
    };
    let bytes = req.encode().expect("encode");
    let back = SettingsSnapshotReq::decode(&bytes).expect("decode");
    assert_eq!(back, req);
    // 空出厂资产也是合法载荷（重置目标全走 spec 缺省回落）。
    let empty = SettingsSnapshotReq::default();
    let bytes = empty.encode().expect("encode empty");
    assert_eq!(
        SettingsSnapshotReq::decode(&bytes).expect("decode empty"),
        empty
    );
    // 多余字节一律拒（信封层不许夹带）。
    let mut extra = bytes.clone();
    extra.push(0);
    assert!(SettingsSnapshotReq::decode(&extra).is_err());
}

#[test]
fn apply_round_trips_key_and_value_as_text() {
    let req = SettingsApply {
        key: text("FONT SIZE"),
        value: text("22"),
    };
    let bytes = req.encode().expect("encode");
    assert_eq!(SettingsApply::decode(&bytes).expect("decode"), req);
    let cmd = Cmd::SettingsApply(req.clone());
    assert_eq!(cmd.op(), OP_SETTINGS_APPLY);
    assert_eq!(Cmd::decode(OP_SETTINGS_APPLY, &bytes).expect("cmd"), cmd);
}

#[test]
fn reset_scope_only_accepts_zero_or_one() {
    let bytes = SettingsReset { scope: 1 }.encode().expect("encode reset");
    assert_eq!(
        SettingsReset::decode(&bytes).expect("decode"),
        SettingsReset { scope: 1 }
    );
    assert!(
        SettingsReset { scope: 2 }.encode().is_err(),
        "越界范围码编码即拒"
    );
    assert!(SettingsReset::decode(&[2]).is_err(), "越界范围码必须拒");
    assert!(SettingsReset::decode(&[]).is_err(), "空载荷必须拒");
    assert!(SettingsReset::decode(&[0, 0]).is_err(), "多余字节必须拒");
}

#[test]
fn empty_payload_ops_round_trip() {
    let save = SettingsSaveReq;
    assert!(save.encode().expect("encode save").is_empty());
    assert_eq!(SettingsSaveReq::decode(&[]).expect("decode"), save);
    assert!(SettingsSaveReq::decode(&[0]).is_err());
    let discard = SettingsDiscardReq;
    assert!(discard.encode().expect("encode discard").is_empty());
    assert_eq!(SettingsDiscardReq::decode(&[]).expect("decode"), discard);
    assert!(SettingsDiscardReq::decode(&[1]).is_err());
    assert_eq!(Cmd::SettingsSave(save).op(), OP_SETTINGS_SAVE);
    assert_eq!(Cmd::SettingsDiscard(discard).op(), OP_SETTINGS_DISCARD);
}

#[test]
fn all_settings_cmds_encode_and_decode_through_op() {
    let cases = vec![
        Cmd::SettingsSnapshot(SettingsSnapshotReq::default()),
        Cmd::SettingsApply(SettingsApply {
            key: text("UseMouse"),
            value: text("YES"),
        }),
        Cmd::SettingsReset(SettingsReset { scope: 0 }),
        Cmd::SettingsSave(SettingsSaveReq),
        Cmd::SettingsDiscard(SettingsDiscardReq),
    ];
    for cmd in cases {
        let payload = cmd.encode_payload().expect("encode payload");
        let back = Cmd::decode(cmd.op(), &payload).expect("decode cmd");
        assert_eq!(back, cmd, "op {} 往返不一致", cmd.op());
    }
}

#[test]
fn settings_reply_blob_moves_bytes_verbatim() {
    let reply = Reply::Settings(SettingsBlob {
        bytes: vec![1, 2, 3, 250],
    });
    assert_eq!(reply.tag(), REPLY_SETTINGS);
    let payload = reply.encode_payload().expect("encode");
    assert_eq!(
        Reply::decode(REPLY_SETTINGS, &payload).expect("decode"),
        reply
    );
    assert!(
        Reply::decode(REPLY_SETTINGS, &[0, 0, 0]).is_err(),
        "截断 blob 必须拒"
    );
}
