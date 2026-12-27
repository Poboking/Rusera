#![cfg(feature = "c-abi")]
//! 设置面（op 25..29）经 C ABI 句柄的端到端用例（RA-1 rall-l5）。
//!
//! 钉的是「设置页读/改/存全链在 Rust 单一真相上成立」：
//! open(game_root = 临时目录) → OP_SETTINGS_SNAPSHOT（出厂字节喂入）→ 快照可解、组表齐全
//! → OP_SETTINGS_APPLY 接受一条 / 拒绝越界与未知键 → OP_SETTINGS_SAVE 落盘（BOM + 保留注释）
//! → OP_SETTINGS_DISCARD 回滚。不依赖游戏语料（只读/写一份自造的 emuera.config）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_kernel_ffi::exports::{
    rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close, rusera_kernel_open, RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;
use rusera_kernel_wire as w;
use rusera_kernel_wire::{Cmd, KernelConfig, Reply, ReplyEnvelope, SettingsBlob};
use rusera_vm_config::settings_wire;
use rusera_vm_config::settings_model::SettingsRejectReason;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn temp_game_root(tag: &str, emuera_config: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "rusera-settings-e2e-{}-{}-{}",
        std::process::id(),
        tag,
        seq
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir game root");
    std::fs::write(dir.join("emuera.config"), emuera_config.as_bytes()).expect("write config");
    dir
}

fn open_kernel(game_root: &PathBuf) -> *mut RuseraKernel {
    let cfg = KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes: 0,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root: Some(text(&game_root.to_string_lossy())),
    };
    let bytes = cfg.encode().expect("encode cfg");
    let mut k: *mut RuseraKernel = std::ptr::null_mut();
    let st = unsafe {
        rusera_kernel_open(
            bytes.as_ptr(),
            bytes.len() as u32,
            &mut k as *mut *mut RuseraKernel,
        )
    };
    assert_eq!(st, w::STATUS_OK, "open must succeed");
    assert!(!k.is_null());
    k
}

unsafe fn send(k: *mut RuseraKernel, cmd: Cmd) -> (i32, ReplyEnvelope) {
    let req = cmd
        .request()
        .expect("build request")
        .encode()
        .expect("encode req");
    let mut out = RuseraByteBuf::empty();
    let status = unsafe { rusera_kernel_call(k, req.as_ptr(), req.len() as u32, &mut out) };
    let bytes: &[u8] = if out.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }
    };
    let env = ReplyEnvelope::decode(bytes).expect("reply envelope must decode");
    unsafe { rusera_kernel_buf_free(&mut out) };
    (status, env)
}

unsafe fn settings_blob(env: &ReplyEnvelope) -> Vec<u8> {
    match Reply::decode(env.reply_tag, &env.reply).expect("decode reply") {
        Reply::Settings(SettingsBlob { bytes }) => bytes,
        other => panic!("期望 REPLY_SETTINGS，实际 {:?}", other),
    }
}

#[test]
fn settings_snapshot_apply_save_discard_round_trip() {
    let factory = "FONT SIZE:18\nLINE HEIGHT:20\n";
    let initial = "; keep me\nFONT SIZE:16\nUNKNOWN KEY:kept\n";
    let root = temp_game_root("round", initial);
    let k = open_kernel(&root);
    unsafe {
        // 1. 快照：出厂字节喂进来，快照可解且条目齐全。
        let (st, env) = send(
            k,
            Cmd::SettingsSnapshot(w::SettingsSnapshotReq {
                factory_config: factory.as_bytes().to_vec(),
            }),
        );
        assert_eq!(st, w::STATUS_OK, "snapshot status");
        assert_eq!(env.reply_tag, w::REPLY_SETTINGS);
        let blob = settings_blob(&env);
        let snapshot = settings_wire::decode_snapshot(&blob).expect("snapshot blob must decode");
        assert!(snapshot.diagnostics.file_exists, "emuera.config 存在");
        assert_eq!(snapshot.groups.len(), 3);
        let font = snapshot
            .entries
            .iter()
            .find(|e| e.key == "FontSize")
            .expect("FontSize 条目");
        assert_eq!(font.value, "16", "快照读的是盘上的值");
        assert!(font.needs_restart);

        // 2. 接受一条。
        let (st, env) = send(
            k,
            Cmd::SettingsApply(w::SettingsApply {
                key: text("FontSize"),
                value: text("22"),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (accepted, _, key, value, _) =
            settings_wire::decode_apply_reply(&settings_blob(&env)).expect("apply reply");
        assert!(accepted, "FontSize=22 应被接受");
        assert_eq!(key, "FontSize");
        assert_eq!(value, "22");

        // 3. 拒绝：越界值给原因码 OUT_OF_RANGE，且不改当前值。
        let (st, env) = send(
            k,
            Cmd::SettingsApply(w::SettingsApply {
                key: text("FontSize"),
                value: text("1"),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (accepted, reason, _, _, message) =
            settings_wire::decode_apply_reply(&settings_blob(&env)).expect("apply reply");
        assert!(!accepted, "越界值必须被拒");
        assert_eq!(reason, SettingsRejectReason::OutOfRange);
        assert_eq!(message, "フォントサイズが小さすぎます(8が下限)");
        // 解析失败也只由 FFI 边界按旧 Android 兼容语料渲染；内核 detail 是 InvalidSpecification。
        let (st, env) = send(
            k,
            Cmd::SettingsApply(w::SettingsApply {
                key: text("UseMouse"),
                value: text("maybe"),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (accepted, reason, _, _, message) =
            settings_wire::decode_apply_reply(&settings_blob(&env)).expect("apply reply");
        assert!(!accepted);
        assert_eq!(reason, SettingsRejectReason::InvalidText);
        assert_eq!(message, "不正な指定です");

        // 4. 写盘：保留注释与未知键，写 BOM。
        let (st, env) = send(k, Cmd::SettingsSave(w::SettingsSaveReq));
        assert_eq!(st, w::STATUS_OK);
        let (written, error, _, restart) =
            settings_wire::decode_save_reply(&settings_blob(&env)).expect("save reply");
        assert!(written, "写盘应成功：{:?}", error);
        assert!(
            restart.contains(&"FontSize".to_string()),
            "FontSize 属重启键"
        );
        let disk = std::fs::read(root.join("emuera.config")).expect("read back");
        assert_eq!(&disk[..3], &[0xEF, 0xBB, 0xBF], "UTF-8 BOM");
        let body = String::from_utf8(disk[3..].to_vec()).expect("utf8");
        assert!(body.contains("; keep me"), "注释保留：{}", body);
        assert!(body.contains("UNKNOWN KEY:kept"), "未知键保留：{}", body);
        assert!(body.contains("22"), "新值已写：{}", body);

        // 5. 丢弃：写盘后基线已刷新，新的改动应被回滚。
        let (st, env) = send(
            k,
            Cmd::SettingsApply(w::SettingsApply {
                key: text("FontSize"),
                value: text("26"),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (accepted, ..) =
            settings_wire::decode_apply_reply(&settings_blob(&env)).expect("apply reply");
        assert!(accepted);
        // 5b. 布尔条目端到端：改一个 bool → 写盘 → 重 load 仍为新值（lead 判据第 1 条）。
        let (st, env) = send(
            k,
            Cmd::SettingsApply(w::SettingsApply {
                key: text("UseMouse"),
                value: text("NO"),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (accepted, _, key, value, _) =
            settings_wire::decode_apply_reply(&settings_blob(&env)).expect("apply reply");
        assert!(accepted, "UseMouse=NO 应被接受");
        assert_eq!(key, "UseMouse");
        assert_eq!(value, "NO");
        let (st, env) = send(k, Cmd::SettingsSave(w::SettingsSaveReq));
        assert_eq!(st, w::STATUS_OK);
        let (written, error, _, _) =
            settings_wire::decode_save_reply(&settings_blob(&env)).expect("save reply");
        assert!(written, "写盘应成功：{error:?}");
        // 重开设置会话 = 重读盘（设置页下次打开的那一步）→ 新值仍在。
        let (st, env) = send(
            k,
            Cmd::SettingsSnapshot(w::SettingsSnapshotReq {
                factory_config: Vec::new(),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let snapshot =
            settings_wire::decode_snapshot(&settings_blob(&env)).expect("snapshot decode");
        let mouse = snapshot
            .entries
            .iter()
            .find(|e| e.key == "UseMouse")
            .expect("UseMouse 条目");
        assert_eq!(mouse.value, "NO", "写盘后重读必须看到新值");
        assert!(!mouse.value_is_true);

        let (st, env) = send(k, Cmd::SettingsDiscard(w::SettingsDiscardReq));
        assert_eq!(st, w::STATUS_OK);
        let restored =
            settings_wire::decode_discard_reply(&settings_blob(&env)).expect("discard reply");
        assert!(restored > 0, "回滚应有条目");

        rusera_kernel_close(k);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn settings_ops_without_snapshot_are_rejected_not_panicking() {
    let root = temp_game_root("nosnap", "");
    let k = open_kernel(&root);
    unsafe {
        let (st, _) = send(k, Cmd::SettingsSave(w::SettingsSaveReq));
        assert_eq!(st, w::STATUS_NOT_OPEN, "没装载快照就写盘必须报 NOT_OPEN");
        let (st, _) = send(k, Cmd::SettingsDiscard(w::SettingsDiscardReq));
        assert_eq!(st, w::STATUS_NOT_OPEN);
        rusera_kernel_close(k);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn settings_unknown_key_is_rejected_with_reason_code() {
    let initial = "FONT SIZE:18\n";
    let root = temp_game_root("unknown", initial);
    let k = open_kernel(&root);
    unsafe {
        let (st, _) = send(
            k,
            Cmd::SettingsSnapshot(w::SettingsSnapshotReq {
                factory_config: Vec::new(),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (st, env) = send(
            k,
            Cmd::SettingsApply(w::SettingsApply {
                key: text("NoSuchSetting"),
                value: text("1"),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (accepted, reason, key, _, message) =
            settings_wire::decode_apply_reply(&settings_blob(&env)).expect("apply reply");
        assert!(!accepted);
        assert_eq!(reason, SettingsRejectReason::UnknownId);
        assert_eq!(key, "NoSuchSetting");
        assert_eq!(message, "設定項目が見つかりません");
        rusera_kernel_close(k);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn settings_reset_uses_injected_platform_default_and_saves_it() {
    let root = temp_game_root("platform-default", "FONT SIZE:18\n");
    let k = open_kernel(&root);
    unsafe {
        let (st, _) = send(
            k,
            Cmd::SettingsSnapshot(w::SettingsSnapshotReq {
                factory_config: Vec::new(),
            }),
        );
        assert_eq!(st, w::STATUS_OK);
        let (st, env) = send(
            k,
            Cmd::SettingsReset(w::SettingsReset { scope: 1 }),
        );
        assert_eq!(st, w::STATUS_OK);
        let outcome =
            settings_wire::decode_reset_reply(&settings_blob(&env)).expect("reset reply");
        assert!(outcome.written > 0);
        assert_eq!(outcome.failed, 0);
        let (st, env) = send(k, Cmd::SettingsSave(w::SettingsSaveReq));
        assert_eq!(st, w::STATUS_OK);
        let (saved, error, _, _) =
            settings_wire::decode_save_reply(&settings_blob(&env)).expect("save reply");
        assert!(saved, "save after reset failed: {error:?}");
        let disk = std::fs::read(root.join("emuera.config")).expect("read reset config");
        let body = String::from_utf8(disk[3..].to_vec()).expect("utf8 after BOM");
        assert!(
            body.lines().any(|line| line.ends_with(":360000")),
            "composition-root Android calibration must survive reset: {body}"
        );
        rusera_kernel_close(k);
    }
    let _ = std::fs::remove_dir_all(&root);
}
