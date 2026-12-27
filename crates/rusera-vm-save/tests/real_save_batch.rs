use std::path::PathBuf;

use rusera_vm_save::*;

const REAL_SAVES: [&str; 6] = [
    "global.sav",
    "save00.sav",
    "save01.sav",
    "save02.sav",
    "save03.sav",
    "save1000.sav",
];

fn real_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("save_full")
        .join("real")
}

#[test]
fn real_backup_saves_roundtrip_model_and_payload() {
    for name in REAL_SAVES {
        let path = real_dir().join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {name}: {e}"));
        let save = decode(&bytes).unwrap_or_else(|e| panic!("decode {name}: {e}"));

        match &save {
            Save::Binary(binary) => {
                eprintln!(
                    "real save {name}: bytes={} compressed={} unique={} script={} chars={}",
                    bytes.len(),
                    binary.compressed,
                    binary.unique_code,
                    binary.script_version,
                    match &binary.body {
                        BinaryBody::Normal { characters, .. } => characters.len(),
                        _ => 0,
                    },
                );
                assert_eq!(
                    binary.compressed,
                    bytes.starts_with(&MAGIC_GZIP.to_le_bytes()),
                    "{name}: compressed flag follows container magic"
                );

                // Full model round-trip through encode/decode.
                let encoded = encode(&save);
                let second = decode(&encoded).unwrap_or_else(|e| panic!("re-decode {name}: {e}"));
                assert_eq!(second, save, "{name}: gzip round-trip changes model");
                assert_eq!(encode(&second), encoded, "{name}: encode not deterministic");

                // Plain container re-encode is byte-exact and payload-preserving.
                let mut plain_model = binary.clone();
                plain_model.compressed = false;
                let plain = Save::Binary(plain_model.clone());
                let plain_bytes = encode(&plain);
                let decoded_plain = decode_binary(&plain_bytes, Limits::default())
                    .unwrap_or_else(|e| panic!("plain decode {name}: {e}"));
                assert_eq!(decoded_plain, plain_model, "{name}: plain model mismatch");
                assert_eq!(
                    encode(&Save::Binary(decoded_plain)),
                    plain_bytes,
                    "{name}: plain encode not byte-exact"
                );

                // Unfiltered filter pipeline keeps every record and re-emits the same payload.
                let shell = inspect_container(&plain_bytes).expect("shell");
                let payload = &plain_bytes[shell.body_offset..];
                let filtered = decode_filtered(&plain_bytes, Limits::default(), ReadFilters::none())
                    .unwrap_or_else(|e| panic!("filtered decode {name}: {e}"));
                assert_eq!(filtered.save, plain_model, "{name}: filtered model mismatch");
                assert!(filtered.dropped_variables.is_empty(), "{name}: dropped vars");
                assert!(
                    filtered.dropped_character_variables.is_empty(),
                    "{name}: dropped chara vars"
                );
                assert!(
                    filtered.unclaimed_character_dropped_keys.is_empty(),
                    "{name}: unclaimed chara dropped keys"
                );
                assert!(
                    encode_filtered_payload(&filtered) == payload,
                    "{name}: unfiltered payload is not byte-identical"
                );
                // Same unfiltered pipeline starting from the original (possibly gzip) bytes.
                let filtered_real = decode_filtered(&bytes, Limits::default(), ReadFilters::none())
                    .unwrap_or_else(|e| panic!("real filtered decode {name}: {e}"));
                assert_eq!(filtered_real.save, binary.clone(), "{name}: real filtered model mismatch");
                assert_eq!(
                    encode_filtered_payload(&filtered_real),
                    payload,
                    "{name}: real filtered payload mismatch"
                );
                assert_eq!(
                    encode_filtered_payload(&filtered_real),
                    encode_filtered_payload(&filtered),
                    "{name}: input compression must not change payload bytes"
                );
                if binary.compressed {
                    let gz = encode_filtered(&filtered_real);
                    let gz_shell = inspect_container(&gz).expect("gzip shell");
                    assert!(gz_shell.compressed, "{name}: compressed input stays gzip");
                    let expected_payload = encode_filtered_payload(&filtered_real);
                    let regz = decode_filtered(&gz, Limits::default(), ReadFilters::none())
                        .unwrap_or_else(|e| panic!("gzip filtered decode {name}: {e}"));
                    assert_eq!(regz.save, binary.clone(), "{name}: gzip filtered model mismatch");
                    assert_eq!(
                        encode_filtered_payload(&regz),
                        expected_payload,
                        "{name}: gzip filtered payload mismatch"
                    );
                    assert_eq!(
                        encode_filtered(&regz),
                        gz,
                        "{name}: gzip encode not deterministic"
                    );
                }
            }
            Save::Text(text) => {
                eprintln!(
                    "real save {name}: bytes={} text encoding={:?}",
                    bytes.len(),
                    text.encoding
                );
                let encoded = encode(&save);
                assert_eq!(encoded, bytes, "{name}: text save re-encode must be byte-exact");
            }
        }
    }
}
