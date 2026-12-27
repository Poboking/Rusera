//! 跨平台宿主 C ABI v2（`rusera_host.h`）的 Rust 实现。
//!
//! # 边界
//!
//! 桌面、Android、iOS、鸿蒙及后续平台**只**通过这一组 `rusera_host_*` 符号调渲染宿主；
//! C ABI 不含帧内容语义 —— 帧内容仍是 FrameIR v4 字节，逐帧只解码不解释。
//!
//! - 句柄 `RuseraHost` 不透明；句柄内互斥，所以全部入口可从任意线程调用。
//! - 除 `last_error` 外的成功调用清空实例错误；失败把原因写进实例错误（线程局部兜底给
//!   `last_error(NULL)`，用于 `create` 失败这种还没有句柄的路径）。
//! - 每个入口 `catch_unwind`：panic 不跨 FFI，统一映射成 `RUSERA_E_PANIC`。
//! - 输入只做透传：命中/按钮写回/焦点全在平台壳层与 VM，本层不复制任何语义。
//!
//! # 与旧 `desktop-ffi` 的关系
//!
//! 旧 crate 已删除（不留双轨）。v2 把「离屏 / 窗口」从两个构造函数收敛成一份
//! [`RuseraSurfaceDesc`]，并补齐 Android 侧所需的统计、文本几何、资源带与后处理入口，
//! 语义蓝本是旧 `desktop-ffi` 与 `android-jni` 两处的合集（两处不一致处以 `rusera_host.h` 为准）。

use std::cell::RefCell;
use std::ffi::{c_char, c_void, CString};
use std::mem::{offset_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use canvas::{Canvas, CanvasConfig};

pub mod abi;

pub use abi::*;

// ---------------------------------------------------------------------------
// 错误通道
// ---------------------------------------------------------------------------

thread_local! {
    /// 线程局部的创建/静态错误：`create` 失败时还没有句柄，只能挂在这里。
    static STATIC_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_static_error(msg: &str) {
    STATIC_ERROR.with(|slot| *slot.borrow_mut() = CString::new(msg).unwrap_or_default());
}

/// 返回码的符号名，只用于错误文案（调用方拿到的仍是码本身）。
pub fn code_name(code: i32) -> &'static str {
    match code {
        RUSERA_OK => "RUSERA_OK",
        RUSERA_E_INVALID_ARG => "RUSERA_E_INVALID_ARG",
        RUSERA_E_INVALID_HANDLE => "RUSERA_E_INVALID_HANDLE",
        RUSERA_E_DECODE => "RUSERA_E_DECODE",
        RUSERA_E_PANIC => "RUSERA_E_PANIC",
        RUSERA_E_UNSUPPORTED => "RUSERA_E_UNSUPPORTED",
        RUSERA_E_SURFACE => "RUSERA_E_SURFACE",
        RUSERA_E_BUSY => "RUSERA_E_BUSY",
        RUSERA_E_LIMIT => "RUSERA_E_LIMIT",
        _ => "RUSERA_E_UNKNOWN",
    }
}

/// 一次调用失败：码 + 文案（文案进实例错误或线程局部错误）。
#[derive(Debug)]
pub struct Fail {
    code: i32,
    msg: String,
}

impl Fail {
    fn new(code: i32, msg: impl Into<String>) -> Self {
        let msg = msg.into();
        Self {
            code,
            msg: format!("{}: {msg}", code_name(code)),
        }
    }
}

fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

fn panic_message(name: &str, payload: &(dyn std::any::Any + Send)) -> String {
    format!(
        "{}: panic in {name}: {}",
        code_name(RUSERA_E_PANIC),
        panic_detail(payload)
    )
}

/// 所有入口共用的闸：`catch_unwind` + 错误通道写入/清空。
///
/// `body` 里**不许**在持锁期间调用外部回调（`dispatch_input` 因此先取回调再放锁）。
fn accomplish<T>(
    host: Option<&RuseraHost>,
    name: &str,
    body: impl FnOnce() -> Result<T, Fail>,
) -> Result<T, Fail> {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(Ok(v)) => {
            if let Some(h) = host {
                h.clear_error();
            }
            Ok(v)
        }
        Ok(Err(f)) => {
            if let Some(h) = host {
                h.set_error(&f.msg);
            }
            Err(f)
        }
        Err(payload) => {
            let detail = panic_detail(payload.as_ref());
            let f = Fail::new(RUSERA_E_PANIC, format!("panic in {name}: {detail}"));
            if let Some(h) = host {
                h.set_error(&f.msg);
            }
            Err(f)
        }
    }
}

// ---------------------------------------------------------------------------
// 句柄
// ---------------------------------------------------------------------------

/// 已注册的输入回调；`user` 存成整数以免裸指针把 `RuseraHost` 拖成非 `Send`。
#[derive(Clone, Copy)]
struct InputSlot {
    cb: RuseraInputCallback,
    user: usize,
}

struct Inner {
    /// `Option` 只为 `Drop` 里能**先**丢画布再还窗口引用（字段析构顺序靠不住）。
    canvas: Option<Canvas>,
    last_error: CString,
    /// 当前表面像素尺寸（`resize_surface` 更新；`read_pixels` 的长度判据）。
    width: u32,
    height: u32,
    input: Option<InputSlot>,
    /// `adapter_summary` 的返回缓冲：指针在下次调用前有效。
    summary: CString,
    /// 最近一次 `submit_frame` 的 host 侧分段（纳秒；仅探针开启时更新）。
    probe: HostProbe,
}

/// host-ffi 侧探针分段（`canvas::probe` 之外的边界开销）。
#[derive(Clone, Copy, Default)]
struct HostProbe {
    decode_ns: u64,
    lock_ns: u64,
    submit_ns: u64,
    total_ns: u64,
}

/// 宿主句柄。除 `destroy` 外全部入口只借用它。
pub struct RuseraHost {
    kind: u32,
    inner: Mutex<Inner>,
    /// 只对 `ANDROID_NATIVE_WINDOW` 非零：`ANativeWindow*`，destroy 时 release。
    owned_window: usize,
}

impl RuseraHost {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // 中毒继续用：持锁期间的 panic 已被 accomplish 捕获，数据仍然自洽。
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_error(&self, msg: &str) {
        self.lock().last_error = CString::new(msg).unwrap_or_default();
    }

    fn clear_error(&self) {
        let mut inner = self.lock();
        if !inner.last_error.as_bytes().is_empty() {
            inner.last_error = CString::default();
        }
    }
}

impl Drop for RuseraHost {
    fn drop(&mut self) {
        // 画布必须先于 ANativeWindow 消失：wgpu 只存句柄值、不接管引用计数。
        let inner = self
            .inner
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        drop_canvas_before_window(&mut inner.canvas, self.owned_window, |window| {
            unsafe { android_window_release(window as *mut c_void) };
        });
    }
}

/// wgpu 只保存裸窗口句柄：必须先显式 drop Canvas，再 release ANativeWindow。
/// 独立成泛型函数让“先画布后窗口”的次序可做不依赖 GPU 的析构回归。
fn drop_canvas_before_window<C, F: FnOnce(usize)>(
    canvas: &mut Option<C>,
    owned_window: usize,
    release: F,
) {
    drop(canvas.take());
    if owned_window != 0 {
        release(owned_window);
    }
}

// ---------------------------------------------------------------------------
// ANativeWindow（libandroid.so；非 android target 给空实现，只为主机侧 check）
// ---------------------------------------------------------------------------

#[cfg(target_os = "android")]
#[link(name = "android")]
extern "C" {
    #[allow(non_snake_case)]
    fn ANativeWindow_release(window: *mut c_void);
}

#[cfg(target_os = "android")]
unsafe fn android_window_release(window: *mut c_void) {
    unsafe { ANativeWindow_release(window) };
}

#[cfg(not(target_os = "android"))]
unsafe fn android_window_release(_window: *mut c_void) {}

// ---------------------------------------------------------------------------
// 创建 / 销毁
// ---------------------------------------------------------------------------

/// 建宿主。失败返回 NULL，原因取 `rusera_host_last_error(NULL)`（线程局部）。
///
/// # Safety
/// `desc` 必须指向至少 `struct_size` 字节可读的 `RuseraSurfaceDesc` 兼容布局；
/// 旧调用方只需提供已知前缀（28 B），尾字段仅在 `struct_size` 覆盖时读取。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_create(desc: *const RuseraSurfaceDesc) -> *mut RuseraHost {
    match catch_unwind(AssertUnwindSafe(|| create_inner(desc))) {
        Ok(Ok(p)) => p,
        Ok(Err(f)) => {
            set_static_error(&f.msg);
            std::ptr::null_mut()
        }
        Err(payload) => {
            set_static_error(&panic_message("rusera_host_create", payload.as_ref()));
            std::ptr::null_mut()
        }
    }
}

unsafe fn create_inner(desc: *const RuseraSurfaceDesc) -> Result<*mut RuseraHost, Fail> {
    if desc.is_null() {
        return Err(Fail::new(RUSERA_E_INVALID_ARG, "surface desc 为空"));
    }
    // 不能先造 `&RuseraSurfaceDesc`：ABI 允许 28 B 的旧前缀分配，完整引用本身就是 UB。
    unsafe fn field<T: Copy>(desc: *const RuseraSurfaceDesc, off: usize) -> T {
        unsafe { std::ptr::read_unaligned((desc as *const u8).add(off).cast::<T>()) }
    }
    let struct_size =
        unsafe { field::<u32>(desc, offset_of!(RuseraSurfaceDesc, struct_size)) } as usize;
    if struct_size < RUSERA_SURFACE_DESC_PREFIX {
        return Err(Fail::new(
            RUSERA_E_INVALID_ARG,
            format!("struct_size {struct_size} 小于已知前缀 {RUSERA_SURFACE_DESC_PREFIX}"),
        ));
    }
    let abi_version = unsafe { field::<u32>(desc, offset_of!(RuseraSurfaceDesc, abi_version)) };
    if abi_version >> 16 != RUSERA_HOST_ABI_MAJOR {
        return Err(Fail::new(
            RUSERA_E_INVALID_ARG,
            format!("abi_version 0x{abi_version:08X} 的 major 不是 {RUSERA_HOST_ABI_MAJOR}"),
        ));
    }
    let width_px = unsafe { field::<u32>(desc, offset_of!(RuseraSurfaceDesc, width_px)) };
    let height_px = unsafe { field::<u32>(desc, offset_of!(RuseraSurfaceDesc, height_px)) };
    if width_px == 0 || height_px == 0 {
        return Err(Fail::new(
            RUSERA_E_INVALID_ARG,
            format!("surface 尺寸非法：{width_px}x{height_px}"),
        ));
    }
    // 尾部字段只在调用方声明覆盖它们时才读（更小的 struct_size 视为 NULL）。
    let covers = |off: usize, size: usize| struct_size >= off + size;
    let window = if covers(
        offset_of!(RuseraSurfaceDesc, window),
        size_of::<*mut c_void>(),
    ) {
        unsafe { field::<*mut c_void>(desc, offset_of!(RuseraSurfaceDesc, window)) }
    } else {
        std::ptr::null_mut()
    };
    let display = if covers(
        offset_of!(RuseraSurfaceDesc, display),
        size_of::<*mut c_void>(),
    ) {
        unsafe { field::<*mut c_void>(desc, offset_of!(RuseraSurfaceDesc, display)) }
    } else {
        std::ptr::null_mut()
    };
    let kind = unsafe { field::<u32>(desc, offset_of!(RuseraSurfaceDesc, kind)) };
    let (w, h) = (width_px, height_px);
    let (canvas, owned_window) = match kind {
        RUSERA_SURFACE_OFFSCREEN => (Canvas::headless(CanvasConfig::new(w, h)), 0usize),
        RUSERA_SURFACE_WIN32 => build_win32(window, display, w, h)?,
        RUSERA_SURFACE_ANDROID_NATIVE_WINDOW => build_android(window, w, h)?,
        other => {
            return Err(Fail::new(
                RUSERA_E_UNSUPPORTED,
                format!("不支持的 surface kind {other}（本轮只有 OFFSCREEN / WIN32 / ANDROID）"),
            ))
        }
    };
    let canvas =
        canvas.map_err(|e| Fail::new(RUSERA_E_SURFACE, format!("建 surface 画布失败: {e}")))?;
    let host = Box::new(RuseraHost {
        kind,
        inner: Mutex::new(Inner {
            canvas: Some(canvas),
            last_error: CString::default(),
            width: w,
            height: h,
            input: None,
            summary: CString::default(),
            probe: HostProbe::default(),
        }),
        owned_window,
    });
    Ok(Box::into_raw(host))
}

#[cfg(target_os = "windows")]
fn build_win32(
    window: *mut c_void,
    display: *mut c_void,
    w: u32,
    h: u32,
) -> Result<(Result<Canvas, String>, usize), Fail> {
    use std::num::NonZeroIsize;
    use wgpu::rwh::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};

    let hwnd = NonZeroIsize::new(window as isize)
        .ok_or_else(|| Fail::new(RUSERA_E_INVALID_ARG, "WIN32 surface 的 window 句柄为空"))?;
    let mut wh = Win32WindowHandle::new(hwnd);
    if !display.is_null() {
        // HWND / HINSTANCE 不转移所有权，宿主只借用。
        wh.hinstance = NonZeroIsize::new(display as isize);
    }
    let canvas = Canvas::from_raw_handle(
        CanvasConfig::new(w, h),
        RawWindowHandle::Win32(wh),
        RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
    );
    Ok((canvas, 0))
}

#[cfg(not(target_os = "windows"))]
fn build_win32(
    _window: *mut c_void,
    _display: *mut c_void,
    _w: u32,
    _h: u32,
) -> Result<(Result<Canvas, String>, usize), Fail> {
    Err(Fail::new(
        RUSERA_E_UNSUPPORTED,
        "WIN32 surface 仅 Windows 可用",
    ))
}

#[cfg(target_os = "android")]
fn build_android(
    window: *mut c_void,
    w: u32,
    h: u32,
) -> Result<(Result<Canvas, String>, usize), Fail> {
    use wgpu::rwh::{
        AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    let non_null = std::ptr::NonNull::new(window)
        .ok_or_else(|| Fail::new(RUSERA_E_INVALID_ARG, "ANDROID_NATIVE_WINDOW 的 window 为空"))?;
    let canvas = Canvas::from_raw_handle(
        CanvasConfig::new(w, h),
        RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(non_null.cast())),
        RawDisplayHandle::Android(AndroidDisplayHandle::new()),
    );
    // 创建成功后引用计数移交宿主：destroy 时在画布之后 release。
    Ok((canvas, window as usize))
}

#[cfg(not(target_os = "android"))]
fn build_android(
    _window: *mut c_void,
    _w: u32,
    _h: u32,
) -> Result<(Result<Canvas, String>, usize), Fail> {
    Err(Fail::new(
        RUSERA_E_UNSUPPORTED,
        "ANDROID_NATIVE_WINDOW surface 仅 android target 可用",
    ))
}

/// 释放宿主。NULL 空操作；同句柄二次 destroy 是调用方违规（C ABI 无注册表，只释放一次）。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_destroy(host: *mut RuseraHost) {
    if host.is_null() {
        return;
    }
    guard_void("rusera_host_destroy", || unsafe {
        drop(Box::from_raw(host))
    });
}

fn guard_void(name: &str, body: impl FnOnce()) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(body)) {
        set_static_error(&panic_message(name, payload.as_ref()));
    }
}

// ---------------------------------------------------------------------------
// 版本与错误字符串
// ---------------------------------------------------------------------------

/// `(major << 16) | minor` — 当前 `0x00020000`。
#[no_mangle]
pub extern "C" fn rusera_host_abi_version() -> u32 {
    catch_unwind(AssertUnwindSafe(|| RUSERA_HOST_ABI_VERSION)).unwrap_or(RUSERA_HOST_ABI_VERSION)
}

static VERSION_STRING: &[u8] = b"2.0\0";

/// `"2.0"`（NUL 结尾的静态字节，不需释放）。
#[no_mangle]
pub extern "C" fn rusera_host_abi_version_string() -> *const c_char {
    catch_unwind(AssertUnwindSafe(|| VERSION_STRING.as_ptr().cast()))
        .unwrap_or_else(|_| VERSION_STRING.as_ptr().cast())
}

/// 最近一次错误（UTF-8、NUL 结尾）。`host == NULL` 读线程局部的创建/静态错误。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_last_error(host: *const RuseraHost) -> *const c_char {
    match catch_unwind(AssertUnwindSafe(|| unsafe { last_error_inner(host) })) {
        Ok(p) => p,
        Err(payload) => {
            let msg = panic_message("rusera_host_last_error", payload.as_ref());
            set_static_error(&msg);
            STATIC_ERROR.with(|slot| slot.borrow().as_ptr())
        }
    }
}

unsafe fn last_error_inner(host: *const RuseraHost) -> *const c_char {
    match host.as_ref() {
        Some(h) => {
            let copy = h.lock().last_error.clone();
            thread_local_return_cstr(copy)
        }
        None => STATIC_ERROR.with(|slot| slot.borrow().as_ptr()),
    }
}

thread_local! {
    /// 返回值拷贝槽：指针在调用线程下一次 host API 调用前有效，不跨线程共享，
    /// 也不指向受 Mutex 保护、可在 unlock 后被并发写/释放的内部 CString。
    static RETURN_CSTR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn thread_local_return_cstr(c: CString) -> *const c_char {
    RETURN_CSTR.with(|slot| {
        *slot.borrow_mut() = Some(c);
        let guard = slot.borrow();
        let bytes = guard.as_ref().expect("just stored").as_bytes_with_nul();
        // Thread-local CString 的堆内存在下一次本线程调用前不会被替换/释放。
        bytes.as_ptr() as *const c_char
    })
}

/// 最近一次错误的字节长度（不含 NUL）。0 = 无错误。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_last_error_len(host: *const RuseraHost) -> u32 {
    catch_unwind(AssertUnwindSafe(|| match host.as_ref() {
        Some(h) => h.lock().last_error.as_bytes().len() as u32,
        None => STATIC_ERROR.with(|slot| slot.borrow().as_bytes().len() as u32),
    }))
    .unwrap_or_else(|payload| {
        let msg = panic_message("rusera_host_last_error_len", payload.as_ref());
        set_static_error(&msg);
        msg.len() as u32
    })
}

// ---------------------------------------------------------------------------
// 资源：字体 / 资源带 / KTX2
// ---------------------------------------------------------------------------

/// 注册随包字体（`family` 是帧内 `TextStyle.font_id` 的原名）。成功返回非负 id。
///
/// # 为什么 id 要抹掉最高位
///
/// 族名 id 是 `frame_ir::font_id` 的 32 位 FNV-1a 哈希（如 `Saitamaar` 的哈希最高位为 1）。
/// 错误码占用负半轴，若原样回传就会出现「成功返回负数」的自相矛盾。本 ABI 因此统一返回
/// `id & 0x7FFF_FFFF`：它只作**成功判据/不透明标识**；帧内寻址用的仍是族名派生出的
/// `frame_ir::font_id`（Kotlin 侧 `FrameIrIds.fontId` 同源），不经本入口回传。
///
/// # Safety
/// `family` / `ttf` 必须各自指向声明长度的可读内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_register_font(
    host: *mut RuseraHost,
    family: *const u8,
    family_len: usize,
    ttf: *const u8,
    ttf_len: usize,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_register_font", || {
        if family.is_null() || (ttf.is_null() && ttf_len != 0) {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "family/ttf 入参为空"));
        }
        if ttf_len == 0 {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "字体字节为空"));
        }
        // 解码在锁外：family 是 UTF-8 文本，ttf 是大块载荷，都不该压着渲染线程。
        let family = std::str::from_utf8(unsafe { std::slice::from_raw_parts(family, family_len) })
            .map_err(|e| Fail::new(RUSERA_E_INVALID_ARG, format!("字体 family 不是 UTF-8: {e}")))?
            .to_owned();
        let bytes = unsafe { std::slice::from_raw_parts(ttf, ttf_len) }.to_vec();
        let mut inner = h.lock();
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        Ok((canvas.register_font(&family, bytes) & 0x7fff_ffff) as i32)
    });
    match r {
        Ok(id) => id,
        Err(f) => f.code,
    }
}

/// 加载期一次性投递资源带（`frame_ir::AssetBundle` 字节），回填 `[uploaded, skipped, rejected]`。
/// `out_counts` 可空；解码失败不改已有资源。
///
/// # Safety
/// `bundle` 必须指向 `len` 字节可读内存；`out_counts` 非空时必须可写 3 个 `u32`。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_upload_assets(
    host: *mut RuseraHost,
    bundle: *const u8,
    len: usize,
    out_counts: *mut u32,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_upload_assets", || {
        if bundle.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "资源带指针为空"));
        }
        let raw = unsafe { std::slice::from_raw_parts(bundle, len) };
        let decoded = frame_ir::AssetBundle::decode(raw)
            .map_err(|e| Fail::new(RUSERA_E_DECODE, format!("AssetBundle 解码失败: {e}")))?;
        let (uploaded, skipped, rejected) = {
            let mut inner = h.lock();
            let canvas = inner
                .canvas
                .as_mut()
                .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
            canvas.upload_assets(&decoded)
        };
        if !out_counts.is_null() {
            unsafe {
                out_counts.write(uploaded);
                out_counts.add(1).write(skipped);
                out_counts.add(2).write(rejected);
            }
        }
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 带外 KTX2（Basis Universal）→ 按端能力转码进显存。帧里只出现 `handle`
/// （= `frame_ir::texture_id`），同 `generation` 幂等。
///
/// # Safety
/// `ktx2` 必须指向 `len` 字节可读内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_upload_ktx2(
    host: *mut RuseraHost,
    handle: u64,
    generation: u32,
    ktx2: *const u8,
    len: usize,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_upload_ktx2", || {
        if ktx2.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "ktx2 指针为空"));
        }
        let bytes = unsafe { std::slice::from_raw_parts(ktx2, len) };
        // 带外纹理只有句柄跨 ABI；名字用于 Canvas 内部日志，不参与寻址。
        let name = format!("ktx2#{handle}");
        let mut inner = h.lock();
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        canvas
            .upload_ktx2(
                &name,
                handle,
                generation,
                bytes,
                frame_ir::TexSemantic::Linear,
                frame_ir::WrapMode::Clamp,
            )
            .map(|_| ())
            .map_err(|e| Fail::new(RUSERA_E_DECODE, format!("KTX2 解码/转码失败: {e}")))
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

// ---------------------------------------------------------------------------
// 会话级参数
// ---------------------------------------------------------------------------

/// 选档策略：`0=AUTO, 1=RGBA8, 2=BC7, 3=ETC2_RGBA8, 4=ASTC_4X4`；越界返回 `RUSERA_E_INVALID_ARG`。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_set_texture_policy(host: *mut RuseraHost, policy: u32) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_set_texture_policy", || {
        let resolved = match policy {
            0 => canvas::images::FormatPolicy::Auto,
            1 => canvas::images::FormatPolicy::Force(frame_ir::TexFormat::Rgba8),
            2 => canvas::images::FormatPolicy::Force(frame_ir::TexFormat::Bc7),
            3 => canvas::images::FormatPolicy::Force(frame_ir::TexFormat::Etc2Rgba8),
            4 => canvas::images::FormatPolicy::Force(frame_ir::TexFormat::Astc4x4),
            other => {
                return Err(Fail::new(
                    RUSERA_E_INVALID_ARG,
                    format!("texture policy {other} 越界（0..=4）"),
                ))
            }
        };
        let mut inner = h.lock();
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        canvas.set_texture_policy(resolved);
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 后处理参数下发（会话级）：`count` 必须为 7，任一值 NaN/Inf 或强度为负即拒收。
///
/// # Safety
/// `values` 必须指向 `count` 个 `f32`。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_set_post_fx(
    host: *mut RuseraHost,
    values: *const f32,
    count: usize,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_set_post_fx", || {
        if values.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "post_fx 参数为空"));
        }
        if count != canvas::post::PostFx::SLICE_LEN {
            return Err(Fail::new(
                RUSERA_E_INVALID_ARG,
                format!(
                    "post_fx 长度 {count} != {}",
                    canvas::post::PostFx::SLICE_LEN
                ),
            ));
        }
        let slice = unsafe { std::slice::from_raw_parts(values, count) };
        let post = canvas::post::PostFx::from_slice(slice)
            .map_err(|e| Fail::new(RUSERA_E_INVALID_ARG, format!("后处理参数被拒: {e}")))?;
        let mut inner = h.lock();
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        canvas.set_post(post);
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

// ---------------------------------------------------------------------------
// 帧
// ---------------------------------------------------------------------------

/// 请求在下次 `submit` 时抓取一帧 Win32 surface 上屏帧供 `read_pixels` 读取（一次有效）。
///
/// 默认提交不做 GPU 回读；只有显式截图路径需要调用本入口。离屏宿主为兼容的无操作
/// （`read_pixels` 直接读离屏目标）；Android surface 返回 [`RUSERA_E_UNSUPPORTED`]。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_request_capture(host: *mut RuseraHost) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_request_capture", || {
        if h.kind == RUSERA_SURFACE_ANDROID_NATIVE_WINDOW {
            return Err(Fail::new(
                RUSERA_E_UNSUPPORTED,
                "ANDROID surface 没有 CPU 可读目标，不支持抓帧",
            ));
        }
        let mut inner = h.lock();
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        if h.kind == RUSERA_SURFACE_WIN32 {
            canvas.request_capture();
        }
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 提交一帧 FrameIR v4 字节；解码后可提交即返回 0，不等 GPU 完成。
///
/// 默认不抓帧；Win32 窗口档仅有先前显式 `rusera_host_request_capture` 请求时才会在
/// 本次提交中抓取一帧（供随后的 `read_pixels` 读取）。
///
/// # Safety
/// `frame_ir` 必须指向 `len` 字节可读内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_submit_frame(
    host: *mut RuseraHost,
    frame_ir: *const u8,
    len: usize,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_submit_frame", || {
        if frame_ir.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "frame_ir 指针为空"));
        }
        let bytes = unsafe { std::slice::from_raw_parts(frame_ir, len) };
        let probe_on = canvas::probe::enabled();
        let t_all = if probe_on { Some(Instant::now()) } else { None };
        let t_decode = if probe_on { Some(Instant::now()) } else { None };
        // 解码在锁外：帧是几十 KB 级载荷，解码失败不许影响已有状态。
        let frame = frame_ir::Frame::decode(bytes)
            .map_err(|e| Fail::new(RUSERA_E_DECODE, format!("FrameIR 解码失败: {e}")))?;
        let decode_ns = t_decode.map(|t| t.elapsed().as_nanos() as u64).unwrap_or(0);
        let t_lock = if probe_on { Some(Instant::now()) } else { None };
        let mut inner = h.lock();
        let lock_ns = t_lock.map(|t| t.elapsed().as_nanos() as u64).unwrap_or(0);
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        let t_submit = if probe_on { Some(Instant::now()) } else { None };
        canvas.submit(&frame);
        if probe_on {
            let submit_ns = t_submit.map(|t| t.elapsed().as_nanos() as u64).unwrap_or(0);
            let total_ns = t_all.map(|t| t.elapsed().as_nanos() as u64).unwrap_or(0);
            inner.probe = HostProbe {
                decode_ns,
                lock_ns,
                submit_ns,
                total_ns,
            };
        }
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 读回当前帧 RGBA8 行主序。`out_len` 必须等于当前表面 `width*height*4`。
///
/// 离屏档读离屏目标；Win32 档读最近一次显式请求所抓的上屏帧（未请求或已取走返回
/// [`RUSERA_E_SURFACE`]）；Android surface 无 CPU 可读目标。
///
/// # Safety
/// `out` 必须指向 `out_len` 字节可写内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_read_pixels(
    host: *mut RuseraHost,
    out: *mut u8,
    out_len: usize,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_read_pixels", || {
        if h.kind == RUSERA_SURFACE_ANDROID_NATIVE_WINDOW {
            return Err(Fail::new(
                RUSERA_E_UNSUPPORTED,
                "ANDROID surface 没有 CPU 可读目标（read_pixels 仅离屏与 Win32 窗口可用）",
            ));
        }
        if out.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "读回缓冲为空"));
        }
        let mut inner = h.lock();
        let (width, height) = (inner.width, inner.height);
        let want = width as usize * height as usize * 4;
        // 参数校验必须在 GPU 回读和一次性 take_capture 之前：否则错长度返回后抓到的
        // 上屏帧已被取走，调用方用正确长度重试只会得到 SURFACE。
        if out_len != want {
            return Err(Fail::new(
                RUSERA_E_INVALID_ARG,
                format!("out_len {out_len} != 表面 {width}x{height} 的 {want}"),
            ));
        }
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        let pixels = if h.kind == RUSERA_SURFACE_WIN32 {
            let Some(capture) = canvas.take_capture() else {
                return Err(Fail::new(
                    RUSERA_E_SURFACE,
                    "Win32 窗口没有待取的上屏抓帧（未请求抓帧或已被取走）",
                ));
            };
            capture.rgba
        } else {
            canvas.read_pixels()
        };
        if pixels.len() != want {
            return Err(Fail::new(
                RUSERA_E_SURFACE,
                format!(
                    "读回字节 {} != {want}（帧头画布尺寸与表面尺寸不一致？）",
                    pixels.len()
                ),
            ));
        }
        unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), out, want) };
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// CAP-00 诊断：presenter 源纹理当前尺寸（`read_presented_source_rgba` 的长度判据）。
///
/// # Safety
/// `out_w` / `out_h` 必须指向可写 `u32`。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_presented_source_size(
    host: *mut RuseraHost,
    out_w: *mut u32,
    out_h: *mut u32,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_presented_source_size", || {
        if out_w.is_null() || out_h.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "尺寸输出指针为空"));
        }
        let inner = h.lock();
        let canvas = inner
            .canvas
            .as_ref()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        let (w, hgt) = canvas
            .presented_source_size()
            .ok_or_else(|| Fail::new(RUSERA_E_SURFACE, "presenter 源纹理尚未建立（先提交一帧）"))?;
        unsafe {
            *out_w = w;
            *out_h = hgt;
        }
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// CAP-00 诊断：显式回读 presenter 源纹理为紧凑 RGBA8（`out_len` 必须等于 `w*h*4`）。
///
/// 与 `read_pixels` 不同：Android surface 档同样可用（读的是画进 `presenter.source` 的离屏
/// 场景纹理，不依赖交换链后缓冲）；调用会做一次 GPU 同步等待，生产帧路径不调用它。
///
/// # Safety
/// `out` 必须指向 `out_len` 字节可写内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_read_presented_source_rgba(
    host: *mut RuseraHost,
    out: *mut u8,
    out_len: usize,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_read_presented_source_rgba", || {
        if out.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "读回缓冲为空"));
        }
        let (size, pixels) = {
            let mut inner = h.lock();
            let canvas = inner
                .canvas
                .as_mut()
                .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
            let Some(size) = canvas.presented_source_size() else {
                return Err(Fail::new(
                    RUSERA_E_SURFACE,
                    "presenter 源纹理尚未建立（先提交一帧）",
                ));
            };
            let pixels = canvas.read_presented_source_rgba();
            (size, pixels)
        };
        let (width, height) = size;
        let want = width as usize * height as usize * 4;
        if out_len != want {
            return Err(Fail::new(
                RUSERA_E_INVALID_ARG,
                format!("out_len {out_len} != presenter 源 {width}x{height} 的 {want}"),
            ));
        }
        if pixels.len() != want {
            return Err(Fail::new(
                RUSERA_E_SURFACE,
                format!("回读字节 {} != {want}", pixels.len()),
            ));
        }
        unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), out, want) };
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 只改表面像素尺寸（画布逻辑尺寸的唯一来源是 FrameIR 帧头）。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_resize_surface(
    host: *mut RuseraHost,
    width: u32,
    height: u32,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_resize_surface", || {
        if width == 0 || height == 0 {
            return Err(Fail::new(
                RUSERA_E_INVALID_ARG,
                format!("resize 尺寸非法：{width}x{height}"),
            ));
        }
        let mut inner = h.lock();
        let canvas = inner
            .canvas
            .as_mut()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        if h.kind == RUSERA_SURFACE_OFFSCREEN {
            // 离屏档的渲染目标就是画布本身，改尺寸即重建目标。
            canvas.resize(width, height);
        } else {
            canvas.resize_surface(width, height);
        }
        inner.width = width;
        inner.height = height;
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

// ---------------------------------------------------------------------------
// 输入
// ---------------------------------------------------------------------------

/// 注册输入回调；`cb == NULL` 清除（此后 `dispatch_input` 是空操作）。
///
/// # Safety
/// `user` 原样透传，生命周期由调用方保证。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_set_input_callback(
    host: *mut RuseraHost,
    cb: Option<RuseraInputCallback>,
    user: *mut c_void,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_set_input_callback", || {
        h.lock().input = cb.map(|cb| InputSlot {
            cb,
            user: user as usize,
        });
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 把一次输入事件原样交给已注册回调（在调用线程同步执行，**不持**宿主锁）。
///
/// 事件先归一成完整结构再交给回调：调用方给的是短前缀时，回调也只会看到 0 值尾巴。
///
/// # Safety
/// `ev` 必须指向至少 `struct_size` 字节可读内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_dispatch_input(
    host: *mut RuseraHost,
    ev: *const RuseraInputEvent,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_dispatch_input", || {
        let normalized = unsafe { read_input_event(ev)? };
        // 先取回调再放锁：回调内允许再调 host API（新的调用点自己抢锁）。
        let slot = h.lock().input;
        if let Some(slot) = slot {
            unsafe { (slot.cb)(slot.user as *mut c_void, &normalized) };
        }
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

unsafe fn field_u32(ev: *const RuseraInputEvent, off: usize) -> u32 {
    unsafe { std::ptr::read_unaligned((ev as *const u8).add(off).cast::<u32>()) }
}

unsafe fn field_f32(ev: *const RuseraInputEvent, off: usize) -> f32 {
    unsafe { std::ptr::read_unaligned((ev as *const u8).add(off).cast::<f32>()) }
}

/// 按调用方声明的 `struct_size` 逐字段取值；短前缀只读它覆盖到的部分。
unsafe fn read_input_event(ev: *const RuseraInputEvent) -> Result<RuseraInputEvent, Fail> {
    if ev.is_null() {
        return Err(Fail::new(RUSERA_E_INVALID_ARG, "输入事件为空"));
    }
    let struct_size = unsafe { field_u32(ev, offset_of!(RuseraInputEvent, struct_size)) } as usize;
    if struct_size < RUSERA_INPUT_PREFIX {
        return Err(Fail::new(
            RUSERA_E_INVALID_ARG,
            format!("输入事件 struct_size {struct_size} 小于已知前缀 {RUSERA_INPUT_PREFIX}"),
        ));
    }
    let mut out = RuseraInputEvent::default();
    out.kind = unsafe { field_u32(ev, offset_of!(RuseraInputEvent, kind)) };
    out.x = unsafe { field_f32(ev, offset_of!(RuseraInputEvent, x)) };
    out.y = unsafe { field_f32(ev, offset_of!(RuseraInputEvent, y)) };
    if out.kind > RUSERA_INPUT_KIND_MAX {
        return Err(Fail::new(
            RUSERA_E_INVALID_ARG,
            format!(
                "输入事件 kind {} 越界（0..={RUSERA_INPUT_KIND_MAX}）",
                out.kind
            ),
        ));
    }
    let covers = |off: usize, size: usize| struct_size >= off + size;
    if covers(offset_of!(RuseraInputEvent, delta_x), 4) {
        out.delta_x = unsafe { field_f32(ev, offset_of!(RuseraInputEvent, delta_x)) };
    }
    if covers(offset_of!(RuseraInputEvent, delta_y), 4) {
        out.delta_y = unsafe { field_f32(ev, offset_of!(RuseraInputEvent, delta_y)) };
    }
    if covers(offset_of!(RuseraInputEvent, buttons), 4) {
        out.buttons = unsafe { field_u32(ev, offset_of!(RuseraInputEvent, buttons)) };
    }
    if covers(offset_of!(RuseraInputEvent, modifiers), 4) {
        out.modifiers = unsafe { field_u32(ev, offset_of!(RuseraInputEvent, modifiers)) };
    }
    if covers(offset_of!(RuseraInputEvent, keycode), 4) {
        out.keycode = unsafe { field_u32(ev, offset_of!(RuseraInputEvent, keycode)) };
    }
    if covers(offset_of!(RuseraInputEvent, focused), 4) {
        out.focused = unsafe { field_u32(ev, offset_of!(RuseraInputEvent, focused)) };
    }
    if covers(offset_of!(RuseraInputEvent, text_len), 4) {
        out.text_len = unsafe { field_u32(ev, offset_of!(RuseraInputEvent, text_len)) };
        if out.text_len as usize > RUSERA_INPUT_TEXT_CAP {
            return Err(Fail::new(
                RUSERA_E_LIMIT,
                format!(
                    "TEXT 文本 {} 字节超过上限 {RUSERA_INPUT_TEXT_CAP}（适配层须分片）",
                    out.text_len
                ),
            ));
        }
        if out.text_len > 0 {
            let off = offset_of!(RuseraInputEvent, text);
            if !covers(off, out.text_len as usize) {
                return Err(Fail::new(
                    RUSERA_E_INVALID_ARG,
                    "struct_size 未覆盖声明的 text_len",
                ));
            }
            let src = unsafe { (ev as *const u8).add(off) };
            unsafe {
                std::ptr::copy_nonoverlapping(src, out.text.as_mut_ptr(), out.text_len as usize)
            };
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 读数
// ---------------------------------------------------------------------------

/// 最近一帧读数。`out.struct_size` 小于 16 返回 `RUSERA_E_INVALID_ARG`；
/// 调用方声明多少字节就只写多少（更小的前缀只收到前缀）。
///
/// # Safety
/// `out` 必须指向至少 `out.struct_size` 字节可写内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_last_stats(
    host: *mut RuseraHost,
    out: *mut RuseraFrameStats,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_last_stats", || {
        if out.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "stats 输出为空"));
        }
        let wanted = unsafe { (*out).struct_size } as usize;
        if wanted < RUSERA_FRAME_STATS_PREFIX {
            return Err(Fail::new(
                RUSERA_E_INVALID_ARG,
                format!("stats struct_size {wanted} 小于已知前缀 {RUSERA_FRAME_STATS_PREFIX}"),
            ));
        }
        let stats = {
            let inner = h.lock();
            let canvas = inner
                .canvas
                .as_ref()
                .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
            canvas.last_stats.clone()
        };
        let mut missing_texture_ids = [0u64; RUSERA_MISSING_TEXTURE_IDS_CAP];
        let missing_n = stats
            .missing_texture_ids
            .len()
            .min(RUSERA_MISSING_TEXTURE_IDS_CAP);
        missing_texture_ids[..missing_n].copy_from_slice(&stats.missing_texture_ids[..missing_n]);
        let full = RuseraFrameStats {
            struct_size: size_of::<RuseraFrameStats>() as u32,
            abi_version: RUSERA_HOST_ABI_VERSION,
            instances: u64::from(stats.instances),
            draw_calls: u64::from(stats.draw_calls),
            instance_bytes: stats.instance_bytes,
            cpu_prepare_us: stats.cpu_prepare_us,
            gpu_frame_us: stats.gpu_frame_us,
            glyph_uploads: u64::from(stats.glyph_uploads),
            // 定点化：f32 → 万分之一，避免为一个读数多开一个 float 通道。
            atlas_fill_bits: (f64::from(stats.atlas_fill) * 10_000.0).round() as u64,
            image_bytes: stats.image_bytes,
            image_base_bytes: stats.image_base_bytes,
            image_peak_bytes: stats.image_peak_bytes,
            image_fallbacks: u64::from(stats.image_fallbacks),
            fmt_rgba8: u64::from(stats.image_formats[0]),
            fmt_etc2: u64::from(stats.image_formats[1]),
            fmt_astc: u64::from(stats.image_formats[2]),
            fmt_bc7: u64::from(stats.image_formats[3]),
            missing_texture_count: stats.missing_texture_ids.len() as u64,
            missing_texture_ids,
            missing_texture_ids_truncated: u64::from(stats.missing_texture_ids_truncated),
            effect_runs: u64::from(stats.effect_runs),
            effect_fallbacks: u64::from(stats.effect_fallbacks),
        };
        let n = wanted.min(size_of::<RuseraFrameStats>());
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&full as *const RuseraFrameStats).cast::<u8>(),
                out.cast::<u8>(),
                n,
            )
        };
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 最近一次 `submit_frame` 的分段探针（纳秒）。默认关闭（`RUSERA_WGPU_PROBE`）时全 0。
///
/// `out.struct_size` 小于 16 返回 `RUSERA_E_INVALID_ARG`；只写 min(struct_size, sizeof)。
///
/// # Safety
/// `out` 必须指向至少 `out.struct_size` 字节可写内存。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_last_probe(
    host: *mut RuseraHost,
    out: *mut RuseraHostProbe,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_last_probe", || {
        if out.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "probe 输出为空"));
        }
        let wanted = unsafe { (*out).struct_size } as usize;
        if wanted < RUSERA_HOST_PROBE_PREFIX {
            return Err(Fail::new(
                RUSERA_E_INVALID_ARG,
                format!("probe struct_size {wanted} 小于已知前缀 {RUSERA_HOST_PROBE_PREFIX}"),
            ));
        }
        let (host_probe, canvas_probe) = {
            let inner = h.lock();
            let canvas = inner
                .canvas
                .as_ref()
                .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
            (inner.probe, canvas.last_probe)
        };
        let full = RuseraHostProbe {
            struct_size: size_of::<RuseraHostProbe>() as u32,
            abi_version: RUSERA_HOST_ABI_VERSION,
            decode_ns: host_probe.decode_ns,
            lock_ns: host_probe.lock_ns,
            submit_ns: host_probe.submit_ns,
            total_ns: host_probe.total_ns,
            upload_ns: canvas_probe.upload_ns,
            build_ns: canvas_probe.build_ns,
            target_ns: canvas_probe.target_ns,
            render_ns: canvas_probe.render_ns,
            present_ns: canvas_probe.present_ns,
            capture_ns: canvas_probe.capture_ns,
            capture_copy_ns: canvas_probe.capture_copy_ns,
            capture_wait_ns: canvas_probe.capture_wait_ns,
            capture_swizzle_ns: canvas_probe.capture_swizzle_ns,
            gpu_wait_ns: canvas_probe.gpu_wait_ns,
        };
        let n = wanted.min(size_of::<RuseraHostProbe>());
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&full as *const RuseraHostProbe).cast::<u8>(),
                out.cast::<u8>(),
                n,
            );
        }
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 最近一帧每条文本 run 的几何：每个 run 5 个 float（`runIndex, x0, y0, x1, y1`）。
///
/// 容量不足写所需 float 数并返回 `RUSERA_E_LIMIT`；无帧时写 0 并返回 0。
///
/// # Safety
/// `out` 必须可写 `out_capacity` 个 `f32`；`out_floats_written` 必须可写。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_text_geometry(
    host: *mut RuseraHost,
    out: *mut f32,
    out_capacity: u32,
    out_floats_written: *mut u32,
) -> i32 {
    let Some(h) = host.as_ref() else {
        return RUSERA_E_INVALID_HANDLE;
    };
    let r = accomplish(Some(h), "rusera_host_text_geometry", || {
        if out_floats_written.is_null() {
            return Err(Fail::new(RUSERA_E_INVALID_ARG, "out_floats_written 为空"));
        }
        let vals: Vec<f32> = {
            let inner = h.lock();
            let canvas = inner
                .canvas
                .as_ref()
                .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
            canvas
                .last_text_geometry
                .iter()
                .flat_map(|r| {
                    [
                        r.run_index as f32,
                        r.bounds[0],
                        r.bounds[1],
                        r.bounds[2],
                        r.bounds[3],
                    ]
                })
                .collect()
        };
        unsafe { out_floats_written.write(vals.len() as u32) };
        if vals.is_empty() {
            return Ok(());
        }
        if out.is_null() {
            return Err(Fail::new(
                RUSERA_E_INVALID_ARG,
                "几何输出为空但本帧有文本 run",
            ));
        }
        if (out_capacity as usize) < vals.len() {
            return Err(Fail::new(
                RUSERA_E_LIMIT,
                format!(
                    "几何缓冲 {out_capacity} 个 float 不足（需 {} 个）",
                    vals.len()
                ),
            ));
        }
        unsafe { std::ptr::copy_nonoverlapping(vals.as_ptr(), out, vals.len()) };
        Ok(())
    });
    match r {
        Ok(()) => RUSERA_OK,
        Err(f) => f.code,
    }
}

/// 后端 / 适配器 / 驱动名（与旧 JNI `adapterSummary` 同义）。无效 host 返回 NULL。
#[no_mangle]
pub unsafe extern "C" fn rusera_host_adapter_summary(host: *const RuseraHost) -> *const c_char {
    let Some(h) = host.as_ref() else {
        return std::ptr::null();
    };
    let r = accomplish(Some(h), "rusera_host_adapter_summary", || {
        let mut inner = h.lock();
        let canvas = inner
            .canvas
            .as_ref()
            .ok_or_else(|| Fail::new(RUSERA_E_INVALID_HANDLE, "画布已销毁"))?;
        let text = canvas.adapter_summary();
        let copy = CString::new(text).unwrap_or_default();
        // 保留内部缓存供旧诊断读取，但返回值走线程局部拷贝，解锁后再读也安全。
        inner.summary = copy.clone();
        Ok(thread_local_return_cstr(copy))
    });
    match r {
        Ok(p) => p,
        Err(_) => std::ptr::null(),
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn panic_is_mapped_to_e_panic() {
        let r = accomplish(None, "probe", || -> Result<(), Fail> {
            panic!("注入 panic 验证 catch_unwind 闸");
        });
        let f = r.err().expect("panic 必须被捕获成 Err");
        assert_eq!(f.code, RUSERA_E_PANIC);
        assert!(
            f.msg.starts_with("RUSERA_E_PANIC: panic in probe"),
            "{}",
            f.msg
        );
    }

    #[test]
    fn failure_keeps_code_and_prefixed_message() {
        let f = accomplish(None, "probe", || -> Result<(), Fail> {
            Err(Fail::new(RUSERA_E_DECODE, "坏帧"))
        })
        .err()
        .expect("失败必须是 Err");
        assert_eq!(f.code, RUSERA_E_DECODE);
        assert_eq!(f.msg, "RUSERA_E_DECODE: 坏帧");
    }

    #[test]
    fn success_returns_value_and_no_error() {
        let v = accomplish(None, "probe", || Ok(7u32)).expect("必须成功");
        assert_eq!(v, 7);
    }

    #[test]
    fn abi_version_string_is_2_0() {
        let p = rusera_host_abi_version_string();
        let s = unsafe { std::ffi::CStr::from_ptr(p) };
        assert_eq!(s.to_str().unwrap(), "2.0");
        assert_eq!(rusera_host_abi_version(), 0x0002_0000);
    }

    #[test]
    fn panic_message_preserves_str_and_string_payload_details() {
        let f = accomplish(None, "probe", || -> Result<(), Fail> {
            panic!("detail from literal");
        })
        .err()
        .expect("panic captured");
        assert_eq!(f.code, RUSERA_E_PANIC);
        assert!(f.msg.contains("detail from literal"), "{}", f.msg);
        let f = accomplish(None, "probe", || -> Result<(), Fail> {
            panic!("{}", String::from("detail from owned string"));
        })
        .err()
        .expect("panic captured");
        assert!(f.msg.contains("detail from owned string"), "{}", f.msg);
    }

    #[test]
    fn destroy_panic_is_captured_with_detail_in_static_error() {
        guard_void("rusera_host_destroy_probe", || {
            panic!("destroy detail marker")
        });
        let msg = unsafe { rusera_host_last_error(std::ptr::null()) };
        let msg = unsafe { std::ffi::CStr::from_ptr(msg) }.to_str().unwrap();
        assert!(msg.contains("RUSERA_E_PANIC"), "{msg}");
        assert!(msg.contains("rusera_host_destroy_probe"), "{msg}");
        assert!(msg.contains("destroy detail marker"), "{msg}");
        assert_eq!(
            unsafe { rusera_host_last_error_len(std::ptr::null()) } as usize,
            msg.len()
        );
    }
}

#[cfg(test)]
mod host_drop_tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct DropTrace(Rc<RefCell<Vec<String>>>, &'static str);
    impl Drop for DropTrace {
        fn drop(&mut self) {
            self.0.borrow_mut().push(self.1.to_string());
        }
    }

    #[test]
    fn canvas_is_dropped_before_owned_window_is_released_even_after_poison() {
        let mut mutex = Mutex::new(7u32);
        // 先让互斥量中毒，确认 Drop 走的 get_mut().unwrap_or_else(into_inner) 能取回原值。
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = mutex.lock().unwrap();
            panic!("poison probe");
        }));
        assert!(poisoned.is_err());
        assert_eq!(*mutex.get_mut().unwrap_or_else(|p| p.into_inner()), 7);

        let log = Rc::new(RefCell::new(Vec::new()));
        let mut canvas = Some(DropTrace(log.clone(), "canvas"));
        drop_canvas_before_window(&mut canvas, 0x1234, |w| {
            log.borrow_mut().push(format!("window:{w:#x}"));
        });
        assert_eq!(
            &*log.borrow(),
            &["canvas".to_string(), "window:0x1234".to_string()]
        );
        assert!(
            canvas.is_none(),
            "canvas slot must be explicitly taken before release"
        );

        // 未持有 native window 时只 drop 画布，不调用 release。
        let log2 = Rc::new(RefCell::new(Vec::new()));
        let mut no_window = Some(DropTrace(log2.clone(), "canvas-only"));
        drop_canvas_before_window(&mut no_window, 0, |_| {
            panic!("must not release null window")
        });
        assert_eq!(&*log2.borrow(), &["canvas-only".to_string()]);
    }
}

#[cfg(test)]
mod read_pixels_tests {
    use super::*;

    #[test]
    fn invalid_length_does_not_consume_win32_capture_and_missing_capture_has_surface_message() {
        let desc = RuseraSurfaceDesc::offscreen(4, 4);
        let raw = unsafe { rusera_host_create(&desc) };
        assert!(
            !raw.is_null(),
            "headless offscreen host fixture must construct"
        );
        unsafe {
            let h = &mut *raw;
            // 复用离屏画布产生一次真实 capture；宿主 surface 种类改标 Win32 走 take_capture 支。
            h.kind = RUSERA_SURFACE_WIN32;
            {
                let mut inner = h.lock();
                let canvas = inner.canvas.as_mut().expect("fixture canvas");
                canvas.request_capture();
                let mut builder = frame_ir::FrameBuilder::new(4, 4);
                builder.background(0xFF00_0000);
                let bytes = builder.encode();
                let frame = frame_ir::Frame::decode(&bytes).expect("fixture frame decodes");
                canvas.submit(&frame);
            }
            let mut good = vec![0u8; 4 * 4 * 4];
            assert_eq!(
                rusera_host_read_pixels(raw, good.as_mut_ptr(), good.len() - 1),
                RUSERA_E_INVALID_ARG
            );
            // 错长度校验在此之前会先 take_capture；修复后 capture 仍在，正确长度首次即成功。
            assert_eq!(
                rusera_host_read_pixels(raw, good.as_mut_ptr(), good.len()),
                RUSERA_OK
            );
            // 真正取走后再次读取才报无待取帧，并给出明确原因而不是伪装成尺寸不一致。
            assert_eq!(
                rusera_host_read_pixels(raw, good.as_mut_ptr(), good.len()),
                RUSERA_E_SURFACE
            );
            let msg = h.lock().last_error.to_string_lossy().into_owned();
            assert!(msg.contains("没有待取的上屏抓帧"), "{msg}");
            assert!(!msg.contains("尺寸不一致"), "{msg}");
            rusera_host_destroy(raw);
        }
    }
}
