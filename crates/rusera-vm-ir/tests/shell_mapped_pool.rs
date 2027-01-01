//! 惰性壳解码（`decode_lazy_shell`）与 `MappedStmtPool` 的等价性与 fail-closed 定向测试。

use std::path::{Path, PathBuf};

use rusera_vm_ir::container;
use rusera_vm_ir::program::{self, Inst, StmtBody};
use rusera_vm_ir::{LoadOptions, ProgramImage};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/erbc.v1")
}

fn open_fixture() -> ProgramImage {
    let d = fixture_dir();
    ProgramImage::open(
        &d.join("program.erbc"),
        &d.join("program.meta"),
        &d.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("fixture open")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!(
        "rusera-vm-ir-shell-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_erbc_and_open(erbc_bytes: &[u8], sidecar: &[u8], tag: &str) -> (PathBuf, ProgramImage) {
    let dir = temp_dir(tag);
    std::fs::write(dir.join("program.erbc"), erbc_bytes).unwrap();
    std::fs::write(dir.join("program.stmt.idx"), sidecar).unwrap();
    std::fs::copy(fixture_dir().join("program.meta"), dir.join("program.meta")).unwrap();
    let img = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("synthetic ProgramImage::open");
    (dir, img)
}

fn assert_shell_matches_full(image: &ProgramImage) {
    let full = image.decoded().expect("full decode");
    let shell = image.decoded_lazy_shell().expect("lazy shell decode");
    assert_eq!(shell.version, full.version);
    assert_eq!(shell.constants, full.constants);
    assert_eq!(shell.functions, full.functions);
    assert_eq!(shell.entry_function, full.entry_function);
    assert_eq!(shell.global_slots, full.global_slots);
    assert_eq!(shell.code, full.code);
    assert_eq!(shell.lines, full.lines);
    assert_eq!(shell.call_args, full.call_args);
    assert_eq!(
        shell.exprs.as_ref().map(|p| &p.nodes),
        full.exprs.as_ref().map(|p| &p.nodes)
    );
    assert_eq!(
        shell.exprs.as_ref().map(|p| &p.roots),
        full.exprs.as_ref().map(|p| &p.roots)
    );
    let fs = shell.stmts.as_ref().unwrap();
    let ff = full.stmts.as_ref().unwrap();
    assert_eq!(fs.nodes, ff.nodes, "段 3 表达式节点必须常驻且全等");
    assert!(fs.strings.is_empty(), "壳的局部串表必须为空（由共享快照只读池提供）");
    assert!(fs.stmts.is_empty(), "壳的语句表必须为空（由共享快照只读池提供）");

    let m = image.mapped_stmt_pool().expect("mapped pool");
    assert_eq!(m.stmt_count(), ff.stmts.len() as u32);
    assert_eq!(m.string_count(), ff.strings.len());
    // `owned_heap_bytes` 现含三张自有偏移表：语句记录 + 局部串 + 段 3 节点（各含哨兵末项）。
    assert_eq!(
        m.owned_heap_bytes(),
        (m.stmt_count() as usize + 1 + m.string_count() + 1 + m.node_count() as usize + 1) * 4
    );
    for i in 0..ff.strings.len() {
        assert_eq!(m.get_str(i), Some(ff.strings[i].as_str()), "串 {i} 不等");
    }
    assert_eq!(m.get_str(ff.strings.len()), None);
    assert_eq!(m.get_str(usize::MAX), None);
    for i in 0..ff.stmts.len() {
        let u = i as u32;
        assert_eq!(m.record_tag(u), Some(ff.stmts[i].tag), "record_tag {i} 不等");
        let s = m.decode_stmt(u).expect("decode_stmt");
        assert_eq!(s, ff.stmts[i], "语句 {i} 不等");
    }
    assert!(m.decode_stmt(m.stmt_count()).is_err());
    assert_eq!(m.record_tag(m.stmt_count()), None);
}

#[test]
fn fixture_shell_and_mapped_match_full_decode() {
    let image = open_fixture();
    assert_shell_matches_full(&image);
}

/// 从真实夹具克隆出 1200+ 条带不同字符串/参数体的语句与合法 `29..=197` 指令，
/// 覆盖多串、多节点、跨多页记录区的随机访问。
fn synthetic_erbc() -> (Vec<u8>, Vec<u8>, usize) {
    let base_img = open_fixture();
    let mut prog = base_img.decoded().expect("fixture decode").into_owned();
    let fp = prog.stmts.as_ref().unwrap().clone();
    assert!(fp.stmts.len() >= 4, "夹具语句数应 >= 4");
    let template_count = fp.stmts.len();
    let mut pool = fp;
    let mut added = 0usize;
    for i in 0..1200usize {
        let mut s = pool.stmts[i % template_count].clone();
        s.line = 10_000 + i as i32;
        s.raw = i as u32;
        // 交替使用 RETURN(32) 以覆盖 Returns 变体，同时保留其余模板 tag 的多样性。
        if i % 7 == 0 {
            s.tag = 32;
            s.body = StmtBody::Returns(vec![]);
        }
        pool.stmts.push(s);
        added += 1;
    }
    // 同步把每条语句第一个局部串克隆扩表？模板语句的 code 索引仍指向原有前若干串（合法）。
    let pool_len = pool.stmts.len();
    let code_start = prog.code.len();
    for i in 0..1200usize {
        let op = 29 + (i % (197 - 29 + 1)) as i32;
        let stmt_idx = (pool.stmts.len() - 1200 + (i * 7) % 1200) as i32;
        prog.code.push(Inst::new(op, stmt_idx, 0, 0));
        // 非语句指令（op=10）的 a 不受语句池下标闸约束，验证口径不误伤。
        prog.code.push(Inst::new(10, pool_len as i32 + 9999, 0, 0));
    }
    let total_code = code_start + 2400;
    prog.lines = Some(vec![1i32; total_code]);
    prog.stmts = Some(pool);
    let pool_ref = prog.stmts.as_ref().unwrap();
    let (sidecar_records, offsets) = program::encode_stmt_records(pool_ref).expect("records");
    let mut sidecar = Vec::with_capacity(24 + offsets.len() * 4);
    sidecar.extend_from_slice(b"ERSTMT01");
    sidecar.extend_from_slice(&2u32.to_le_bytes());
    sidecar.extend_from_slice(&(offsets.len() as u32).to_le_bytes());
    sidecar.extend_from_slice(&(sidecar_records.len() as u32).to_le_bytes());
    sidecar.extend_from_slice(&crc32fast::hash(&sidecar_records).to_le_bytes());
    for o in &offsets {
        sidecar.extend_from_slice(&o.to_le_bytes());
    }
    assert_eq!(pool_ref.stmts.len(), base_img.decoded().unwrap().stmts.as_ref().unwrap().stmts.len() + added);
    let bytes = prog.encode().expect("encode synthetic erbc");
    (bytes, sidecar, pool_len)
}

#[test]
fn synthetic_1200_extra_stmts_mapped_and_shell_match_full() {
    let (bytes, sidecar, pool_len) = synthetic_erbc();
    assert_eq!(pool_len, 1206);
    let (_dir, img) = write_erbc_and_open(&bytes, &sidecar, "synthetic");
    assert_shell_matches_full(&img);
}

#[test]
fn lazy_shell_stmt_ref_out_of_range_matches_full_decode_error() {
    let (bytes, _sidecar, pool_len) = synthetic_erbc();
    let header = container::parse(&bytes).expect("parse container header");
    let (code_start, _code_end) = header
        .section_range(container::SECTION_CODE, bytes.len())
        .expect("section 5 range");
    // 找第一条 op 在 29..=197 的指令（夹具原有指令里就有，找不到就用追加段的第一条）。
    let mut target_pc = None;
    for pc in 0..(header_end_code(&bytes, code_start)) {
        let off = code_start + 4 + pc * 16;
        let op = i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        if (29..=197).contains(&op) {
            target_pc = Some(pc);
            break;
        }
    }
    let pc = target_pc.expect("should find a stmt opcode in fixture+synthetic code");
    let a_off = code_start + 4 + pc * 16 + 4;
    let mut bad = bytes.clone();
    bad[a_off..a_off + 4].copy_from_slice(&(pool_len as i32).to_le_bytes());

    let full_err = program::decode(&bad).expect_err("full decode must reject OOB stmt ref");
    let shell_err = program::decode_lazy_shell(&bad, None).expect_err("shell decode must reject OOB stmt ref");
    assert_eq!(full_err, shell_err, "壳解码越界闸错误文案必须与全量解码完全一致");
    assert!(full_err.contains("越界"), "错误文案应指出越界: {full_err}");

    // 负下标同样拒绝。
    let mut neg = bytes.clone();
    neg[a_off..a_off + 4].copy_from_slice(&(-1i32).to_le_bytes());
    assert_eq!(
        program::decode(&neg).unwrap_err(),
        program::decode_lazy_shell(&neg, None).unwrap_err()
    );
}

fn header_end_code(bytes: &[u8], code_start: usize) -> usize {
    let hdr = container::parse(bytes).unwrap();
    let (s, e) = hdr.section_range(container::SECTION_CODE, bytes.len()).unwrap();
    assert_eq!(s, code_start);
    let n = u32::from_le_bytes(bytes[s..s + 4].try_into().unwrap()) as usize;
    assert_eq!(s + 4 + n * 16, e);
    n
}

#[test]
fn mapped_pool_rejects_invalid_utf8_local_string_at_construction() {
    let (bytes, sidecar, _pool_len) = synthetic_erbc();
    let hdr = container::parse(&bytes).unwrap();
    let (sec_off, _) = hdr
        .section_range(container::SECTION_STATEMENTS, bytes.len())
        .expect("section 3 range");
    let str_count = u32::from_le_bytes(bytes[sec_off + 8..sec_off + 12].try_into().unwrap()) as usize;
    assert!(str_count > 0);
    let str_data_off = sec_off + 16 + (str_count + 1) * 4;
    // 把第 2 个串的首字节（避开第 0 串可能是空串导致偏移相等的情况：取最后一个串）改为 0xFF。
    let str_off_table = sec_off + 16;
    let last_start = u32::from_le_bytes(
        bytes[str_off_table + (str_count - 1) * 4..str_off_table + str_count * 4]
            .try_into()
            .unwrap(),
    ) as usize;
    let last_end = u32::from_le_bytes(
        bytes[str_off_table + str_count * 4..str_off_table + (str_count + 1) * 4]
            .try_into()
            .unwrap(),
    ) as usize;
    assert!(last_end > last_start, "最后一个局部串非空");
    let mut bad = bytes.clone();
    bad[str_data_off + last_start] = 0xFF;
    let _ = str_data_off;
    // ProgramImage::open 在打开期做局部串 UTF-8 校验，或 open 成功后 MappedStmtPool 构建期拦截；
    // 两者任一触发都必须报「不是合法 UTF-8」，绝不把非法 UTF-8 漏进 get_str。
    let dir = temp_dir("bad-utf8");
    std::fs::write(dir.join("program.erbc"), &bad).unwrap();
    std::fs::write(dir.join("program.stmt.idx"), &sidecar).unwrap();
    std::fs::copy(fixture_dir().join("program.meta"), dir.join("program.meta")).unwrap();
    match ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    ) {
        Err(e) => {
            let msg = format!("{e}");
            assert!(msg.contains("UTF-8") || msg.contains("utf-8"), "错误应指明 UTF-8: {msg}");
        }
        Ok(img) => {
            let err = img.mapped_stmt_pool().expect_err("mapped pool must reject invalid UTF-8");
            assert!(format!("{err}").contains("不是合法 UTF-8"), "err={err}");
        }
    }
}
