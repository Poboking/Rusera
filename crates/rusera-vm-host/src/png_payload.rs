//! W28-L1：`core/host/PngPayloadStore.kt` 的 host 侧 PNG 载荷缓存/存储。
//!
//! 语义锚（Kotlin 源 `core-vm/src/jvmMain/kotlin/com/rusera/port/core/host/PngPayloadStore.kt`）：
//! - 接口形状 `spill/spillAsync/awaitIdle` + `Payload.decode/readBytes/close`：`PngPayloadStore.kt:58-143`；
//! - mmap 实现 `MappedPngPayloadStore`（写临时文件 → 只读映射 → 有界存活集 + 后台车道）：`:159-456`；
//! - 满额/关门回落堆内闭包（正常分支，不抛）：`:202-244`；
//! - 出堆车道单线程 + 有界队列 32、哨兵 awaitIdle：`:362-427`；
//! - `sweepStale` 只删 `payload-<数字>.png`：`:268-280`；
//! - 统计 `stats()` 活跃/峰值/上界/满额回落：`:330-345`。
//!
//! Rust 落地口径（与 Kotlin 的差异如实登记）：
//! - Kotlin 用 `FileChannel.map` 把载荷搬出 Java 堆；Rust 侧本实现把 PNG 落盘到
//!   `<dir>/payload-<seq>.png`，`decode/read_bytes` 时按需读回（瞬时 Vec，不长期占堆），
//!   达到「长游玩不累积大对象」的同一目标。
//! - W28-L5 最终结论（mmap 可选构造不落地）：`memmap2 0.9.12` 虽在锁/离线缓存，但其
//!   `Mmap::map` 是 `unsafe fn`（memmap2-0.9.12/src/lib.rs:557），而本 crate
//!   `unsafe_code = "forbid"`（Cargo.toml `[lints.rust]`），host 层无法安全调用；且 Windows
//!   下映射句柄未释放时删除/替换会撞共享违例（Kotlin 侧 `MappedPngPayloadStore` 亦靠显式
//!   close/清理时序）。默认 `std::fs` 按需读回已避免长驻堆，故维持现状（现有测试守护）；
//!   若未来确需 mmap，应在独立允许 unsafe 的适配 crate 内实现并经 `PngPayload` trait 注入，
//!   不得破坏按需读回/`close` 删文件语义。
//! - 后台车道用 `std::sync::mpsc::sync_channel(32)` + 单 daemon 线程，等价 Kotlin
//!   `ThreadPoolExecutor(1,1, ArrayBlockingQueue(32), AbortPolicy)`；满即 `done(None)`。
//! - 无静态可变状态：序号/存活集/车道全部挂实例（AGENTS 铁律 4），每会话一份。

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::host_logic::graphics_buffer_ops::decode_png_rgba;

/// `PngPayloadStore` 在 `store.aux` 里的槽名（`PngPayloadStore.kt:146`）。
pub const PNG_PAYLOAD_SLOT: &str = "pngPayload";

/// `awaitIdle` 缺省上限（`PngPayloadStore.kt:19`，5 s 已是卡死判据）。
pub const DEFAULT_AWAIT_IDLE_MS: u64 = 5_000;

/// 活跃载荷上界（`PngPayloadStore.kt:435`，256 张；超出回落堆内闭包）。
pub const DEFAULT_MAX_LIVE_PAYLOADS: usize = 256;

/// 出堆车道队列上界（`PngPayloadStore.kt:438`，32 够吸收一次预算闸）。
pub const LANE_QUEUE_CAPACITY: usize = 32;

/// 出堆线程名（`PngPayloadStore.kt:441`）。
pub const LANE_THREAD_NAME: &str = "rusera-png-offload";

/// 一份已出堆的 PNG 载荷（`PngPayloadStore.Payload`，`:102-127`）。
pub trait PngPayload: Send {
    /// 解回 `0xAARRGGBB` 像素（Kotlin `Payload.decode(): IntArray?`）；已关闭/损坏返回 `None`。
    fn decode_argb(&self) -> Option<Vec<u32>>;
    /// 解回 `(width, height, ARGB pixels)`（host 图形池直接消费）。
    fn decode_rgba(&self) -> Option<(usize, usize, Vec<u32>)>;
    /// 一次性读出 PNG 字节（Kotlin `readBytes()`；渲染侧直解 native 位图用）。
    fn read_bytes(&self) -> Option<Vec<u8>>;
    /// 释放句柄 + 删文件（幂等）。
    fn close(&mut self);
}

/// 堆外 PNG 载荷存储端口（`PngPayloadStore`，`:58-143`）。
pub trait PngPayloadStore: Send + Sync {
    /// 同步出堆；失败（目录不可写/满额/关门）返回 `None`，调用方回落堆内闭包，不得抛。
    fn spill(&self, png: &[u8]) -> Option<Box<dyn PngPayload>>;

    /// 异步出堆：后台车道落地后回调；通道满/已关门/空字节 ⇒ 立即 `done(None)`。
    fn spill_async(&self, png: Vec<u8>, done: Box<dyn FnOnce(Option<Box<dyn PngPayload>>) + Send>);

    /// 等后台车道跑完已提交任务；`timeout_ms` 内跑完返回 `true`（缺省无队列恒 true）。
    fn await_idle(&self, timeout_ms: u64) -> bool;

    /// 清扫上次进程残留（只删 `payload-<数字>.png`；失败静默）。
    fn sweep_stale(&self);

    /// 读数快照（活跃/峰值/上界/满额回落次数）。
    fn stats(&self) -> PngPayloadStats;
}

/// [`PngPayloadStore::stats`] 读数（`PngPayloadStore.kt:336-345`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PngPayloadStats {
    pub live: usize,
    pub peak: usize,
    pub max_live: usize,
    pub rejected: u64,
}

/// 文件-backed 出堆存储（`MappedPngPayloadStore` 的 Rust 等价生产实现）。
pub struct FilePngPayloadStore {
    dir: PathBuf,
    max_live: usize,
    seq: AtomicU64,
    rejected: AtomicU64,
    peak: AtomicUsize,
    live: Arc<Mutex<HashSet<PathBuf>>>,
    closed: AtomicBool,
    lane: Mutex<Option<OffloadLane>>,
}

struct OffloadLane {
    tx: mpsc::SyncSender<LaneJob>,
    worker: Option<JoinHandle<()>>,
}

enum LaneJob {
    Spill {
        png: Vec<u8>,
        done: Box<dyn FnOnce(Option<Box<dyn PngPayload>>) + Send>,
    },
    Sentinel {
        ack: mpsc::Sender<()>,
    },
}

impl FilePngPayloadStore {
    /// 构造实例并启动后台车道（每会话一份；`dir` 通常是宿主 cacheDir 子目录）。
    pub fn new(dir: impl Into<PathBuf>, max_live: usize) -> Arc<Self> {
        let store = Arc::new(Self {
            dir: dir.into(),
            max_live: max_live.max(1),
            seq: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            peak: AtomicUsize::new(0),
            live: Arc::new(Mutex::new(HashSet::new())),
            closed: AtomicBool::new(false),
            lane: Mutex::new(None),
        });
        let (tx, rx) = mpsc::sync_channel(LANE_QUEUE_CAPACITY);
        let weak = Arc::downgrade(&store);
        let worker = thread::Builder::new()
            .name(LANE_THREAD_NAME.to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    match job {
                        LaneJob::Spill { png, done } => {
                            let payload = weak.upgrade().and_then(|s| s.spill(&png));
                            done(payload);
                        }
                        LaneJob::Sentinel { ack } => {
                            let _ = ack.send(());
                        }
                    }
                }
            })
            .ok();
        *store.lane.lock().expect("lane lock") = Some(OffloadLane { tx, worker });
        store
    }

    /// 收掉本实例全部载荷并停车道（宿主退出清场；幂等，`PngPayloadStore.kt:250-261`）。
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let lane = self.lane.lock().expect("lane lock").take();
        if let Some(lane) = lane {
            // 先 drop 发送端：worker 排空当前任务后退出；再 join，避免后台线程往已清空 live 塞载荷。
            drop(lane.tx);
            if let Some(worker) = lane.worker {
                // 回调运行在车道线程上：done 里调 close() 时不能 join 自己，放手让本线程
                // 在回调返回、通道排空后自然退出；当前调用照常完成 live 集与磁盘清理。
                if worker.thread().id() != thread::current().id() {
                    let _ = worker.join();
                }
            }
        }
        let remaining: Vec<PathBuf> = {
            let mut live = self.live.lock().expect("live lock");
            live.drain().collect()
        };
        for path in remaining {
            let _ = fs::remove_file(&path);
        }
    }

    fn admit(&self, payload: &mut FilePngPayload) -> bool {
        let mut live = self.live.lock().expect("live lock");
        if self.closed.load(Ordering::Acquire) || live.len() >= self.max_live {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            drop(live);
            payload.close_inner();
            false
        } else {
            live.insert(payload.path.clone());
            self.peak.fetch_max(live.len(), Ordering::Relaxed);
            true
        }
    }
}

impl PngPayloadStore for FilePngPayloadStore {
    fn spill(&self, png: &[u8]) -> Option<Box<dyn PngPayload>> {
        if self.closed.load(Ordering::Acquire) || png.is_empty() {
            return None;
        }
        if fs::create_dir_all(&self.dir).is_err() {
            return None;
        }
        // 序号只在本实例内单调；跨实例/上次进程残留可能占用同名。用 create_new 原子占位，
        // 冲突就取下一个序号，绝不覆盖或截断已有载荷文件。
        let path = {
            let mut written = None;
            for _ in 0..4096 {
                let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
                let candidate = self.dir.join(format!("payload-{seq}.png"));
                match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
                    Ok(mut file) => {
                        use std::io::Write as _;
                        if file.write_all(png).is_ok() {
                            written = Some(candidate);
                        } else {
                            drop(file);
                            let _ = fs::remove_file(&candidate);
                        }
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => return None,
                }
            }
            written?
        };
        let mut payload = FilePngPayload {
            path,
            live: Arc::clone(&self.live),
            closed: false,
        };
        if self.admit(&mut payload) {
            Some(Box::new(payload))
        } else {
            None
        }
    }

    fn spill_async(&self, png: Vec<u8>, done: Box<dyn FnOnce(Option<Box<dyn PngPayload>>) + Send>) {
        if self.closed.load(Ordering::Acquire) || png.is_empty() {
            done(None);
            return;
        }
        let tx = self.lane.lock().expect("lane lock").as_ref().map(|l| l.tx.clone());
        let Some(tx) = tx else {
            done(None);
            return;
        };
        let job = LaneJob::Spill { png, done };
        match tx.try_send(job) {
            Ok(()) => {}
            // 车道满 / 已停车：正常分支，回落堆内闭包（0.2.487 形态），不阻塞、不抛。
            Err(mpsc::TrySendError::Full(job)) | Err(mpsc::TrySendError::Disconnected(job)) => {
                if let LaneJob::Spill { done, .. } = job {
                    done(None);
                }
            }
        }
    }

    fn await_idle(&self, timeout_ms: u64) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return true;
        }
        let tx = self.lane.lock().expect("lane lock").as_ref().map(|l| l.tx.clone());
        let Some(tx) = tx else {
            return true;
        };
        let budget = timeout_ms.max(1);
        let deadline = Instant::now() + Duration::from_millis(budget);
        loop {
            let (ack_tx, ack_rx) = mpsc::channel();
            match tx.try_send(LaneJob::Sentinel { ack: ack_tx }) {
                Ok(()) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    return ack_rx.recv_timeout(remaining).is_ok();
                }
                Err(mpsc::TrySendError::Full(_)) => {
                    if Instant::now() >= deadline {
                        return false;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                Err(mpsc::TrySendError::Disconnected(_)) => return true,
            }
        }
    }

    fn sweep_stale(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(num) = name.strip_prefix("payload-").and_then(|s| s.strip_suffix(".png")) else {
                continue;
            };
            if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    fn stats(&self) -> PngPayloadStats {
        PngPayloadStats {
            live: self.live.lock().expect("live lock").len(),
            peak: self.peak.load(Ordering::Relaxed),
            max_live: self.max_live,
            rejected: self.rejected.load(Ordering::Relaxed),
        }
    }
}

/// 一份落盘载荷（`MappedPayload` 的文件版；close 幂等删文件 + 摘存活集）。
struct FilePngPayload {
    path: PathBuf,
    live: Arc<Mutex<HashSet<PathBuf>>>,
    closed: bool,
}

impl FilePngPayload {
    fn close_inner(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.live.lock().expect("live lock").remove(&self.path);
        let _ = fs::remove_file(&self.path);
    }
}

impl PngPayload for FilePngPayload {
    fn decode_argb(&self) -> Option<Vec<u32>> {
        let bytes = fs::read(&self.path).ok()?;
        decode_png_rgba(&bytes).map(|(_, _, pixels)| pixels)
    }

    fn decode_rgba(&self) -> Option<(usize, usize, Vec<u32>)> {
        let bytes = fs::read(&self.path).ok()?;
        decode_png_rgba(&bytes)
    }

    fn read_bytes(&self) -> Option<Vec<u8>> {
        fs::read(&self.path).ok()
    }

    fn close(&mut self) {
        self.close_inner();
    }
}

impl Drop for FilePngPayload {
    fn drop(&mut self) {
        self.close_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusera-w28-l1-png-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 编码一张 2x2 RGBA PNG（host 已依赖 png 0.18）。
    fn tiny_png() -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            let pixels = [
                255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ];
            w.write_image_data(&pixels).unwrap();
        }
        out
    }

    #[test]
    fn spill_decode_read_bytes_and_close_deletes_file() {
        let dir = temp_dir("roundtrip");
        let store = FilePngPayloadStore::new(&dir, 8);
        let png = tiny_png();
        let payload = store.spill(&png).expect("spill ok");
        assert_eq!(payload.read_bytes().as_deref(), Some(png.as_slice()));
        let (w, h, px) = payload.decode_rgba().expect("decode");
        assert_eq!((w, h), (2, 2));
        assert_eq!(px.len(), 4);
        assert_eq!(store.stats().live, 1);
        let path = dir.join("payload-1.png");
        assert!(path.is_file());
        let mut payload = payload;
        payload.close();
        assert!(!path.exists());
        assert_eq!(store.stats().live, 0);
        store.close();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_admission_rejects_and_deletes_rejected_file() {
        let dir = temp_dir("bounded");
        let store = FilePngPayloadStore::new(&dir, 1);
        let png = tiny_png();
        let first = store.spill(&png).expect("first admitted");
        assert!(store.spill(&png).is_none(), "满额回落 None");
        let stats = store.stats();
        assert_eq!(stats.live, 1);
        assert_eq!(stats.rejected, 1);
        // 被拒的第二张文件当场删除，不留残文件。
        assert!(!dir.join("payload-2.png").exists());
        let mut first = first;
        first.close();
        store.close();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn async_spill_lands_via_lane_and_await_idle() {
        let dir = temp_dir("async");
        let store = FilePngPayloadStore::new(&dir, 8);
        let (tx, rx) = mpsc::channel();
        let png = tiny_png();
        store.spill_async(png.clone(), Box::new(move |p| {
            tx.send(p.map(|p| p.read_bytes().unwrap())).unwrap();
        }));
        assert!(store.await_idle(5_000));
        let bytes = rx.recv_timeout(Duration::from_secs(5)).expect("done callback");
        assert_eq!(bytes.as_deref(), Some(png.as_slice()));
        store.close();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_stale_removes_only_payload_numbered_files() {
        let dir = temp_dir("sweep");
        fs::write(dir.join("payload-12.png"), b"x").unwrap();
        fs::write(dir.join("payload-abc.png"), b"x").unwrap();
        fs::write(dir.join("other.txt"), b"x").unwrap();
        let store = FilePngPayloadStore::new(&dir, 8);
        store.sweep_stale();
        assert!(!dir.join("payload-12.png").exists());
        assert!(dir.join("payload-abc.png").exists(), "非数字序号不动");
        assert!(dir.join("other.txt").exists());
        store.close();
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod host_builtins_p3_tests {
    use super::*;

    #[test]
    fn spill_never_overwrites_existing_payload_with_reset_sequence() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-png-seq-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        let occupied = dir.join("payload-1.png");
        fs::write(&occupied, b"stale-existing").unwrap();
        let store = FilePngPayloadStore::new(&dir, 4);
        let payload = store.spill(b"new-payload").expect("spill falls through to next free seq");
        assert_eq!(payload.read_bytes().as_deref(), Some(&b"new-payload"[..]));
        assert_eq!(fs::read(&occupied).unwrap(), b"stale-existing", "existing payload file must stay intact");
        assert_eq!(fs::read(dir.join("payload-2.png")).unwrap(), b"new-payload");
        // 再溢出一次也应避开已占用名。
        let p2 = store.spill(b"second").expect("second spill");
        assert_eq!(p2.read_bytes().as_deref(), Some(&b"second"[..]));
        drop(payload);
        drop(p2);
        store.await_idle(2000);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod host_builtins_p3_close_tests {
    use super::*;

    #[test]
    fn async_done_callback_may_close_store_without_self_join_hang() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-png-close-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_nanos())
                .unwrap_or(0)
        ));
        let store = FilePngPayloadStore::new(&dir, 4);
        let finished = Arc::new(AtomicBool::new(false));
        let finished2 = Arc::clone(&finished);
        let store2 = Arc::clone(&store);
        store.spill_async(
            b"payload".to_vec(),
            Box::new(move |_payload| {
                store2.close();
                finished2.store(true, Ordering::Release);
            }),
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !finished.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(finished.load(Ordering::Acquire), "callback close() must return on lane thread");
        assert_eq!(store.stats().live, 0, "close from callback still cleans live payloads");
        assert!(store.spill(b"after-close").is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
