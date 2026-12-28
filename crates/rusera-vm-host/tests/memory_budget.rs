//! W25-L4 批次 A 定向 smoke：MemoryBudget 纯公式 + MemoryLedger/DecodeGate 票据协议 +
//! MemoryGovernor 三源 + MemorySnapshotLog 滚动账。移植自 core/host/{MemoryBudget,MemoryGovernor,
//! MemorySnapshot,DecodeGate}.kt。精炼 3 例，不做全量门闸。

use rusera_vm_host::host_logic::{
    ByteLimit, Caps, HeapLimit, ImageLoadFailure, MemoryBudget, MemoryGovernor, MemoryLedger,
    MemorySnapshot, MemorySnapshotLog, Pressure, Reading,
};

const MIB: i64 = 1024 * 1024;

#[test]
fn budget_pure_formulas_and_caps() {
    // 堆上限不可知：像素/native 住所 = MAX（档不生效），派生项 0。
    let unknown = MemoryBudget::caps_for(HeapLimit::Unknown, 0);
    assert_eq!(unknown.pixels_bytes, ByteLimit::Unlimited);
    assert_eq!(unknown.native_pixels_bytes, ByteLimit::Unlimited);
    assert_eq!(unknown.scratch_bytes, ByteLimit::Unlimited);
    assert_eq!(unknown.reserve_bytes, ByteLimit::Bytes(0));

    // 1 GiB：像素/临时 = 256 MiB，native 住所封顶 384 MiB，sdk=0 保守 native 缓存 192 MiB，
    // 保留线 max/16 夹到 64 MiB。
    let caps = MemoryBudget::caps_for(HeapLimit::Known((1024 * MIB) as u64), 0);
    assert_eq!(caps.pixels_bytes, ByteLimit::Bytes(256 * MIB));
    assert_eq!(caps.scratch_bytes, ByteLimit::Bytes(256 * MIB));
    assert_eq!(caps.native_pixels_bytes, ByteLimit::Bytes(384 * MIB));
    assert_eq!(caps.native_cache_bytes, ByteLimit::Bytes(192 * MIB));
    assert_eq!(caps.reserve_bytes, ByteLimit::Bytes(64 * MIB));

    // 压力归一：缺读数 0；heap 400/500=0.80 正常，0.90 tight，0.95 critical。
    assert_eq!(MemoryBudget::index_of(&Reading::default()), 0.0);
    let r = Reading {
        heap_used: HeapLimit::Known(400),
        heap_max: HeapLimit::Known(500),
        ..Reading::default()
    };
    assert!((MemoryBudget::index_of(&r) - 0.8).abs() < 1e-9);
    assert_eq!(MemoryBudget::pressure_of(0.80), Pressure::Normal);
    assert_eq!(MemoryBudget::pressure_of(0.90), Pressure::Tight);
    assert_eq!(MemoryBudget::pressure_of(0.95), Pressure::Critical);

    // native 缩比只吃 PSS：不可用恒满档，0.95→250，0.90→400，0.85→600，其余 1000。
    assert_eq!(MemoryBudget::native_scale_for(-1.0), 1000);
    assert_eq!(MemoryBudget::native_scale_for(0.95), 250);
    assert_eq!(MemoryBudget::native_scale_for(0.90), 400);
    assert_eq!(MemoryBudget::native_scale_for(0.85), 600);
    assert_eq!(MemoryBudget::native_scale_for(0.50), 1000);

    // 堆已满：可花 0。
    assert_eq!(MemoryBudget::spendable_bytes(512 * MIB, 512 * MIB), 0);
    assert_eq!(MemoryBudget::spendable_bytes(0, 512 * MIB), 480 * MIB);
    assert_eq!(MemoryBudget::spendable_bytes(-1, 512 * MIB), 0);

    // limits_of 未设 heap 时派生两项为 0。
    let limits = MemoryBudget::limits_of(
        HeapLimit::Unknown,
        ByteLimit::Bytes(100),
        ByteLimit::Bytes(0),
        ByteLimit::Bytes(0),
        Default::default(),
        ByteLimit::Bytes(0),
    );
    assert_eq!(limits.scratch, ByteLimit::Unlimited);
    assert_eq!(limits.reserve, ByteLimit::Bytes(0));
    assert_eq!(limits.evictable_total(), ByteLimit::Bytes(100));
    assert_eq!(limits.total_cap(), ByteLimit::Unlimited);

    // native 总数：任一 MAX ⇒ MAX。
    let max_caps = Caps {
        pixels_bytes: ByteLimit::Bytes(1),
        code_cache_bytes: ByteLimit::Bytes(0),
        native_cache_bytes: ByteLimit::Unlimited,
        scratch_bytes: ByteLimit::Bytes(0),
        reserve_bytes: ByteLimit::Bytes(0),
        native_pixels_bytes: ByteLimit::Bytes(1),
    };
    assert_eq!(MemoryBudget::native_total_bytes(&max_caps), ByteLimit::Unlimited);
}

#[test]
fn ledger_gate_governor_protocol() {
    // 未武装：cap=0 也必发票据（只记账不拒），release 幂等。
    let mut ledger = MemoryLedger::new();
    let grant = ledger.request(100, 0).expect("disabled 必发");
    assert_eq!(ledger.in_flight_bytes(), 100);
    ledger.release(grant.clone());
    assert_eq!(ledger.in_flight_bytes(), 0);
    ledger.release(grant); // 重复归还不改账
    assert_eq!(ledger.in_flight_bytes(), 0);

    // 武装后超 cap 拒单；credit_shed 先抵在飞；transfer 出账并入 EVICTABLE。
    let mut ledger = MemoryLedger::new();
    ledger.enabled = true;
    let g1 = ledger.request(60, 100).unwrap();
    assert!(ledger.request(50, 100).is_none());
    assert_eq!(ledger.denial_count(), 1);
    ledger.credit_shed(30); // 60-30=30
    assert_eq!(ledger.in_flight_bytes(), 30);
    assert_eq!(ledger.shed_credit_bytes(), 0);
    let g2 = ledger.request(50, 100).unwrap(); // 30+50=80
    ledger.transfer(g2, 50); // 出 50 → 30，evictable +50
    assert_eq!(ledger.in_flight_bytes(), 30);
    assert_eq!(ledger.evictable_bytes(), 50);
    assert_eq!(ledger.transferred_count(), 1);
    ledger.release(g1); // 30-60 钳 0
    assert_eq!(ledger.in_flight_bytes(), 0);

    // shed 超额部分进一次性余量，放款时按短缺口核销。
    let mut ledger = MemoryLedger::new();
    ledger.enabled = true;
    let _g = ledger.request(60, 100).unwrap();
    ledger.credit_shed(100); // 抵 60，余 40 shedCredit
    assert_eq!(ledger.shed_credit_bytes(), 40);
    let g = ledger.request(120, 100).unwrap(); // 有效上限 140
    assert_eq!(ledger.in_flight_bytes(), 120);
    assert_eq!(ledger.shed_credit_bytes(), 20); // 短缺口 20 被核销
    ledger.release(g);

    // acquire/settle 的票据协议已收敛为 cfg(test) 单元段，断言迁至
    // src/host_logic/decode_gate.rs::tests；集成侧继续验证生产 MemoryLedger 账实。

    // Governor：shed 钩子、三源观测、语句块 cap 回落、降级拒单诊断。
    let mut gov = MemoryGovernor::new();
    gov.note_guarded_gid(7, true);
    assert!(gov.is_guarded(7));
    assert_eq!(gov.guarded_gids(), vec![7]);
    gov.note_decode_in_flight("a.png", true);
    assert_eq!(gov.decode_in_flight_resources(), vec!["a.png".to_string()]);
    gov.note_decode_in_flight("a.png", false);
    assert!(gov.decode_in_flight_resources().is_empty());
    gov.note_deferred_recycle_delta(100);
    assert_eq!(gov.pinned_source_bytes(), 100);
    assert_eq!(gov.statement_block_cap_bytes(1024 * MIB), 256 * MIB); // code=0 回落 scratch
    gov.note_demote_refusal(ImageLoadFailure::new("SCRATCH_QUOTA", "b.png", 1, 1, 0));
    assert_eq!(gov.demote_refusal_count(), 1);
    assert!(gov.last_demote_refusal().is_some());
    assert!(gov.describe(1024 * MIB).contains("caps["));
}

#[test]
fn snapshot_format_and_ring_log() {
    let mut snap = MemorySnapshot::new("boot", 100);
    let line = snap.format();
    assert!(line.starts_with("snap t=100ms phase=boot"));
    assert!(line.contains("heap=?/?MiB"));
    assert!(line.contains("pss=?"));

    snap.heap_used = 480 * MIB;
    snap.heap_max = 512 * MIB;
    snap.pss_total = 690 * MIB;
    snap.pss_calibrated = true;
    let line = snap.format();
    assert!(line.contains("heap=480/512MiB"));
    assert!(line.contains("pss=690MiB"));
    assert!(!line.contains("uncal"));

    let mut log = MemorySnapshotLog::new(2, 1000);
    let a = MemorySnapshot::new("a", 0);
    assert!(log.maybe_append(0, &a, false).is_some());
    assert!(log.maybe_append(500, &a, false).is_none()); // 同线且在间隔内节流
    assert!(log.maybe_append(500, &a, true).is_some()); // force 无视去重
    let b = MemorySnapshot::new("b", 600);
    assert!(log.maybe_append(600, &b, false).is_some()); // 异线不节流
    assert_eq!(log.size(), 2); // 环形表上限 2，最旧被挤出
    assert_eq!(log.lines().len(), 2);
}

#[test]
fn snapshot_borrowed_api_rolls_without_clone_and_keeps_owned_adapter() {
    let a = MemorySnapshot::new("a", 0);
    let b = MemorySnapshot::new("b", 1);
    let c = MemorySnapshot::new("c", 2);
    let d = MemorySnapshot::new("d", 3);
    let mut log = MemorySnapshotLog::new(2, 1000);
    {
        let rows = log.maybe_append_ref(0, &a, false).expect("first append");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("phase=a"));
    }
    assert!(log.maybe_append_ref(500, &a, false).is_none());
    assert_eq!(log.snapshot_ref().len(), 1);
    let _ = log.maybe_append_ref(600, &b, false).expect("different line");
    let rows = log.maybe_append_ref(700, &c, false).expect("roll ring");
    assert_eq!(rows.len(), 2);
    assert!(rows[0].contains("phase=b"));
    assert!(rows[1].contains("phase=c"));
    drop(rows);
    let owned = log.maybe_append(800, &d, false).expect("owned adapter appends new line");
    assert_eq!(owned.len(), 2);
    assert!(owned[0].contains("phase=c"));
    assert!(owned[1].contains("phase=d"));
    assert_eq!(log.snapshot_ref().len(), 2);
}

#[test]
fn heap_limit_unknown_zero_boundary_and_saturation_are_distinct() {
    assert_eq!(HeapLimit::from(0), HeapLimit::Unknown);
    assert_eq!(HeapLimit::from(-1), HeapLimit::Unknown);
    assert_eq!(HeapLimit::from(i64::MAX), HeapLimit::Unknown);
    assert_eq!(HeapLimit::from(1), HeapLimit::Known(1));
    assert_eq!(HeapLimit::known(0), HeapLimit::Known(0));
    assert!(HeapLimit::Unknown.is_unknown());
    assert!(!HeapLimit::Known(0).is_unknown());

    // 旧非正/MAX 读数只经入口适配成 Unknown，与新显式零容量分流。
    let legacy_unknown = MemoryBudget::caps_for(i64::MAX, 0);
    assert_eq!(legacy_unknown.pixels_bytes, ByteLimit::Unlimited);
    let known_zero = MemoryBudget::caps_for(HeapLimit::Known(0), 0);
    assert_eq!(known_zero.pixels_bytes, ByteLimit::Bytes(0));
    assert_eq!(known_zero.scratch_bytes, ByteLimit::Bytes(0));
    assert_eq!(known_zero.native_pixels_bytes, ByteLimit::Bytes(0));
    assert_eq!(known_zero.reserve_bytes, ByteLimit::Bytes(24 * MIB));

    // u64 大堆读数不得回绕到负数；单字段 i64 封顶，派生档按公式夹紧。
    let huge = MemoryBudget::caps_for(HeapLimit::Known(u64::MAX), 0);
    let quarter = ByteLimit::Bytes((u64::MAX / 4) as i64);
    assert_eq!(huge.pixels_bytes, quarter);
    assert_eq!(huge.scratch_bytes, quarter);
    assert_eq!(huge.native_pixels_bytes, ByteLimit::Bytes(384 * MIB));
    assert_eq!(huge.reserve_bytes, ByteLimit::Bytes(64 * MIB));
    assert_eq!(
        MemoryBudget::native_total_bytes(&huge),
        ByteLimit::Bytes(192 * MIB + 384 * MIB)
    );

    // 已知 1GiB 的 limits 派生；显式有限 0 不再被当成 Unlimited。
    let known = MemoryBudget::limits_of(
        HeapLimit::Known((1024 * MIB) as u64),
        ByteLimit::Bytes(0),
        ByteLimit::Bytes(0),
        ByteLimit::Bytes(0),
        Default::default(),
        ByteLimit::Bytes(0),
    );
    assert_eq!(known.scratch, ByteLimit::Bytes(256 * MIB));
    assert_eq!(known.reserve, ByteLimit::Bytes(64 * MIB));
    assert_eq!(known.evictable_total(), ByteLimit::Bytes(0));
    assert_eq!(known.total_cap(), ByteLimit::Bytes(320 * MIB));

    // Reading：Unknown、Known(0)、Known(大数) 都是不同输入；比例用 u64 范围。
    assert_eq!(MemoryBudget::index_of(&Reading::default()), 0.0);
    let zero_used = Reading {
        heap_used: HeapLimit::Known(0),
        heap_max: HeapLimit::Known(500),
        ..Reading::default()
    };
    assert_eq!(MemoryBudget::index_of(&zero_used), 0.0);
    let huge_ratio = Reading {
        heap_used: HeapLimit::Known(u64::MAX - 1),
        heap_max: HeapLimit::Known(u64::MAX),
        ..Reading::default()
    };
    assert!((MemoryBudget::index_of(&huge_ratio) - 1.0).abs() < 1e-12);
    let pss = Reading {
        pss_bytes: HeapLimit::Known(800),
        process_ceiling_bytes: HeapLimit::Known(1000),
        pss_calibrated: true,
        ..Reading::default()
    };
    assert!((MemoryBudget::pss_fill_of(&pss) - 0.8).abs() < 1e-12);
    assert!(MemoryBudget::describe(&known, &pss, "-").contains("cap px0"));

    // 可花额度：Unknown/满堆 0；极大 Known 差额饱和到 i64::MAX。
    assert_eq!(
        MemoryBudget::spendable_bytes_typed(HeapLimit::Known(100), HeapLimit::Unknown),
        0
    );
    assert_eq!(
        MemoryBudget::spendable_bytes_typed(HeapLimit::Unknown, HeapLimit::Known(100)),
        0
    );
    assert_eq!(
        MemoryBudget::spendable_bytes_typed(
            HeapLimit::Known((512 * MIB) as u64),
            HeapLimit::Known((512 * MIB) as u64)
        ),
        0
    );
    assert_eq!(
        MemoryBudget::spendable_bytes_typed(
            HeapLimit::Known(0),
            HeapLimit::Known(u64::MAX)
        ),
        i64::MAX
    );

    // 武装账本：显式 Bytes(0) 拒绝正申请；Unlimited 仍只记账不拒。
    let mut ledger = MemoryLedger::new();
    ledger.enabled = true;
    assert!(ledger.request(1, ByteLimit::Bytes(0)).is_none());
    assert!(ledger.request(1, ByteLimit::Unlimited).is_some());
}

#[test]
fn heap_reserve_and_governor_typed_limits_keep_legacy_adapters() {
    use rusera_vm_host::host_logic::{admit, reserve_bytes, spendable_bytes};
    assert_eq!(reserve_bytes(HeapLimit::Unknown), 24 * MIB as u64);
    assert_eq!(reserve_bytes(HeapLimit::Known(0)), 24 * MIB as u64);
    assert_eq!(reserve_bytes(HeapLimit::Known((1024 * MIB) as u64)), 64 * MIB as u64);
    assert_eq!(reserve_bytes(HeapLimit::Known(u64::MAX)), 64 * MIB as u64);
    assert!(admit(24 * MIB + 100, HeapLimit::Unknown, 100));
    assert!(!admit(24 * MIB + 99, HeapLimit::Unknown, 100));
    assert!(!admit(i64::MIN, HeapLimit::Known(1024), 0));
    assert_eq!(
        spendable_bytes(20 * MIB, HeapLimit::Known((512 * MIB) as u64)),
        5 * MIB
    );

    let gov = MemoryGovernor::new();
    assert_eq!(gov.pixel_limit(HeapLimit::Unknown), ByteLimit::Unlimited);
    assert_eq!(gov.scratch_limit(HeapLimit::Unknown), ByteLimit::Unlimited);
    assert_eq!(gov.code_cache_limit(HeapLimit::Known(1024)), ByteLimit::Bytes(0));
    assert_eq!(
        gov.statement_block_limit(HeapLimit::Known((1024 * MIB) as u64)),
        ByteLimit::Bytes(256 * MIB)
    );
    // 旧数值访问器只做边界约定映射，不回流进内部判式。
    assert_eq!(gov.pixel_cap_bytes(HeapLimit::Unknown), i64::MAX);
    assert_eq!(gov.scratch_cap_bytes(HeapLimit::Unknown), 0);
    assert_eq!(
        gov.statement_block_cap_bytes(HeapLimit::Known((1024 * MIB) as u64)),
        256 * MIB
    );
}
