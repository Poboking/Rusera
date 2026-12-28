//! 第二轮 P2 回归：宿主事件代理对、PNG 位深闸、内存账本溢出/票据幂等/未知堆口径、
//! 确定性集合序、取消注册表锁外回调。

use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use rusera_vm_host::host_logic::{
    decode_png_rgba, encode_png_demote, AsyncCancelRegistry, CancellationToken, HostEventCodec,
    ByteLimit, HeapLimit, MemoryBudget, MemoryGovernor, MemoryLedger, RuntimeAux,
};
use rusera_vm_host::graphics_buffer::{GraphicsBuffer, DEFAULT_BACK_COLOR};

#[test]
fn host_event_decodes_json_surrogate_pair_into_one_scalar() {
    let line = r#"{"v":1,"seq":7,"t":5,"type":"msg","payload":{"s":"\uD83D\uDE00","lone":"\uD83D","low":"\uDE00"}}"#;
    let ev = HostEventCodec::decode(line).expect("valid v1 event");
    assert_eq!(ev.payload[0], ("s".to_string(), "😀".to_string()));
    assert_eq!(ev.payload[1], ("lone".to_string(), "\u{FFFD}".to_string()));
    assert_eq!(ev.payload[2], ("low".to_string(), "\u{FFFD}".to_string()));
    // 编码后再解回仍是同一标量。
    let back = HostEventCodec::encode(&ev).unwrap();
    assert_eq!(HostEventCodec::decode(&back).unwrap(), ev);
}

fn make_png(depth: png::BitDepth, color: png::ColorType, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, 1, 1);
        enc.set_color(color);
        enc.set_depth(depth);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(data).unwrap();
    }
    out
}

#[test]
fn decode_png_rgba_rejects_sixteen_bit_and_accepts_eight_bit() {
    let png16 = make_png(png::BitDepth::Sixteen, png::ColorType::Rgba, &[0u8; 8]);
    assert!(decode_png_rgba(&png16).is_none(), "16-bit must not be sliced as 8-bit");
    let png8 = make_png(png::BitDepth::Eight, png::ColorType::Rgba, &[10, 20, 30, 255]);
    let (w, h, px) = decode_png_rgba(&png8).expect("8-bit RGBA decodes");
    assert_eq!((w, h), (1, 1));
    assert_eq!(px, vec![0xFF0A_141E]);
    let rgb8 = make_png(png::BitDepth::Eight, png::ColorType::Rgb, &[1, 2, 3]);
    assert_eq!(decode_png_rgba(&rgb8).unwrap().2, vec![0xFF01_0203]);
    // 既有降级编码路径产出可解码的 8-bit PNG。
    let mut buf = GraphicsBuffer::new(1);
    buf.create(2, 2);
    buf.clear(DEFAULT_BACK_COLOR);
    let demoted = encode_png_demote(&buf).expect("demote png");
    assert!(decode_png_rgba(&demoted).is_some());
}

#[test]
fn budget_limits_saturate_on_unknown_heap_and_treat_zero_as_unset() {
    let lim = MemoryBudget::caps_for(i64::MAX, 0).to_limits();
    assert_eq!(lim.evictable_total(), ByteLimit::Unlimited, "unknown heap keeps unlimited, not wrap");
    assert_eq!(lim.total_cap(), ByteLimit::Unlimited);
    assert_eq!(lim.scratch, ByteLimit::Unlimited, "unknown heap → scratch unlimited/unset");
    // limits_of 与 caps_for 的未知判据一致：i64::MAX 不再被当成真实堆上限。
    let lim2 = MemoryBudget::limits_of(i64::MAX, i64::MAX, 0, 0, Default::default(), i64::MAX);
    assert_eq!(lim2.scratch, ByteLimit::Unlimited);
    assert_eq!(lim2.reserve, ByteLimit::Bytes(0));
    assert_eq!(lim2.pixels, ByteLimit::Unlimited);
    // 显式零容量与旧 int 适配（0→Unlimited）已分流。
    assert_eq!(HeapLimit::from_reported(0), HeapLimit::Unknown);
    assert_eq!(ByteLimit::from(0), ByteLimit::Unlimited);
    // 账本把 cap=0 当「未设上限，只记占用」，不再拒绝所有非零申请。
    let mut ledger = MemoryLedger::new();
    ledger.enabled = true;
    let g = ledger.request(128, 0).expect("cap=0 is unlimited, not deny-all");
    assert_eq!(ledger.in_flight_bytes(), 128);
    ledger.release(g);
    assert_eq!(ledger.in_flight_bytes(), 0);
}

#[test]
fn cloned_grant_settles_idempotently_across_all_copies() {
    let mut ledger = MemoryLedger::new();
    ledger.enabled = true;
    let g = ledger.request(64, 1024).unwrap();
    let copy = g.clone();
    ledger.release(g);
    assert_eq!(ledger.in_flight_bytes(), 0);
    ledger.release(copy.clone());
    ledger.transfer(copy, 4096);
    assert_eq!(ledger.in_flight_bytes(), 0, "clone must share settled state");
    assert_eq!(ledger.transferred_count(), 0, "already settled grant cannot transfer again");
}

struct ReentrantToken {
    registry: Mutex<Option<Weak<AsyncCancelRegistry>>>,
    cancelled: std::sync::atomic::AtomicBool,
}

impl rusera_vm_host::host_logic::CancellationToken for ReentrantToken {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn reason(&self) -> Option<String> {
        None
    }
    fn cancel(&self, _reason: String) {
        if self.cancelled.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // 监听器语义：回调期间重入注册表（旧实现持锁调用 cancel → 自死锁）。
        if let Some(reg) = self.registry.lock().unwrap().as_ref().and_then(Weak::upgrade) {
            let _ = reg.active_token();
            let _ = reg.cancel_active("nested");
        }
    }
    fn throw_if_cancelled(&self) -> Result<(), rusera_vm_host::host_logic::AsyncCancelled> {
        Ok(())
    }
}

#[test]
fn cancel_active_fires_token_outside_registry_lock() {
    let reg = Arc::new(AsyncCancelRegistry::new());
    let token = Arc::new(ReentrantToken {
        registry: Mutex::new(Some(Arc::downgrade(&reg))),
        cancelled: std::sync::atomic::AtomicBool::new(false),
    });
    let guard = reg.register(token.clone());
    let (tx, rx) = mpsc::channel();
    let reg2 = reg.clone();
    std::thread::spawn(move || {
        let _ = tx.send(reg2.cancel_active("stop"));
    });
    let fired = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("cancel_active must not deadlock reentrant listener");
    assert!(fired);
    assert!(token.is_cancelled());
    drop(guard);
    assert!(reg.active_token().is_none());
}

#[test]
fn governor_and_aux_iterate_deterministically() {
    let mut gov = MemoryGovernor::new();
    for (name, gid) in [("b", 9), ("a", 2), ("c", 5)] {
        gov.note_decode_in_flight(name, true);
        gov.note_guarded_gid(gid, true);
    }
    assert_eq!(gov.decode_in_flight_resources(), vec!["a", "b", "c"]);
    assert_eq!(gov.guarded_gids(), vec![2, 5, 9]);

    let mut aux = RuntimeAux::new();
    aux.slot::<u32>("zeta", || 1).unwrap();
    aux.slot::<u32>("alpha", || 2).unwrap();
    aux.slot::<u32>("mid", || 3).unwrap();
    let names: Vec<&str> = aux.slot_names().collect();
    assert_eq!(names, vec!["alpha", "mid", "zeta"]);
}
