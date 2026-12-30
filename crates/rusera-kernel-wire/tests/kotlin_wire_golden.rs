use rusera_kernel_wire::display::*;
use rusera_kernel_wire::session_event::SessionEventWire;
use rusera_kernel_wire::{Event, ReplyEnvelope, Request, SessionInput, SessionLoad, Step};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 钉住 Kotlin `RustKernelBridgeTest` 对拍的 6 组黄金字节：改 wire 布局必须两侧同步改。
#[test]
fn kotlin_bridge_golden_wire_bytes_are_pinned() {
    let u16s = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let load = SessionLoad {
        erbc: u16s("/g/erbc.v1/program.erbc"),
        meta: Vec::new(),
        stmt_idx: Vec::new(),
        entry: Vec::new(),
        max_instructions: 0,
        flags: 0,
        write_root: u16s("/g"),
        client_columns: 199,
        config_overrides: vec![(u16s("忍"), u16s("01"))],
    };
    assert_eq!(
        hex(&Request::new(rusera_kernel_wire::OP_SESSION_LOAD, load.encode().unwrap()).encode().unwrap()),
        "010000000700000068000000170000002f0067002f0065007200620063002e00760031002f00700072006f006700720061006d002e006500720062006300000000000000000000000000000000000000000000000000020000002f006700c70000000100000001000000cd5f0200000030003100"
    );
    let step = Step {
        max_instructions: 0,
        now_ms: 123_456_789,
    };
    assert_eq!(
        hex(
            &Request::new(rusera_kernel_wire::OP_SESSION_TICK, step.encode().unwrap())
                .encode()
                .unwrap()
        ),
        "010000000800000010000000000000000000000015cd5b0700000000"
    );
    let input = SessionInput {
        kind: 0,
        text: u16s("01"),
        int_value: 0,
        now_ms: 987_654_321,
    };
    assert_eq!(
        hex(
            &Request::new(rusera_kernel_wire::OP_SESSION_INPUT, input.encode().unwrap())
                .encode()
                .unwrap()
        ),
        "0100000009000000190000000002000000300031000000000000000000b168de3a00000000"
    );

    let disp = SessionDisplayReply {
        state: 3,
        wait_kind: 1,
        has_value: 0,
        style_flags: 1,
        alignment: 0,
        fore_color: 0xC0C0C0,
        back_color: -1,
        client_width: 199,
        wait_until_ms: 0,
        executed: 42,
        finished_value: -1,
        deleted_lines: 0,
        generation: 7,
        font_name: u16s("MS Gothic"),
        lines: vec![
            DisplayLineWire {
                flags: 3,
                alignment: 0,
                back_color: -1,
                serial: 11,
                segments: vec![DisplaySegmentWire {
                    text: u16s("最初の行abc"),
                    fore_color: 0xC0C0C0,
                    style_mask: 0,
                    font_name: u16s(""),
                    kind: 0,
                    html_option: 0,
                }],
                buttons: Vec::new(),
                images: Vec::new(),
            },
            DisplayLineWire {
                flags: 3,
                alignment: 1,
                back_color: 0x101010,
                serial: 12,
                segments: vec![
                    DisplaySegmentWire {
                        text: u16s("请选择 "),
                        fore_color: 0xC0C0C0,
                        style_mask: 0,
                        font_name: u16s(""),
                        kind: 0,
                        html_option: 0,
                    },
                    DisplaySegmentWire {
                        text: u16s("[1]继续"),
                        fore_color: 0xFFFF00,
                        style_mask: 1,
                        font_name: u16s(""),
                        kind: 1,
                        html_option: 0,
                    },
                ],
buttons: vec![DisplayButtonWire {
                    start_col: 8,
                    end_col: 14,
                    value_kind: 0,
                    int_value: 1,
                    str_value: Vec::new(),
                    label: u16s("[1]继续"),
                    generation: 5,
                    group_id: -1,
                    color_rgb: -1,
                    text_start: 4,
                    text_end: 9,
                }],
                images: vec![DisplayImageWire {
                    src: u16s("icon.png"),
                    flags: 1,
                    x: 0,
                    y: 0,
                    w: 32,
                    h: 32,
                    alt: u16s("图"),
                }],
            },
        ],
        options: vec![DisplayOptionWire {
            label: u16s("[1]继续"),
            value_kind: 1,
            int_value: 0,
            str_value: u16s("1"),
            generation: 5,
            group_id: -1,
            color_rgb: -1,
        }],
        input_kind: 2,
        input_flags: 3,
        input_timeout_ms: 5000,
        input_def: 1,
        text_box: u16s("草稿"),
    };
    assert_eq!(
        hex(&ReplyEnvelope::ok(rusera_kernel_wire::REPLY_DISPLAY, disp.encode().unwrap()).encode().unwrap()),
        "000000000700000090010000000000000301000100c0c0c000ffffffffc700000000000000000000002a00000000000000ffffffffffffffff00000000000000000700000000000000090000004d005300200047006f00740068006900630002000000030000ffffffff0b00000000000000010000000700000000671d526e304c88610062006300c0c0c000000000000000000000000000000000000000030001101010000c000000000000000200000004000000f78b0990e9622000c0c0c00000000000000000000000050000005b0031005d00e77eed7e00ffff000100000000000000010001000000080000000e00000000010000000000000000000000050000005b0031005d00e77eed7e0500000000000000ffffffffffffffff04000000090000000100000008000000690063006f006e002e0070006e006700010000000000000000200000002000000001000000fe5601000000050000005b0031005d00e77eed7e0100000000000000000100000031000500000000000000ffffffffffffffff0203881300000000000001000000000000000200000049833f7a"
    );

    let st = rusera_kernel_wire::SessionStateReply {
        state: 3,
        wait_kind: 1,
        yield_kind: 0,
        executed: 1234,
        console_seq: 99,
        finished_value: 0,
        has_value: 0,
        budget_exhausted: 0,
        wait_gen: 77,
    };
    assert_eq!(
        hex(&ReplyEnvelope::ok(rusera_kernel_wire::REPLY_SESSION_STATE, st.encode()).encode().unwrap()),
        "00000000050000002500000000000000030100d2040000000000006300000000000000000000000000000000004d00000000000000"
    );

    let fault = SessionEventWire::Fault {
        message: u16s("boom: 爆炸"),
    };
    assert_eq!(
        hex(&ReplyEnvelope::drain(vec![Event::new(rusera_kernel_wire::EVENT_TAG_SESSION, fault.encode().unwrap())]).encode().unwrap()),
        "000000000000000000000000010000000200000015000000090800000062006f006f006d003a0020000672b870"
    );
    assert_eq!(
        hex(&Request::new(
            rusera_kernel_wire::OP_SESSION_TEXT_BOX,
            rusera_kernel_wire::SessionTextBox {
                text: u16s("中文")
            }
            .encode()
            .unwrap()
        )
        .encode()
        .unwrap()),
        "010000001700000008000000020000002d4e8765"
    );
    assert_eq!(
        hex(&Request::new(
            rusera_kernel_wire::OP_SESSION_INPUT_VALUE,
            rusera_kernel_wire::SessionInputValue {
                kind: 0,
                value: 4242,
                ..Default::default()
            }
            .encode()
            .unwrap()
        )
        .encode()
        .unwrap()),
        "010000001800000009000000009210000000000000"
    );
}
