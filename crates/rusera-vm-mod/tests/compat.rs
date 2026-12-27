//! Deterministic fixtures for the legacy mod/sidecar assets.
//!
//! Golden byte vectors are hand-laid from the Kotlin oracle writers
//! (`ModStorageSection.kt`, `DecisionStateCodec.kt`, `JobSchedulerStateCodec.kt`,
//! `DurableInteractionRuntime.kt`, `SidecarSaveBundle.kt`): big-endian fields,
//! Java `writeUTF` modified UTF-8 for strings in DS2R/JS4R/RUSERD01.

use std::collections::BTreeMap;

#[test]
fn lone_surrogate_cannot_silently_become_replacement_char() {
    let bad = rusera_vm_mod::utf16::JStr::from_units(vec![0xD800]);
    assert!(bad.to_string_checked().is_err());
    let good = rusera_vm_mod::utf16::JStr::from_str("pkg😀");
    assert_eq!(good.to_string_checked().unwrap(), "pkg😀");
}

use rusera_vm_mod::decision::{
    decode_decision_state, encode_decision_state, ActorCountEntry, CooldownEntry, DayCountEntry,
    DecisionState, ReservationKey,
};
use rusera_vm_mod::durable::{
    check_persist_gate, check_resume_versions, crc32, decode_bytes, decode_checkpoint_hex,
    encode_checkpoint_hex, validate_cursor, validate_story, Checkpoint, CursorFrame, DurableStory,
    InteractionContext, StoryNode, MAX_ENCODED_CHARS, STORAGE_KEY,
};
use rusera_vm_mod::job::{
    decode_job_snapshot, encode_job_snapshot, JobInstance, JobSchedulerSnapshot, JobState,
};
use rusera_vm_mod::mst1::{decode_mst1, encode_mst1, ModStorageSection, ModValue};
use rusera_vm_mod::sidecar::{
    decode as decode_sidecar, encode as encode_sidecar, PackageChunk, SidecarBinding,
    SidecarSaveBundle, SidecarStateSegments,
};
use rusera_vm_mod::utf16::JStr;

fn js(s: &str) -> JStr {
    JStr::from_str(s)
}

// ---------------------------------------------------------------------------
// MST1
// ---------------------------------------------------------------------------

#[test]
fn mst1_golden_v2_bytes_and_decode() {
    let mut entries = BTreeMap::new();
    entries.insert("a".to_string(), Some(ModValue::Int(1)));
    entries.insert("b".to_string(), Some(ModValue::Str("hi".to_string())));
    entries.insert("c".to_string(), None);
    let section = ModStorageSection {
        package_id: "pkg.b".to_string(),
        entries,
        orphan: false,
        data_version: 7,
    };

    // 4D 53 54 31 | 00 02 | 00 00 00 01
    // | 00 05 "pkg.b" | 00 00 00 03
    //   | 00 01 'a' | 01 | 00..01 (i64=1)
    //   | 00 01 'b' | 02 | 00 02 'h' 'i'
    //   | 00 01 'c' | 00
    // | 00 00 00 07
    let golden: Vec<u8> = vec![
        0x4D, 0x53, 0x54, 0x31, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x00, 0x05, b'p', b'k',
        b'g', b'.', b'b', 0x00, 0x00, 0x00, 0x03, 0x00, 0x01, b'a', 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x01, b'b', 0x02, 0x00, 0x02, b'h', b'i', 0x00, 0x01, b'c',
        0x00, 0x00, 0x00, 0x00, 0x07,
    ];
    let encoded = encode_mst1(&[section.clone()]).unwrap();
    assert_eq!(encoded, golden);
    let decoded = decode_mst1(&golden, &["pkg.b"]).unwrap();
    assert_eq!(decoded, vec![section.clone()]);
    assert!(decoded[0].is_tombstone("c"));
    assert!(!decoded[0].is_tombstone("a"));
}

#[test]
fn mst1_orphan_is_flagged_when_package_unknown() {
    let section = ModStorageSection::new("mod.unknown");
    let bytes = encode_mst1(&[section.clone()]).unwrap();
    let decoded = decode_mst1(&bytes, &["other.pkg"]).unwrap();
    assert!(decoded[0].orphan);
    let decoded = decode_mst1(&bytes, &["mod.unknown"]).unwrap();
    assert!(!decoded[0].orphan);
}

#[test]
fn mst1_v1_decodes_as_data_version_zero() {
    // v1: same layout as v2 without the trailing dataVersion int.
    let section = ModStorageSection::new("p");
    let v2 = encode_mst1(&[section.clone()]).unwrap();
    let mut v1 = v2[..v2.len() - 4].to_vec();
    v1[4] = 0;
    v1[5] = 1;
    let decoded = decode_mst1(&v1, &["p"]).unwrap();
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].data_version, 0);
    // v1 written out again as v2 has dataVersion 0.
    let reencoded = encode_mst1(&decoded).unwrap();
    assert_eq!(reencoded, v2);
}

#[test]
fn mst1_rejects_bad_input() {
    let mut good = encode_mst1(&[ModStorageSection::new("a"), ModStorageSection::new("b")]).unwrap();
    // Bad magic.
    let mut bad = good.clone();
    bad[0] = b'X';
    assert!(decode_mst1(&bad, &[]).is_err());
    // Unsupported version.
    let mut bad = good.clone();
    bad[4] = 0;
    bad[5] = 3;
    assert!(decode_mst1(&bad, &[]).is_err());
    // Non-canonical package order ("b" then "a") in the encoded stream.
    let swapped = good.clone();
    // Package section offsets: header 10 bytes. Locate both sections and swap.
    let first_len = {
        let len = u16::from_be_bytes([good[10], good[11]]) as usize;
        10 + 2 + len + 4 // header(10) + pkgLen(2) + pkg + entryCount(4)
    };
    let a = swapped[10..first_len].to_vec();
    let rest: Vec<u8> = swapped[first_len..].to_vec();
    let mut bad_order = Vec::new();
    bad_order.extend_from_slice(&good[..10]);
    bad_order.extend_from_slice(&rest);
    bad_order.extend_from_slice(&a);
    assert!(decode_mst1(&bad_order, &[]).is_err());
    // Trailing bytes.
    good.push(0);
    let err = decode_mst1(&good, &[]).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("trailing") || err.to_string().contains("尾"), "{err}");
    // Truncated input.
    assert!(decode_mst1(&[0x4D, 0x53, 0x54, 0x31], &[]).is_err());
}

// ---------------------------------------------------------------------------
// DS2R v2
// ---------------------------------------------------------------------------

#[test]
fn decision_state_roundtrip_and_header() {
    let state = DecisionState {
        decision_seed: 42,
        next_ordinal: 3,
        day_counts: vec![DayCountEntry {
            package_id: js("pkg"),
            candidate_key: js("cand.a"),
            day: 12,
            count: 1,
        }],
        actor_counts: vec![ActorCountEntry {
            package_id: js("pkg"),
            candidate_key: js("cand.a"),
            day: 12,
            actor_raw: 99,
            count: 2,
        }],
        cooldown_until: vec![CooldownEntry {
            scoped_key: js("pkg::cand.a"),
            until_day: 5,
        }],
        held_reservations: vec![ReservationKey {
            kind: js("event"),
            key: js("k1"),
        }],
    };
    let bytes = encode_decision_state(&state).unwrap();
    assert_eq!(&bytes[..4], b"DS2R");
    assert_eq!(i32::from_be_bytes(bytes[4..8].try_into().unwrap()), 2);
    assert_eq!(decode_decision_state(&bytes).unwrap(), state);
}

#[test]
fn decision_state_utf16_and_control_chars_roundtrip() {
    // U+0000 encodes as C0 80 in modified UTF-8; an emoji is a surrogate pair.
    let state = DecisionState {
        decision_seed: -1,
        next_ordinal: 0,
        day_counts: vec![DayCountEntry {
            package_id: js("p\u{0000}q"),
            candidate_key: js("😀"),
            day: -5,
            count: 0,
        }],
        ..DecisionState::default()
    };
    let bytes = encode_decision_state(&state).unwrap();
    // "p\0q" => 4 bytes: 70 C0 80 71
    assert!(bytes.windows(4).any(|w| w == [0x70, 0xC0, 0x80, 0x71]));
    assert_eq!(decode_decision_state(&bytes).unwrap(), state);
}

#[test]
fn decision_state_rejects_version_v1_and_trailing() {
    let state = DecisionState::default();
    let mut bytes = encode_decision_state(&state).unwrap();
    let err = decode_decision_state(&[bytes[0], bytes[1], bytes[2], bytes[3], 0, 0, 0, 1].iter().chain(&bytes[8..]).copied().collect::<Vec<_>>()).unwrap_err();
    assert!(format!("{err}").contains("2") || format!("{err}").contains("版本"), "{err}");
    bytes.push(0);
    assert!(decode_decision_state(&bytes).is_err());
}

// ---------------------------------------------------------------------------
// JS4R v2
// ---------------------------------------------------------------------------

#[test]
fn job_snapshot_roundtrip_all_states() {
    let snapshot = JobSchedulerSnapshot {
        next_fire_days: vec![(js("job.a"), 100)],
        instances: vec![
            JobInstance {
                package_id: js("pkg2"),
                template_key: js("tpl"),
                seq: 2,
                at_day: 12,
                payload_ref: Some(1_000_000_000_000),
                state: JobState::Canceled,
            },
            JobInstance {
                package_id: js("pkg"),
                template_key: js("tpl"),
                seq: 0,
                at_day: 10,
                payload_ref: None,
                state: JobState::Pending,
            },
            JobInstance {
                package_id: js("pkg"),
                template_key: js("tpl"),
                seq: 1,
                at_day: 11,
                payload_ref: Some(-7),
                state: JobState::Done,
            },
        ],
        next_seq_by_template: vec![(js("pkg::tpl"), 2)],
    };
    let bytes = encode_job_snapshot(&snapshot).unwrap();
    assert_eq!(&bytes[..4], b"JS4R");
    assert_eq!(i32::from_be_bytes(bytes[4..8].try_into().unwrap()), 2);
    let decoded = decode_job_snapshot(&bytes).unwrap();
    assert_eq!(decoded, snapshot);
    assert_eq!(decoded.instances[0].instance_key().to_lossy_string(), "pkg2::tpl#2");
    assert_eq!(decoded.instances[1].instance_key().to_lossy_string(), "pkg::tpl#0");
}

#[test]
fn job_snapshot_rejects_duplicates_bad_state_and_v1() {
    let dup_inst = JobSchedulerSnapshot {
        next_fire_days: vec![],
        instances: vec![
            JobInstance {
                package_id: js("pkg"),
                template_key: js("tpl"),
                seq: 0,
                at_day: 1,
                payload_ref: None,
                state: JobState::Pending,
            },
            JobInstance {
                package_id: js("pkg"),
                template_key: js("tpl"),
                seq: 0,
                at_day: 2,
                payload_ref: None,
                state: JobState::Pending,
            },
        ],
        next_seq_by_template: vec![],
    };
    assert!(encode_job_snapshot(&dup_inst).is_err());

    let dup_fire = JobSchedulerSnapshot {
        next_fire_days: vec![(js("j"), 1), (js("j"), 2)],
        ..JobSchedulerSnapshot::default()
    };
    assert!(encode_job_snapshot(&dup_fire).is_err());

    // Corrupt the state name of the first instance in a valid encoding.
    let good = JobSchedulerSnapshot {
        next_fire_days: vec![],
        instances: vec![JobInstance {
            package_id: js("p"),
            template_key: js("t"),
            seq: 0,
            at_day: 1,
            payload_ref: None,
            state: JobState::Pending,
        }],
        next_seq_by_template: vec![],
    };
    let bytes = encode_job_snapshot(&good).unwrap();
    let pos = bytes.windows(7).position(|w| w == b"PENDING").unwrap();
    let mut bad = bytes.clone();
    bad[pos] = b'X';
    assert!(decode_job_snapshot(&bad).is_err());
    let mut v1 = bytes.clone();
    v1[4] = 0;
    v1[5] = 0;
    v1[6] = 0;
    v1[7] = 1;
    assert!(decode_job_snapshot(&v1).is_err());
}

// ---------------------------------------------------------------------------
// RUSERD01 checkpoint
// ---------------------------------------------------------------------------

fn sample_checkpoint() -> Checkpoint {
    Checkpoint {
        context: InteractionContext {
            interaction_id: js("talk.1"),
            actor_raw: 7,
            targets: vec![1, 2],
            primary_target: Some(1),
            metadata: vec![(js("k1"), js("v1")), (js("k2"), js("v2"))],
        },
        data_version: 3,
        story: DurableStory {
            nodes: vec![
                StoryNode::Say {
                    id: 0,
                    text_key: js("hello.world"),
                },
                StoryNode::Choice {
                    id: 1,
                    prompt_key: js("prompt.key"),
                    option_keys: vec![js("opt.a"), js("opt.b")],
                    branches: vec![
                        vec![StoryNode::Say {
                            id: 2,
                            text_key: js("branch.a"),
                        }],
                        vec![StoryNode::Say {
                            id: 3,
                            text_key: js("branch.b"),
                        }],
                    ],
                },
            ],
        },
        frames: vec![CursorFrame {
            parent_choice_id: -1,
            branch_index: 0,
            next_index: 2,
        }],
        selections: BTreeMap::from([(1, 0)]),
    }
}

#[test]
fn durable_checkpoint_roundtrip_and_container_shape() {
    assert_eq!(STORAGE_KEY, "__rusera.durable-story.v1");
    let cp = sample_checkpoint();
    validate_story(&cp.story).unwrap();
    validate_cursor(&cp).unwrap();
    let hex = encode_checkpoint_hex(&cp).unwrap();
    assert!(hex.chars().all(|c| c == ' ' || c.is_ascii_digit() || ('a'..='f').contains(&c)));
    assert_eq!(hex.len() % 2, 0);
    assert!(check_persist_gate(&hex).is_ok());
    let bytes = decode_hex(&hex);
    assert_eq!(&bytes[..8], b"RUSERD01");
    let decoded = decode_checkpoint_hex(&hex).unwrap();
    assert_eq!(decoded, cp);
    // Resume versions must match exactly.
    check_resume_versions(&cp, 3, Some(3)).unwrap();
    check_resume_versions(&cp, 3, None).unwrap();
    assert!(check_resume_versions(&cp, 2, None).is_err());
    assert!(check_resume_versions(&cp, 3, Some(2)).is_err());
    let mut bad = cp.clone();
    if let StoryNode::Say { id, .. } = &mut bad.story.nodes[0] {
        *id = 99;
    }
    assert!(encode_checkpoint_hex(&bad).is_err(), "编码侧必须拒绝解码侧不接受的结构");
}

fn decode_hex(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

#[test]
fn durable_rejects_crc_tamper_and_trailing_bytes() {
    let hex = encode_checkpoint_hex(&sample_checkpoint()).unwrap();
    let original = decode_hex(&hex);
    // Flip one payload byte near the start (after magic).
    let mut tampered = original.clone();
    tampered[10] ^= 0x01;
    assert!(decode_bytes(&tampered).is_err());
    // Append a byte: CRC covers original payload, so it mismatches.
    let mut extra = original.clone();
    extra.insert(original.len() - 4, 0);
    assert!(decode_bytes(&extra).is_err());
    // Recompute CRC over a length-extra payload by re-encoding via checkpoint hex.
    let crc = crc32(b"123456789");
    assert_eq!(crc, 0xCBF4_3926);
}

#[test]
fn durable_persist_gate_caps_at_65535_hex_chars() {
    let too_long = "a".repeat(MAX_ENCODED_CHARS + 1);
    assert!(check_persist_gate(&too_long).is_err());
    let at_cap = "a".repeat(MAX_ENCODED_CHARS);
    // 长度没超但内容不可解码的填充串必须由持久闸本身拒掉。
    assert!(check_persist_gate(&at_cap).is_err());
    let valid = encode_checkpoint_hex(&sample_checkpoint()).unwrap();
    assert!(check_persist_gate(&valid).is_ok());
    // Odd length / non-hex rejected by decode.
    assert!(decode_checkpoint_hex("abc").is_err());
    assert!(decode_checkpoint_hex("zz").is_err());
}

#[test]
fn durable_cursor_validation_rules() {
    // Wrong nextIndex selection set must fail.
    let mut cp = sample_checkpoint();
    cp.selections.clear();
    assert!(validate_cursor(&cp).is_err());
    // Invalid key charset caught by story validation.
    let mut cp = sample_checkpoint();
    if let StoryNode::Say { text_key, .. } = &mut cp.story.nodes[0] {
        *text_key = js("Bad Key");
    }
    assert!(validate_story(&cp.story).is_err());
}

// ---------------------------------------------------------------------------
// .rt2 sidecar
// ---------------------------------------------------------------------------

#[test]
fn sidecar_v2_roundtrip_header_and_crc() {
    let bundle = SidecarSaveBundle {
        binding: SidecarBinding {
            unique_code: 0x0102_0304_0506_0708,
            script_version: 2,
            save_text_hash: 0x1234_5678,
        },
        registry_snapshot: vec![1, 2, 3],
        virtual_no_snapshot: vec![],
        entity_graph_payload: b"graph".to_vec(),
        chunks: vec![PackageChunk {
            package_id: "pkg.a".to_string(),
            payload: b"payload".to_vec(),
        }],
        entity_ref_declaration: vec![],
        state_segments: SidecarStateSegments::EMPTY,
    };
    let bytes = encode_sidecar(&bundle).unwrap();
    assert_eq!(&bytes[..4], b"ERT2");
    assert_eq!(u16::from_be_bytes([bytes[4], bytes[5]]), 2);
    assert_eq!(&bytes[6..14], &0x0102_0304_0506_0708u64.to_be_bytes());
    let body_len = bytes.len() - 4;
    let crc = u32::from_be_bytes(bytes[body_len..].try_into().unwrap());
    assert_eq!(crc32(&bytes[..body_len]), crc);
    assert_eq!(decode_sidecar(&bytes).unwrap(), bundle);
}

#[test]
fn sidecar_state_segments_present_when_either_written() {
    let bundle = SidecarSaveBundle {
        binding: SidecarBinding {
            unique_code: 1,
            script_version: 1,
            save_text_hash: 0,
        },
        registry_snapshot: vec![],
        virtual_no_snapshot: vec![],
        entity_graph_payload: vec![],
        chunks: vec![],
        entity_ref_declaration: vec![],
        state_segments: SidecarStateSegments {
            decision_state: b"DS2R".to_vec(),
            job_state: vec![],
        },
    };
    let bytes = encode_sidecar(&bundle).unwrap();
    let decoded = decode_sidecar(&bytes).unwrap();
    assert_eq!(decoded, bundle);
    // v2 with state tail must be longer than the same bundle without it.
    let mut empty = bundle.clone();
    empty.state_segments = SidecarStateSegments::EMPTY;
    let smaller = encode_sidecar(&empty).unwrap();
    assert_eq!(bytes.len(), smaller.len() + 8 + 4);
}

#[test]
fn sidecar_rejects_crc_mismatch_and_truncation() {
    let bundle = SidecarSaveBundle {
        binding: SidecarBinding {
            unique_code: 1,
            script_version: 1,
            save_text_hash: 0,
        },
        registry_snapshot: vec![],
        virtual_no_snapshot: vec![],
        entity_graph_payload: vec![],
        chunks: vec![],
        entity_ref_declaration: vec![],
        state_segments: SidecarStateSegments::EMPTY,
    };
    let bytes = encode_sidecar(&bundle).unwrap();
    let mut bad = bytes.clone();
    bad[9] ^= 1;
    assert!(decode_sidecar(&bad).is_err());
    assert!(decode_sidecar(&bytes[..bytes.len() - 1]).is_err());
    assert!(decode_sidecar(&[0u8; 10]).is_err());
}

#[test]
fn sidecar_minimum_frame_is_46_bytes() {
    // Oracle: SidecarSaveBundle.kt:254 MIN_BYTES = 4+2+8+8+4+4+4+4+4+4 = 46.
    // Minimal valid v2 frame: magic4 + version2 + binding 8+8+4 + three empty
    // blob lengths 4*3 + chunkCount 4 = 42 body bytes + CRC 4 = 46.
    let bundle = SidecarSaveBundle {
        binding: SidecarBinding {
            unique_code: 0,
            script_version: 0,
            save_text_hash: 0,
        },
        registry_snapshot: vec![],
        virtual_no_snapshot: vec![],
        entity_graph_payload: vec![],
        chunks: vec![],
        entity_ref_declaration: vec![],
        state_segments: SidecarStateSegments::EMPTY,
    };
    let bytes = encode_sidecar(&bundle).unwrap();
    assert_eq!(bytes.len(), 46);
    assert_eq!(decode_sidecar(&bytes).unwrap(), bundle);
    assert!(decode_sidecar(&bytes[..45]).is_err());
}
