//! M4 存档全集 oracle 对拍：向量/事实由 Kotlin 侧 `core-vm`（共享根预编译 jar）生成，
//! 生成器见交付说明；`tests/data/save_full/{vectors,facts}.tsv` 是本文件的输入。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rusera_vm_save::mod_save::{
    mod_csv_decode, mod_csv_decode_package, mod_csv_encode, mod_csv_encode_package, CharIdentity,
    CsvValue, CsvValueSlot, ModCsvValueBag, ModStorageSection, ModValue, PackageChunk,
};
use rusera_vm_save::{
    check_version, decode_entity_refs, decode_sidecar, encode_entity_refs,
    parse_em_save_sets, unique_code_equal_to, DeclaredEntityRef, EmDataNames, EmSaveSets,
    EntityRefScope, ErrorKind, GameBaseData, SidecarBinding, SidecarSaveBundle, SidecarStateSegments,
};

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("save_full")
}

fn load_tsv(name: &str) -> HashMap<String, String> {
    let path = data_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let mut map = HashMap::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let (k, v) = line.split_once('\t').expect("tab-separated");
        map.insert(k.to_string(), v.to_string());
    }
    map
}

fn hex_decode(hex: &str) -> Vec<u8> {
    assert!(hex.len() % 2 == 0, "odd hex length: {}", hex.len());
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex digit"))
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn entity_ref_vectors_match_kotlin() {
    let vectors = load_tsv("vectors.tsv");
    let facts = load_tsv("facts.tsv");

    // empty
    let empty_bytes = hex_decode(&vectors["entity_ref.empty"]);
    let empty = decode_entity_refs(&empty_bytes).expect("decode empty declarations");
    assert!(empty.is_empty());
    assert_eq!(encode_entity_refs(&empty).expect("encode empty"), empty_bytes);

    // multi
    let bytes = hex_decode(&vectors["entity_ref.multi"]);
    let decoded = decode_entity_refs(&bytes).expect("decode multi declarations");
    let rendered: Vec<String> = decoded
        .iter()
        .map(|d| format!("{}/{}/{}", d.package_id, d.key, d.scope as u8))
        .collect();
    assert_eq!(rendered.join(";"), facts["entity_ref.multi.decoded"]);
    assert_eq!(encode_entity_refs(&decoded).expect("re-encode"), bytes);

    // encode is order-insensitive input, canonical output
    let unsorted = vec![
        DeclaredEntityRef {
            package_id: "pkg.beta".into(),
            key: "CAFÉ".into(),
            scope: EntityRefScope::Normal,
        },
        DeclaredEntityRef {
            package_id: "pkg.alpha".into(),
            key: "AAA".into(),
            scope: EntityRefScope::Normal,
        },
    ];
    let encoded = encode_entity_refs(&unsorted).expect("encode unsorted");
    assert_eq!(
        decode_entity_refs(&encoded).unwrap()[0].package_id,
        "pkg.alpha"
    );
}

#[test]
fn entity_ref_errors_match_kotlin() {
    let facts = load_tsv("facts.tsv");
    let vectors = load_tsv("vectors.tsv");
    let msg = |r: Result<Vec<u8>, rusera_vm_save::SaveError>| -> String {
        match r {
            Ok(_) => "OK".to_string(),
            Err(e) => e.message.to_string(),
        }
    };
    let d = |package_id: &str, key: &str| DeclaredEntityRef {
        package_id: package_id.into(),
        key: key.into(),
        scope: EntityRefScope::Normal,
    };
    assert_eq!(msg(encode_entity_refs(&[d("", "A")])), facts["entity_ref.err.emptyPkg"]);
    assert_eq!(msg(encode_entity_refs(&[d("p", "abc")])), facts["entity_ref.err.lowerKey"]);
    assert_eq!(msg(encode_entity_refs(&[d("p", " A")])), facts["entity_ref.err.trimKey"]);
    assert_eq!(
        msg(encode_entity_refs(&[d("p", "A"), d("p", "A")])),
        facts["entity_ref.err.dup"]
    );
    let decode_msg = |b: &[u8]| -> String {
        match decode_entity_refs(b) {
            Ok(_) => "OK".to_string(),
            Err(e) => e.message.to_string(),
        }
    };
    assert_eq!(decode_msg(&vec![0u8; 9]), facts["entity_ref.err.decode.short"]);
    let mut zero_magic = hex_decode(&vectors["entity_ref.multi"]);
    zero_magic[0] = 0;
    assert_eq!(decode_msg(&zero_magic), facts["entity_ref.err.decode.badMagic"]);
    let mut truncated = hex_decode(&vectors["entity_ref.multi"]);
    truncated.pop();
    assert_eq!(decode_msg(&truncated), facts["entity_ref.err.decode.trunc"]);
}

#[test]
fn sidecar_v2_and_v3_vectors_match_kotlin() {
    let vectors = load_tsv("vectors.tsv");
    let facts = load_tsv("facts.tsv");

    // v2_min
    let min_bytes = hex_decode(&vectors["sidecar.v2_min"]);
    let min = decode_sidecar(&min_bytes).expect("decode v2_min");
    let rendered = format!(
        "{},{},{};reg={};virt={};graph={};chunks={};dec={};job={};decl={}",
        min.binding.unique_code,
        min.binding.script_version,
        min.binding.save_text_hash,
        hex_encode(&min.registry_snapshot),
        hex_encode(&min.virtual_no_snapshot),
        hex_encode(&min.entity_graph_payload),
        min.chunks
            .iter()
            .map(|c| format!("{}:{}", c.package_id, hex_encode(&c.payload)))
            .collect::<Vec<_>>()
            .join(";"),
        hex_encode(&min.state_segments.decision_state),
        hex_encode(&min.state_segments.job_state),
        min.entity_ref_declaration_payload.len(),
    );
    assert_eq!(rendered, facts["sidecar.v2_min.roundtrip"]);
    assert_eq!(min.encode().expect("encode v2_min"), min_bytes);
    assert!(min.matches_binding(&SidecarBinding {
        unique_code: 1,
        script_version: 2,
        save_text_hash: 3
    }));
    assert!(min.entity_ref_declarations().unwrap().is_empty());

    // v2_full: byte roundtrip
    let full_bytes = hex_decode(&vectors["sidecar.v2_full"]);
    let full = decode_sidecar(&full_bytes).expect("decode v2_full");
    assert_eq!(full.encode().expect("encode v2_full"), full_bytes);
    assert_eq!(full.binding.unique_code, -7);
    assert_eq!(full.binding.script_version, i64::MAX);
    assert_eq!(full.binding.save_text_hash, -1);
    assert_eq!(
        full.registry_snapshot,
        (0..300u32)
            .map(|i| (i * 7 + 3) as u8)
            .collect::<Vec<_>>()
    );
    assert_eq!(full.virtual_no_snapshot, vec![0x7F, 0x80]);
    assert_eq!(full.chunks.len(), 2);
    assert_eq!(full.chunks[1].package_id, "包.名");
    assert_eq!(full.state_segments.decision_state, vec![10]);
    assert_eq!(full.state_segments.job_state, vec![20, 30]);

    // v2 partial state segments
    let partial_bytes = hex_decode(&vectors["sidecar.v2_state_partial"]);
    let partial = decode_sidecar(&partial_bytes).expect("decode v2_state_partial");
    assert_eq!(partial.state_segments.decision_state, vec![7]);
    assert!(partial.state_segments.job_state.is_empty());
    assert_eq!(partial.encode().expect("encode partial"), partial_bytes);

    // v3 with entity-ref declarations
    let v3_bytes = hex_decode(&vectors["sidecar.v3_decl"]);
    let v3 = decode_sidecar(&v3_bytes).expect("decode v3");
    let decls = v3.entity_ref_declarations().expect("decode entity-ref declarations");
    let rendered_v3 = format!(
        "{};{};{}",
        v3.entity_ref_declaration_payload.len(),
        decls.len(),
        v3.binding.unique_code
    );
    assert_eq!(rendered_v3, facts["sidecar.v3_decl.decoded"]);
    assert_eq!(v3.encode().expect("encode v3"), v3_bytes);

    // Reconstruct v2_min from typed values and check byte equality with Kotlin.
    let rebuilt = SidecarSaveBundle {
        binding: SidecarBinding {
            unique_code: 1,
            script_version: 2,
            save_text_hash: 3,
        },
        registry_snapshot: vec![1, 2, 3],
        entity_graph_payload: vec![9, 0xff, 8],
        chunks: vec![PackageChunk {
            package_id: "pkg.a".into(),
            payload: vec![4, 5, 6],
        }],
        virtual_no_snapshot: Vec::new(),
        state_segments: SidecarStateSegments::EMPTY,
        entity_ref_declaration_payload: Vec::new(),
    };
    assert_eq!(rebuilt.encode().expect("rebuild encode"), min_bytes);
}

#[test]
fn sidecar_errors_match_kotlin() {
    let vectors = load_tsv("vectors.tsv");
    let facts = load_tsv("facts.tsv");
    let min_bytes = hex_decode(&vectors["sidecar.v2_min"]);
    let msg = |b: &[u8]| match decode_sidecar(b) {
        Ok(_) => "OK".to_string(),
        Err(e) => e.message.to_string(),
    };
    let mut bad_crc = min_bytes.clone();
    let last = bad_crc.len() - 1;
    bad_crc[last] = bad_crc[last].wrapping_add(1);
    assert_eq!(msg(&bad_crc), facts["sidecar.err.crc"]);
    assert_eq!(msg(&vec![0u8; 45]), facts["sidecar.err.short"]);
    let mut bad_magic = min_bytes.clone();
    bad_magic[0] = 0;
    assert_eq!(msg(&bad_magic), facts["sidecar.err.magic"]);
}

fn render_sections(sections: &[ModStorageSection]) -> String {
    sections
        .iter()
        .map(|s| {
            let entries = s
                .entries
                .iter()
                .map(|(k, v)| match v {
                    None => format!("{k}=null"),
                    Some(ModValue::Int(i)) => format!("{k}=i{i}"),
                    Some(ModValue::Str(x)) => format!("{k}=s{x}"),
                })
                .collect::<Vec<_>>()
                .join(",");
            format!("{}/{}/{}/{}", s.package_id, s.orphan, s.data_version, entries)
        })
        .collect::<Vec<_>>()
        .join("|")
}

#[test]
fn mst1_vectors_match_kotlin() {
    let vectors = load_tsv("vectors.tsv");
    let facts = load_tsv("facts.tsv");
    let bytes = hex_decode(&vectors["mst1.multi"]);
    let known: HashSet<String> = ["pkg.alpha", "包.a"].iter().map(|s| s.to_string()).collect();
    let sections = rusera_vm_save::mod_save::mod_storage_decode(&bytes, &known).expect("decode mst1");
    assert_eq!(render_sections(&sections), facts["mst1.multi.decoded"]);
    assert_eq!(sections.len(), 3);
    assert_eq!(sections[0].package_id, "pkg.alpha");
    assert_eq!(sections[0].data_version, 0);
    assert!(sections[0].entries.is_empty());
    assert_eq!(sections[1].package_id, "pkg.beta");
    assert!(sections[1].orphan);
    assert_eq!(sections[1].data_version, 3);
    assert!(sections[1].is_tombstone("tomb"));
    assert_eq!(sections[2].package_id, "包.a");
    assert!(!sections[2].orphan);
    assert_eq!(sections[2].data_version, 7);
    // re-encode equals Kotlin canonical bytes
    let reencoded = rusera_vm_save::mod_save::mod_storage_encode(&sections).expect("re-encode mst1");
    assert_eq!(reencoded, bytes);

    // v1 single section: accepts legacy version, dataVersion defaults to 0
    let v1_bytes = hex_decode(&vectors["mst1.v1_single"]);
    let v1 = rusera_vm_save::mod_save::mod_storage_decode(&v1_bytes, &HashSet::new()).expect("decode v1");
    assert_eq!(v1.len(), 1);
    assert_eq!(v1[0].package_id, "pkg.alpha");
    assert!(v1[0].orphan);
    assert_eq!(v1[0].data_version, 0);
    assert_eq!(
        v1[0].entries,
        vec![("k".to_string(), Some(ModValue::Int(1)))]
    );
}

#[test]
fn mst1_errors_match_kotlin() {
    let facts = load_tsv("facts.tsv");
    let decode_err = |bytes: &[u8]| match rusera_vm_save::mod_save::mod_storage_decode(bytes, &HashSet::new()) {
        Ok(_) => "OK".to_string(),
        Err(e) => e.message.to_string(),
    };
    // bad magic
    let bad_magic = [0u8, 0, 0, 0, 0, 2, 0, 0, 0, 0];
    assert_eq!(decode_err(&bad_magic), "BAD_MAGIC at offset 0: Expected MST1");
    // build single-section v2 bytes and mutate
    let sec = ModStorageSection {
        package_id: "pkg.alpha".into(),
        entries: vec![("k".into(), Some(ModValue::Int(1)))],
        orphan: false,
        data_version: 9,
    };
    let v2 = rusera_vm_save::mod_save::mod_storage_encode(&[sec]).expect("encode");
    let mut v3 = v2.clone();
    v3[4] = 0;
    v3[5] = 3;
    let e = rusera_vm_save::mod_save::mod_storage_decode(&v3, &HashSet::new()).expect_err("v3 rejected");
    assert_eq!(e.offset, 4);
    assert_eq!(format!("UNSUPPORTED_VERSION@{}", e.offset), facts["mst1.err.v3"]);
    assert!(e.message.starts_with("UNSUPPORTED_VERSION at offset 4"));
    let mut trailing = v2.clone();
    trailing.push(0);
    let e = rusera_vm_save::mod_save::mod_storage_decode(&trailing, &HashSet::new()).expect_err("trailing rejected");
    assert!(e.message.starts_with("TRAILING_DATA at offset "));
    assert!(e.message.find("TRAILING_DATA at offset ").is_some());
    assert_eq!(e.offset, v2.len());
    assert_eq!(
        format!("TRAILING_DATA@{}", e.offset),
        facts["mst1.err.trailing"]
    );
    assert_eq!(facts["mst1.err.badMagic"], "BAD_MAGIC@0:BAD_MAGIC at offset 0: Expected MST1");
}

#[test]
fn r2cv_and_r2pk_vectors_match_kotlin() {
    let vectors = load_tsv("vectors.tsv");
    let facts = load_tsv("facts.tsv");

    let csv_bytes = hex_decode(&vectors["r2cv.bag"]);
    let bag = mod_csv_decode(&csv_bytes).expect("decode r2cv");
    let rendered = bag
        .entries()
        .iter()
        .map(|(slot, value)| {
            let id = match &slot.identity {
                CharIdentity::CsvNo(n) => format!("no{n}"),
                CharIdentity::Entity(id) => format!("ent{id}"),
            };
            let vv = match value {
                CsvValue::Int(v) => format!("i{v}"),
                CsvValue::Str(s) => format!("s{s}"),
            };
            format!("{}/{}/{}/{}/{}", slot.package_id, slot.table_id, slot.keyword, id, vv)
        })
        .collect::<Vec<_>>()
        .join("|");
    assert_eq!(rendered, facts["r2cv.bag.decoded"]);
    assert_eq!(mod_csv_encode(&bag).expect("re-encode r2cv"), csv_bytes);

    // R2PK pack
    let pack_bytes = hex_decode(&vectors["r2pk.pack"]);
    let payload = mod_csv_decode_package(&pack_bytes).expect("decode r2pk");
    assert_eq!(
        format!("storage={};size={}", hex_encode(&payload.storage), payload.csv.entries().len()),
        facts["r2pk.pack.decoded"]
    );
    assert_eq!(
        mod_csv_encode_package(&payload.storage, &payload.csv).expect("re-pack"),
        pack_bytes
    );

    // bare storage stays raw
    let bare_bytes = hex_decode(&vectors["r2pk.bare"]);
    let bare = mod_csv_decode_package(&bare_bytes).expect("decode bare");
    assert_eq!(bare.storage, bare_bytes);
    assert!(bare.csv.is_empty());
    assert_eq!(
        mod_csv_encode_package(&bare.storage, &ModCsvValueBag::EMPTY).expect("bare encode"),
        bare_bytes
    );

    // legacy MST1 bytes pass through untouched
    let legacy = [0x4Du8, 0x53, 0x54, 0x31, 0, 2];
    let legacy_decoded = mod_csv_decode_package(&legacy).expect("legacy");
    assert_eq!(
        format!(
            "storage={};empty={}",
            hex_encode(&legacy_decoded.storage),
            legacy_decoded.csv.is_empty()
        ),
        facts["r2pk.bare.legacyDecoded"]
    );

    // typed reconstruction matches Kotlin bytes
    let rebuilt = ModCsvValueBag::of(vec![
        (
            CsvValueSlot {
                package_id: "pkg.b".into(),
                table_id: "TBL".into(),
                keyword: "kw2".into(),
                identity: CharIdentity::Entity((2i64 << 48) | (1i64 << 32) | 7),
            },
            CsvValue::Str("héllo".into()),
        ),
        (
            CsvValueSlot {
                package_id: "pkg.a".into(),
                table_id: "TBL".into(),
                keyword: "kw".into(),
                identity: CharIdentity::CsvNo(1),
            },
            CsvValue::Int(-5),
        ),
        (
            CsvValueSlot {
                package_id: "pkg.a".into(),
                table_id: "TBL".into(),
                keyword: "kw".into(),
                identity: CharIdentity::Entity((1i64 << 48) | 1),
            },
            CsvValue::Int(5),
        ),
        (
            CsvValueSlot {
                package_id: "pkg.a".into(),
                table_id: "TBL2".into(),
                keyword: "kw".into(),
                identity: CharIdentity::CsvNo(2),
            },
            CsvValue::Str(String::new()),
        ),
        (
            CsvValueSlot {
                package_id: "包.a".into(),
                table_id: "表".into(),
                keyword: "关".into(),
                identity: CharIdentity::CsvNo(3),
            },
            CsvValue::Str("值".into()),
        ),
    ]);
    assert_eq!(mod_csv_encode(&rebuilt).expect("encode rebuilt"), csv_bytes);
}

#[test]
fn r2cv_and_r2pk_errors_match_kotlin() {
    let vectors = load_tsv("vectors.tsv");
    let facts = load_tsv("facts.tsv");
    let msg = |r: Result<ModCsvValueBag, rusera_vm_save::SaveError>| match r {
        Ok(_) => "OK".to_string(),
        Err(e) => e.message.to_string(),
    };
    assert_eq!(msg(mod_csv_decode(&[1, 2, 3])), facts["r2cv.err.short"]);
    let csv_bytes = hex_decode(&vectors["r2cv.bag"]);
    let mut bad_version = csv_bytes.clone();
    bad_version[4] = 0;
    bad_version[5] = 9;
    assert_eq!(msg(mod_csv_decode(&bad_version)), facts["r2cv.err.version"]);
    let mut bad_magic = csv_bytes.clone();
    bad_magic[0] = 0;
    assert_eq!(msg(mod_csv_decode(&bad_magic)), facts["r2cv.err.badMagic"]);
    let bad_package = [0x52u8, 0x32, 0x50, 0x4B, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0];
    let e = mod_csv_decode_package(&bad_package).expect_err("bad package version");
    assert_eq!(e.message, facts["r2pk.err.version"]);
}

fn render_em_names(sets: &EmSaveSets) -> String {
    let names: [&Vec<String>; 9] = [
        &sets.save.maps,
        &sets.save.xmls,
        &sets.save.dts,
        &sets.global.maps,
        &sets.global.xmls,
        &sets.global.dts,
        &sets.static_sets.maps,
        &sets.static_sets.xmls,
        &sets.static_sets.dts,
    ];
    names
        .iter()
        .map(|list| list.join(","))
        .collect::<Vec<_>>()
        .join("|")
}

#[test]
fn em_save_sets_match_kotlin() {
    let facts = load_tsv("facts.tsv");
    let base = std::env::temp_dir().join(format!("k7em_rs_{}", std::process::id()));
    let d1 = base.join("d1");
    let d2 = base.join("d2");
    let _ = std::fs::remove_dir_all(&base);

    let var_ext_a = "SAVE_MAPS, foo ,bar\n;!;SAVE_XMLS, xml1\r\n;^; SAVE_DTS,dt1\r  GLOBAL_MAPS, gmap\nstatic_maps, smap\nSTATIC_XMLS, sx\nGLOBAL_DTS, gdt\nUNKNOWN, zzz\nSAVE_MAPS\nSAVE_XMLS,双, ,\n#comment,x\n  ; a commented line\n\tGLOBAL_XMLS,\t gx\t\n";
    std::fs::create_dir_all(d1.join("sub")).unwrap();
    std::fs::write(d1.join("VarExtA.csv"), var_ext_a).unwrap();
    // "SAVE_MAPS, 全角名 \r\nGLOBAL_DTS, 値\r\n" in CP932
    let cp932: Vec<u8> = (0.."534156455f4d4150532c2091538a7096bc200d0a474c4f42414c5f4454532c20926c0d0a".len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(
                &"534156455f4d4150532c2091538a7096bc200d0a474c4f42414c5f4454532c20926c0d0a"[i..i + 2],
                16,
            )
            .unwrap()
        })
        .collect();
    std::fs::write(d1.join("sub").join("VarExtB.csv"), cp932).unwrap();
    let mut utf16 = vec![0xFFu8, 0xFE];
    for unit in "SAVE_DTS, dt_bom\nSTATIC_DTS, sdtbom\n".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(d1.join("varextc.CSV"), utf16).unwrap();
    std::fs::write(d1.join("other.csv"), "SAVE_MAPS, ignored\n").unwrap();
    std::fs::write(d1.join("VarExtno.csv.txt"), "SAVE_MAPS, ignored2\n").unwrap();

    let em1 = parse_em_save_sets(&d1, true).unwrap();
    assert_eq!(render_em_names(&em1), facts["em.dir1"]);
    let without_statics = EmSaveSets {
        save: em1.save.clone(),
        global: em1.global.clone(),
        static_sets: EmDataNames::EMPTY,
    };
    assert_eq!(render_em_names(&without_statics), facts["em.dir1.loadAccept"]);
    let accept = em1.load_accept();
    assert_eq!(accept.maps, vec!["foo", "bar", "全角名", "gmap"]);
    assert_eq!(accept.xmls, vec!["xml1", "双", "", "gx"]);
    assert_eq!(accept.dts, vec!["dt1", "dt_bom", "gdt", "値"]);
    assert_eq!(em1.static_sets.xmls, vec!["sx"]);
    assert_eq!(em1.static_sets.maps, vec!["smap"]);
    assert_eq!(em1.static_sets.dts, vec!["sdtbom"]);

    let em1_ci = parse_em_save_sets(&d1, true).unwrap();
    assert_eq!(
        render_em_names(&em1) == render_em_names(&em1_ci),
        facts["em.dir1.ignoreCaseTrue.same"] == "true"
    );

    std::fs::create_dir_all(&d2).unwrap();
    std::fs::write(d2.join("VarExtA.csv"), ";!;SAVE_MAPS,keep\n").unwrap();
    std::fs::write(d2.join("VarExtB.csv"), [0x80u8, 0xFF, 0x81]).unwrap();
    std::fs::write(d2.join("VarExtC.csv"), "SAVE_MAPS,shouldNotAppear\n").unwrap();
    // 修正口径：坏编码不再交付「坏文件之前的半份名单」。Kotlin 旧实现静默 break 并保留
    // 已读条目；这里要求调用方得到带路径的分类错误，且不会把残缺名单当作完整配置落盘。
    let em2 = parse_em_save_sets(&d2, true).expect_err("坏编码必须显式失败，不能交付部分名单");
    assert_eq!(em2.kind, ErrorKind::UnsupportedTextEncoding, "{em2}");
    assert!(em2.message.contains("VarExtB.csv"), "{em2}");

    let missing = parse_em_save_sets(&d1.join("no-such-dir"), true).unwrap();
    assert_eq!(render_em_names(&missing), facts["em.missingDir"]);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn game_base_gate_matches_kotlin_semantics() {
    let gb = GameBaseData::new(77, 0);
    assert!(unique_code_equal_to(&gb, 0));
    assert!(unique_code_equal_to(&gb, 77));
    assert!(!unique_code_equal_to(&gb, 78));

    // versionDefined fallback: version == 0 -> false unless explicitly defined
    assert!(check_version(&gb, 1, None));
    let gb_zero_defined = gb
        .clone()
        .with_version_defined(Some(true))
        .with_allow_version(10);
    assert!(check_version(&gb_zero_defined, 0, None));
    assert!(!check_version(&gb_zero_defined, 1, None));
    // explicit script_version_defined overrides versionDefined
    assert!(check_version(&gb_zero_defined, 1, Some(false)));
    // allowVersion boundary
    let gb_allow = GameBaseData::new(1, 5).with_allow_version(3);
    assert!(check_version(&gb_allow, 3, Some(true)));
    assert!(!check_version(&gb_allow, 2, Some(true)));
    assert!(check_version(&gb_allow, 5, Some(true)));
}
