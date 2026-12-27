//! W28-L4 第五批：kernel 派发面 → host 侧组件的真实注入缝。
//!
//! r4 的 l1 host 组件（`CharaDisplayStore` / `AsyncWaitCore`）原先只在 session 侧以 sidecar
//! 持有，exec 派发槽未触达。本模块在**不改 host/ports crate** 的前提下，于 exec 侧定义两个
//! 有真实生产调用点的窄端口 trait，由 session 写适配器注入 `KernelExec`；dispatch.rs 仅把
//! `OP_W19_LONG`（PRINT_ABL/PALAM，kind 45/46）与 `OP_CALLSHARP` 两个槽包一层本模块包装器，
//! 内层既有处理器（system_statements / flow_statements）原样委托，行为不变。
//!
//! 语义锚：
//! - PRINT_ABL/PALAM：`sem/PrintCharaData.kt:43-137`，exec 字符串化在
//!   `print_chara_data.rs`；host 落点 `rusera-vm-host/src/chara_display.rs`。
//!   端口数据契约 `CharaDataKind`/`CharaStatEntry`/`CharaPalamEntry` 的唯一权威定义在
//!   `rusera-vm-ports`（L35-P3-5：`CharaStatEntry`/`CharaPalamEntry` 已上移 `chara_data`，
//!   host 仅 re-export）；本模块只引用 ports 类型，exec 端口 trait 不再引用 host 类型。
//! - PNG 出堆（已删除，L35-P3-1 收口 2026-12-27）：`PngPayloadPort` / `set_png_payload_port`
//!   / `spill_png_payload` 原按 `core/host/PngPayloadStore.kt:58-143` 预留，但全仓复核确认
//!   exec **没有生产 producer**：Kotlin 的真实出堆在 host `GraphicsBuffer.demotePixelsToPng →
//!   submitSpill → payloadStore.spillAsync`（`GraphicsBuffer.kt:934-1078`，store 由
//!   `GraphicsMethods.kt:1284` 从 `store.aux` 取），属宿主图形缓冲降级，不是 VM 语句；
//!   Rust host `GraphicsEvictionController::demote_to_png` 把编码 PNG 直接存进自身
//!   `demoted_png: HashMap<i32, Vec<u8>>`（`rusera-vm-host/src/host_logic/graphics_pool.rs:72-73,305-332`），
//!   晋升从同一 map 解码，无 `PngPayloadStore` 参数；`demote_to_png`/`encode_png_demote`
//!   在工作区只有 host 单测调用。exec VM 不编码 PNG、无任何字节交给 `spill_png_payload`；
//!   session 仅构造适配器并在构造期注入，`PngPayloadPort::spill` 无任何生产调用点。故删除
//!   exec `PngPayloadPort` trait/setter/helper/`w28_png_port` 字段、公开导出与 session 适配
//!   及 `SessionHostPorts` 的 png 注入钩子；host `PngPayloadStore` 实现留在 host crate
//!   作为既有能力（当前无生产装配），将来 host 图形池真接外置载荷时再在 host/session 侧建模。
//! - CALLSHARP→AsyncWait：`SharpCallPort` 为同步 `invoke`（`rusera-vm-ports`），
//!   `AsyncWaitCore` 是 session 事件循环驱动的纯决策核；`AsyncCallPort::note_callsharp`
//!   已由本模块 `h_callsharp_w28` 在 CALLSHARP 成功后调用，session 构造期注入 adapter
//!   记录调用名。等待状态机武装待 host/ports 异步契约落地，不伪造等待语义。
#![forbid(unsafe_code)]

use rusera_vm_ports::{CharaDataKind, CharaPalamEntry, CharaStatEntry};
use rusera_vm_types::ErbError;

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx, NO_EXPR};
use crate::vm::KernelExec;
use crate::w19_l4::long_kind;
use crate::print_chara_data::{
    character_data_entries, character_param_cell, render_data_line, CharaDataFamily,
    PALAM_SLOT_COUNT,
};
use crate::display::StoreReader;

// ===== 端口 trait（session 侧适配器实现；exec 不依赖具体 host 存储）=====

/// PRINT_ABL/TALENT/MARK/EXP/PALAM 显示投影端口（session 适配 host `CharaDisplayStore`）。
pub trait CharaDisplayPort: Send {
    /// 发布 ABL/TALENT/MARK/EXP 一族结构化快照。
    fn publish_stat(
        &mut self,
        target: i64,
        kind: CharaDataKind,
        raw_line: String,
        stats: Vec<CharaStatEntry>,
    );
    /// 发布 PALAM 进度条快照。
    fn publish_palam(&mut self, target: i64, raw_line: String, palam: Vec<CharaPalamEntry>);
}

/// CALLSHARP 异步调用观察端口（异步等待协议落地前的最小观察缝）。
pub trait AsyncCallPort: Send {
    /// 一次 CALLSHARP 站点执行（方法名已求值）；session 可记录并在后续武装等待核。
    fn note_callsharp(&mut self, name: &str);
}

// ===== KernelExec 注入与转发（字段在 vm.rs 声明，初始化在 vm.rs::new）=====

impl<S: FlatStmtSource> KernelExec<S> {
    /// 注入角色显示投影端口（`None` = 不发布，PRINT_* 仅走既有控制台输出）。
    pub fn set_chara_display_port(
        &mut self,
        port: Option<Box<dyn CharaDisplayPort>>,
    ) {
        self.w28_chara_port = port;
    }

    /// 注入 CALLSHARP 观察端口。
    pub fn set_async_call_port(&mut self, port: Option<Box<dyn AsyncCallPort>>) {
        self.w28_async_port = port;
    }

    pub(crate) fn publish_chara_stat(
        &mut self,
        target: i64,
        kind: CharaDataKind,
        raw_line: String,
        stats: Vec<CharaStatEntry>,
    ) {
        if let Some(port) = self.w28_chara_port.as_mut() {
            port.publish_stat(target, kind, raw_line, stats);
        }
    }

    pub(crate) fn publish_chara_palam(
        &mut self,
        target: i64,
        raw_line: String,
        palam: Vec<CharaPalamEntry>,
    ) {
        if let Some(port) = self.w28_chara_port.as_mut() {
            port.publish_palam(target, raw_line, palam);
        }
    }

    pub(crate) fn note_callsharp(&mut self, name: &str) {
        if let Some(port) = self.w28_async_port.as_mut() {
            port.note_callsharp(name);
        }
    }
}

// ===== PRINT_ABL / PRINT_PALAM 投影（OP_W19_LONG kind 45/46）=====

// 结构化投影直接复用 w26 character_data_entries / character_param_cell（单遍读取，无第二套遍历/解析）。

impl<S: FlatStmtSource> KernelExec<S> {
    /// 已求值目标的 PRINT_ABL 投影发布到注入的 [`CharaDisplayPort`]。
    ///
    /// 目标表达式只由调用链求值一次；无端口直接返回（零开销），读错误显式上抛。
    pub(crate) fn w28_publish_chara_abl(
        &mut self,
        target: i64,
    ) -> Result<(), ErbError> {
        if self.w28_chara_port.is_none() {
            return Ok(());
        }
        let (raw, stats) = {
            let reader = StoreReader::new(self.system_store());
            let entries = character_data_entries(&reader, target, CharaDataFamily::Abl)?;
            let raw = render_data_line(&entries, CharaDataFamily::Abl);
            let stats = entries
                .iter()
                .map(|e| CharaStatEntry {
                    name: e.name.clone(),
                    value: e.value,
                    display: e.display(CharaDataFamily::Abl),
                })
                .collect::<Vec<_>>();
            (raw, stats)
        };
        self.publish_chara_stat(target, CharaDataKind::Abl, raw, stats);
        Ok(())
    }

    /// 已求值目标的 PRINT_PALAM 投影发布到注入的 [`CharaDisplayPort`]。
    pub(crate) fn w28_publish_chara_palam(
        &mut self,
        target: i64,
    ) -> Result<(), ErbError> {
        if self.w28_chara_port.is_none() {
            return Ok(());
        }
        let mut cells = Vec::new();
        let mut palam = Vec::new();
        for i in 0..PALAM_SLOT_COUNT {
            let cell = {
                let reader = StoreReader::new(self.system_store());
                character_param_cell(&reader, target, i)?
            };
            if let Some(cell) = cell {
                cells.push(cell.render());
                palam.push(CharaPalamEntry {
                    name: cell.name,
                    bar: cell.bar,
                    value_text: cell.value_text,
                });
            }
        }
        if !cells.is_empty() {
            self.publish_chara_palam(target, cells.join("\n"), palam);
        }
        Ok(())
    }
}

// ===== dispatch 包装器（dispatch.rs 槽注册改指这里；内层处理器原样委托）=====

/// `OP_W19_LONG` 包装：PRINT_ABL/PRINT_PALAM 在这里唯一一次求值目标表达式，
/// 把同一目标交给输出核与显示投影；其余 kind 原样交给 system_statements 分发。
pub(crate) fn h_w19_long_w28<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    if let Site::W19Long { kind, a, .. } = e.image().site(pc) {
        if matches!(kind, long_kind::PRINT_ABL | long_kind::PRINT_PALAM) {
            if e.skip_print {
                return Ok(Action::Next);
            }
            let target = if a == NO_EXPR { 0 } else { e.eval_int_trunc(a)? };
            if kind == long_kind::PRINT_ABL {
                crate::display::emit_print_abl(e, target)?;
                e.w28_publish_chara_abl(target)?;
            } else {
                crate::display::emit_print_palam(e, target)?;
                e.w28_publish_chara_palam(target)?;
            }
            return Ok(Action::Next);
        }
    }
    crate::system_statements::h_w19_long_w27(e, pc)
}

/// `OP_CALLSHARP` 包装：内层只求值一次方法名并随动作回传；观察端口与场景闸门复用结果。
pub(crate) fn h_callsharp_w28<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let outcome = crate::flow_statements::h_callsharp(e, pc)?;
    if e.w28_async_port.is_some() && !outcome.name.is_empty() {
        e.note_callsharp(&outcome.name);
    }
    // W28-L4 r14：CALLSHARP SCENECHANGED → 场景切换闸门（Kotlin sceneSignalMethods）。
    e.note_callsharp_scene_signal(&outcome.name);
    Ok(outcome.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print_chara_data::CharaDataReader;
    use crate::source::{FlatImage, ProgramBuilder};
    use crate::vm::ExecConfig;
    use std::sync::{Arc, Mutex};

    /// 最小可执行镜像（一条 RETURN），仅用于 kernel 注入缝测试。
    fn empty_kernel() -> KernelExec<FlatImage> {
        let mut b = ProgramBuilder::new();
        b.globals(0, 0);
        b.add_stmt(crate::source::OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        let img = b.finish().expect("valid image");
        KernelExec::new(img, ExecConfig::default())
    }

    struct StubSceneGate {
        pending: bool,
    }

    impl crate::scene_gate::SceneChangeBoundaryPort for StubSceneGate {
        fn request_scene_change(&mut self) {
            self.pending = true;
        }
        fn is_pending(&self) -> bool {
            self.pending
        }
        fn consume_scene_change_boundary(&mut self) {
            self.pending = false;
        }
    }

    #[test]
    fn callsharp_scenechanged_routes_to_scene_gate() {
        let mut k = empty_kernel();
        k.set_scene_change_gate(Some(Box::new(StubSceneGate { pending: false })));
        assert!(!k.scene_gate_pending());
        k.note_callsharp_scene_signal("SCENECHANGED");
        assert!(k.scene_gate_pending());
        k.note_callsharp_scene_signal("OTHER"); // 非场景方法不触发
        assert!(k.scene_gate_pending());
        k.consume_scene_change_gate();
        assert!(!k.scene_gate_pending());
        k.note_callsharp_scene_signal("OTHER");
        assert!(!k.scene_gate_pending());
        k.note_callsharp_scene_signal("SceneChanged"); // 大小写归一
        assert!(k.scene_gate_pending());
    }

    #[derive(Default)]
    struct StubChara {
        stats: Vec<(i64, CharaDataKind, String, usize)>,
        palam: Vec<(i64, String, usize)>,
    }

    impl CharaDisplayPort for StubChara {
        fn publish_stat(
            &mut self,
            target: i64,
            kind: CharaDataKind,
            raw_line: String,
            stats: Vec<CharaStatEntry>,
        ) {
            self.stats.push((target, kind, raw_line, stats.len()));
        }
        fn publish_palam(&mut self, target: i64, raw_line: String, palam: Vec<CharaPalamEntry>) {
            self.palam.push((target, raw_line, palam.len()));
        }
    }

    #[test]
    fn chara_port_forwards_stat_and_palam() {
        let mut k = empty_kernel();
        let stub = Arc::new(Mutex::new(StubChara::default()));
        let stub_for_port = stub.clone();
        k.set_chara_display_port(Some(Box::new(StubCharaAdapter(stub_for_port))));
        k.publish_chara_stat(2, CharaDataKind::Abl, "力LV10 ".into(), vec![]);
        k.publish_chara_palam(2, "体力[-----.....]     5".into(), vec![]);
        let g = stub.lock().unwrap();
        assert_eq!(g.stats.len(), 1);
        assert_eq!(g.stats[0].0, 2);
        assert_eq!(g.stats[0].1, CharaDataKind::Abl);
        assert_eq!(g.stats[0].2, "力LV10 ");
        assert_eq!(g.palam.len(), 1);
        assert_eq!(g.palam[0].0, 2);
        assert!(g.palam[0].1.contains("体力"));
    }

    struct StubCharaAdapter(Arc<Mutex<StubChara>>);
    impl CharaDisplayPort for StubCharaAdapter {
        fn publish_stat(&mut self, t: i64, k: CharaDataKind, r: String, s: Vec<CharaStatEntry>) {
            self.0.lock().unwrap().publish_stat(t, k, r, s);
        }
        fn publish_palam(&mut self, t: i64, r: String, p: Vec<CharaPalamEntry>) {
            self.0.lock().unwrap().publish_palam(t, r, p);
        }
    }

    #[derive(Default)]
    struct StubAsync {
        names: Vec<String>,
    }
    impl AsyncCallPort for StubAsync {
        fn note_callsharp(&mut self, name: &str) {
            self.names.push(name.to_string());
        }
    }
    struct StubAsyncAdapter(Arc<Mutex<StubAsync>>);
    impl AsyncCallPort for StubAsyncAdapter {
        fn note_callsharp(&mut self, name: &str) {
            self.0.lock().unwrap().note_callsharp(name);
        }
    }

    #[test]
    fn async_port_records_callsharp_name() {
        let mut k = empty_kernel();
        let stub = Arc::new(Mutex::new(StubAsync::default()));
        k.set_async_call_port(Some(Box::new(StubAsyncAdapter(stub.clone()))));
        k.note_callsharp("SHARP_METHOD");
        k.note_callsharp("SECOND");
        let names = &stub.lock().unwrap().names;
        assert_eq!(names, &["SHARP_METHOD", "SECOND"]);
    }

    #[derive(Default)]
    struct FakeCharaReader {
        ints: std::collections::HashMap<(String, Vec<i64>), i64>,
        csv: std::collections::HashMap<String, Vec<String>>,
        lengths: std::collections::HashMap<String, usize>,
        fault: bool,
    }

    impl FakeCharaReader {
        fn injected_fault(&self) -> Result<(), ErbError> {
            if self.fault {
                Err(crate::print_chara_data::chara_data_code_error(
                    "库存读取故障",
                ))
            } else {
                Ok(())
            }
        }
    }

    impl CharaDataReader for FakeCharaReader {
        fn char_count(&self) -> usize {
            1
        }
        fn read_int(&self, var: &str, indices: &[i64]) -> Result<i64, ErbError> {
            self.injected_fault()?;
            Ok(self
                .ints
                .get(&(var.to_string(), indices.to_vec()))
                .copied()
                .unwrap_or(0))
        }
        fn csv_name(&self, table: &str, index: usize) -> Result<String, ErbError> {
            self.injected_fault()?;
            Ok(self
                .csv
                .get(table)
                .and_then(|v| v.get(index))
                .cloned()
                .unwrap_or_default())
        }
        fn csv_len(&self, table: &str) -> Result<usize, ErbError> {
            self.injected_fault()?;
            Ok(self.csv.get(table).map(|v| v.len()).unwrap_or(0))
        }
        fn var_length(&self, var: &str) -> Result<usize, ErbError> {
            self.injected_fault()?;
            Ok(self.lengths.get(var).copied().unwrap_or(0))
        }
    }

    #[test]
    fn abl_stats_enriched_with_name_value_display() {
        let mut r = FakeCharaReader::default();
        r.lengths.insert("ABL".to_string(), 3);
        r.csv.insert(
            "ABL".to_string(),
            vec!["力".to_string(), "".to_string(), "知".to_string()],
        );
        r.ints.insert(("ABL".to_string(), vec![0, 0]), 10);
        r.ints.insert(("ABL".to_string(), vec![0, 2]), 20);

        use crate::print_chara_data::{character_data_entries, CharaDataFamily};
        let entries = character_data_entries(&r, 0, CharaDataFamily::Abl).unwrap();
        let stats: Vec<_> = entries
            .iter()
            .map(|e| (e.name.clone(), e.value, e.display(CharaDataFamily::Abl)))
            .collect();
        assert_eq!(stats.len(), 2, "空名/零值项跳过");
        assert_eq!(stats[0].0, "力");
        assert_eq!(stats[0].1, 10);
        assert_eq!(stats[0].2, "力LV10");
        assert_eq!(stats[1].0, "知");
        assert_eq!(stats[1].1, 20);
        assert_eq!(stats[1].2, "知LV20");
    }

    #[test]
    fn abl_stats_propagate_reader_fault() {
        let mut r = FakeCharaReader::default();
        r.lengths.insert("ABL".to_string(), 1);
        r.fault = true;
        let err = crate::print_chara_data::character_data_entries(
            &r,
            0,
            crate::print_chara_data::CharaDataFamily::Abl,
        )
        .unwrap_err();
        match err {
            ErbError::Code { message, .. } => {
                assert!(message.to_string().contains("库存读取故障"));
            }
            other => panic!("expected CodeEE, got {other:?}"),
        }
    }

    #[test]
    fn chara_projection_store_fault_aborts_without_publishing() {
        use crate::source::{VarRef, OP_RETURN, OP_W19_LONG};

        let mut b = ProgramBuilder::new();
        b.globals(1, 3);
        let target = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(
            OP_W19_LONG,
            Site::W19Long {
                kind: 45,
                a: target,
                b: NO_EXPR,
                c: NO_EXPR,
            },
        );
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        let img = b.finish().expect("valid image");
        let mut k = KernelExec::new(img, ExecConfig::default());
        let mut store = rusera_vm_store::VariableStore::empty(1);
        store.set_active_chara_count(1).unwrap();
        k.set_system_store(store);
        let stub = Arc::new(Mutex::new(StubChara::default()));
        let stub_for_port = stub.clone();
        k.set_chara_display_port(Some(Box::new(StubCharaAdapter(stub_for_port))));
        let err = k
            .call_function("MAIN", 10_000, 0)
            .expect_err("store fault must abort");
        match err.erb() {
            Some(ErbError::Code { message, .. }) => {
                assert!(message.to_string().contains("ABL"), "got: {message}");
            }
            other => panic!("expected CodeEE, got {other:?}"),
        }
        let g = stub.lock().unwrap();
        assert!(g.stats.is_empty(), "failed render must not publish");
        assert!(g.palam.is_empty());
    }

    #[test]
    fn palam_cell_is_structured_without_reparsing() {
        let mut r = FakeCharaReader::default();
        r.csv.insert("PALAM".to_string(), vec!["体力".to_string()]);
        r.ints.insert(("PALAM".to_string(), vec![0, 0]), 40);
        r.ints.insert(("PALAMLV".to_string(), vec![1]), 10);
        r.ints.insert(("PALAMLV".to_string(), vec![2]), 20);
        r.ints.insert(("PALAMLV".to_string(), vec![3]), 30);
        r.ints.insert(("PALAMLV".to_string(), vec![4]), 40);
        let cell = crate::print_chara_data::character_param_cell(&r, 0, 0)
            .expect("ok")
            .expect("some");
        assert_eq!(cell.name, "体力");
        assert_eq!(cell.bar, "[**********]");
        assert_eq!(cell.value_text, "    40");
        assert_eq!(cell.render(), "体力[**********]    40");
        assert!(crate::print_chara_data::character_param_cell(&r, 0, 7).unwrap().is_none());
    }
}
