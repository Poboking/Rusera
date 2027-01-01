use std::time::Instant;

fn bench(label: &str, conn: &rusqlite::Connection) {
    let n = 2305usize;
    let _ = conn.query_row("SELECT types FROM QOL_ITEM_DB WHERE item_id = 1", [], |r| r.get::<_, Option<String>>(0)).ok();
    let t = Instant::now();
    let mut rows = 0usize;
    for i in 0..n {
        let sql = format!("SELECT types FROM QOL_ITEM_DB WHERE item_id = {}", i % 1200);
        let v: Option<String> = conn.query_row(&sql, [], |r| r.get(0)).ok().flatten();
        if v.is_some() { rows += 1; }
    }
    let el = t.elapsed();
    println!("{}: {:.2}us/query rows={}", label, el.as_secs_f64()*1e6/n as f64, rows);
}

fn main() {
    let path = std::env::args().nth(1).unwrap();
    for (label, pragmas) in [
        ("mmap", "PRAGMA mmap_size=67108864"),
        ("exclusive", "PRAGMA mmap_size=67108864; PRAGMA locking_mode=EXCLUSIVE"),
        ("sync_off", "PRAGMA mmap_size=67108864; PRAGMA synchronous=OFF"),
        ("temp_mem", "PRAGMA mmap_size=67108864; PRAGMA temp_store=MEMORY"),
        ("cache", "PRAGMA mmap_size=67108864; PRAGMA cache_size=-16384"),
        ("wal", "PRAGMA mmap_size=67108864; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL"),
        ("wal_excl", "PRAGMA mmap_size=67108864; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA locking_mode=EXCLUSIVE"),
    ] {
        let c = rusqlite::Connection::open(&path).unwrap();
        let _ = c.execute_batch(pragmas);
        bench(label, &c);
    }
}
