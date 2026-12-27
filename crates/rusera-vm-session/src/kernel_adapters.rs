//! W28-L4 第五批：session 侧把 l1 host 组件适配进 exec kernel 端口。
//!
//! exec 侧只定义窄 trait（`rusera_vm_exec::{CharaDisplayPort, AsyncCallPort}`），不依赖
//! 具体 host 存储；本模块在 session crate 内实现这些 trait，把 `SessionHostPorts` 持有的
//! `CharaDisplayStore` / CALLSHARP 观察日志注入 `KernelExec`。
//!
//! L35-P3-1（2026-12-27）：原 `SessionPngAdapter`/`PngPayloadPort` 注入已删除——exec 没有
//! PNG 出堆 producer（Kotlin 真实调用点是 host `GraphicsBuffer.demotePixelsToPng → submitSpill`，
//! Rust host 图形池把 PNG 存在自身 `demoted_png` map，不经 VM；详见 exec `kernel_ports.rs` 头注）。
//!
//! 接线点：`Session::from_image_with_global_save` 构造期经 [`wire_kernel_ports`] 注入；
//! 运行期经 `Session::rewire_kernel_ports` 在变更 async 端口后重注。
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use rusera_vm_exec::{AsyncCallPort, CharaDisplayPort, FlatStmtSource, KernelExec};
use rusera_vm_host::CharaDisplayStore;
use rusera_vm_ports::{CharaDataKind, CharaPalamEntry, CharaStatEntry};

use crate::session_ports::SessionHostPorts;

/// 把 kernel 的 PRINT_ABL/PALAM 投影写入共享 [`CharaDisplayStore`]。
pub struct SessionCharaAdapter {
    store: Arc<Mutex<CharaDisplayStore>>,
}

impl CharaDisplayPort for SessionCharaAdapter {
    fn publish_stat(
        &mut self,
        target: i64,
        kind: CharaDataKind,
        raw_line: String,
        stats: Vec<CharaStatEntry>,
    ) {
        if let Ok(mut store) = self.store.lock() {
            store.publish_stat(target, kind, raw_line, stats);
        }
    }

    fn publish_palam(&mut self, target: i64, raw_line: String, palam: Vec<CharaPalamEntry>) {
        if let Ok(mut store) = self.store.lock() {
            store.publish_palam(target, raw_line, palam);
        }
    }
}

/// 把 kernel 的 CALLSHARP 调用名记入 session 观察日志（异步等待协议落地前的缝）。
pub struct SessionAsyncAdapter {
    log: Arc<Mutex<Vec<String>>>,
}

impl AsyncCallPort for SessionAsyncAdapter {
    fn note_callsharp(&mut self, name: &str) {
        if let Ok(mut log) = self.log.lock() {
            log.push(name.to_string());
        }
    }
}

/// 把 session 持有的 host 组件装配进 kernel 两个端口。
///
/// - CharaDisplay / AsyncCall：始终注入（kernel 侧无端口时 PRINT/CALLSHARP 仅走既有路径，
///   注入后为 sidecar 投影/记录，不改变执行结果）。
///
/// PNG payload 端口已按 L35-P3-1 删除（exec 无 producer，见模块头）。
pub fn wire_kernel_ports<S: FlatStmtSource>(kernel: &mut KernelExec<S>, ports: &SessionHostPorts) {
    kernel.set_chara_display_port(Some(Box::new(SessionCharaAdapter {
        store: ports.chara_arc(),
    })));
    kernel.set_async_call_port(Some(Box::new(SessionAsyncAdapter {
        log: ports.sharp_call_log_arc(),
    })));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chara_adapter_writes_shared_store() {
        let store = Arc::new(Mutex::new(CharaDisplayStore::new()));
        let mut adapter = SessionCharaAdapter {
            store: store.clone(),
        };
        adapter.publish_stat(
            1,
            CharaDataKind::Abl,
            "力LV10 ".into(),
            vec![CharaStatEntry {
                name: "力".into(),
                value: 10,
                display: "力LV10 ".into(),
            }],
        );
        let snap = store.lock().unwrap().get(1, CharaDataKind::Abl).cloned();
        let snap = snap.expect("published");
        assert_eq!(snap.raw_line, "力LV10 ");
        assert_eq!(snap.stats[0].value, 10);
    }

    #[test]
    fn chara_adapter_publishes_stat_and_palam_via_ports_contract_types() {
        // 适配器签名来自 `rusera_vm_ports::{CharaDataKind, CharaStatEntry, CharaPalamEntry}`；
        // 写入的仍是共享 host `CharaDisplayStore`（旧公共路径 re-export 同一类型）。
        let store = Arc::new(Mutex::new(CharaDisplayStore::new()));
        let mut adapter = SessionCharaAdapter {
            store: store.clone(),
        };
        let stat = CharaStatEntry {
            name: "才能".into(),
            value: 3,
            display: "[才能3]".into(),
        };
        let palam = CharaPalamEntry {
            name: "体力".into(),
            bar: "[-----.....]".into(),
            value_text: "     5".into(),
        };
        adapter.publish_stat(
            2,
            CharaDataKind::Talent,
            "[才能3]".into(),
            vec![stat.clone()],
        );
        adapter.publish_palam(2, "体力[-----.....]     5".into(), vec![palam.clone()]);

        let guard = store.lock().unwrap();
        let stat_snap = guard.get(2, CharaDataKind::Talent).expect("stat published");
        assert_eq!(stat_snap.raw_line, "[才能3]");
        assert_eq!(stat_snap.stats, vec![stat]);
        assert!(stat_snap.palam.is_empty());

        let palam_snap = guard.get(2, CharaDataKind::Palam).expect("palam published");
        assert_eq!(palam_snap.raw_line, "体力[-----.....]     5");
        assert!(palam_snap.stats.is_empty());
        assert_eq!(palam_snap.palam, vec![palam]);
    }

    #[test]
    fn async_adapter_records_names() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut adapter = SessionAsyncAdapter { log: log.clone() };
        adapter.note_callsharp("A");
        adapter.note_callsharp("B");
        assert_eq!(*log.lock().unwrap(), vec!["A", "B"]);
    }
}
