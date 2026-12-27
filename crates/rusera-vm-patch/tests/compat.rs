//! Deterministic fixtures for the legacy patch assets, derived from the Kotlin
//! oracle (`PatchHeader.kt`, `ModuleContainer.kt`, `OpcodeRelocation.kt`).
//!
//! The canonical header text below was written by hand from the Kotlin
//! encoder rules; it is the golden for both `encode` and `parse`.

use rusera_vm_patch::container::{
    decode as decode_container, encode as encode_container, probe, relocation_for_opcode,
    validate_relocations, ContainerDescriptor, ContainerRole, ExportMeta, LinkedSegments,
    ModuleContainer, PoolRef, RelocationEntry, ZeroBasePools, CALL_SUPER_SENTINEL,
    TRY_CALL_SUPER_SENTINEL,
};
use rusera_vm_patch::header::{
    decode_function_metas, decode_private_dims, encode_function_metas, encode_private_dims, parse,
    quote, FunctionMetaRecord, PatchBaseIdentity, PatchHeader, PrivateDim, PrivateDimSpec,
    FIELD_NAMES,
};

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

const GOLDEN_HEADER: &str = concat!(
    "erbc-patch 2\n",
    "base-instructions 100\n",
    "base-functions 10\n",
    "base-statements 20\n",
    "base-strings 30\n",
    "base-longs 40\n",
    "base-exprs 50\n",
    "base-sha256 \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"\n",
    "compiler \"erbc \\\"rust\\\" \\u0001\"\n",
    "patch-functions 1\n",
    "patch-statements 2\n",
    "patch-strings 3\n",
    "patch-longs 4\n",
    "patch-exprs 5\n",
    "entry-function \"MAIN\"\n",
    "private-dims \"\\\"EVENT\\\" \\\"A B\\\" 1 0 0 0 0 0 0 0 0 - - (\\\"x\\\" \\\"y\\\\n\\\") -\"\n",
    "function-metas \"0 \\\"MAIN\\\" 1 0 0 0 1 2\"\n",
    "---\n",
);

fn golden_header() -> PatchHeader {
    PatchHeader {
        base_instruction_count: 100,
        base_function_count: 10,
        base_statement_count: 20,
        base_string_count: 30,
        base_long_count: 40,
        base_expr_count: 50,
        base_sha256: SHA.to_string(),
        compiler: "erbc \"rust\" \u{0001}".to_string(),
        patch_function_count: 1,
        patch_statement_count: 2,
        patch_string_count: 3,
        patch_long_count: 4,
        patch_expr_count: 5,
        entry_function: "MAIN".to_string(),
        private_dims: vec![PrivateDim {
            function_key: "EVENT".to_string(),
            spec: PrivateDimSpec {
                name: "A B".to_string(),
                is_str: true,
                defaults_str: Some(vec!["x".to_string(), "y\n".to_string()]),
                ..PrivateDimSpec::default()
            },
        }],
        function_metas: vec![FunctionMetaRecord {
            offset: 0,
            name: "MAIN".to_string(),
            is_method: true,
            returns_str: false,
            returns_float: false,
            float_local_size: 0,
            local_size: 1,
            locals_size: 2,
        }],
        format_version: 2,
    }
}

#[test]
fn header_encode_matches_deterministic_golden() {
    let encoded = golden_header().encode().unwrap();
    assert_eq!(encoded.as_bytes(), GOLDEN_HEADER.as_bytes());
    // 15 required fields + 2 optional segment lines + terminator.
    assert_eq!(encoded.lines().count(), FIELD_NAMES.len() + 3);
}

#[test]
fn header_parse_roundtrips_golden_and_locates_body() {
    let mut artifact = GOLDEN_HEADER.as_bytes().to_vec();
    // Body begins immediately after `---\n`; binary bytes (including LF) are opaque.
    let body = b"\x00\x01ERBC\n\xff---\r\n";
    artifact.extend_from_slice(body);
    let parsed = parse(&artifact).unwrap();
    assert_eq!(parsed.header, golden_header());
    assert_eq!(parsed.body_offset, GOLDEN_HEADER.len());
    assert_eq!(&artifact[parsed.body_offset..], body);
}

#[test]
fn header_crlf_is_accepted_and_one_cr_stripped() {
    let text = GOLDEN_HEADER.replace('\n', "\r\n");
    let parsed = parse(text.as_bytes()).unwrap();
    assert_eq!(parsed.header, golden_header());
    let body = b"BODY";
    let mut full = text.into_bytes();
    full.extend_from_slice(body);
    let parsed = parse(&full).unwrap();
    assert_eq!(&full[parsed.body_offset..], body);
}

#[test]
fn header_unknown_fields_are_skipped_and_never_bind() {
    // R7-E1: a future field line is ignored; it must not be misread as entry-function.
    let text = format!(
        "future-field \"whatever\"\n{GOLDEN_HEADER}"
    );
    let parsed = parse(text.as_bytes()).unwrap();
    assert_eq!(parsed.header.entry_function, "MAIN");
}

#[test]
fn header_duplicate_known_field_rejected() {
    let text = format!("entry-function \"EVENT\"\n{GOLDEN_HEADER}");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("字段重复 entry-function"), "{err}");
}

#[test]
fn header_empty_line_rejected() {
    let text = format!("\n{GOLDEN_HEADER}");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("空行"), "{err}");
}

#[test]
fn header_missing_field_rejected_listing_names() {
    let text = GOLDEN_HEADER.replace("patch-strings 3\n", "");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("patch-strings"), "{err}");
    assert!(err.message.contains("缺少"), "{err}");
}

#[test]
fn header_missing_terminator_rejected() {
    let text = GOLDEN_HEADER.replace("---\n", "");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("---"), "{err}");
}

#[test]
fn header_terminator_with_payload_rejected() {
    let text = GOLDEN_HEADER.replace("---\n", "--- x\n");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("带载荷"), "{err}");
}

#[test]
fn header_future_version_rejected_not_downgraded() {
    let text = GOLDEN_HEADER.replace("erbc-patch 2\n", "erbc-patch 3\n");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("高于本引擎支持"), "{err}");
    let text = GOLDEN_HEADER.replace("erbc-patch 2\n", "erbc-patch 0\n");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("非法"), "{err}");
}

#[test]
fn header_noncanonical_ints_rejected() {
    for bad in ["+5", "05", "-0"] {
        let text = GOLDEN_HEADER.replace("patch-longs 4\n", &format!("patch-longs {bad}\n"));
        let err = parse(text.as_bytes()).unwrap_err();
        assert!(err.message.contains("规范十进制"), "{bad}: {err}");
    }
}

#[test]
fn header_sha_and_entry_are_strict() {
    let upper = SHA.to_uppercase();
    let text = GOLDEN_HEADER.replace(SHA, &upper);
    assert!(parse(text.as_bytes()).is_err());
    let short = GOLDEN_HEADER.replace(SHA, &SHA[..63]);
    assert!(parse(short.as_bytes()).is_err());
    let lower = GOLDEN_HEADER.replace("entry-function \"MAIN\"\n", "entry-function \"main\"\n");
    let err = parse(lower.as_bytes()).unwrap_err();
    assert!(err.message.contains("大写归一"), "{err}");
}

#[test]
fn header_invalid_utf8_rejected() {
    let mut bytes = GOLDEN_HEADER.as_bytes().to_vec();
    bytes[0] = 0xff;
    let err = parse(&bytes).unwrap_err();
    assert!(err.message.contains("UTF-8"), "{err}");
}

#[test]
fn header_quoted_controls_and_bad_escapes() {
    let text = GOLDEN_HEADER.replace("\\u0001", "\\q");
    assert!(parse(text.as_bytes()).is_err());
    // Raw control characters inside a quoted value are rejected.
    let text = GOLDEN_HEADER.replace("\\u0001", "\u{0001}");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("控制字符"), "{err}");
    // Extra trailing token after the quoted scalar.
    let text = GOLDEN_HEADER.replace("entry-function \"MAIN\"\n", "entry-function \"MAIN\" x\n");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.message.contains("多余内容"), "{err}");
}

#[test]
fn header_roundtrip_without_optional_segments() {
    let mut h = golden_header();
    h.private_dims.clear();
    h.function_metas.clear();
    let encoded = h.encode().unwrap();
    assert!(!encoded.contains("private-dims"));
    assert!(!encoded.contains("function-metas"));
    let parsed = parse(encoded.as_bytes()).unwrap();
    assert_eq!(parsed.header, h);
}

#[test]
fn quote_covers_escapes_and_controls() {
    assert_eq!(quote("a\"b\\c\nd\re\tf\u{001f}"), "\"a\\\"b\\\\c\\nd\\re\\tf\\u001f\"");
    assert_eq!(quote(""), "\"\"");
}

#[test]
fn check_against_collects_all_mismatches_in_field_order() {
    let h = golden_header();
    let base = PatchBaseIdentity {
        instruction_count: 100,
        function_count: 10,
        statement_count: 20,
        string_count: 30,
        long_count: 40,
        expr_count: 50,
        sha256: SHA.to_string(),
    };
    assert!(h.check_against(&base).is_ok());
    let bad = PatchBaseIdentity {
        instruction_count: 101,
        function_count: 10,
        statement_count: 21,
        string_count: 30,
        long_count: 41,
        expr_count: 50,
        sha256: "f".repeat(64),
    };
    let mismatches = h.check_against(&bad).unwrap_err();
    assert_eq!(
        mismatches.iter().map(|m| m.field.as_str()).collect::<Vec<_>>(),
        vec![
            "base-instructions",
            "base-statements",
            "base-longs",
            "base-sha256"
        ]
    );
    assert_eq!(mismatches[0].expected, "100");
    assert_eq!(mismatches[0].actual, "101");
    assert_eq!(mismatches[3].expected, SHA);
    assert_eq!(mismatches[3].actual, "f".repeat(64));
}

#[test]
fn private_dims_v2_roundtrip_all_field_kinds() {
    let dims = vec![
        PrivateDim {
            function_key: "FUNC_A".to_string(),
            spec: PrivateDimSpec {
                name: "INT_2D".to_string(),
                dims: vec![4, 5],
                is_const: true,
                is_global: true,
                defaults_int: Some(vec![-1, 2, i64::from(i32::MAX) + 1]),
                ..PrivateDimSpec::default()
            },
        },
        PrivateDim {
            function_key: "FUNC_A".to_string(),
            spec: PrivateDimSpec {
                name: "STR_EMPTY".to_string(),
                is_str: true,
                is_ref: true,
                is_savedata: true,
                is_chara_data: true,
                is_static: true,
                is_private: true,
                defaults_str: Some(Vec::new()),
                ..PrivateDimSpec::default()
            },
        },
        PrivateDim {
            function_key: "FUNC_B".to_string(),
            spec: PrivateDimSpec {
                name: "F".to_string(),
                is_float: true,
                defaults_float: Some(1.5),
                ..PrivateDimSpec::default()
            },
        },
    ];
    let encoded = encode_private_dims(&dims, 2);
    assert_eq!(encoded.lines().count(), 3);
    let decoded = decode_private_dims(&encoded, 2).unwrap();
    assert_eq!(decoded, dims);
    // v1 carries no float columns, so float declarations are unrepresentable.
    let v1 = encode_private_dims(&dims[..2], 1);
    assert_eq!(decode_private_dims(&v1, 1).unwrap(), dims[..2].to_vec());
}

#[test]
fn private_dims_duplicate_and_bad_bits_rejected() {
    let dup = "\"F\" \"V\" 0 0 0 0 0 0 0 0 0 - - - -\n\"F\" \"V\" 0 0 0 0 0 0 0 0 0 - - - -";
    let err = decode_private_dims(dup, 2).unwrap_err();
    assert!(err.message.contains("重复"), "{err}");
    let bad_bit = "\"F\" \"V\" 2 0 0 0 0 0 0 0 0 - - - -";
    assert!(decode_private_dims(bad_bit, 2).is_err());
    let trailing = "\"F\" \"V\" 0 0 0 0 0 0 0 0 0 - - - - extra";
    let err = decode_private_dims(trailing, 2).unwrap_err();
    assert!(err.message.contains("多余内容"), "{err}");
    let neg_dim = "\"F\" \"V\" 0 0 0 0 0 0 0 0 0 -1 - - -";
    assert!(decode_private_dims(neg_dim, 2).is_err());
    let nonfinite = "\"F\" \"V\" 0 0 0 0 0 0 0 0 1 - - - NaN";
    assert!(decode_private_dims(nonfinite, 2).is_err());
    let v1_shape_in_v2 = "\"F\" \"V\" 0 0 0 0 0 0 0 0 - - -";
    assert!(decode_private_dims(v1_shape_in_v2, 2).is_err());
}

#[test]
fn private_dims_v1_in_header_has_no_float_columns() {
    let mut h = golden_header();
    h.format_version = 1;
    h.private_dims[0].spec.defaults_str = Some(vec!["x".to_string()]);
    let encoded = h.encode().unwrap();
    assert!(encoded.starts_with("erbc-patch 1\n"));
    let parsed = parse(encoded.as_bytes()).unwrap();
    assert_eq!(parsed.header, h);
    // A v1 header cannot carry float declarations.
    let mut bad = golden_header();
    bad.format_version = 1;
    bad.private_dims[0].spec.is_float = true;
    let err = bad.encode().unwrap_err();
    assert!(err.message.contains("浮点"), "{err}");
}

#[test]
fn function_metas_roundtrip_and_validation() {
    let m = FunctionMetaRecord {
        offset: 0,
        name: "名称 \"quoted\"".to_string(),
        is_method: true,
        returns_str: true,
        returns_float: true,
        float_local_size: 7,
        local_size: 0,
        locals_size: 8,
    };
    let encoded = encode_function_metas(&[m.clone()]);
    assert_eq!(decode_function_metas(&encoded).unwrap(), vec![m.clone()]);

    let mut h = golden_header();
    h.patch_function_count = 2;
    h.function_metas = vec![
        m.clone(),
        FunctionMetaRecord {
            offset: 1,
            name: "B".to_string(),
            ..m.clone()
        },
    ];
    assert!(h.validate().is_ok());

    let mut dup = h.clone();
    dup.function_metas[1].offset = 0;
    assert!(dup.validate().unwrap_err().message.contains("offset 重复"));

    let mut out_of_window = h.clone();
    out_of_window.function_metas[1].offset = 2;
    assert!(out_of_window.validate().unwrap_err().message.contains("越出补丁函数窗口"));

    let mut float_fn = h.clone();
    float_fn.function_metas[1].is_method = false;
    assert!(float_fn.validate().unwrap_err().message.contains("returnsFloat"));

    let mut null_name = h.clone();
    null_name.function_metas[1].name = String::new();
    assert!(null_name.validate().unwrap_err().message.contains("函数名为空"));

    let bad = "0 \"A\" 1 0 0 -1 0 0";
    assert!(decode_function_metas(bad).is_err());
    let bad = "0 \"A\" 1 0 0 0 0 0 junk";
    assert!(decode_function_metas(bad).is_err());
}

#[test]
fn private_dims_validation_rules() {
    let mut h = golden_header();
    h.private_dims[0].function_key = "event".to_string();
    assert!(h.validate().unwrap_err().message.contains("大写"));
    h.private_dims[0].function_key = "EVENT".to_string();
    h.private_dims[0].spec.name = String::new();
    assert!(h.validate().unwrap_err().message.contains("变量名为空"));
    h.private_dims[0].spec.name = "A".to_string();
    h.private_dims[0].spec.dims = vec![-1];
    assert!(h.validate().unwrap_err().message.contains("维度为负"));
    h.private_dims[0].spec.dims.clear();
    h.private_dims.push(h.private_dims[0].clone());
    assert!(h.validate().unwrap_err().message.contains("声明重复"));
}

// ---------------------------------------------------------------------------
// Container fixtures
// ---------------------------------------------------------------------------

fn descriptor() -> ContainerDescriptor {
    ContainerDescriptor {
        package_id: "pkg".to_string(),
        version: "1.0".to_string(),
        requires: vec!["base".to_string()],
        load_after: vec!["dep".to_string()],
        artifact_sha256: "00".repeat(32),
    }
}

fn module_with(pools: ZeroBasePools) -> ModuleContainer {
    ModuleContainer {
        role: ContainerRole::Module,
        required_features: 0x7,
        isa_version: 3,
        descriptor: descriptor(),
        imports: vec!["EXT".to_string()],
        call_targets: vec![0, CALL_SUPER_SENTINEL, TRY_CALL_SUPER_SENTINEL],
        relocations: vec![RelocationEntry {
            pc: 0,
            opcode: 2,
            slot: 1,
            category: PoolRef::Constant,
        }],
        exports: vec![ExportMeta {
            kind: 1,
            name: "EX".to_string(),
            signature: "()".to_string(),
        }],
        pools: Some(pools),
        linked_segments: None,
    }
}

fn module() -> ModuleContainer {
    module_with(ZeroBasePools {
        long_count: 1,
        string_count: 2,
        expr_count: 3,
        statement_count: 4,
        base_marker: 0,
        code_words: vec![1, -1, 2, 0],
        pool_blob: vec![9, 8, 7],
    })
}

fn linked() -> ModuleContainer {
    ModuleContainer {
        role: ContainerRole::LinkedProgram,
        required_features: 0x7,
        isa_version: 3,
        descriptor: descriptor(),
        imports: vec![],
        call_targets: vec![],
        relocations: vec![],
        exports: vec![ExportMeta {
            kind: 2,
            name: "SYM".to_string(),
            signature: "sig".to_string(),
        }],
        pools: None,
        linked_segments: Some(LinkedSegments {
            symbol_catalog: vec![1, 2, 3],
            dispatch: vec![4, 5],
            event_registry: vec![6],
        }),
    }
}

#[test]
fn container_module_roundtrip_and_header_layout() {
    let bytes = encode_container(&module()).unwrap();
    assert_eq!(&bytes[..4], b"ERBM");
    assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), 3);
    let header_len = usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let header = std::str::from_utf8(&bytes[8..8 + header_len]).unwrap();
    assert_eq!(header, "CONTAINER_ROLE MODULE\nREQUIRED_FEATURES 0x7\nISA_VERSION 3\n---\n");
    assert_eq!(probe(&bytes), Some(ContainerRole::Module));
    assert_eq!(decode_container(&bytes).unwrap(), module());
}

#[test]
fn container_linked_roundtrip_and_probe() {
    let bytes = encode_container(&linked()).unwrap();
    assert_eq!(&bytes[..4], b"ERBC");
    assert_eq!(probe(&bytes), Some(ContainerRole::LinkedProgram));
    let decoded = decode_container(&bytes).unwrap();
    assert_eq!(decoded, linked());
    assert_eq!(decode_container(&bytes[..7]).is_err(), true);
    assert_eq!(probe(&bytes[..7]), None);
}

#[test]
fn container_rejects_bad_prefix_header_and_role_mismatch() {
    let good = encode_container(&module()).unwrap();
    let mut bad_magic = good.clone();
    bad_magic[..4].copy_from_slice(b"XXXX");
    assert!(decode_container(&bad_magic).is_err());
    assert_eq!(probe(&bad_magic), None);

    let header_len = usize::from(u16::from_le_bytes([good[6], good[7]]));
    let header = std::str::from_utf8(&good[8..8 + header_len]).unwrap().to_string();

    let rebuild = |h: &str, version: u16| -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"ERBM");
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(&(h.len() as u16).to_le_bytes());
        out.extend_from_slice(h.as_bytes());
        out.extend_from_slice(&good[8 + header_len..]);
        out
    };

    // Version 2 is not a v3 container even if header claims 3.
    let v2 = rebuild(&header, 2);
    assert!(decode_container(&v2).is_err());
    assert_eq!(probe(&v2), None);

    // Unknown feature bit is rejected (no forward guessing).
    let unknown_feature = rebuild(&header.replace("REQUIRED_FEATURES 0x7", "REQUIRED_FEATURES 0x8"), 3);
    assert_eq!(decode_container(&unknown_feature).unwrap_err().field, "REQUIRED_FEATURES");

    // Missing a required feature bit.
    let missing_feature = rebuild(&header.replace("REQUIRED_FEATURES 0x7", "REQUIRED_FEATURES 0x3"), 3);
    assert_eq!(decode_container(&missing_feature).unwrap_err().field, "REQUIRED_FEATURES");

    // Role line must match magic: ERBM + LINKED_PROGRAM.
    let wrong_role = rebuild(&header.replace("CONTAINER_ROLE MODULE", "CONTAINER_ROLE LINKED_PROGRAM"), 3);
    assert_eq!(decode_container(&wrong_role).unwrap_err().field, "CONTAINER_ROLE");

    // Non-3 ISA version rejected.
    let wrong_isa = rebuild(&header.replace("ISA_VERSION 3", "ISA_VERSION 2"), 3);
    assert_eq!(decode_container(&wrong_isa).unwrap_err().field, "ISA_VERSION");

    // Header with CR is rejected (LF-only text header).
    let cr_header = header.replace('\n', "\r\n");
    let mut out = Vec::new();
    out.extend_from_slice(b"ERBM");
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&(cr_header.len() as u16).to_le_bytes());
    out.extend_from_slice(cr_header.as_bytes());
    out.extend_from_slice(&good[8 + header_len..]);
    assert!(decode_container(&out).is_err());

    // Bad magic string bytes.
    let mut not_utf8 = good.clone();
    not_utf8[0] = 0xff;
    assert!(decode_container(&not_utf8).is_err());
}

#[test]
fn container_encode_validates_role_payload_shape() {
    // MODULE carrying linked segments rejected.
    let mut m = module();
    m.linked_segments = Some(LinkedSegments {
        symbol_catalog: vec![],
        dispatch: vec![],
        event_registry: vec![],
    });
    assert!(encode_container(&m).is_err());

    // MODULE without pools rejected.
    let mut m = module();
    m.pools = None;
    assert!(encode_container(&m).is_err());

    // LINKED with nonzero import residue rejected.
    let mut l = linked();
    l.imports = vec!["NOPE".to_string()];
    assert!(encode_container(&l).is_err());

    // Nonzero base marker rejected (pool indices must be asset-relative).
    let mut m = module();
    m.pools.as_mut().unwrap().base_marker = 5;
    let err = encode_container(&m).unwrap_err();
    assert!(err.message.contains("baseMarker"), "{err}");

    // Wrong ISA version rejected.
    let mut m = module();
    m.isa_version = 4;
    assert!(encode_container(&m).is_err());
}

#[test]
fn container_call_target_and_relocation_rules() {
    // externalIndexOf(a) = -(a+1): -1 references import 0, -2 references import 1.
    let mut m = module();
    m.call_targets = vec![-1, CALL_SUPER_SENTINEL, TRY_CALL_SUPER_SENTINEL, 7];
    assert!(encode_container(&m).is_ok());
    m.call_targets = vec![-2]; // import 1 out of range with only 1 import
    let err = encode_container(&m).unwrap_err();
    assert!(err.message.contains("越出 imports 表"), "{err}");
    m.call_targets = vec![-3]; // extIdx=2 equals IMPORT_INDEX_MAX+? small but out of imports
    assert!(encode_container(&m).is_err());

    assert_eq!(relocation_for_opcode(2).unwrap().1, PoolRef::Constant);
    assert_eq!(relocation_for_opcode(3).unwrap().1, PoolRef::Str);
    assert_eq!(relocation_for_opcode(20).unwrap(), (PoolRef::None, PoolRef::None, PoolRef::None));
    assert_eq!(relocation_for_opcode(244).unwrap(), (PoolRef::ExprNullable, PoolRef::None, PoolRef::None));
    assert_eq!(relocation_for_opcode(249).unwrap(), (PoolRef::Expr, PoolRef::None, PoolRef::None));
    assert!(relocation_for_opcode(250).is_err());
    assert!(relocation_for_opcode(-1).is_err());

    let ok = vec![RelocationEntry { pc: 0, opcode: 2, slot: 1, category: PoolRef::Constant }];
    assert!(validate_relocations(&ok).is_ok());
    let wrong_slot = vec![RelocationEntry { pc: 0, opcode: 2, slot: 1, category: PoolRef::Str }];
    assert!(validate_relocations(&wrong_slot).is_err());
    let bad_slot = vec![RelocationEntry { pc: 0, opcode: 2, slot: 3, category: PoolRef::Constant }];
    assert!(validate_relocations(&bad_slot).is_err());
}
