//! compare_real_turn.py 的手工真值 smoke：不读 400MB erbc / 12MB golden。

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tools")
        .join("kernel-oracle")
        .join("compare_real_turn.py")
}

fn temp_case(name: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "revturn-compare-{name}-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(dir.join("golden")).unwrap();
    fs::create_dir_all(dir.join("actual")).unwrap();
    dir
}

fn run_compare(golden: &PathBuf, actual: &PathBuf, extra: &[&str]) -> std::process::Output {
    let mut cmd = Command::new("python");
    cmd.arg(script_path())
        .arg("--golden")
        .arg(golden)
        .arg("--actual")
        .arg(actual)
        .args(extra);
    cmd.output().expect("python must be runnable for compare smoke")
}

#[test]
fn compare_script_matches_text_stream_ignoring_metadata() {
    let dir = temp_case("match");
    let golden = dir.join("golden");
    let actual = dir.join("actual");
    fs::write(
        golden.join("events.jsonl"),
        concat!(
            "{\"seq\":0,\"kind\":\"print\",\"utf16le_hex\":\"6100\",\"step\":0,\"line\":0}\n",
            "{\"seq\":1,\"kind\":\"newline\",\"step\":0,\"line\":0}\n"
        ),
    )
    .unwrap();
    // 同一文本流（hex 大写也按字节相同），但 seq/step/line 全变。
    fs::write(
        actual.join("events.jsonl"),
        concat!(
            "{\"seq\":7,\"kind\":\"print\",\"utf16le_hex\":\"6100\",\"step\":9,\"line\":3}\n",
            "{\"seq\":8,\"kind\":\"newline\",\"step\":9,\"line\":3}\n"
        ),
    )
    .unwrap();
    let out = run_compare(&golden, &actual, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "stdout={stdout}");
    assert!(stdout.contains("TEXT STREAM MATCH"), "stdout={stdout}");
    assert!(stdout.contains("metadata_equal=False"), "stdout={stdout}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn compare_script_reports_first_diff_context_and_exit_one() {
    let dir = temp_case("diff");
    let golden = dir.join("golden");
    let actual = dir.join("actual");
    fs::write(
        golden.join("events.jsonl"),
        concat!(
            "{\"seq\":0,\"kind\":\"print\",\"utf16le_hex\":\"4100\",\"step\":0,\"line\":0}\n",
            "{\"seq\":1,\"kind\":\"newline\",\"step\":0,\"line\":0}\n",
            "{\"seq\":2,\"kind\":\"print\",\"utf16le_hex\":\"4200\",\"step\":0,\"line\":1}\n",
            "{\"seq\":3,\"kind\":\"newline\",\"step\":0,\"line\":1}\n"
        ),
    )
    .unwrap();
    fs::write(
        actual.join("events.jsonl"),
        concat!(
            "{\"seq\":0,\"kind\":\"print\",\"utf16le_hex\":\"4100\",\"step\":0,\"line\":0}\n",
            "{\"seq\":1,\"kind\":\"newline\",\"step\":0,\"line\":0}\n",
            "{\"seq\":2,\"kind\":\"print\",\"utf16le_hex\":\"4300\",\"step\":0,\"line\":1}\n",
            "{\"seq\":3,\"kind\":\"newline\",\"step\":0,\"line\":1}\n"
        ),
    )
    .unwrap();
    let report = dir.join("report.json");
    let report_s = report.to_string_lossy().into_owned();
    let out = run_compare(&golden, &actual, &["--context", "1", "--json-out", &report_s]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout={stdout}");
    assert!(stdout.contains("FIRST TEXT DIFF at index 2"), "stdout={stdout}");
    assert!(stdout.contains("kind=print"), "stdout={stdout}");
    assert!(stdout.contains("step=0 line=1"), "stdout={stdout}");
    assert!(stdout.contains("text='B'"), "stdout={stdout}");
    assert!(stdout.contains("text='C'"), "stdout={stdout}");
    let saved = fs::read_to_string(&report).unwrap();
    assert!(saved.contains("\"first_diff_index\": 2"), "{saved}");
    assert!(saved.contains("\"text_equal\": false"), "{saved}");
    let _ = fs::remove_dir_all(dir);
}

fn utf16le_hex(text: &str) -> String {
    text.encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn compare_script_masks_headless_wall_clock_timing() {
    // 桌面 golden 真实宿主计时 711ms，headless driver 输出 0ms；仅掩码 用时N毫秒，
    // 周围文本与其余字节仍严格比较（见 compare_real_turn.py VOLATILE_TEXT_PATTERNS）。
    let dir = temp_case("timing");
    let golden = dir.join("golden");
    let actual = dir.join("actual");
    let g = format!("字典加载完毕 用时711毫秒");
    let a = format!("字典加载完毕 用时0毫秒");
    fs::write(
        golden.join("events.jsonl"),
        format!(
            "{{\"seq\":0,\"kind\":\"print\",\"utf16le_hex\":\"{}\",\"step\":0,\"line\":0}}\n",
            utf16le_hex(&g)
        ),
    )
    .unwrap();
    fs::write(
        actual.join("events.jsonl"),
        format!(
            "{{\"seq\":0,\"kind\":\"print\",\"utf16le_hex\":\"{}\",\"step\":0,\"line\":0}}\n",
            utf16le_hex(&a)
        ),
    )
    .unwrap();
    let report = dir.join("report.json");
    let out = run_compare(&golden, &actual, &["--json-out", &report.to_string_lossy()]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "stdout={stdout}");
    assert!(stdout.contains("TEXT STREAM MATCH"), "stdout={stdout}");
    let saved = fs::read_to_string(&report).unwrap();
    assert!(saved.contains("\"golden_masked_spans\": 1"), "{saved}");
    assert!(saved.contains("\"actual_masked_spans\": 1"), "{saved}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn compare_script_invalid_hex_is_exit_two() {
    let dir = temp_case("badhex");
    let golden = dir.join("golden");
    let actual = dir.join("actual");
    fs::write(
        golden.join("events.jsonl"),
        "{\"seq\":0,\"kind\":\"print\",\"utf16le_hex\":\"zz\",\"step\":0,\"line\":0}\n",
    )
    .unwrap();
    fs::write(actual.join("events.jsonl"), "").unwrap();
    let out = run_compare(&golden, &actual, &[]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("utf16le_hex"), "stderr={stderr}");
    let _ = fs::remove_dir_all(dir);
}
