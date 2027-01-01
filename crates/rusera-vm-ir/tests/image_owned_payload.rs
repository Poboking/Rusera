//! `ProgramImage` 的公开载荷访问面与私有快照生命周期（L11-P2-5 / L11-P2-7）。

use std::path::{Path, PathBuf};

use rusera_vm_ir::block::Block;
use rusera_vm_ir::program::{
    Arg, ArgBody, CaseItem, CodeBuilder, ExprNode, Inst, Stmt, StmtBody, NONE_REF,
};
use rusera_vm_ir::{container, FlatStmtSource, LoadError, LoadOptions, ProgramImage};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/erbc.v1")
}

fn fixture_paths() -> (PathBuf, PathBuf, PathBuf) {
    let d = fixture_dir();
    (
        d.join("program.erbc"),
        d.join("program.meta"),
        d.join("program.stmt.idx"),
    )
}

fn copy_fixture(tag: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "rusera-vm-ir-owned-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let erbc = dir.join("program.erbc");
    let meta = dir.join("program.meta");
    let idx = dir.join("program.stmt.idx");
    let (src_erbc, src_meta, src_idx) = fixture_paths();
    std::fs::copy(src_erbc, &erbc).unwrap();
    std::fs::copy(src_meta, &meta).unwrap();
    std::fs::copy(src_idx, &idx).unwrap();
    (dir, erbc, meta, idx)
}

/// 合成一个带非空 body_extra/arg_extra、const preamble 与 4 个段 3 节点的两语句程序。
fn synthetic_payload_erbc() -> Vec<u8> {
    let mut b = CodeBuilder::new();
    b.emit(0, 0, 0, 0, 1);
    let code_name = b.seed_stmt_string("CASE_CALL");
    assert_eq!(code_name, 0);
    let n0 = b.intern_stmt_node(ExprNode::IntLiteral {
        value: 42,
        line: 1,
        col: 2,
    });
    let n1 = b.intern_stmt_node(ExprNode::Binary {
        op: "PLUS".into(),
        left: n0,
        right: n0,
        operand_type: 1,
        line: 3,
        col: 4,
    });
    let n2 = b.intern_stmt_node(ExprNode::FuncCall {
        name: "FOO".into(),
        operand_type: 0,
        args: vec![n0, n1],
        line: 5,
        col: 6,
    });
    let n3 = b.intern_stmt_node(ExprNode::Unary {
        op: "MINUS".into(),
        operand: n2,
        line: 7,
        col: 8,
    });
    assert_eq!((n0, n1, n2, n3), (0, 1, 2, 3));
    b.add_statement(Stmt {
        tag: 16,
        line: 101,
        raw: 11,
        code: code_name,
        body: StmtBody::Case(vec![
            CaseItem {
                kind: 2,
                left: n0,
                right: n1,
                op: 3,
            },
            CaseItem {
                kind: 1,
                left: n2,
                right: n3,
                op: 4,
            },
        ]),
        arg: Some(Arg {
            tag: 19,
            is_const: true,
            konst: Some((code_name, 0x0102_0304_0506_0708)),
            body: ArgBody::Call {
                name: code_name,
                args: vec![n1, n2],
                params: vec![n3],
            },
        }),
    });
    b.add_statement(Stmt {
        tag: 32,
        line: 202,
        raw: 22,
        code: code_name,
        body: StmtBody::Returns(vec![n0, NONE_REF]),
        arg: Some(Arg {
            tag: 7,
            is_const: false,
            konst: None,
            body: ArgBody::Bit {
                dest: 9,
                exprs: vec![n1, n3],
            },
        }),
    });
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    b.build(0).unwrap().encode().unwrap()
}

fn synthetic_payload_image(tag: &str) -> (PathBuf, ProgramImage) {
    let (dir, erbc, meta, idx) = copy_fixture(tag);
    std::fs::write(&erbc, synthetic_payload_erbc()).unwrap();
    std::fs::remove_file(&idx).unwrap();
    let opts = LoadOptions {
        block_stmts: 1,
        ..LoadOptions::default()
    };
    let img = ProgramImage::open(&erbc, &meta, &idx, &opts).unwrap();
    (dir, img)
}

#[test]
fn flat_source_payloads_and_nodes_match_decoded_blocks_across_boundaries() {
    let (dir, img) = synthetic_payload_image("payload");
    assert_eq!(img.stmt_count(), 2);
    assert_eq!(img.block_count(), 2, "两条语句各占一个块，覆盖跨块访问");

    let full = img.decoded().unwrap();
    let full_stmts = full.stmts.as_ref().expect("fixture has stmt pool");
    let mut fresh = Block::default();
    let mut nonempty_body = 0usize;
    let mut nonempty_arg = 0usize;
    let mut first_body_ptrs = vec![0usize; img.stmt_count() as usize];
    let mut first_arg_ptrs = vec![0usize; img.stmt_count() as usize];

    for pc in 0..img.stmt_count() {
        let block_id = img.block_for_stmt(pc);
        img.build_block(block_id, &mut fresh).unwrap();
        let expected = fresh.stmt_copy(pc).unwrap();
        let got = FlatStmtSource::stmt(&img, pc).unwrap();
        assert_eq!(got, expected, "trait 记录必须与所属块布局一致: pc={pc}");
        assert_eq!(img.flat_stmt(pc).unwrap(), expected);

        let expected_body = fresh.stmt_body_extra(pc).unwrap();
        let got_body = FlatStmtSource::body_extra(&img, pc);
        assert_eq!(got_body, expected_body, "body_extra 不得静默为空: pc={pc}");
        assert_eq!(img.stmt_body_extra(pc).unwrap(), expected_body);
        assert_eq!(
            got_body.as_ptr(),
            img.stmt_body_extra(pc).unwrap().as_ptr(),
            "重复读取应零拷贝复用同一块缓存 payload"
        );
        first_body_ptrs[pc as usize] = got_body.as_ptr() as usize;

        let expected_arg = fresh.stmt_arg_extra(pc).unwrap();
        let got_arg = FlatStmtSource::arg_extra(&img, pc);
        assert_eq!(got_arg, expected_arg, "arg_extra 不得静默为空: pc={pc}");
        assert_eq!(img.stmt_arg_extra(pc).unwrap(), expected_arg);
        assert_eq!(
            got_arg.as_ptr(),
            img.stmt_arg_extra(pc).unwrap().as_ptr(),
            "重复读取应零拷贝复用同一块缓存 payload"
        );
        first_arg_ptrs[pc as usize] = got_arg.as_ptr() as usize;

        if !got_body.is_empty() {
            nonempty_body += 1;
        }
        if !got_arg.is_empty() {
            nonempty_arg += 1;
        }
    }
    assert!(nonempty_body > 0, "fixture 应至少有一条带类字段载荷的记录");
    assert!(nonempty_arg > 0, "fixture 应至少有一条带参数载荷的记录");
    for pc in 0..img.stmt_count() as usize {
        assert_eq!(
            FlatStmtSource::body_extra(&img, pc as u32).as_ptr() as usize,
            first_body_ptrs[pc]
        );
        assert_eq!(
            FlatStmtSource::arg_extra(&img, pc as u32).as_ptr() as usize,
            first_arg_ptrs[pc]
        );
    }

    let expected_nodes = &full_stmts.nodes;
    assert!(!expected_nodes.is_empty(), "fixture 应含段 3 语句池节点");
    assert_eq!(img.stmt_nodes().unwrap(), expected_nodes.as_slice());
    for (i, expected) in expected_nodes.iter().enumerate() {
        let got = FlatStmtSource::node(&img, i as u32).expect("节点应按语句池下标可取");
        assert_eq!(got, expected, "node({i}) 必须与全量解码一致");
        assert_eq!(
            got as *const _,
            &img.stmt_nodes().unwrap()[i] as *const _,
            "节点借用应指向 OnceLock 缓存，不重复构造"
        );
    }
    assert!(img.stmt_node(expected_nodes.len() as u32).is_none());
    assert!(FlatStmtSource::node(&img, u32::MAX).is_none());

    // trait 的不可失败签名：越界返回空/None，但显式 Result 入口能区分错误与合法空载荷。
    assert!(FlatStmtSource::stmt(&img, img.stmt_count()).is_none());
    assert!(FlatStmtSource::body_extra(&img, img.stmt_count()).is_empty());
    assert!(FlatStmtSource::arg_extra(&img, img.stmt_count()).is_empty());
    assert!(matches!(
        img.stmt_body_extra(img.stmt_count()).unwrap_err(),
        LoadError::Format(_)
    ));
    assert!(matches!(
        img.stmt_arg_extra(img.stmt_count()).unwrap_err(),
        LoadError::Format(_)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opened_image_views_are_readonly_mmap_backed_and_stable() {
    let (dir, erbc, meta, idx) = copy_fixture("mmap-after-open");
    let original_erbc = std::fs::read(&erbc).unwrap();
    let original_meta_len = std::fs::metadata(&meta).unwrap().len();
    let original_idx_len = std::fs::metadata(&idx).unwrap().len();
    let img = ProgramImage::open(&erbc, &meta, &idx, &LoadOptions::default()).unwrap();

    let raw_before = img.raw_bytes().to_vec();
    let code_before = img.code().to_vec();
    let lines_before = img.lines().to_vec();
    let constants_before = img.constants().to_vec();
    let stmt_before = img.decode_stmt(0).unwrap();
    let meta_count_before = img.meta().functions.len();
    let idx_offsets_before = img.stmt_idx().offsets().to_vec();
    let nodes_before = img.stmt_nodes().unwrap().to_vec();
    let pool = img.mapped_stmt_pool().unwrap();
    let pooled_stmt_before = pool.decode_stmt(0).unwrap();
    assert_eq!(raw_before, original_erbc);
    assert_eq!(img.stats().meta_bytes, original_meta_len);
    assert_eq!(img.stats().stmt_idx_bytes, original_idx_len);

    // 生产路径应直接只读 mmap erbc：非空映像首地址页对齐（堆回退只保证 8 字节对齐），
    // 且段 5 指令视图零拷贝落在原始映射区间内，不再复制整份 428 MB 文件进匿名堆。
    let raw_ptr = img.raw_bytes().as_ptr() as usize;
    assert_eq!(raw_ptr % 4096, 0, "program.erbc 应按页对齐的只读 mmap 装载");
    let code_start = img.code().as_ptr() as usize;
    let code_end = code_start + img.code().len() * std::mem::size_of::<Inst>();
    let raw_start = img.raw_bytes().as_ptr() as usize;
    let raw_end = raw_start + img.raw_bytes().len();
    assert!(
        code_start >= raw_start && code_end <= raw_end,
        "段 5 指令视图应零拷贝借用映射区间"
    );

    // 同一映像上的重复访问、共享对象池与重新构建必须稳定且不复制/不漂移。
    assert_eq!(img.raw_bytes(), raw_before.as_slice());
    assert_eq!(img.code(), code_before.as_slice());
    assert_eq!(img.lines(), lines_before.as_slice());
    assert_eq!(img.constants(), constants_before.as_slice());
    assert_eq!(img.decode_stmt(0).unwrap(), stmt_before);
    assert_eq!(pool.decode_stmt(0).unwrap(), pooled_stmt_before);
    assert_eq!(img.stmt_nodes().unwrap(), nodes_before.as_slice());
    assert_eq!(img.meta().functions.len(), meta_count_before);
    assert_eq!(img.stmt_idx().offsets(), idx_offsets_before.as_slice());
    assert_eq!(img.stats().meta_bytes, original_meta_len);
    assert_eq!(img.stats().stmt_idx_bytes, original_idx_len);
    let decoded = img.decoded().unwrap();
    assert_eq!(decoded.code, code_before);
    let fresh_pool = img.mapped_stmt_pool().unwrap();
    assert_eq!(fresh_pool.decode_stmt(0).unwrap(), pooled_stmt_before);
    let mut block = Block::default();
    img.build_block(0, &mut block).unwrap();
    assert_eq!(block.count, img.stmt_count());

    drop(pool);
    drop(fresh_pool);
    drop(img);
    // 关闭映像后释放映射，允许外部更新器整目录替换三件套。
    assert!(std::fs::remove_dir_all(&dir).is_ok());
}

#[test]
fn aligned_code_view_borrows_private_snapshot_without_copy() {
    let (dir, erbc, meta, idx) = copy_fixture("aligned-code");
    let mut bytes = None;
    for pad in 0..16usize {
        let mut b = CodeBuilder::new();
        b.emit(0, 0, 0, 0, 1);
        b.string(&"P".repeat(pad));
        b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
        let encoded = b.build(0).unwrap().encode().unwrap();
        let h = container::parse(&encoded).unwrap();
        let (code_start, _) = h
            .section_range(container::SECTION_CODE, encoded.len())
            .unwrap();
        if cfg!(target_endian = "little")
            && (code_start + 4) % std::mem::align_of::<Inst>() == 0
        {
            bytes = Some(encoded);
            break;
        }
    }
    let bytes = bytes.expect("调整段 0 串长应可得到 4 字节对齐的段 5 记录区");
    std::fs::write(&erbc, bytes).unwrap();
    let mut sidecar = Vec::new();
    sidecar.extend_from_slice(b"ERSTMT01");
    sidecar.extend_from_slice(&1u32.to_le_bytes());
    sidecar.extend_from_slice(&0u32.to_le_bytes());
    sidecar.extend_from_slice(&0u32.to_le_bytes());
    std::fs::write(&idx, sidecar).unwrap();
    let img = ProgramImage::open(&erbc, &meta, &idx, &LoadOptions::default()).unwrap();
    let raw = img.raw_bytes();
    let code = img.code();
    assert_eq!(code, &[Inst::new(0, 0, 0, 0)]);
    #[cfg(target_endian = "little")]
    {
        let base = raw.as_ptr() as usize;
        let code_ptr = code.as_ptr() as usize;
        assert_eq!(code_ptr % std::mem::align_of::<Inst>(), 0, "零拷贝 Inst 视图必须对齐");
        assert!(
            code_ptr >= base
                && code_ptr + code.len() * std::mem::size_of::<Inst>() <= base + raw.len(),
            "对齐段 5 指令应零拷贝借用同一份私有快照"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn truncated_container_before_open_returns_load_error_without_panicking() {
    let (dir, erbc, meta, idx) = copy_fixture("truncate-before-open");
    let mut bytes = std::fs::read(&erbc).unwrap();
    bytes.truncate(bytes.len() / 2);
    std::fs::write(&erbc, &bytes).unwrap();
    let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ProgramImage::open(&erbc, &meta, &idx, &LoadOptions::default())
    }))
    .expect("截断容器必须以 Err 返回，不得 panic/缺页");
    let err = match opened {
        Ok(_) => panic!("半份容器不可成功打开"),
        Err(e) => e,
    };
    assert!(
        matches!(
            err,
            LoadError::Format(_)
                | LoadError::Truncated { .. }
                | LoadError::Io(_)
                | LoadError::StmtIdx(_)
                | LoadError::Meta(_)
        ),
        "应为装载层 LoadError: {err:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
