//! CP932（windows-31j）编码对拍：
//! 全部 BMP 非代理码点 + 全平面等距 astral 抽样 + 代理项/星界组合共 64,571 条输入，
//! 逐条比较 `encode_strict` 与 JDK17 `CharsetEncoder(REPORT)` 的「首个错误 UTF-16 偏移」
//! （或输出字节），并比较 `encode_replace`（REPLACE，默认替换字节 `?`=0x3F）的完整输出。
//!
//! oracle 生成器：`data/gen/Cp932EncodeProbe.java`（JDK 17，charset `windows-31j`）。

use rusera_vm_text::cp932::{encode_replace, encode_strict};

fn hex_units(hex: &str) -> Vec<u16> {
    assert!(hex.len() % 4 == 0, "unit hex length: {hex}");
    (0..hex.len())
        .step_by(4)
        .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).unwrap())
        .collect()
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    assert!(hex.len() % 2 == 0, "byte hex length: {hex}");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn cp932_encode_strict_and_replace_match_jdk17() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/cp932_encode_oracle.tsv"
    );
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let mut total = 0usize;
    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    let mut mismatches: Vec<String> = Vec::new();
    for (lineno, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        assert_eq!(cols.len(), 4, "line {}: {:?}", lineno + 1, line);
        let units = hex_units(cols[0]);
        let want_replace = hex_bytes(cols[3]);
        let got_replace = encode_replace(&units);
        if got_replace != want_replace {
            mismatches.push(format!(
                "line {}: units={} replace oracle={} got={}",
                lineno + 1,
                cols[0],
                cols[3],
                got_replace
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            ));
        }
        match cols[1] {
            "ok" => {
                ok_count += 1;
                let want = hex_bytes(cols[2]);
                match encode_strict(&units) {
                    Ok(bytes) if bytes == want => {}
                    other => mismatches.push(format!(
                        "line {}: units={} strict oracle=ok {} got={:?}",
                        lineno + 1,
                        cols[0],
                        cols[2],
                        other
                    )),
                }
            }
            "E" => {
                err_count += 1;
                let want_offset: usize = cols[2].parse().unwrap();
                match encode_strict(&units) {
                    Err(e) if e.offset == want_offset => {}
                    other => mismatches.push(format!(
                        "line {}: units={} strict oracle=E@{} got={:?}",
                        lineno + 1,
                        cols[0],
                        want_offset,
                        other
                    )),
                }
            }
            other => panic!("line {}: bad strict kind {other}", lineno + 1),
        }
        total += 1;
    }
    assert_eq!(total, 64_571, "oracle row count");
    assert!(ok_count > 9_000 && err_count > 50_000, "ok={ok_count} err={err_count}");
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
