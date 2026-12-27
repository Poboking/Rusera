// 非构建产物：离线对拍探针脚本（不参与 cargo build/test），输入 TSV 假定合法。
// 生成 rust_std_vs_jdk17_case_diff.tsv：Rust std `char::to_lowercase()/to_uppercase()`
// 与 JDK17 导出表 `fixtures/kernel-vectors/text-rng/case_table.tsv` 的全码点差异。
//
// 运行（工作目录任意）：
//   rustc -O -o ruststdprobe RustStdCaseDiffProbe.rs
//   ./ruststdprobe <repo>/workspace-android/fixtures/kernel-vectors/text-rng/case_table.tsv \
//       > <crate>/data/rust_std_vs_jdk17_case_diff.tsv
//
// 输出列：kind(TAB)cp_hex(TAB)rust_utf16_hex(TAB)jdk_utf16_hex。
// JDK 表未收录的码点视为恒等（码点自身 UTF-16 编码）。
use std::collections::HashMap;

fn parse_units(h: &str) -> Vec<u16> {
    (0..h.len())
        .step_by(4)
        .map(|i| u16::from_str_radix(&h[i..i + 4], 16).unwrap())
        .collect()
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: probe <case_table.tsv>");
    let txt = std::fs::read_to_string(&path).unwrap();
    let mut low: HashMap<u32, Vec<u16>> = HashMap::new();
    let mut up: HashMap<u32, Vec<u16>> = HashMap::new();
    for l in txt.lines() {
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let c: Vec<&str> = l.split('\t').collect();
        let cp = u32::from_str_radix(c[1], 16).unwrap();
        let u = parse_units(c[2]);
        match c[0] {
            "L" => {
                low.insert(cp, u);
            }
            "U" => {
                up.insert(cp, u);
            }
            _ => {}
        }
    }
    let mut diffs: Vec<(String, u32, Vec<u16>, Vec<u16>)> = vec![];
    for cp in 0u32..=0x10FFFF {
        if (0xD800..=0xDFFF).contains(&cp) {
            continue;
        }
        let c = char::from_u32(cp).unwrap();
        let rl: Vec<u16> = c.to_lowercase().collect::<String>().encode_utf16().collect();
        let jl = low
            .get(&cp)
            .cloned()
            .unwrap_or_else(|| c.to_string().encode_utf16().collect());
        if rl != jl {
            diffs.push(("L".into(), cp, rl, jl));
        }
        let ru: Vec<u16> = c.to_uppercase().collect::<String>().encode_utf16().collect();
        let ju = up
            .get(&cp)
            .cloned()
            .unwrap_or_else(|| c.to_string().encode_utf16().collect());
        if ru != ju {
            diffs.push(("U".into(), cp, ru, ju));
        }
    }
    let nlow = diffs.iter().filter(|d| d.0 == "L").count();
    let nup = diffs.iter().filter(|d| d.0 == "U").count();
    eprintln!(
        "table_lower={} table_upper={} | rust_vs_jdk: lower={} upper={} total={}",
        low.len(),
        up.len(),
        nlow,
        nup,
        diffs.len()
    );
    for (k, cp, r, j) in &diffs {
        let rh: Vec<String> = r.iter().map(|u| format!("{:04X}", u)).collect();
        let jh: Vec<String> = j.iter().map(|u| format!("{:04X}", u)).collect();
        println!("{}\t{:04X}\t{}\t{}", k, cp, rh.join(""), jh.join(""));
    }
}
