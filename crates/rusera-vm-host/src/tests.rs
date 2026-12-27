//! 端到端单测：经 `HostBundle::invoke_stateful_named` 调真实有状态内建，
//! 断言宿主端口注入/观测链路（时钟、RNG、音频、输入、进程、配置、调试、控制台、RESULT）。

use super::*;
use rusera_vm_ports::host_state::{AudioChannel, AudioCommand, ConfigTerm, KeyInput, ResultPort};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

#[test]
fn entity_unassembled_default_port_matches_kotlin() {
    // EntityMethods.kt:125-126 / 480-540：未装配 EntityRuntime 的合法旁路组。
    let mut host = HostBundle::new();
    for (name, want, args) in [
        ("ROSTER_GENERATION", 0i64, 0usize),
        ("MOD_IS_ACTIVE", 0, 1),
        ("HAS_SUPER", 0, 0),
        ("ENTITY_TO_CHARA", -1, 2),
        ("CHARA_TO_ENTITY", 0, 1),
    ] {
        let args = vec![None; args];
        assert_eq!(
            expect_int(host.invoke_stateful_named(name, &args).unwrap()),
            want,
            "{name}"
        );
    }

    // CodeEE 组：先在 emRuntime 抛「实体运行时未装配」，早于实参类型校验。
    let codeee = [
        "ENTITY_ADD_REL",
        "ENTITY_CREATE",
        "ENTITY_DEL_REL",
        "ENTITY_DESTROY",
        "ENTITY_EXISTS",
        "ENTITY_GET_INT",
        "ENTITY_GET_STATE",
        "ENTITY_GET_STR",
        "ENTITY_HAS_REL",
        "ENTITY_PROJECT_CHARA",
        "ENTITY_QUERY_COUNT",
        "ENTITY_QUERY_FILL",
        "ENTITY_QUERY_REL_COUNT",
        "ENTITY_QUERY_REL_FILL",
        "ENTITY_RAND",
        "ENTITY_SET_INT",
        "ENTITY_SET_STATE",
        "ENTITY_SET_STR",
        "ENTITY_UNPROJECT_CHARA",
    ];
    for name in codeee {
        let id = rusera_vm_builtins::resolve_id(name).expect("live id");
        let row = rusera_vm_builtins::builtin_row(id).expect("live row");
        // 省略槽：None 仅用于过 arity；emRuntime 在实参类型校验之前抛错。
        let args = vec![None; row.min_args.max(0) as usize];
        match host.invoke_stateful_named(name, &args) {
            Err(ErbError::Code { kind: CodeErrorKind::Other, message, .. }) => {
                assert_eq!(message.to_string(), format!("函数 {name}：实体运行时未装配"));
            }
            other => panic!("{name}: expected CodeEE, got {other:?}"),
        }
    }
}

fn some_int(value: i64) -> Option<Value> {
    Some(Value::Int(value))
}

fn some_str(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}

fn expect_int(value: Value) -> i64 {
    match value {
        Value::Int(v) => v,
        other => panic!("expected Value::Int, got {other:?}"),
    }
}

fn expect_str(value: Value) -> String {
    match value {
        Value::Str(s) => s.to_string(),
        other => panic!("expected Value::Str, got {other:?}"),
    }
}

#[test]
fn gettime_family_end_to_end() {
    let instant = 1_709_164_800_000i64 + 45_296_789; // 2024-02-29T12:34:56.789Z
    let mut host = HostBundle::new();
    host.set_utc_offset_minutes(0);
    host.set_now(instant);
    assert_eq!(host.now_ms(), instant);
    let ticks = UNIX_EPOCH_TICKS + instant * TICKS_PER_MILLISECOND;

    assert_eq!(
        expect_int(host.invoke_stateful_named("GETTIME", &[]).unwrap()),
        20_240_229_123_456_789
    );
    assert_eq!(
        expect_str(host.invoke_stateful_named("GETTIMES", &[]).unwrap()),
        "2024/02/29 12:34:56"
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("GETMILLISECOND", &[]).unwrap()),
        ticks / 10_000
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("GETSECOND", &[]).unwrap()),
        ticks / 10_000_000
    );

    host.advance_ms(1_000);
    assert_eq!(host.now_ms(), instant + 1_000);
    assert_eq!(
        expect_int(host.invoke_stateful_named("GETMILLISECOND", &[]).unwrap()),
        ticks / 10_000 + 1_000
    );
    assert_eq!(
        expect_str(host.invoke_stateful_named("GETTIMES", &[]).unwrap()),
        "2024/02/29 12:34:57"
    );

    // 默认 UTC+8 的 1970-01-01T00:00:00Z 快照。
    let mut default_host = HostBundle::new();
    assert_eq!(
        expect_int(default_host.invoke_stateful_named("GETTIME", &[]).unwrap()),
        19_700_101_080_000_000
    );
    // ticks 是本地墙钟的 DateTime.Ticks：1970-01-01 08:00 UTC+8。
    assert_eq!(default_host.local_datetime().ticks, 621_356_256_000_000_000);
}

#[test]
fn rand_end_to_end_matches_sfmt_vectors_and_state_round_trips() {
    let mut host = HostBundle::new();
    host.seed_rng(0);
    let got: Vec<i64> = (0..4)
        .map(|_| expect_int(host.invoke_stateful_named("RAND", &[some_int(10)]).unwrap()))
        .collect();
    assert_eq!(got, vec![4, 2, 7, 5]);

    // 两参形式：按 builtins 侧 `next_rand(max - min) + min`，用独立 SFMT 实例对齐
    // （`rusera-vm-builtins/src/stateful/rng.rs:47-52`）。
    host.seed_rng(0);
    let mut reference = rusera_vm_rng::Sfmt19937::new(0);
    for _ in 0..4 {
        let expected = 5 + reference.next_bound(10 - 5);
        assert_eq!(
            expect_int(
                host.invoke_stateful_named("RAND", &[some_int(5), some_int(10)])
                    .unwrap()
            ),
            expected
        );
    }

    host.seed_rng(1);
    let got_seed1: Vec<i64> = (0..4)
        .map(|_| expect_int(host.invoke_stateful_named("RAND", &[some_int(2)]).unwrap()))
        .collect();
    assert_eq!(got_seed1, vec![1, 1, 0, 1]);

    // 存档接口：导出状态 → 重置 → 导入后序列续上。
    host.seed_rng(0);
    assert_eq!(
        expect_int(host.invoke_stateful_named("RAND", &[some_int(10)]).unwrap()),
        4
    );
    let saved = host.rng_state();
    let words = host.rng_state_words();
    let next_from_saved = expect_int(host.invoke_stateful_named("RAND", &[some_int(10)]).unwrap());

    host.seed_rng(123);
    host.set_rng_state(&saved);
    assert_eq!(host.rng_state(), saved);
    assert_eq!(
        expect_int(host.invoke_stateful_named("RAND", &[some_int(10)]).unwrap()),
        next_from_saved
    );

    host.seed_rng(123);
    host.load_rng_state_words(&words);
    assert_eq!(host.rng_state_words(), words);
    assert_eq!(
        expect_int(host.invoke_stateful_named("RAND", &[some_int(10)]).unwrap()),
        next_from_saved
    );

    // 层内参数校验：缺参 / 非法范围报错，不 panic。
    assert!(host.invoke_stateful_named("RAND", &[]).is_err());
    assert!(host
        .invoke_stateful_named("RAND", &[some_int(0), some_int(0)])
        .is_err());
    assert!(host
        .invoke_stateful_named("RAND", &[some_int(5), some_int(5)])
        .is_err());
}

#[test]
fn audio_end_to_end_records_commands_and_answers_queries() {
    let mut host = HostBundle::new();
    assert_eq!(
        expect_int(host.invoke_stateful_named("ISPLAYINGBGM", &[]).unwrap()),
        0
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("EXISTSOUND", &[some_str("se.ogg")])
                .unwrap()
        ),
        0
    );
    host.register_sound("se.ogg");
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("EXISTSOUND", &[some_str("se.ogg")])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("EXISTSOUND", &[some_str("missing.ogg")])
                .unwrap()
        ),
        0
    );

    // BGMCONTROL 1 参 op=2 → Stop；记录命令并创建空槽。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("BGMCONTROL", &[some_int(2)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        host.audio_commands(),
        &[AudioCmd {
            channel: AudioChannel::Bgm,
            command: AudioCommand::Stop,
        }]
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(-1), some_int(3)])
                .unwrap()
        ),
        0
    );

    // BGMCONTROL 1 参 op=1 → Resume。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("BGMCONTROL", &[some_int(1)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("ISPLAYINGBGM", &[]).unwrap()),
        1
    );
    // BGMCONTROL op=3 + speed + 第 3 参 0 → preserve_pitch = true。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("BGMCONTROL", &[some_int(3), some_int(150), some_int(0)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(-1), some_int(5)])
                .unwrap()
        ),
        150
    );
    assert_eq!(host.audio_commands().len(), 3);
    assert_eq!(
        host.audio_commands()[2],
        AudioCmd {
            channel: AudioChannel::Bgm,
            command: AudioCommand::SetSpeed {
                speed_percent: 150,
                preserve_pitch: true,
            },
        }
    );

    // SOUNDCONTROL(0, 1) → Resume；ISPLAYINGSOUND 命中返回通道号 0。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("SOUNDCONTROL", &[some_int(0), some_int(1)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("ISPLAYINGSOUND", &[some_int(0)])
                .unwrap()
        ),
        0
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("ISPLAYINGSOUND", &[some_int(10)])
                .unwrap()
        ),
        -1
    );
    // SOUNDCONTROL(0, 3, 120, 1) → preserve_pitch = false。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named(
                "SOUNDCONTROL",
                &[some_int(0), some_int(3), some_int(120), some_int(1)]
            )
            .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(0), some_int(5)])
                .unwrap()
        ),
        120
    );
    assert_eq!(
        host.audio_commands()[4],
        AudioCmd {
            channel: AudioChannel::Sound(0),
            command: AudioCommand::SetSpeed {
                speed_percent: 120,
                preserve_pitch: false,
            },
        }
    );

    // 越界通道：层内先返回 -1，不产生命令。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("SOUNDCONTROL", &[some_int(10), some_int(0)])
                .unwrap()
        ),
        -1
    );
    assert_eq!(host.audio_commands().len(), 5);
    let drained = host.take_audio_commands();
    assert_eq!(drained.len(), 5);
    assert!(host.audio_commands().is_empty());

    // 省略第 2 参的 RESULT_ARRAY 写回形式（C# FunctionMethodCreator.cs:8809-8816）：
    // 写 [total_ms, current_ms, playing, volume, speed%] 并返回 RESULT_ARRAY[0]=total_ms。
    // 本宿主不模拟播放时长推进，Bgm 槽 total/current 恒 0；playing/volume/speed 取前面注入状态。
    let returned = expect_int(
        host.invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(-1)])
            .unwrap(),
    );
    assert_eq!(returned, 0);
    let result = host.result();
    assert_eq!(result.int1d(0), Some(0)); // total_ms
    assert_eq!(result.int1d(1), Some(0)); // current_ms
    assert_eq!(result.int1d(2), Some(1)); // playing（前面 BGMCONTROL Resume）
    assert_eq!(result.int1d(3), Some(100)); // volume 默认
    assert_eq!(result.int1d(4), Some(150)); // speed%（前面 SetSpeed 150）

    // 操作码非法 → -2。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("BGMCONTROL", &[some_int(9)])
                .unwrap()
        ),
        -2
    );
}

#[test]
fn audio_info_roundtrip_uses_injected_channel_state() {
    let mut host = HostBundle::new();
    let state = ChannelState {
        total_ms: 12_345,
        current_ms: 678,
        playing: true,
        volume: 80,
        speed_percent: 90,
        preserve_pitch: true,
    };
    assert!(host.set_channel_state(AudioChannel::Bgm, state));
    assert_eq!(host.channel_state(AudioChannel::Bgm), Some(state));

    let query = |host: &mut HostBundle, info_type: i64| {
        expect_int(
            host.invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(-1), some_int(info_type)])
                .unwrap(),
        )
    };
    assert_eq!(query(&mut host, 1), 12_345);
    assert_eq!(query(&mut host, 2), 678);
    assert_eq!(query(&mut host, 3), 1);
    assert_eq!(query(&mut host, 4), 80);
    assert_eq!(query(&mut host, 5), 90);
    assert_eq!(query(&mut host, 0), 0);
    assert_eq!(query(&mut host, 6), 0);

    // 未初始化 Bgm：任何 infoType 都返回 0；越界 channel 也返回 0。
    let mut fresh = HostBundle::new();
    assert_eq!(
        expect_int(
            fresh
                .invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(-1), some_int(1)])
                .unwrap()
        ),
        0
    );
    assert_eq!(
        expect_int(
            fresh
                .invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(10), some_int(1)])
                .unwrap()
        ),
        0
    );
    // Sound 槽的 info 查询按 C# 先 Factory() 再读默认值。
    assert_eq!(
        expect_int(
            fresh
                .invoke_stateful_named("GETSOUNDORBGMINFO", &[some_int(2), some_int(4)])
                .unwrap()
        ),
        100
    );
    assert_eq!(
        fresh.channel_state(AudioChannel::Sound(2)),
        Some(ChannelState::default())
    );
}

#[test]
fn input_end_to_end_latch_toggle_and_flags() {
    let mut host = HostBundle::new();
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEY", &[some_int(65)])
                .unwrap()
        ),
        0
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(65)])
                .unwrap()
        ),
        0
    );

    // WinInput.SetKeyPressed：down=true + latch=1。
    host.set_key(65, true);
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEY", &[some_int(65)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(65)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(65)])
                .unwrap()
        ),
        0
    );
    host.set_key(65, false);
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEY", &[some_int(65)])
                .unwrap()
        ),
        0
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(65)])
                .unwrap()
        ),
        0
    );

    // 第二次按下：即便不经 GETKEY 直接问 GETKEYTRIGGERED，latch 也命中。
    host.set_key(65, true);
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(65)])
                .unwrap()
        ),
        1
    );
    host.set_key(65, false);

    // 仅 low_bit 翻转的边沿（无 latch）：首次触发 1，第二次 0。
    host.set_key_state(
        66,
        KeyInput {
            down: true,
            low_bit: false,
        },
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(66)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(66)])
                .unwrap()
        ),
        0
    );
    host.set_key_state(
        66,
        KeyInput {
            down: false,
            low_bit: false,
        },
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(66)])
                .unwrap()
        ),
        0
    );
    // 再次置 down 但 low_bit 未变（toggle 仍为 2）且无 latch → 不触发。
    host.set_key_state(
        66,
        KeyInput {
            down: true,
            low_bit: false,
        },
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(66)])
                .unwrap()
        ),
        0
    );
    // 显式补 latch 后可触发。
    host.set_key_latch(66, true);
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(66)])
                .unwrap()
        ),
        1
    );

    // 主窗口未激活：GETKEY 系直接 0，且不消费 latch / 不动 toggle。
    host.set_active(false);
    host.set_key(67, true);
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEY", &[some_int(67)])
                .unwrap()
        ),
        0
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(67)])
                .unwrap()
        ),
        0
    );
    assert!(host.input().latched(67));
    assert_eq!(
        expect_int(host.invoke_stateful_named("ISACTIVE", &[]).unwrap()),
        0
    );
    host.set_active(true);
    assert_eq!(
        expect_int(host.invoke_stateful_named("ISACTIVE", &[]).unwrap()),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(67)])
                .unwrap()
        ),
        1
    );

    // 越界键码 → 0。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEY", &[some_int(300)])
                .unwrap()
        ),
        0
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETKEYTRIGGERED", &[some_int(-1)])
                .unwrap()
        ),
        0
    );

    // 鼠标 / 跳过旗标。
    host.set_mouse_pos(321, -12);
    host.set_mouse_button("R");
    host.set_skip_print(true);
    host.set_mes_skip(true);
    assert_eq!(
        expect_int(host.invoke_stateful_named("MOUSEX", &[]).unwrap()),
        321
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("MOUSEY", &[]).unwrap()),
        -12
    );
    assert_eq!(
        expect_str(host.invoke_stateful_named("MOUSEB", &[]).unwrap()),
        "R"
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("ISSKIP", &[]).unwrap()),
        1
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("MESSKIP", &[]).unwrap()),
        1
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("MOUSESKIP", &[]).unwrap()),
        1
    );
    host.set_skip_print(false);
    host.set_mes_skip(false);
    assert_eq!(
        expect_int(host.invoke_stateful_named("ISSKIP", &[]).unwrap()),
        0
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("MESSKIP", &[]).unwrap()),
        0
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("MOUSESKIP", &[]).unwrap()),
        0
    );
}

#[test]
fn flow_and_hotkey_end_to_end() {
    let mut host = HostBundle::new();
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("FLOWINPUT", &[some_int(7)])
                .unwrap()
        ),
        0
    );
    assert_eq!(host.flow_input_state().def, 7);
    assert!(!host.flow_input_state().input);
    assert!(!host.flow_input_state().can_skip);
    assert!(!host.flow_input_state().force_skip);

    assert_eq!(
        expect_int(
            host.invoke_stateful_named(
                "FLOWINPUT",
                &[some_int(3), some_int(1), some_int(0), some_int(1)]
            )
            .unwrap()
        ),
        0
    );
    let flow = host.flow_input_state();
    assert_eq!(flow.def, 3);
    assert!(flow.input);
    assert!(!flow.can_skip);
    assert!(flow.force_skip);

    assert_eq!(
        expect_int(
            host.invoke_stateful_named("FLOWINPUTS", &[some_int(1), some_str("abc")])
                .unwrap()
        ),
        0
    );
    assert!(host.flow_input_state().string_mode);
    assert_eq!(host.flow_input_state().def_string.to_string(), "abc");
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("FLOWINPUTS", &[some_int(0)])
                .unwrap()
        ),
        0
    );
    assert!(!host.flow_input_state().string_mode);
    assert_eq!(host.flow_input_state().def_string.to_string(), "abc");

    // 未 INIT 的 HOTKEY_STATE 报 CodeEE（C# 抛 "use HOTKEY_STATE_INIT before using HOTKEY_STATE"）。
    let err = host
        .invoke_stateful_named("HOTKEY_STATE", &[some_int(0), some_int(5)])
        .unwrap_err();
    match err {
        ErbError::Code { message, .. } => assert!(
            message
                .to_string()
                .contains("use HOTKEY_STATE_INIT before using HOTKEY_STATE"),
            "{message:?}"
        ),
        other => panic!("expected CodeEE, got {other:?}"),
    }
    assert_eq!(host.hotkey_states(), None);

    assert_eq!(
        expect_int(
            host.invoke_stateful_named("HOTKEY_STATE_INIT", &[some_int(4)])
                .unwrap()
        ),
        0
    );
    assert_eq!(host.hotkey_states(), Some(&[0i64, 0, 0, 0][..]));
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("HOTKEY_STATE", &[some_int(2), some_int(77)])
                .unwrap()
        ),
        0
    );
    assert_eq!(host.process().hotkey_state_at(2), Some(77));
    let err = host
        .invoke_stateful_named("HOTKEY_STATE", &[some_int(9), some_int(1)])
        .unwrap_err();
    assert!(matches!(err, ErbError::Code { .. }), "out-of-range must error, got {err:?}");
    assert_eq!(host.hotkey_states(), Some(&[0i64, 0, 77, 0][..]));
}

#[test]
fn config_end_to_end_table_and_callback() {
    let mut host = HostBundle::new();
    host.set_config_int("AUTO_CONFIG", 3);
    host.set_config_str("TITLE", "eraTW");
    host.set_config("FLAG", ConfigTerm::Int(1));

    // 键名 ASCII 大小写不敏感（C# GetConfigValueInERB 先 ToUpper）。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETCONFIG", &[some_str("auto_config")])
                .unwrap()
        ),
        3
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETCONFIG", &[some_str("FLAG")])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETCONFIGS", &[some_str("title")])
                .unwrap()
        ),
        "eraTW"
    );

    // 类型不符 / 未知键 / 空键 → CodeEE。
    assert!(host
        .invoke_stateful_named("GETCONFIG", &[some_str("TITLE")])
        .is_err());
    assert!(host
        .invoke_stateful_named("GETCONFIGS", &[some_str("AUTO_CONFIG")])
        .is_err());
    assert!(host
        .invoke_stateful_named("GETCONFIG", &[some_str("MISSING")])
        .is_err());
    assert!(host
        .invoke_stateful_named("GETCONFIGS", &[some_str("")])
        .is_err());

    // 回调兜底（固定表未命中时调用）。
    host.set_config_callback(|key| {
        if key == &ErbStr::from_str("DYNAMIC") {
            Some(ConfigTerm::Int(11))
        } else {
            None
        }
    });
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETCONFIG", &[some_str("DYNAMIC")])
                .unwrap()
        ),
        11
    );
    // 回调与固定表同口径：键先 ASCII 大写归一，GETCONFIG 大小写不敏感均命中 DYNAMIC。
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("GETCONFIG", &[some_str("dynamic")])
                .unwrap()
        ),
        11
    );
}

#[test]
fn debug_end_to_end() {
    let mut host = HostBundle::new();
    assert_eq!(
        expect_str(host.invoke_stateful_named("GETDOINGFUNCTION", &[]).unwrap()),
        ""
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("GETMEMORYUSAGE", &[]).unwrap()),
        0
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("CLEARMEMORY", &[]).unwrap()),
        0
    );

    host.set_doing_function("EVENTFIRST");
    host.set_memory_usage(Some(2048));
    host.set_clear_memory(Some(512));
    assert_eq!(
        expect_str(host.invoke_stateful_named("GETDOINGFUNCTION", &[]).unwrap()),
        "EVENTFIRST"
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("GETMEMORYUSAGE", &[]).unwrap()),
        2048
    );
    assert_eq!(
        expect_int(host.invoke_stateful_named("CLEARMEMORY", &[]).unwrap()),
        512
    );

    // OUTPUTLOG：filename 缺省 ""，hideInfo 仅在第二参 == 1 时为 true，固定返回 1。
    assert_eq!(
        expect_int(host.invoke_stateful_named("OUTPUTLOG", &[]).unwrap()),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("OUTPUTLOG", &[some_str("a.log"), some_int(1)])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("OUTPUTLOG", &[some_str("b.log"), some_int(2)])
                .unwrap()
        ),
        1
    );
    let logs = host.logs();
    assert_eq!(logs.len(), 3);
    assert!(logs[0].filename.is_empty());
    assert!(!logs[0].hide_info);
    assert_eq!(logs[1].filename.to_string(), "a.log");
    assert!(logs[1].hide_info);
    assert_eq!(logs[2].filename.to_string(), "b.log");
    assert!(!logs[2].hide_info);
}

#[test]
fn console_end_to_end() {
    let mut host = HostBundle::new();
    host.push_line("line0");
    host.push_line("line1");
    host.push_line("line2");

    // 活跃注册表里 GETDISPLAYLINE 的 arity 是 1..=1：不给实参在层内就被拒。
    assert!(host.invoke_stateful_named("GETDISPLAYLINE", &[]).is_err());
    // 省略槽（None）走 opt_int 默认 0；`n >= 0` 时 index = n（builtins 层口径）。
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETDISPLAYLINE", &[None])
                .unwrap()
        ),
        "line0"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETDISPLAYLINE", &[some_int(0)])
                .unwrap()
        ),
        "line0"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETDISPLAYLINE", &[some_int(1)])
                .unwrap()
        ),
        "line1"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETDISPLAYLINE", &[some_int(-1)])
                .unwrap()
        ),
        "line2"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETDISPLAYLINE", &[some_int(-3)])
                .unwrap()
        ),
        "line0"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETDISPLAYLINE", &[some_int(-4)])
                .unwrap()
        ),
        ""
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETDISPLAYLINE", &[some_int(3)])
                .unwrap()
        ),
        ""
    );

    host.set_st_bar("hp", "42");
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("GETLINESTR", &[some_str("hp")])
                .unwrap()
        ),
        "42"
    );
    assert!(host
        .invoke_stateful_named("GETLINESTR", &[some_str("")])
        .is_err());

    assert_eq!(
        expect_str(host.invoke_stateful_named("GETTEXTBOX", &[]).unwrap()),
        ""
    );
    assert_eq!(
        expect_int(
            host.invoke_stateful_named("SETTEXTBOX", &[some_str("hello")])
                .unwrap()
        ),
        1
    );
    assert_eq!(
        expect_str(host.invoke_stateful_named("GETTEXTBOX", &[]).unwrap()),
        "hello"
    );

    assert_eq!(
        expect_int(host.invoke_stateful_named("LINEISEMPTY", &[]).unwrap()),
        0
    );
    host.set_empty_line(true);
    assert_eq!(
        expect_int(host.invoke_stateful_named("LINEISEMPTY", &[]).unwrap()),
        1
    );

    assert_eq!(
        expect_str(
            host.invoke_stateful_named("HTML_GETPRINTEDSTR", &[])
                .unwrap()
        ),
        "<p align='left'><nobr>line2</nobr></p>"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("HTML_GETPRINTEDSTR", &[some_int(1)])
                .unwrap()
        ),
        "<p align='left'><nobr>line1<br>line2</nobr></p>"
    );
    assert!(host
        .invoke_stateful_named("HTML_GETPRINTEDSTR", &[some_int(-1)])
        .is_err());

    host.push_printing_html("p1");
    host.push_printing_html("p2");
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("HTML_POPPRINTINGSTR", &[])
                .unwrap()
        ),
        "p1"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("HTML_POPPRINTINGSTR", &[])
                .unwrap()
        ),
        "p2"
    );
    assert_eq!(
        expect_str(
            host.invoke_stateful_named("HTML_POPPRINTINGSTR", &[])
                .unwrap()
        ),
        ""
    );

    // 空行缓冲：GETDISPLAYLINE 与 HTML_GETPRINTEDSTR 都返回 ""。
    let mut empty = HostBundle::new();
    assert_eq!(
        expect_str(
            empty
                .invoke_stateful_named("GETDISPLAYLINE", &[some_int(0)])
                .unwrap()
        ),
        ""
    );
    assert_eq!(
        expect_str(
            empty
                .invoke_stateful_named("HTML_GETPRINTEDSTR", &[some_int(0)])
                .unwrap()
        ),
        ""
    );
}

#[test]
fn result_writeback_via_bundle_and_trait_object() {
    let mut host = HostBundle::new();
    host.set_result_int(5);
    host.set_result_str("ok");
    host.set_result_int1d(1, 8);
    host.set_result_str1d(2, "two");
    assert_eq!(host.result().int(), 5);
    assert_eq!(host.result().str_value().to_string(), "ok");
    assert_eq!(host.result().int1d(1), Some(8));
    assert_eq!(
        host.result().str1d(2).map(|s| s.to_string()),
        Some("two".to_string())
    );

    // exec 拿 &mut dyn ResultPort 写回的路径（含追加的默认方法）。
    {
        let port: &mut dyn ResultPort = host.result_mut();
        port.set_result_int(99);
        port.set_result_str(&ErbStr::from_str("via-trait")).unwrap();
        port.set_result_int1d(1, -1).unwrap();
        port.set_result_str1d(2, &ErbStr::from_str("trait-two")).unwrap();
    }
    assert_eq!(host.result().int(), 99);
    assert_eq!(host.result().str_value().to_string(), "via-trait");
    assert_eq!(host.result().int1d(1), Some(-1));
    assert_eq!(host.result().int1d_len(), 1);
    assert_eq!(
        host.result().str1d(2).map(|s| s.to_string()),
        Some("trait-two".to_string())
    );
}

#[test]
fn non_stateful_and_unknown_names_are_rejected_cleanly() {
    let mut host = HostBundle::new();

    let err = host
        .invoke_stateful_named("ABS", &[some_int(-3)])
        .unwrap_err();
    match err {
        ErbError::Code { kind, .. } => assert_eq!(kind, CodeErrorKind::Unsupported),
        other => panic!("unexpected error variant: {other:?}"),
    }

    assert!(host.invoke_stateful_named("NO_SUCH_BUILTIN", &[]).is_err());
}

#[test]
fn ports_remain_usable_through_dyn_traits() {
    // 验证各端口实现可直接装进 trait 对象使用（不只是 HostBundle 内部字段）。
    use rusera_vm_ports::host_state::{
        AudioPort, ClockPort, ConfigPort, DebugPort, InputPort, ProcessPort, RngPort,
    };

    let mut clock = HostClock::new();
    clock.set_now(1_000);
    clock.set_utc_offset_minutes(0);
    let dyn_clock: &mut dyn ClockPort = &mut clock;
    let snap = dyn_clock.now_local();
    assert_eq!(snap.millisecond, 0);
    assert_eq!(snap.hour, 0);

    let mut rng = HostRng::new(0);
    let dyn_rng: &mut dyn RngPort = &mut rng;
    assert_eq!(dyn_rng.next_rand(10), 4);
    // next_bound 固定消耗两个 u32（u64 取模），所以下一个 next_double 取向量第 3 个 double。
    assert_eq!(dyn_rng.next_real().to_bits(), 0x3FCF_3CB1_4900_0000);

    let mut audio = HostAudio::new();
    let dyn_audio: &mut dyn AudioPort = &mut audio;
    assert_eq!(dyn_audio.sound_channel_count(), 10);
    dyn_audio.apply(AudioChannel::Bgm, AudioCommand::Resume);
    assert!(dyn_audio.is_playing(AudioChannel::Bgm));

    let mut input = HostInput::new();
    let dyn_input: &mut dyn InputPort = &mut input;
    dyn_input.is_active();
    assert!(dyn_input.consume_key_latch(65) == false);

    let mut process = HostProcess::new();
    let dyn_process: &mut dyn ProcessPort = &mut process;
    dyn_process.hotkey_state_init(2);
    dyn_process.hotkey_state_set(1, 4);
    assert_eq!(process.hotkey_state_at(1), Some(4));

    let mut config = HostConfig::new();
    config.set_int("A", 1);
    let dyn_config: &mut dyn ConfigPort = &mut config;
    assert_eq!(
        dyn_config.config_term(&ErbStr::from_str("a")),
        Some(ConfigTerm::Int(1))
    );

    let mut debug = HostDebug::new();
    let dyn_debug: &mut dyn DebugPort = &mut debug;
    dyn_debug.output_log(&ErbStr::from_str("x.log"), true);
    assert_eq!(debug.logs().len(), 1);
}
