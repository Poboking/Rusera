//! G 项钉子：关键字名表的**会话拥有**（expr::install / current）。
//!
//! 旧形态 = `static KEYWORD_TABLES: OnceLock`（进程级首次胜出）：谁先编译谁的表生效，
//! 同进程换语料必须重开进程。本用例钉三件事：
//! 1. 主线程装 A 表 -> 查 A 命中、查 B 未命中；
//! 2. **子线程**装 B 表 -> 子线程内查 B 命中、查 A 未命中（线程隔离）；
//! 3. 子线程退出后主线程仍命中 A（不被子线程顶掉）；嵌套装 B 再弹出 -> 回到 A（RAII 恢复）。
//!
//! 反向证明：把 install 改成写环境层（复刻旧 OnceLock 首次胜出），第 2 段精确变红。

use std::sync::Arc;

use erbcc_rs::expr;
use erbcc_rs::keywords::KeywordTables;

/// 合成最小 CSV 目录：CFLAG 槽里放一条 `下标,关键字名`。
fn csv_dir(tag: &str, index: i32, keyword: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("erbcc_kw_session_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("CFLAG.csv"), format!("{index},{keyword}\n")).unwrap();
    dir
}

fn fold_a() -> Option<i64> {
    expr::keyword_tables().and_then(|t| t.fold("CFLAG", 1, "A_KW"))
}

fn fold_b() -> Option<i64> {
    expr::keyword_tables().and_then(|t| t.fold("CFLAG", 1, "B_KW"))
}

#[test]
fn keyword_tables_session_is_per_thread_and_restores() {
    let dir_a = csv_dir("a", 7, "A_KW");
    let dir_b = csv_dir("b", 9, "B_KW");
    let a = Arc::new(KeywordTables::load(&dir_a));
    let b = Arc::new(KeywordTables::load(&dir_b));

    // 未装会话：None（未注入 = 全部不折，行为与接线前一致）。
    assert!(expr::keyword_tables().is_none(), "未装会话时应为 None");

    let guard = expr::install(Arc::clone(&a));
    assert_eq!(fold_a(), Some(7), "主线程装了 A 表必须命中 A");
    assert_eq!(fold_b(), None, "A 表里没有 B 的关键字");

    // 子线程装 B：只看得到 B。
    let b_for_thread = Arc::clone(&b);
    let seen = std::thread::spawn(move || {
        let g = expr::install(b_for_thread);
        let own = fold_b();
        let other = fold_a();
        drop(g);
        (own, other)
    })
    .join()
    .expect("worker 不应 panic");
    assert_eq!(seen.0, Some(9), "子线程装了 B 表必须命中 B（进程级首次胜出会在这里红）");
    assert_eq!(seen.1, None, "子线程不该看到主线程的 A 表");

    // 主线程不受子线程影响；嵌套装 B 弹出后回到 A。
    assert_eq!(fold_a(), Some(7), "主线程会话必须完好");
    {
        let _nested = expr::install(Arc::clone(&b));
        assert_eq!(fold_b(), Some(9), "嵌套装了 B 应命中 B");
        assert_eq!(fold_a(), None);
    }
    assert_eq!(fold_a(), Some(7), "弹出后必须回到 A（RAII 恢复上一层）");
    drop(guard);
    assert!(expr::keyword_tables().is_none(), "所有守卫 drop 后回到未装态");

    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}