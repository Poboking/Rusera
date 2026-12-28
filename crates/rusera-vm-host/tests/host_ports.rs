//! W25-L4 移植冒烟：core/host 纯逻辑工具族（HostEvent / ButtonString / SoundResourcePaths / ConsoleOptions）。
//! 一个文件表驱动批量覆盖；锚见各模块头。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusera_vm_host::host_logic::{
    admit, estimate_peak, is_color_block_label, is_generous, palette_swatch_mask,
    prefer_same_origin, reserve_bytes, spendable_bytes, split_button, BeginAfterPreflight,
    BeginError, BusyIndicator, DemoteAdmission, HostEvent, HostEventCodec, HostEventRing,
    OptionOrigin, SoundFs, SoundResourcePaths, SwatchOption,
};
use rusera_vm_host::HostBundle;

// ── HostEvent 编解码 + 有界环 ────────────────────────────────────────

#[test]
fn host_event_codec_roundtrip_and_ring() {
    let ev = HostEvent {
        seq: 7,
        at_ms: 1234,
        ty: "print".into(),
        payload: vec![("text".into(), "a\"b\\n中文".into()), ("n".into(), "2".into())],
    };
    let line = HostEventCodec::encode(&ev).unwrap();
    let back = HostEventCodec::decode(&line).unwrap();
    assert_eq!(back, ev);

    // schema 版本不符拒绝。
    let bad = line.replace("\"v\":1", "\"v\":2");
    assert!(HostEventCodec::decode(&bad).is_err());
    // 缺 type 拒绝。
    assert!(HostEventCodec::decode(r#"{"v":1,"seq":1,"t":0,"payload":{}}"#).is_err());

    let mut ring = HostEventRing::new(2);
    ring.emit(1, "a", vec![]).unwrap();
    ring.emit(2, "b", vec![]).unwrap();
    ring.emit(3, "c", vec![]).unwrap(); // 超容丢最旧
    assert_eq!(ring.emitted(), 3);
    assert_eq!(ring.dropped(), 1);
    assert_eq!(
        ring.snapshot().iter().map(|e| e.ty.as_str()).collect::<Vec<_>>(),
        vec!["b", "c"]
    );
    assert_eq!(ring.tail(1).iter().map(|e| e.ty.as_str()).collect::<Vec<_>>(), vec!["c"]);
    ring.clear();
    assert_eq!(ring.snapshot().len(), 0);
    assert_eq!(ring.dropped(), 3); // clear 把现存 2 条计入 dropped
}

// ── ButtonString 自动切分 ───────────────────────────────────────────

#[test]
fn button_string_split_table() {
    // (输入, 期望段数, 每段 (can_select, input) 摘要)
    let cases: &[(&str, usize, Vec<(bool, i64)>)] = &[
        ("普通文本无括号", 1, vec![(false, 0)]),
        ("[123]", 1, vec![(true, 123)]), // 单个 [n]：整行可点
        ("[1] [2]", 2, vec![(true, 1), (true, 2)]),
        ("[1] 文本 [2]", 2, vec![(true, 1), (true, 2)]),
        ("[abc]", 1, vec![(false, 0)]), // 非数字：整串不可选
        ("[0x12]", 1, vec![(true, 18)]),
        ("[0x-5]", 1, vec![(false, 0)]),
        ("[0b-1]", 1, vec![(false, 0)]),
        ("[0x+5]", 1, vec![(true, 5)]),
        ("[1e+2]", 1, vec![(false, 0)]),
        ("[1e-2]", 1, vec![(false, 0)]),
        ("[1e2]", 1, vec![(true, 100)]),
        ("[0b101]", 1, vec![(true, 5)]),
        ("[-5]", 1, vec![(true, -5)]),
        ("[[1]]", 1, vec![(false, 0)]), // 嵌套括号 → lex 失败 → 一条不可选
    ];
    for (input, n, summary) in cases {
        let pieces = split_button(input);
        assert_eq!(pieces.len(), *n, "input={input}");
        let rejoined: String = pieces.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(&rejoined, input, "切分必须覆盖原串: {input}");
        let got: Vec<(bool, i64)> = pieces.iter().map(|p| (p.can_select, p.input)).collect();
        assert_eq!(&got, summary, "input={input}");
    }
}

// ── SoundResourcePaths 内存文件系统 ─────────────────────────────────

struct MemFs {
    files: HashSet<String>,
    dirs: HashMap<String, Vec<String>>,
}

impl MemFs {
    fn new() -> Self {
        Self { files: HashSet::new(), dirs: HashMap::new() }
    }
    fn add_file(&mut self, path: &str) {
        self.files.insert(norm(path));
    }
    fn add_dir(&mut self, dir: &str, entries: &[&str]) {
        self.dirs.insert(norm(dir), entries.iter().map(|s| s.to_string()).collect());
    }
}

fn norm(p: &str) -> String {
    p.replace('\\', "/")
}

impl SoundFs for MemFs {
    fn is_file(&self, path: &Path) -> bool {
        self.files.contains(&norm(&path.to_string_lossy()))
    }
    fn exists(&self, path: &Path) -> bool {
        let k = norm(&path.to_string_lossy());
        self.files.contains(&k) || self.dirs.contains_key(&k)
    }
    fn list(&self, dir: &Path) -> Vec<String> {
        self.dirs.get(&norm(&dir.to_string_lossy())).cloned().unwrap_or_default()
    }
}

#[test]
fn sound_paths_resolve_table() {
    let mut fs = MemFs::new();
    fs.add_dir("game/sound", &["BGM.ogg", "Title.wav"]);
    fs.add_file("game/sound/BGM.ogg");
    fs.add_file("game/sound/Title.wav");

    // 精确命中。
    assert_eq!(
        SoundResourcePaths::resolve_in_game_root("game", "BGM.ogg", &fs).as_deref(),
        Some("game/sound/BGM.ogg")
    );
    // 大小写不敏感回落。
    assert_eq!(
        SoundResourcePaths::resolve_in_game_root("game", "bgm.ogg", &fs).as_deref(),
        Some("game/sound/BGM.ogg")
    );
    // Win32 尾随点/空格归一。
    assert_eq!(
        SoundResourcePaths::resolve("game/sound", "Title.wav.", &fs).as_deref(),
        Some("game/sound/Title.wav")
    );
    // 越界 / 绝对路径 / 盘符数据流拒绝。
    assert!(SoundResourcePaths::resolve("game/sound", "../../etc/passwd", &fs).is_none());
    assert!(SoundResourcePaths::resolve("game/sound", "/etc/passwd", &fs).is_none());
    assert!(SoundResourcePaths::resolve("game/sound", "C:foo.wav", &fs).is_none());
    // 不存在返回 None（不吞错、不伪造）。
    assert!(SoundResourcePaths::resolve_in_game_root("game", "missing.ogg", &fs).is_none());
}

#[test]
fn sound_paths_host_bundle_wiring() {
    let dir = std::env::temp_dir().join(format!(
        "w25l4-sound-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join("sound")).unwrap();
    std::fs::write(dir.join("sound/Title.ogg"), b"fake-ogg").unwrap();
    let mut host = HostBundle::new();
    host.set_sound_asset_root(dir.clone());
    assert!(host.resolve_sound_path("title.ogg").is_some());
    assert!(host.resolve_sound_path("nope.ogg").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ── ConsoleOptions 纯判据 ───────────────────────────────────────────

#[test]
fn console_options_swatch_and_prefer() {
    assert!(is_color_block_label("■●"));
    assert!(is_color_block_label("■ \u{200B}●")); // 空白/零宽可忽略
    assert!(!is_color_block_label("■x")); // 混入普通字符
    assert!(!is_color_block_label("普通标题"));

    let mut opts: Vec<SwatchOption> = Vec::new();
    for _ in 0..8 {
        opts.push(SwatchOption { line_serial: 1, is_swatch: true });
    }
    for _ in 0..7 {
        opts.push(SwatchOption { line_serial: 2, is_swatch: true });
    }
    opts.push(SwatchOption { line_serial: 3, is_swatch: true });
    opts.push(SwatchOption { line_serial: 3, is_swatch: false });
    opts.push(SwatchOption { line_serial: 3, is_swatch: true });
    let mask = palette_swatch_mask(&opts, 8);
    assert_eq!(mask.len(), 18);
    assert!(mask[0..8].iter().all(|&m| m)); // 同线连续 8 枚 → 标记
    assert!(mask[8..15].iter().all(|&m| !m)); // 不足 8 → 不标记
    assert!(!mask[15] && !mask[16] && !mask[17]); // 被打断的短游程不标记

    // 来源优先级：Explicit/Html(2) > AutoText(1)。
    assert!(prefer_same_origin(
        OptionOrigin::AutoText, true, OptionOrigin::Explicit, false
    ));
    // 同级：候选标签非空则胜。
    assert!(prefer_same_origin(
        OptionOrigin::Explicit, true, OptionOrigin::Explicit, false
    ));
    // 同级且候选标签也空：不替换。
    assert!(!prefer_same_origin(
        OptionOrigin::Explicit, true, OptionOrigin::Explicit, true
    ));
}

// ── BusyIndicator + BeginAfterPreflight ────────────────────────────

#[test]
fn busy_indicator_and_preflight_state_machine() {
    // 检查点形态：无起点戳原样返回。
    let cp = BusyIndicator::checkpoint(1200);
    assert_eq!(cp.elapsed_at(999_999), 1200);
    // 运行中形态：按注入单调时钟推进（纳秒→毫秒，下限 0）。
    let run = BusyIndicator::started_now(1_000_000_000);
    assert_eq!(run.elapsed_at(1_002_500_000), 2); // 2.5ms 截断为 2
    assert_eq!(run.elapsed_at(999_000_000), 0); // 时钟回退夹到 0
    let run_zero = BusyIndicator::started_now(0);
    assert_eq!(run_zero.elapsed_at(1_500_000), 1, "monotonic start 0 is a real start, not checkpoint");

    // 预检闸：拒绝后 begin 恒 None 且不调 start。
    let called = std::cell::Cell::new(0u32);
    let mut gate = BeginAfterPreflight::new(|| {
        called.set(called.get() + 1);
        42u32
    });
    gate.reject();
    assert!(gate.is_rejected());
    assert_eq!(gate.begin().unwrap_err(), BeginError::Rejected);
    assert_eq!(called.get(), 0);
    // 放行路径：首次起任务，重复 begin 幂等返回同一实例。
    let mut gate2 = BeginAfterPreflight::new(|| {
        called.set(called.get() + 1);
        7u32
    });
    assert_eq!(*gate2.begin().unwrap(), 7);
    assert_eq!(*gate2.begin().unwrap(), 7);
    assert_eq!(called.get(), 1);
    assert!(gate2.is_begun());
    // 启动闭包异常展开后 start 已耗尽：与「闸拒绝」区分，不再同为 None。
    let mut gate3 = BeginAfterPreflight::new(|| -> u32 { panic!("starter failed") });
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = gate3.begin();
    }));
    assert_eq!(gate3.begin().unwrap_err(), BeginError::StartUnavailable);
}

// ── 内存准入纯公式（HeapReserve / DemoteAdmission / MemoryTier / DecodeGate） ──

#[test]
fn memory_admission_pure_formulas() {
    const MIB: i64 = 1024 * 1024;
    // reserve_bytes：未知/0 → 24MiB；256 挡 max/16=16 夹到 24；512→32；1024→64 上限。
    assert_eq!(reserve_bytes(0), 24 * MIB as u64);
    assert_eq!(reserve_bytes(256 * MIB), 24 * MIB as u64);
    assert_eq!(reserve_bytes(512 * MIB), 32 * MIB as u64);
    assert_eq!(reserve_bytes(1024 * MIB), 64 * MIB as u64);
    // admit 闭区间边界（正好等于保留线放行）。
    assert!(admit(100 * MIB, 512 * MIB, 60 * MIB)); // 100-60=40 >= 32
    assert!(!admit(100 * MIB, 512 * MIB, 70 * MIB)); // 30 < 32
    assert!(admit(92 * MIB, 512 * MIB, 60 * MIB)); // 92-60=32 恰好
    // spendable：线上方只花超出段；线内只花剩余 1/4。
    assert_eq!(spendable_bytes(100 * MIB, 512 * MIB), 68 * MIB);
    assert_eq!(spendable_bytes(20 * MIB, 512 * MIB), 5 * MIB);
    assert_eq!(spendable_bytes(0, 512 * MIB), 0);
    // DemoteAdmission：工作集扣不掉 → 0；够则 (额度-工作集)/3。
    let d = DemoteAdmission::from_spendable(100 * MIB);
    assert_eq!(
        d.max_encoded_bytes(32768),
        Some(((100 * MIB) - (16384 + 32768 + 57)) / 3)
    );
    assert_eq!(DemoteAdmission::from_spendable(1000).max_encoded_bytes(32768), None);
    assert_eq!(DemoteAdmission::from_spendable(0).max_encoded_bytes(32768), None);
    assert!(DemoteAdmission::unlimited().max_encoded_bytes(32768).is_some());
    // MemoryTier：API 与堆线两条件缺一不可。
    assert!(is_generous(26, 512 * MIB));
    assert!(!is_generous(25, 512 * MIB));
    assert!(!is_generous(26, 256 * MIB));
    assert!(!is_generous(0, 512 * MIB));
    // estimate_peak：4*w*h*K 向上取整；copies<1 钳 1；非正尺寸 0。
    assert_eq!(estimate_peak(100, 100, 2.0), 80000);
    assert_eq!(estimate_peak(100, 100, 0.5), 40000);
    assert_eq!(estimate_peak(1, 1, 1.1), 5); // 4.4 向上取整 5
    assert_eq!(estimate_peak(0, 10, 2.0), 0);
}
