//! Rust leg of the DataTable value-argument oracle (WAVE2 w2-oracle).
//!
//! Reads dt_*.tsv generated from the live Kotlin DataTable handlers
//! (tools/kernel-oracle/gen/GenDtVectors.kt), replays every scenario against a
//! fresh Rust StatefulState + fixed ClockPort, and compares:
//!
//! - success values: I:<int> / S:<UTF-16LE hex> / F:<raw-bits hex> — exact;
//! - Kotlin CodeEE errors: Rust ErbError::Code kind=Other with byte-identical
//!   UTF-16LE message;
//! - Kotlin IllegalStateException / ClassCastException (CLR exception mirrors
//!   in the Kotlin oracle): Rust ErbError::Internal whose detail equals the
//!   Kotlin message either verbatim or after stripping the "<fn>: " prefix the
//!   Rust helper adds around the original message.
//!
//! Anything else (unexpected error kind, text drift, missing file/parse issue)
//! is reported FAIL. Exit codes: 0 all pass; 1 mismatch; 2 usage; 3 missing
//! vector files or malformed rows.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rusera_vm_builtins::stateful::{
    invoke_stateful_named, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_ports::host_state::{ClockPort, HostDateTime};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, ErbReal, Value};

const FIXED_TICKS: i64 = 638_355_968_000_000_000;

struct FixedClock;

impl ClockPort for FixedClock {
    fn now_local(&mut self) -> HostDateTime {
        HostDateTime {
            year: 2023,
            month: 11,
            day: 14,
            hour: 22,
            minute: 13,
            second: 20,
            millisecond: 0,
            ticks: FIXED_TICKS,
        }
    }
}

fn hex_to_u16(s: &str) -> Result<Vec<u16>, String> {
    if s.len() % 4 != 0 {
        return Err(format!("utf16le hex length not divisible by 4: {s:?}"));
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 4);
    for chunk in bytes.chunks(4) {
        // Raw UTF-16LE bytes: low byte hex first, then high byte hex.
        let lo = hex_byte(&chunk[0..2])?;
        let hi = hex_byte(&chunk[2..4])?;
        out.push(u16::from_le_bytes([lo, hi]));
    }
    Ok(out)
}

fn hex_byte(pair: &[u8]) -> Result<u8, String> {
    let txt = std::str::from_utf8(pair).map_err(|e| e.to_string())?;
    u8::from_str_radix(txt, 16).map_err(|e| format!("bad hex byte {txt:?}: {e}"))
}

fn hex_le_units(units: &[u16]) -> String {
    let mut s = String::with_capacity(units.len() * 4);
    for u in units {
        s.push_str(&format!("{:02x}{:02x}", u & 0xff, u >> 8));
    }
    s
}

fn hex_le_str(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    hex_le_units(&units)
}

fn encode_actual(v: &Value) -> String {
    match v {
        Value::Int(x) => format!("I:{x}"),
        Value::Real(x) => format!("F:{:x}", x.bits()),
        Value::Str(s) => format!("S:{}", hex_le_units(s.units())),
    }
}

fn parse_arg(key: &str) -> Result<Option<Value>, String> {
    if key == "N" {
        return Ok(None);
    }
    let (tag, rest) = key
        .split_once(':')
        .ok_or_else(|| format!("arg missing ':' -> {key:?}"))?;
    match tag {
        "I" => Ok(Some(Value::Int(
            rest.parse::<i64>().map_err(|e| format!("bad int {rest:?}: {e}"))?,
        ))),
        "S" => {
            let units = hex_to_u16(rest)?;
            Ok(Some(Value::Str(ErbStr::from_units(&units))))
        }
        "F" => {
            let bits = u64::from_str_radix(rest, 16)
                .map_err(|e| format!("bad float bits {rest:?}: {e}"))?;
            Ok(Some(Value::Real(ErbReal(f64::from_bits(bits)))))
        }
        other => Err(format!("unknown arg tag {other:?}")),
    }
}

fn parse_args(field: &str) -> Result<Vec<Option<Value>>, String> {
    if field.is_empty() {
        return Ok(Vec::new());
    }
    field.split(',').map(parse_arg).collect()
}

/// Result of replaying one row on the Rust side, in the oracle's encoding.
enum Actual {
    Value(String),
    RustCode { kind: CodeErrorKind, msg_hex: String },
    RustInternal { detail_hex: String, detail: String },
    RustOther(String),
}

fn replay(
    fn_name: &str,
    args: &[Option<Value>],
    state: &mut StatefulState,
    clock: &mut FixedClock,
) -> Actual {
    let hosts = Hosts {
        clock: Some(clock),
        ..Default::default()
    };
    let mut ctx = StatefulContext::new(hosts, state);
    match invoke_stateful_named(fn_name, args, &mut ctx) {
        Ok(v) => Actual::Value(encode_actual(&v)),
        Err(ErbError::Code { kind, message, .. }) => Actual::RustCode {
            kind,
            msg_hex: hex_le_units(message.units()),
        },
        Err(ErbError::Internal { detail, .. }) => Actual::RustInternal {
            detail_hex: hex_le_str(&detail),
            detail,
        },
        Err(other) => Actual::RustOther(other.display_text()),
    }
}

fn actual_display(a: &Actual) -> String {
    match a {
        Actual::Value(s) => s.clone(),
        Actual::RustCode { kind, msg_hex, .. } => format!("E:RUST_CODE:{kind:?}:{msg_hex}"),
        Actual::RustInternal { detail_hex, .. } => format!("E:RUST_INTERNAL:{detail_hex}"),
        Actual::RustOther(s) => format!("E:RUST_OTHER:{s}"),
    }
}

fn expected_matches(expected: &str, actual: &Actual, fn_name: &str) -> bool {
    if !expected.starts_with("E:") {
        return matches!(actual, Actual::Value(s) if s == expected);
    }
    let rest = &expected[2..];
    let (kind, msg_hex) = match rest.split_once(':') {
        Some((k, m)) => (k, m),
        None => return false,
    };
    match (kind, actual) {
        ("CodeEE", Actual::RustCode { kind, msg_hex: actual_hex, .. }) => {
            *kind == CodeErrorKind::Other && actual_hex == msg_hex
        }
        ("IllegalStateException", Actual::RustInternal { detail_hex, detail })
        | ("ClassCastException", Actual::RustInternal { detail_hex, detail }) => {
            if detail_hex == msg_hex {
                return true;
            }
            // Rust `internal("<fn>", detail)` prefixes "<fn>: ". Accept the
            // Kotlin message verbatim once that helper prefix is stripped.
            let prefix = format!("{fn_name}: ");
            if let Some(tail) = detail.strip_prefix(&prefix) {
                return hex_le_str(tail) == *msg_hex;
            }
            false
        }
        _ => false,
    }
}

fn read_rows(path: &Path) -> Result<Vec<(usize, String, String, String, String)>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut rows = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 4 {
            return Err(format!("{}:{}: expected 4 columns, got {}", path.display(), i + 1, cols.len()));
        }
        rows.push((
            i + 1,
            cols[0].to_string(),
            cols[1].to_string(),
            cols[2].to_string(),
            cols[3].to_string(),
        ));
    }
    Ok(rows)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 1 {
        eprintln!("usage: dt-vectors <vectors-dir>");
        return ExitCode::from(2);
    }
    let dir = PathBuf::from(&args[0]);
    let mut files: Vec<PathBuf> = match fs::read_dir(&dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.starts_with("dt_") && n.ends_with(".tsv"))
                        .unwrap_or(false)
            })
            .collect(),
        Err(e) => {
            eprintln!("[dt-vectors] BLOCKED: cannot read {}: {e}", dir.display());
            return ExitCode::from(3);
        }
    };
    files.sort();
    if files.is_empty() {
        eprintln!("[dt-vectors] BLOCKED: no dt_*.tsv under {}", dir.display());
        return ExitCode::from(3);
    }
    let mut total = 0usize;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut bad_files = 0usize;
    for file in &files {
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("?");
        let rows = match read_rows(file) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[dt-vectors] BLOCKED: {e}");
                bad_files += 1;
                continue;
            }
        };
        let mut file_pass = 0usize;
        let mut file_fail = 0usize;
        let mut state = StatefulState::new();
        let mut clock = FixedClock;
        for (line_no, step, fn_name, arg_field, expected) in rows {
            total += 1;
            let parsed = match parse_args(&arg_field) {
                Ok(a) => a,
                Err(e) => {
                    println!("FAIL {name} line={line_no} step={step} {fn_name}: bad args ({e})");
                    file_fail += 1;
                    failed += 1;
                    continue;
                }
            };
            let actual = replay(&fn_name, &parsed, &mut state, &mut clock);
            if expected_matches(&expected, &actual, &fn_name) {
                file_pass += 1;
                passed += 1;
            } else {
                println!(
                    "FAIL {name} line={line_no} step={step} {fn_name}: expected={expected} actual={}",
                    actual_display(&actual)
                );
                file_fail += 1;
                failed += 1;
            }
        }
        println!("[dt-vectors] {name}: {} {}/{}", if file_fail == 0 { "PASS" } else { "FAIL" }, file_pass, file_pass + file_fail);
    }
    println!(
        "[dt-vectors] total files={} vectors={} pass={} fail={} bad_files={}",
        files.len(),
        total,
        passed,
        failed,
        bad_files
    );
    if bad_files > 0 {
        ExitCode::from(3)
    } else if failed > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
