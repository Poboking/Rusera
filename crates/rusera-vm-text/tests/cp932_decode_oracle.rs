//! CP932（windows-31j）解码对拍：
//! 对 256 单字节 + 65,536 双字节对 + 18^3 三字节 + 10^4 四字节组合共 81,624 条输入，
//! 逐条比较 `decode_strict` 与 JDK17 `CharsetDecoder(REPORT)` 的第一个错误类型
//! （MALFORMED / UNMAPPABLE）与字节偏移；同时比较 `decode`（REPLACE）与 JDK17
//! `CharsetDecoder(REPLACE)`（默认替换 U+FFFD）的完整输出码元序列。
//!
//! oracle 生成器：`data/gen/Cp932Probe.java`（JDK 17，charset `windows-31j`）。

use rusera_vm_text::cp932::{decode, decode_strict, DecodeErrorKind};

fn hex_bytes(hex: &str) -> Vec<u8> {
    assert!(hex.len() % 2 == 0, "byte hex length: {hex}");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn hex_units(hex: &str) -> Vec<u16> {
    assert!(hex.len() % 4 == 0, "unit hex length: {hex}");
    (0..hex.len())
        .step_by(4)
        .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).unwrap())
        .collect()
}

#[test]
fn cp932_decode_strict_and_replace_match_jdk17() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/cp932_decode_oracle.tsv"
    );
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let mut total = 0usize;
    let mut ok_count = 0usize;
    let mut malformed_count = 0usize;
    let mut unmappable_count = 0usize;
    let mut mismatches: Vec<String> = Vec::new();
    for (lineno, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4, "line {}: {:?}", lineno + 1, line);
        let bytes = hex_bytes(cols[0]);
        let got_strict = decode_strict(&bytes);
        let oracle = cols[1];
        let want_replace = hex_units(cols[3]);
        let got_replace = decode(&bytes);
        if got_replace != want_replace {
            mismatches.push(format!(
                "line {}: bytes={} replace oracle={:?} got={:?}",
                lineno + 1,
                cols[0],
                want_replace,
                got_replace
            ));
        }
        match oracle {
            "ok" => {
                ok_count += 1;
                let want = hex_units(cols[2]);
                if got_strict.as_deref() != Ok(&want[..]) {
                    mismatches.push(format!(
                        "line {}: bytes={} strict oracle=ok {:?} got={:?}",
                        lineno + 1,
                        cols[0],
                        want,
                        got_strict
                    ));
                }
            }
            "M" | "U" => {
                if oracle == "M" {
                    malformed_count += 1;
                } else {
                    unmappable_count += 1;
                }
                let want_offset: usize = cols[2].parse().unwrap();
                let want_kind = if oracle == "M" {
                    DecodeErrorKind::Malformed
                } else {
                    DecodeErrorKind::Unmappable
                };
                match got_strict {
                    Ok(units) => mismatches.push(format!(
                        "line {}: bytes={} strict oracle={}@{} got=ok {:?}",
                        lineno + 1,
                        cols[0],
                        oracle,
                        want_offset,
                        units
                    )),
                    Err(e) => {
                        if e.kind != want_kind || e.offset != want_offset {
                            mismatches.push(format!(
                                "line {}: bytes={} strict oracle={}@{} got={:?}@{}",
                                lineno + 1,
                                cols[0],
                                oracle,
                                want_offset,
                                e.kind,
                                e.offset
                            ));
                        }
                    }
                }
            }
            other => panic!("line {}: bad oracle kind {other}", lineno + 1),
        }
        total += 1;
    }
    assert_eq!(total, 81_624, "oracle row count");
    assert!(ok_count > 0 && malformed_count > 0 && unmappable_count > 0);
    if !mismatches.is_empty() {
        let shown = mismatches.len().min(40);
        panic!(
            "{} mismatches across {} rows; first {}:\n{}",
            mismatches.len(),
            total,
            shown,
            mismatches[..shown].join("\n")
        );
    }
}
