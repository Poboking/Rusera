//! L35-P3-5：角色端口数据契约上移 `rusera-vm-ports` 后，旧 host 公共路径与新 ports
//! 路径必须是同一 Rust 类型（TypeId/编译期赋值），且 host store 仍接受 ports 路径构造的
//! stat/palam 条目。primitive 字段/变体/默认语义保持不变。
#![forbid(unsafe_code)]

use std::any::TypeId;

use rusera_vm_host::{
    CharaDataKind as HostKind, CharaDisplayStore, CharaPalamEntry as HostPalamEntry,
    CharaStatEntry as HostStatEntry,
};
use rusera_vm_ports::{
    CharaDataKind as PortsKind, CharaPalamEntry as PortsPalamEntry,
    CharaStatEntry as PortsStatEntry,
};

fn accepts_host_stat(_: rusera_vm_host::CharaStatEntry) {}
fn accepts_ports_stat(_: rusera_vm_ports::chara_data::CharaStatEntry) {}
fn accepts_host_palam(_: rusera_vm_host::chara_display::CharaPalamEntry) {}
fn accepts_ports_palam(_: rusera_vm_ports::chara_data::CharaPalamEntry) {}

#[test]
fn contract_types_are_type_identical_across_ports_and_every_host_path() {
    // 根路径与模块路径都指向同一 ports 权威类型（不是两份同形结构）。
    assert_eq!(TypeId::of::<PortsStatEntry>(), TypeId::of::<HostStatEntry>());
    assert_eq!(
        TypeId::of::<rusera_vm_ports::chara_data::CharaStatEntry>(),
        TypeId::of::<rusera_vm_host::chara_display::CharaStatEntry>()
    );
    assert_eq!(
        TypeId::of::<PortsStatEntry>(),
        TypeId::of::<rusera_vm_host::w28_l1_chara_display::CharaStatEntry>()
    );

    assert_eq!(TypeId::of::<PortsPalamEntry>(), TypeId::of::<HostPalamEntry>());
    assert_eq!(
        TypeId::of::<rusera_vm_ports::chara_data::CharaPalamEntry>(),
        TypeId::of::<rusera_vm_host::chara_display::CharaPalamEntry>()
    );
    assert_eq!(
        TypeId::of::<PortsPalamEntry>(),
        TypeId::of::<rusera_vm_host::w28_l1_chara_display::CharaPalamEntry>()
    );

    assert_eq!(TypeId::of::<PortsKind>(), TypeId::of::<HostKind>());
    assert_eq!(
        TypeId::of::<rusera_vm_ports::chara_kind::CharaDataKind>(),
        TypeId::of::<rusera_vm_host::chara_display::CharaDataKind>()
    );
    assert_eq!(
        TypeId::of::<PortsKind>(),
        TypeId::of::<rusera_vm_host::w28_l1_chara_display::CharaDataKind>()
    );
}

#[test]
fn ports_values_assign_to_host_paths_and_store_publishes_both_families() {
    let ports_stat = PortsStatEntry {
        name: "力".into(),
        value: 10,
        display: "力LV10 ".into(),
    };
    // 编译期双向赋值：ports→host、host→ports 无需转换。
    let host_stat: HostStatEntry = ports_stat.clone();
    let back_stat: PortsStatEntry = host_stat.clone();
    accepts_host_stat(ports_stat.clone());
    accepts_ports_stat(host_stat.clone());
    assert_eq!(ports_stat, back_stat);

    let ports_palam = PortsPalamEntry {
        name: "体力".into(),
        bar: "[-----.....]".into(),
        value_text: "     5".into(),
    };
    let host_palam: HostPalamEntry = ports_palam.clone();
    let back_palam: PortsPalamEntry = host_palam.clone();
    accepts_host_palam(ports_palam.clone());
    accepts_ports_palam(host_palam.clone());
    assert_eq!(ports_palam, back_palam);

    // host store 的签名仍由旧 host 路径书写；直接传 ports 值证明同型且字段语义不变。
    let mut store = CharaDisplayStore::new();
    assert_eq!(store.publish_stat(7, PortsKind::Abl, "力LV10 ", vec![ports_stat.clone()]), 1);
    assert_eq!(
        store.publish_palam(7, "体力[-----.....]     5", vec![ports_palam.clone()]),
        2
    );
    let stat_snap = store.get(7, HostKind::Abl).expect("stat snapshot");
    assert_eq!(stat_snap.target, 7);
    assert_eq!(stat_snap.kind, HostKind::Abl);
    assert_eq!(stat_snap.raw_line, "力LV10 ");
    assert_eq!(stat_snap.stats, vec![ports_stat]);
    assert!(stat_snap.palam.is_empty());
    assert_eq!(stat_snap.generation, 1);

    let palam_snap = store.get(7, HostKind::Palam).expect("palam snapshot");
    assert_eq!(palam_snap.target, 7);
    assert_eq!(palam_snap.kind, PortsKind::Palam);
    assert_eq!(palam_snap.raw_line, "体力[-----.....]     5");
    assert!(palam_snap.stats.is_empty());
    assert_eq!(palam_snap.palam, vec![ports_palam]);
    assert_eq!(palam_snap.generation, 2);
}

#[test]
fn kind_variants_order_default_and_titles_unchanged() {
    assert_eq!(PortsKind::default(), PortsKind::Abl);
    assert_eq!(HostKind::default(), HostKind::Abl);
    assert_eq!(
        PortsKind::ALL,
        [
            PortsKind::Abl,
            PortsKind::Talent,
            PortsKind::Mark,
            PortsKind::Exp,
            PortsKind::Palam
        ]
    );
    assert_eq!(HostKind::ALL, PortsKind::ALL);
    let titles: Vec<&str> = HostKind::ALL.into_iter().map(|k| k.default_title()).collect();
    assert_eq!(titles, vec!["能力", "才能", "刻印", "经验", "参数"]);
}
