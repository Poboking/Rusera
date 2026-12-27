//! C ABI v2 的表面/版本面：版本常量、描述符校验、离屏生命周期、头文件一致性。
//!
//! 这些用例直接打 `extern "C"` 入口（不经 JNA/JNI），所以它们同时是「C 侧能不能用」的证据。

use std::ffi::{c_void, CStr};
use std::ptr;

use rusera_host_ffi::*;

fn err_text(host: *const RuseraHost) -> String {
    unsafe {
        let p = rusera_host_last_error(host);
        assert!(!p.is_null(), "last_error 必须永远返回非空指针");
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

#[test]
fn abi_version_is_v2_and_string_matches() {
    assert_eq!(RUSERA_HOST_ABI_MAJOR, 2);
    assert_eq!(RUSERA_HOST_ABI_MINOR, 0);
    assert_eq!(rusera_host_abi_version(), 0x0002_0000);
    let s = unsafe { CStr::from_ptr(rusera_host_abi_version_string()) };
    assert_eq!(s.to_str().unwrap(), "2.0");
}

#[test]
fn create_rejects_null_desc_with_thread_local_error() {
    let host = unsafe { rusera_host_create(ptr::null()) };
    assert!(host.is_null(), "空描述符必须建不出宿主");
    let msg = err_text(ptr::null());
    assert!(
        msg.starts_with("RUSERA_E_INVALID_ARG"),
        "文案应带错误码，实际：{msg}"
    );
}

#[test]
fn create_rejects_short_struct_size_old_major_and_zero_size() {
    // struct_size 小于已知前缀（28）。
    let mut desc = RuseraSurfaceDesc::offscreen(4, 4);
    desc.struct_size = 16;
    assert!(unsafe { rusera_host_create(&desc) }.is_null());
    assert!(err_text(ptr::null()).starts_with("RUSERA_E_INVALID_ARG"));

    // ABI major 不符（v1）。
    let mut desc = RuseraSurfaceDesc::offscreen(4, 4);
    desc.abi_version = 0x0001_0000;
    assert!(unsafe { rusera_host_create(&desc) }.is_null());
    let msg = err_text(ptr::null());
    assert!(
        msg.starts_with("RUSERA_E_INVALID_ARG") && msg.contains("major"),
        "{msg}"
    );

    // 尺寸为 0。
    let mut desc = RuseraSurfaceDesc::offscreen(0, 4);
    desc.width_px = 0;
    assert!(unsafe { rusera_host_create(&desc) }.is_null());
    assert!(err_text(ptr::null()).starts_with("RUSERA_E_INVALID_ARG"));
}

#[test]
fn create_accepts_exactly_the_28_byte_legacy_prefix_allocation() {
    #[repr(C, align(8))]
    struct LegacyPrefix([u8; RUSERA_SURFACE_DESC_PREFIX]);
    let mut legacy = LegacyPrefix([0; RUSERA_SURFACE_DESC_PREFIX]);
    let base = legacy.0.as_mut_ptr();
    unsafe {
        ptr::write_unaligned(base.cast::<u32>(), RUSERA_SURFACE_DESC_PREFIX as u32);
        ptr::write_unaligned(base.add(4).cast::<u32>(), RUSERA_HOST_ABI_VERSION);
        ptr::write_unaligned(base.add(8).cast::<u32>(), RUSERA_SURFACE_OFFSCREEN);
        ptr::write_unaligned(base.add(12).cast::<u32>(), 0);
        ptr::write_unaligned(base.add(16).cast::<u32>(), 8);
        ptr::write_unaligned(base.add(20).cast::<u32>(), 8);
        ptr::write_unaligned(base.add(24).cast::<f32>(), 1.0);
    }
    let host = unsafe { rusera_host_create(base.cast::<RuseraSurfaceDesc>()) };
    assert!(
        !host.is_null(),
        "28-byte prefix is valid ABI: {}",
        err_text(ptr::null())
    );
    unsafe { rusera_host_destroy(host) };
}

#[test]
fn create_rejects_unknown_surface_kind_as_unsupported() {
    for kind in [
        RUSERA_SURFACE_METAL_LAYER,
        RUSERA_SURFACE_OHOS_NATIVE_WINDOW,
        RUSERA_SURFACE_X11,
        RUSERA_SURFACE_WAYLAND,
        99,
    ] {
        let mut desc = RuseraSurfaceDesc::offscreen(4, 4);
        desc.kind = kind;
        assert!(
            unsafe { rusera_host_create(&desc) }.is_null(),
            "kind {kind} 不该建成功"
        );
        let msg = err_text(ptr::null());
        assert!(
            msg.starts_with("RUSERA_E_UNSUPPORTED") || msg.starts_with("RUSERA_E_INVALID_ARG"),
            "kind {kind} 的错误码不对：{msg}"
        );
    }
}

#[test]
fn offscreen_create_destroy_round_trip() {
    let desc = RuseraSurfaceDesc::offscreen(16, 8);
    let host = unsafe { rusera_host_create(&desc) };
    assert!(
        !host.is_null(),
        "离屏宿主创建失败：{}",
        err_text(ptr::null())
    );
    // 有效句柄且无错误：last_error 为空串、len 为 0。
    assert_eq!(unsafe { rusera_host_last_error_len(host) }, 0);
    assert_eq!(err_text(host), "");
    // 适配器摘要：创建后未提交帧也应给后端/适配器名。
    let summary = unsafe { CStr::from_ptr(rusera_host_adapter_summary(host)) }
        .to_string_lossy()
        .into_owned();
    assert!(summary.contains('/'), "adapter_summary 格式不对：{summary}");
    unsafe { rusera_host_destroy(host) };
}

#[test]
fn destroy_null_is_noop_and_invalid_handle_is_reported() {
    unsafe { rusera_host_destroy(ptr::null_mut()) };
    // 句柄为 0（= 无效）时，所有入口返回 E_INVALID_HANDLE，且不崩。
    let host: *mut RuseraHost = ptr::null_mut();
    assert_eq!(
        unsafe { rusera_host_resize_surface(host, 8, 8) },
        RUSERA_E_INVALID_HANDLE
    );
    assert_eq!(
        unsafe { rusera_host_set_texture_policy(host, 0) },
        RUSERA_E_INVALID_HANDLE
    );
    assert_eq!(
        unsafe { rusera_host_set_post_fx(host, ptr::null(), 7) },
        RUSERA_E_INVALID_HANDLE
    );
    assert_eq!(
        unsafe { rusera_host_read_pixels(host, ptr::null_mut(), 0) },
        RUSERA_E_INVALID_HANDLE
    );
    assert!(unsafe { rusera_host_adapter_summary(ptr::null()) }.is_null());
}

#[test]
fn create_error_is_thread_local() {
    // 主线程制造一次创建失败。
    let host = unsafe { rusera_host_create(ptr::null()) };
    assert!(host.is_null());
    assert!(!err_text(ptr::null()).is_empty());

    // 另一线程的线程局部错误必须干净（实例/静态错误都按线程隔离）。
    let other = std::thread::spawn(|| err_text(ptr::null())).join().unwrap();
    assert_eq!(other, "", "线程局部错误串串了：{other}");
}

#[test]
fn two_threads_create_and_destroy_concurrently() {
    // 契约只承诺「不崩」：并发创建是两个独立实例，实例内部互斥。
    let handles: Vec<_> = (0..2)
        .map(|_| {
            std::thread::spawn(move || {
                let desc = RuseraSurfaceDesc::offscreen(8, 8);
                let host = unsafe { rusera_host_create(&desc) };
                assert!(!host.is_null(), "并发创建失败：{}", err_text(ptr::null()));
                let mut out = [0u8; 8];
                // 长度不匹配必须被拒（无 panic、无越界）。
                assert_eq!(
                    unsafe { rusera_host_read_pixels(host, out.as_mut_ptr(), out.len()) },
                    RUSERA_E_INVALID_ARG
                );
                unsafe { rusera_host_destroy(host) };
            })
        })
        .collect();
    for h in handles {
        h.join().expect("并发 create/destroy 崩了");
    }
}

#[test]
fn header_declares_exactly_the_v2_surface() {
    let header =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/include/rusera_host.h"))
            .expect("读不到 include/rusera_host.h");
    assert!(
        header.contains("#define RUSERA_HOST_ABI_MAJOR 2u"),
        "头文件 major 不是 2"
    );
    assert!(
        header.contains("#define RUSERA_HOST_ABI_MINOR 0u"),
        "头文件 minor 不是 0"
    );
    assert!(
        header.contains("#define RUSERA_HOST_ABI_VERSION 0x00020000u"),
        "头文件 ABI 版本不是 0x00020000"
    );
    assert!(
        header.contains("RUSERA_STATIC_ASSERT(sizeof(RuseraInputEvent) == 76"),
        "缺少输入事件布局断言"
    );
    assert!(
        header.contains("RUSERA_STATIC_ASSERT(sizeof(RuseraSurfaceDesc) == 48"),
        "缺少表面描述布局断言"
    );
    assert!(
        header.contains("RUSERA_STATIC_ASSERT(sizeof(RuseraFrameStats) == 416"),
        "缺少统计布局断言"
    );
    assert!(
        header.contains("#define RUSERA_MISSING_TEXTURE_IDS_CAP 32u"),
        "缺少淘汰回执容量常量"
    );
    assert!(
        header.contains("RUSERA_STATIC_ASSERT(sizeof(RuseraHostProbe) == 120"),
        "缺少探针布局断言"
    );

    // 20 个 v2 入口一个都不能少（request_capture 与 last_probe 为向后兼容的增量入口）。
    let expected = [
        "rusera_host_abi_version",
        "rusera_host_abi_version_string",
        "rusera_host_create",
        "rusera_host_destroy",
        "rusera_host_last_error",
        "rusera_host_last_error_len",
        "rusera_host_register_font",
        "rusera_host_upload_assets",
        "rusera_host_upload_ktx2",
        "rusera_host_set_texture_policy",
        "rusera_host_set_post_fx",
        "rusera_host_submit_frame",
        "rusera_host_request_capture",
        "rusera_host_read_pixels",
        "rusera_host_resize_surface",
        "rusera_host_set_input_callback",
        "rusera_host_dispatch_input",
        "rusera_host_last_stats",
        "rusera_host_last_probe",
        "rusera_host_text_geometry",
        "rusera_host_adapter_summary",
    ];
    for name in expected {
        assert!(header.contains(&format!("{name}(")), "头文件缺 {name}");
    }
    // v1 的符号名不许残留（不留双轨）。
    for stale in [
        "rusera_host_new_offscreen(",
        "rusera_host_new_win32(",
        "rusera_host_render(",
        "rusera_host_read_rgba(",
        "rusera_host_free(",
        "rusera_host_version(",
    ] {
        assert!(!header.contains(stale), "头文件仍声明 v1 符号 {stale}");
    }
}

/// 表面描述符里 `window`/`display` 的只读访问：确认 48 B 尾部字段在 Rust 侧口径一致。
#[test]
fn surface_desc_tail_fields_are_null_for_offscreen() {
    let desc = RuseraSurfaceDesc::offscreen(4, 4);
    assert_eq!(
        desc.struct_size as usize,
        std::mem::size_of::<RuseraSurfaceDesc>()
    );
    assert!(desc.window.is_null());
    assert!(desc.display.is_null());
    assert_eq!(desc.scale, 1.0);
    let null_window: *mut c_void = ptr::null_mut();
    assert!(null_window.is_null());
}
