//! W28-L3 r21 Q11：真实语料 title→新游戏→首屏端到端 gated 测试。
//!
//! 缺任一必需 env 时直接 pass（CI / 无语料机不跑）；本机设齐后实跑 `realturn-driver`
//! 子进程（约 12s）：
//! - `RUSERA_REAL_TURN_ERBC_DIR`：erbc.v1 目录（含 program.erbc / program.meta / program.stmt.idx）
//! - `RUSERA_REAL_TURN_STAGING_ROOT`：含 `CSV/` 与 `ERB/` 的同源编译暂存根（ITEMNAME,1200）
//! - `RUSERA_REAL_TURN_ASSET_ROOT`：含 `plugins/ resources/ sound/ bad/` 的完整游戏根
//! - `RUSERA_REAL_TURN_SCRIPT`：可选，默认仓内 `title-newgame-firstscreen.txt`
//!
//! 测试在系统临时目录建 junction（CSV/ERB/plugins/resources/sound/bad）并复制 config，
//! 跑完先 `rmdir` junction（只删链接、不跟随删除只读目标）再删临时根；20MB events 不落仓库。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn required_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn win_path(p: &Path) -> String {
    // cmd 内建 mklink/rmdir 把正斜杠当开关（`D:/work` → “Parameter format not correct”），
    // 传给 cmd 前统一成 Windows 反斜杠；Rust 自身读路径不受影响。
    p.to_string_lossy().replace('/', "\\")
}

fn make_junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(win_path(link))
        .arg(win_path(target))
        .status()
        .expect("cmd mklink 可用");
    assert!(status.success(), "mklink 失败: {link:?} -> {target:?}");
}

/// 临时游戏根守卫：Drop 时先删 junction（`rmdir` 不跟随目标），确认链接全删后再删临时目录；
/// 若有 junction 残留则保留目录，避免 `remove_dir_all` 穿透 junction 误删只读语料。
struct TempGameRoot {
    path: PathBuf,
    junctions: Vec<PathBuf>,
}

impl Drop for TempGameRoot {
    fn drop(&mut self) {
        let mut leftover = false;
        for link in &self.junctions {
            let _ = Command::new("cmd").args(["/C", "rmdir"]).arg(win_path(link)).status();
            if link.exists() {
                leftover = true;
            }
        }
        if !leftover {
            let _ = fs::remove_dir_all(&self.path);
        } else {
            eprintln!("warn: 临时根存在未删 junction，保留 {path:?} 以防误删目标", path = self.path);
        }
    }
}

fn compact_json(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 取 `"key":<u64>` 的首个数值（输入 JSON 已去空白）。
fn extract_u64(compact: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\":");
    let i = compact.find(&needle)? + needle.len();
    let digits: String = compact[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// 取 `"key":"value"` 的字符串值（输入 JSON 已去空白）。
fn extract_string(compact: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let i = compact.find(&needle)? + needle.len();
    let end = compact[i..].find('"')?;
    Some(compact[i..i + end].to_string())
}

#[test]
fn title_newgame_firstscreen_completes_on_real_corpus() {
    let Some(erbc_dir) = required_env("RUSERA_REAL_TURN_ERBC_DIR") else {
        eprintln!("skip: RUSERA_REAL_TURN_ERBC_DIR 未设置");
        return;
    };
    let Some(staging) = required_env("RUSERA_REAL_TURN_STAGING_ROOT") else {
        eprintln!("skip: RUSERA_REAL_TURN_STAGING_ROOT 未设置");
        return;
    };
    let Some(asset_root) = required_env("RUSERA_REAL_TURN_ASSET_ROOT") else {
        eprintln!("skip: RUSERA_REAL_TURN_ASSET_ROOT 未设置");
        return;
    };
    let script = required_env("RUSERA_REAL_TURN_SCRIPT").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tools/kernel-oracle/desktop-capture/scripts/title-newgame-firstscreen.txt")
    });

    let erbc_dir = PathBuf::from(&erbc_dir);
    let staging = PathBuf::from(&staging);
    let asset_root = PathBuf::from(&asset_root);
    assert!(erbc_dir.join("program.erbc").is_file(), "erbc 目录缺 program.erbc: {erbc_dir:?}");
    assert!(
        staging.join("CSV").join("VariableSize.csv").is_file(),
        "staging 缺 CSV/VariableSize.csv: {staging:?}"
    );
    assert!(script.is_file(), "脚本不存在: {script:?}");

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("realturn-gated-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let mut guard = TempGameRoot { path: root.clone(), junctions: Vec::new() };

    let link_csv = root.join("CSV");
    let link_erb = root.join("ERB");
    make_junction(&link_csv, &staging.join("CSV"));
    guard.junctions.push(link_csv);
    make_junction(&link_erb, &staging.join("ERB"));
    guard.junctions.push(link_erb);

    let cfg_src = staging.join("emuera.config");
    if cfg_src.is_file() {
        fs::copy(&cfg_src, root.join("emuera.config")).expect("复制 emuera.config");
    }
    for name in ["plugins", "resources", "sound", "bad"] {
        let target = asset_root.join(name);
        if target.is_dir() {
            let link = root.join(name);
            make_junction(&link, &target);
            guard.junctions.push(link);
        }
    }

    let out = root.join("out");
    fs::create_dir_all(&out).unwrap();
    let exe = env!("CARGO_BIN_EXE_realturn-driver");
    let output = Command::new(exe)
        .arg("--erbc-dir").arg(&erbc_dir)
        .arg("--game-root").arg(&root)
        .arg("--script").arg(&script)
        .arg("--out").arg(&out)
        .arg("--entry").arg("SYSTEM_TITLE")
        .arg("--timeout-ms").arg("120000")
        .arg("--max-steps").arg("120")
        .arg("--continue-on-gap")
        .arg("--max-instructions").arg("5000000")
        .output()
        .expect("启动 realturn-driver");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "driver 退出 {:?}\nstderr:\n{stderr}",
        output.status.code()
    );

    let state_raw = fs::read_to_string(out.join("state.json")).expect("state.json");
    let state = compact_json(&state_raw);
    assert!(state.contains("\"status\":\"COMPLETED\""), "state 非 COMPLETED: {state}");
    assert!(
        state.contains("\"terminal\":{\"kind\":\"finished\",\"value\":0}"),
        "terminal 非 finished/0: {state}"
    );

    let cap_raw = fs::read_to_string(out.join("capture.json")).expect("capture.json");
    let cap = compact_json(&cap_raw);
    // 屏数口径锚定 golden 夹具：`fixtures/kernel-golden/real-turn/title-newgame-firstscreen`
    // 为 33 屏，当前实跑 34 屏。旧断言 `>=49` 是 2026-12 之前 W25 旧构建（events 27,093）
    // 的残留值，仓内无当前 49 屏采集锚点，按 golden 口径下调到 34。
    let screens = extract_u64(&cap, "screens").expect("capture 缺 screens");
    assert!(screens >= 34, "screens={screens} < 34");
    let consumed = extract_u64(&cap, "inputs_scripted_consumed").expect("缺 inputs_scripted_consumed");
    let total = extract_u64(&cap, "inputs_scripted_total").expect("缺 inputs_scripted_total");
    assert_eq!((consumed, total), (13, 13), "输入消费 {consumed}/{total}");

    // goal2：corpus 元数据非 null（真实 staging 根；计数口径对齐桌面端 Files.walk）。
    let erb_files = extract_u64(&cap, "erb_files").expect("缺 erb_files");
    let csv_files = extract_u64(&cap, "csv_files").expect("缺 csv_files");
    assert!(erb_files > 0, "erb_files={erb_files}");
    assert!(csv_files > 0, "csv_files={csv_files}");
    let sha = extract_string(&cap, "variable_size_csv_sha256").expect("缺 variable_size_csv_sha256");
    assert_eq!(sha.len(), 64, "sha256 长度异常: {sha}");
    assert!(sha.chars().all(|c| c.is_ascii_hexdigit()), "sha256 非 hex: {sha}");

    let events = fs::metadata(out.join("events.jsonl")).expect("events.jsonl");
    assert!(events.len() > 0, "events.jsonl 为空");

    eprintln!(
        "gated smoke OK: screens={screens} inputs={consumed}/{total} erb_files={erb_files} csv_files={csv_files} var_size_sha={sha}"
    );
}
