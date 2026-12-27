//! CHARA CSV 行连接符号违例对齐 Kotlin `CsvLoader.kt:150-172`（CodeEE）。
//!
//! 孤立 `}` 等续行符号错误不再静默宽容：`logical_lines` 返回错误，worker 中止该文件
//! （模板不入表），错误经 `FsCharacterPort::load_errors` 暴露；同目录好文件与合法 `{}`
//! 续行不受影响（文件级隔离 + 合法块回归）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_vm_exec::KeywordTables;
use rusera_vm_ports::host_state::CharacterPort;
use rusera_vm_save::FsCharacterPort;
use rusera_vm_store::VariableSizes;

static SEQ: AtomicU32 = AtomicU32::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rusera-w28-l5-chara-csv-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("CSV")).expect("create CSV dir");
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_csv(root: &Path, name: &str, content: &str) {
    fs::write(root.join("CSV").join(name), content.as_bytes()).expect("write csv");
}

#[test]
fn stray_brace_reported_and_file_skipped_while_others_load() {
    let root = TempRoot::new("stray-brace");
    // 行 3 孤立 `}`（无开放块）→ Kotlin CsvLoader.kt:150 continuationError。
    write_csv(root.path(), "CHARA0.csv", "NO,1\nNAME,坏文件\n}\n");
    // 同目录好文件照常装载（文件级隔离）。
    write_csv(root.path(), "CHARA1.csv", "NO,2\nNAME,正常\n");
    // 合法 `{}` 续行仍正常合并（收紧不误伤）。
    write_csv(root.path(), "CHARA2.csv", "{\nNO,3\n}\n");

    let mut port = FsCharacterPort::new(root.path(), &KeywordTables::new(), &VariableSizes::default());

    let errors: Vec<String> = port.load_errors().to_vec();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("意料之外的行连接结束符号") && e.contains("第3行")),
        "孤立 `}}` 应报 Kotlin 同款错误（含 1-based 行号），实际：{errors:?}"
    );
    assert!(!port.exist_csv(1, 0).unwrap(), "坏文件整文件中止，NO=1 模板不入表");
    assert!(port.exist_csv(2, 0).unwrap(), "同目录好文件 NO=2 应照常装载");
    assert!(port.exist_csv(3, 0).unwrap(), "合法 `{{}}` 续行 NO=3 应照常合并装载");
}
