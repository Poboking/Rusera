//! L24-P4-3 编码返回类型契约：
//! - 可变载荷/可能校验失败的编码统一 `Result<Vec<u8>, WireError>`，错误必须向上传播；
//! - 保留为 `Vec<u8>` 的仅有空载荷或全定长标量编码，长度由 ABI 冻结且不能失败；
//! - `ConsoleChunk.text_bg=None` 的 17 字节缺省槽位属于 ABI 1.0 布局，不能静默缩短。

use rusera_kernel_wire::{
    Cmd, ConsoleChunk, ConsoleDelta, KernelStats, LoadReply, PrintKind, Reply,
    SessionExportSnapshot, SessionStateReply, SessionVmInput, SettingsReset, StepReport, WireError,
    YieldKind, SESSION_STATE_WIRE_LEN, STATS_WIRE_LEN, STEP_REPORT_WIRE_LEN, YIELD_ABORTED,
    YIELD_BUDGET_EXHAUSTED, YIELD_RETURNED,
};

#[test]
fn infallible_empty_and_fixed_encoders_have_exact_abi_lengths_and_roundtrip() {
    // 空结构：无字段可失败，唯一返回 Vec 的可变结构仍是空编码。
    let empty = SessionExportSnapshot.encode();
    assert!(empty.is_empty());
    assert_eq!(
        SessionExportSnapshot::decode(&empty).unwrap(),
        SessionExportSnapshot
    );
    assert_eq!(
        Cmd::SessionExportSnapshot(SessionExportSnapshot)
            .encode_payload()
            .unwrap(),
        empty
    );

    let load = LoadReply {
        program_id: u64::MAX,
    };
    let bytes = load.encode();
    assert_eq!(bytes.len(), 8, "REPLY_LOAD is fixed 8-byte program_id");
    assert_eq!(LoadReply::decode(&bytes).unwrap(), load);
    assert_eq!(Reply::Load(load).encode_payload().unwrap(), bytes);

    for report in [
        StepReport::returned(true, i64::MIN, u64::MAX, u64::MAX),
        StepReport::returned(false, 0, 0, 0),
        StepReport::budget_exhausted(u64::MAX, 1),
        StepReport::aborted(u64::MAX, u64::MAX),
    ] {
        let bytes = report.encode();
        assert_eq!(
            bytes.len(),
            STEP_REPORT_WIRE_LEN,
            "yield={:?}",
            report.yield_kind
        );
        assert_eq!(StepReport::decode(&bytes).unwrap(), report);
        assert_eq!(Reply::Step(report).encode_payload().unwrap(), bytes);
    }

    // 固定 37 字节的会话状态：边界值原样往返；无效 tag 只有在解码/上层语义处判定，
    // 编码本身纯定长写入不会返回 WireError。
    let state = SessionStateReply {
        state: 4,
        wait_kind: 0,
        yield_kind: YIELD_ABORTED,
        executed: u64::MAX,
        console_seq: u64::MAX,
        finished_value: i64::MIN,
        has_value: 0,
        budget_exhausted: 0,
        wait_gen: u64::MAX,
    };
    let bytes = state.encode();
    assert_eq!(bytes.len(), SESSION_STATE_WIRE_LEN);
    assert_eq!(SessionStateReply::decode(&bytes).unwrap(), state);

    let mut stats = KernelStats::default();
    stats.heap_used = u64::MAX;
    stats.class_committed = [u64::MAX; 8];
    stats.block_blocks = u32::MAX;
    stats.poisoned = 1;
    stats.poison_class = 7;
    let bytes = stats.encode();
    assert_eq!(bytes.len(), STATS_WIRE_LEN);
    assert_eq!(KernelStats::decode(&bytes).unwrap(), stats);
}

#[test]
fn variable_payload_encoding_errors_propagate_and_invalid_requests_are_rejected() {
    let reset = Cmd::SettingsReset(SettingsReset { scope: 2 });
    match reset.encode_payload() {
        Err(WireError::InvalidTag { field, value }) => {
            assert_eq!(field, "SettingsReset.scope");
            assert_eq!(value, 2);
        }
        other => panic!("invalid reset scope must return InvalidTag, got {other:?}"),
    }
    assert!(matches!(reset.request(), Err(WireError::InvalidTag { .. })));
    assert_eq!(
        Cmd::SettingsReset(SettingsReset { scope: 1 })
            .encode_payload()
            .unwrap(),
        vec![1]
    );

    let bad_kind = SessionVmInput {
        kind: 0xFE,
        ..Default::default()
    };
    let err = bad_kind.encode().unwrap_err();
    assert!(
        matches!(
            err,
            WireError::InvalidTag {
                field: "SessionVmInput.kind",
                value: 0xFE
            }
        ),
        "{err:?}"
    );
    assert!(matches!(
        Cmd::SessionFeedVm(bad_kind).encode_payload(),
        Err(WireError::InvalidTag { .. })
    ));
    assert!(matches!(
        Cmd::SessionFeedVm(SessionVmInput {
            kind: 0xFE,
            ..Default::default()
        })
        .request(),
        Err(WireError::InvalidTag { .. })
    ));
}

#[test]
fn fixed_length_and_abi_defaults_are_explicit_not_silent_omissions() {
    assert_eq!(
        [
            YieldKind::Returned.to_u8(),
            YieldKind::BudgetExhausted.to_u8(),
            YieldKind::Aborted.to_u8(),
        ],
        [YIELD_RETURNED, YIELD_BUDGET_EXHAUSTED, YIELD_ABORTED]
    );

    let absent = ConsoleChunk {
        seq: 1,
        kind: PrintKind::Text,
        text: vec![u16::from(b'A')],
        fore: 0,
        back: 0,
        text_bg: None,
        font_style: 0,
        font_face: Vec::new(),
        alignment: 0,
    };
    let present = ConsoleChunk {
        seq: 2,
        text_bg: Some((0x11_2233, 64)),
        ..absent.clone()
    };
    let delta = ConsoleDelta {
        seq_base: 1,
        chunks: vec![absent, present],
    };
    let bytes = delta.encode().unwrap();
    // seq_base(8)+count(4)+first chunk 到 back 结束：8+1+4+2+4+4=23 → 偏移 12+23=35。
    // text_bg=None 必须保留 flag(0)+rgb(i64 0)+opacity(i64 0) 共 17 字节，解码端无条件消费。
    assert!(bytes.len() >= 52);
    assert_eq!(&bytes[35..52], &[0u8; 17]);
    assert_eq!(ConsoleDelta::decode(&bytes).unwrap(), delta);
}
