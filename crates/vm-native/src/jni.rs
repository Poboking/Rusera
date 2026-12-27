//! JNI 出口（Kotlin 侧 `com.rusera.port.core.nativevm.NativeFlatApi` 逐字符对应）。
//!
//! 冷边界：每个语句块一次 `buildBlock` 调用，回传 `ByteArray`；热执行路径内零 JNI。
//! 句柄由内部表管理，Kotlin 永远拿不到裸指针。

use crate::Image;
use jni::errors::Result as JniResult;
use jni::objects::{JByteArray, JClass, JIntArray, JLongArray, JObject, JObjectArray, JString};
use jni::sys::{jint, jlong, jobjectArray, jstring};
use jni::{Env, EnvUnowned, Outcome};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

static REGISTRY: OnceLock<Mutex<HashMap<i64, Arc<Image>>>> = OnceLock::new();
static NEXT_ID: AtomicI64 = AtomicI64::new(1);
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());
static META_ERROR: Mutex<String> = Mutex::new(String::new());

/// `parseMeta` 返回的 `Object[44]` 槽位，与 Kotlin `NativeBootMetaTables` 的读取顺序一一对应。
use crate::meta_slots as meta_slot;

fn lock_slot<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // 中毒继续用：持锁期间的 panic 已由 guard_jni 截住，绝不让锁毒化引发第二次 panic。
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_meta_error(msg: impl Into<String>) {
    *lock_slot(&META_ERROR) = msg.into();
}

fn registry() -> &'static Mutex<HashMap<i64, Arc<Image>>> {
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn set_error(msg: impl Into<String>) {
    *lock_slot(&LAST_ERROR) = msg.into();
}

fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "（非字符串 panic 负载）".to_owned()
    }
}

/// JNI `extern "system"` 边界的 panic 闸。
///
/// `extern "system"` 属于非 unwind ABI：本层 Rust panic 若逃出导出函数，Rust 运行时会直接
/// `abort()`（SIGABRT），Java `try/catch` 与 `runCatching` 根本接不到，Kotlin 侧设计好的
/// 「原生解析/建块失败回落纯 Kotlin」会被放大成无栈闪退。这里截住 panic 并返回各函数的
/// 既有失败哨兵（`0` / `null` / `()`），详情写入对应的 `lastError` 通道供降级判读。
fn guard_jni<T>(body: impl FnOnce() -> T, on_panic: impl FnOnce(String) -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(v) => v,
        Err(payload) => on_panic(panic_detail(payload.as_ref())),
    }
}

/// 不在 Rust 侧调用会向 JVM 抛 RuntimeException 的 `resolve`：`with_env` 的
/// `Outcome::{Err,Panic}` 一律折成哨兵并通过 `lastError` 上报，调用方不会收到 Java 异常。
fn settle_jni<T, E: std::fmt::Display>(
    outcome: Outcome<T, E>,
    on_fail: impl FnOnce(String) -> T,
) -> T {
    match outcome {
        Outcome::Ok(value) => value,
        Outcome::Err(err) => on_fail(format!("JNI attach failed: {err}")),
        Outcome::Panic(payload) => on_fail(panic_detail(payload.as_ref())),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_rusera_port_core_nativevm_NativeFlatApi_openImage<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
    enums: JByteArray<'local>,
) -> jlong {
    guard_jni(
        || {
            let outcome = env
                .with_env(|env| -> JniResult<jlong> {
                    #[allow(deprecated)]
                    let path_str = match env.get_string(&path) {
                        Ok(v) => v.to_string(),
                        Err(e) => {
                            set_error(format!("openImage: 路径解码失败: {e}"));
                            return Ok(0);
                        }
                    };
                    let blob = match env.convert_byte_array(&enums) {
                        Ok(v) => v,
                        Err(e) => {
                            set_error(format!("openImage: 枚举表解码失败: {e}"));
                            return Ok(0);
                        }
                    };
                    match Image::open(&path_str, &blob) {
                        Ok(img) => {
                            let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
                            lock_slot(registry()).insert(id, Arc::new(img));
                            Ok(id)
                        }
                        Err(e) => {
                            set_error(e);
                            Ok(0)
                        }
                    }
                })
                .into_outcome();
            settle_jni(outcome, |msg| {
                set_error(msg);
                0
            })
        },
        |msg| {
            set_error(msg);
            0
        },
    )
}

#[no_mangle]
pub extern "system" fn Java_com_rusera_port_core_nativevm_NativeFlatApi_closeImage<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    guard_jni(
        || {
            if handle != 0 {
                lock_slot(registry()).remove(&handle);
            }
        },
        |msg| {
            set_error(msg);
        },
    )
}

fn to_int_array<'local>(env: &mut Env<'local>, data: &[i32]) -> JniResult<JObject<'local>> {
    let arr = JIntArray::new(env, data.len())?;
    arr.set_region(env, 0, data)?;
    Ok(JObject::from(arr))
}

/// 直接从 Rust `&str` 走 `NewString(jchar*)` 建 Java String 数组：
/// 不生成 MUTF-8 中间缓冲、逐串 `DeleteLocalRef`（块内串数可达数千，避免局部引用表膨胀）。
fn to_string_array<'local>(
    env: &mut Env<'local>,
    strings: &[(u32, &str)],
) -> JniResult<JObject<'local>> {
    to_java_string_array(env, strings.iter().map(|(_, text)| *text))
}

/// 字符串数组唯一 JNI 构造核：`NewString(jchar*, len)` 直建、复用 UTF-16 缓冲、逐串
/// `DeleteLocalRef`。UTF-16 编码交给标准库 `str::encode_utf16`：BMP（含嵌入 U+0000）保持
/// 单个 code unit，四字节 Unicode 标量展开为代理对；显式传 `utf16.len()`，NUL 不作为终止符。
fn to_java_string_array<'local, 'a, I>(
    env: &mut Env<'local>,
    strings: I,
) -> JniResult<JObject<'local>>
where
    I: ExactSizeIterator<Item = &'a str>,
{
    let str_class = env.find_class(jni::jni_str!("java/lang/String"))?;
    let raw = env.get_raw();
    // SAFETY: raw 来自当前线程有效 Env；接口表调用遵循 JNI 规范。
    let iface: *const jni::sys::JNINativeInterface_ = unsafe { *raw };
    let mut utf16: Vec<u16> = Vec::with_capacity(128);
    let sarr = unsafe {
        ((*iface).v1_1.NewObjectArray)(
            raw,
            strings.len() as jint,
            str_class.as_raw(),
            std::ptr::null_mut(),
        )
    };
    if env.exception_check() || sarr.is_null() {
        return Err(jni::errors::Error::JavaException);
    }
    for (i, text) in strings.enumerate() {
        encode_java_string_utf16(text, &mut utf16);
        let js = unsafe { ((*iface).v1_1.NewString)(raw, utf16.as_ptr(), utf16.len() as jint) };
        if env.exception_check() || js.is_null() {
            return Err(jni::errors::Error::JavaException);
        }
        unsafe {
            ((*iface).v1_1.SetObjectArrayElement)(raw, sarr, i as jint, js);
            ((*iface).v1_1.DeleteLocalRef)(raw, js as jni::sys::jobject);
        }
        if env.exception_check() {
            return Err(jni::errors::Error::JavaException);
        }
    }
    Ok(unsafe { JObject::from_raw(env, sarr as jni::sys::jobject) })
}

/// 直接产出 `Object[] { int[] ops, int[] heads, int[] lines, int[] stream, int[] extraIds,
/// String[] strings }`：每块一次 JNI 调用即可让 Kotlin 侧直接持有最终数组，
/// 不再经 `byte[]` 中转与 Kotlin 侧逐字节解析/严格 UTF-8 再解码（零二次拷贝）。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_core_nativevm_NativeFlatApi_buildBlock<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    from: jint,
    until: jint,
) -> jobjectArray {
    guard_jni(
        || {
            let outcome = env
                .with_env(|env: &mut Env<'_>| -> JniResult<jobjectArray> {
                    if from < 0 || until < 0 {
                        set_error(format!("buildBlock: 区间非法 [{from}, {until})"));
                        return Ok(std::ptr::null_mut());
                    }
                    let img = lock_slot(registry()).get(&handle).cloned();
                    let Some(img) = img else {
                        set_error(format!("buildBlock: 句柄无效 {handle}"));
                        return Ok(std::ptr::null_mut());
                    };
                    let block = match img.build_block(from as u32, until as u32) {
                        Ok(b) => b,
                        Err(e) => {
                            set_error(e);
                            return Ok(std::ptr::null_mut());
                        }
                    };
                    let out = JObjectArray::<JObject>::new(env, 6, &JObject::null())?;
                    let ops = to_int_array(env, &block.ops)?;
                    out.set_element(env, 0, &ops)?;
                    let heads = to_int_array(env, &block.heads)?;
                    out.set_element(env, 1, &heads)?;
                    let lines = to_int_array(env, &block.lines)?;
                    out.set_element(env, 2, &lines)?;
                    let stream = to_int_array(env, &block.stream)?;
                    out.set_element(env, 3, &stream)?;
                    let extra = to_int_array(env, &block.extra_ids)?;
                    out.set_element(env, 4, &extra)?;
                    let sobj = to_string_array(env, &block.strings)?;
                    out.set_element(env, 5, &sobj)?;
                    let out_obj: JObject = out.into();
                    Ok(out_obj.into_raw() as jobjectArray)
                })
                .into_outcome();
            settle_jni(outcome, |msg| {
                set_error(msg);
                std::ptr::null_mut()
            })
        },
        |msg| {
            set_error(msg);
            std::ptr::null_mut()
        },
    )
}

#[no_mangle]
pub extern "system" fn Java_com_rusera_port_core_nativevm_NativeFlatApi_lastError<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jstring {
    guard_jni(
        || {
            let outcome = env
                .with_env(|env: &mut Env<'_>| -> JniResult<jstring> {
                    let msg = lock_slot(&LAST_ERROR).clone();
                    match env.new_string(msg) {
                        Ok(s) => Ok(s.into_raw()),
                        Err(_) => Ok(std::ptr::null_mut()),
                    }
                })
                .into_outcome();
            settle_jni(outcome, |msg| {
                set_error(msg);
                std::ptr::null_mut()
            })
        },
        |_msg| std::ptr::null_mut(),
    )
}

fn to_int_array_obj<'local>(env: &mut Env<'local>, data: &[i32]) -> JniResult<JObject<'local>> {
    let arr = JIntArray::new(env, data.len())?;
    arr.set_region(env, 0, data)?;
    Ok(JObject::from(arr))
}

fn to_long_array_obj<'local>(env: &mut Env<'local>, data: &[i64]) -> JniResult<JObject<'local>> {
    let arr = JLongArray::new(env, data.len())?;
    arr.set_region(env, 0, data)?;
    Ok(JObject::from(arr))
}

/// 字符串驻留池 → `String[]`：直接 `NewString(jchar*)`，每串建完即 `DeleteLocalRef`。
fn to_string_pool_obj<'local>(
    env: &mut Env<'local>,
    strings: &[Box<str>],
) -> JniResult<JObject<'local>> {
    to_java_string_array(env, strings.iter().map(|s| s.as_ref()))
}

/// 复用缓冲写入 Java `String` 所需的 UTF-16 代码元；由 std 处理 BMP、补充平面代理对。
fn encode_java_string_utf16(text: &str, utf16: &mut Vec<u16>) {
    utf16.clear();
    utf16.extend(text.encode_utf16());
}

/// 解析 `program.meta` 为固定 44 槽的数组束（槽位与 Kotlin `NativeBootMetaBridge` 常量一一对应）。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_core_nativevm_NativeBootMetaApi_parseMeta<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
    op_names: JString<'local>,
) -> jobjectArray {
    guard_jni(
        || {
            let outcome = env
                .with_env(|env: &mut Env<'_>| -> JniResult<jobjectArray> {
                    #[allow(deprecated)]
                    let path_str = match env.get_string(&path) {
                        Ok(v) => v.to_string(),
                        Err(e) => {
                            set_meta_error(format!("parseMeta: 路径解码失败: {e}"));
                            return Ok(std::ptr::null_mut());
                        }
                    };
                    #[allow(deprecated)]
                    let ops = match env.get_string(&op_names) {
                        Ok(v) => v.to_string(),
                        Err(e) => {
                            set_meta_error(format!("parseMeta: 运算符名表解码失败: {e}"));
                            return Ok(std::ptr::null_mut());
                        }
                    };
                    let data = match crate::meta::parse_file(&path_str, &ops) {
                        Ok(d) => d,
                        Err(e) => {
                            set_meta_error(e);
                            return Ok(std::ptr::null_mut());
                        }
                    };
                    env.ensure_local_capacity(64)?;
                    let out =
                        JObjectArray::<JObject>::new(env, meta_slot::COUNT, &JObject::null())?;
                    macro_rules! put_int {
                        ($idx:expr, $v:expr) => {{
                            let o = to_int_array_obj(env, $v)?;
                            out.set_element(env, $idx, &o)?;
                        }};
                    }
                    macro_rules! put_long {
                        ($idx:expr, $v:expr) => {{
                            let o = to_long_array_obj(env, $v)?;
                            out.set_element(env, $idx, &o)?;
                        }};
                    }
                    macro_rules! put_str {
                        ($idx:expr, $v:expr) => {{
                            let o = to_string_pool_obj(env, $v)?;
                            out.set_element(env, $idx, &o)?;
                        }};
                    }
                    put_str!(meta_slot::STRINGS, &data.strings);
                    put_int!(meta_slot::HEADER, &data.header);
                    put_int!(meta_slot::LABEL_SET_KEYS, &data.label_set_keys);
                    put_int!(meta_slot::LABEL_SET_OFF, &data.label_set_off);
                    put_int!(meta_slot::LABEL_NAMES, &data.label_names);
                    put_int!(meta_slot::LABEL_PCS, &data.label_pcs);
                    put_int!(meta_slot::FILE_KEYS, &data.file_keys);
                    put_int!(meta_slot::FILE_VALUES, &data.file_values);
                    put_int!(meta_slot::DATASEC_IDX, &data.datasec_idx);
                    put_int!(meta_slot::DATASEC_GROUP_OFF, &data.datasec_group_off);
                    put_int!(meta_slot::GROUP_EXPR_OFF, &data.group_expr_off);
                    put_int!(meta_slot::GROUP_EXPR_IDS, &data.group_expr_ids);
                    put_int!(meta_slot::NODE_TAG, &data.node_tag);
                    put_int!(meta_slot::NODE_LINE, &data.node_line);
                    put_int!(meta_slot::NODE_COL, &data.node_col);
                    put_long!(meta_slot::NODE_IVAL, &data.node_ival);
                    put_int!(meta_slot::NODE_STR1, &data.node_str1);
                    put_int!(meta_slot::NODE_STR2, &data.node_str2);
                    put_int!(meta_slot::NODE_AUX, &data.node_aux);
                    put_int!(meta_slot::NODE_CHILD_OFF, &data.node_child_off);
                    put_int!(meta_slot::NODE_CHILD_CNT, &data.node_child_cnt);
                    put_int!(meta_slot::CHILDREN, &data.children);
                    put_int!(meta_slot::FUNCTIONS, &data.functions);
                    put_int!(meta_slot::GLOBAL_DIMS, &data.global_dims);
                    put_int!(meta_slot::PRIVATE_DIMS, &data.private_dims);
                    put_int!(meta_slot::PRIVATE_DIMS_DIMS, &data.private_dims_dims);
                    put_long!(meta_slot::PRIVATE_DEF_INTS, &data.private_def_ints);
                    put_int!(meta_slot::PRIVATE_DEF_STR_IDS, &data.private_def_str_ids);
                    put_long!(
                        meta_slot::PRIVATE_DEF_FLOAT_BITS,
                        &data.private_def_float_bits
                    );
                    put_int!(meta_slot::MACRO_KEYS, &data.macro_keys);
                    put_int!(meta_slot::MACRO_VALUES, &data.macro_values);
                    put_int!(meta_slot::CONST_KEYS, &data.const_keys);
                    put_long!(meta_slot::CONST_VALUES, &data.const_values);
                    put_int!(meta_slot::STR_CONST_KEYS, &data.str_const_keys);
                    put_int!(meta_slot::STR_CONST_VALUES, &data.str_const_values);
                    put_int!(meta_slot::LOAD_WARN_FILE, &data.load_warn_file);
                    put_int!(meta_slot::LOAD_WARN_LINE, &data.load_warn_line);
                    put_int!(meta_slot::LOAD_WARN_MSG, &data.load_warn_msg);
                    put_int!(meta_slot::PARAM_KEYS, &data.param_keys);
                    put_int!(meta_slot::PARAM_ARG_OFF, &data.param_arg_off);
                    put_int!(meta_slot::PARAM_ARG_NODES, &data.param_arg_nodes);
                    put_int!(meta_slot::METHOD_KEYS, &data.method_keys);
                    put_int!(meta_slot::METHOD_CODES, &data.method_codes);
                    put_int!(
                        meta_slot::PRIVATE_OWNER_DEF_INDEX,
                        &data.private_owner_def_index
                    );
                    let out_obj: JObject = out.into();
                    Ok(out_obj.into_raw() as jobjectArray)
                })
                .into_outcome();
            settle_jni(outcome, |msg| {
                set_meta_error(msg);
                std::ptr::null_mut()
            })
        },
        |msg| {
            set_meta_error(msg);
            std::ptr::null_mut()
        },
    )
}

#[no_mangle]
pub extern "system" fn Java_com_rusera_port_core_nativevm_NativeBootMetaApi_lastError<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jstring {
    guard_jni(
        || {
            let outcome = env
                .with_env(|env: &mut Env<'_>| -> JniResult<jstring> {
                    let msg = lock_slot(&META_ERROR).clone();
                    match env.new_string(msg) {
                        Ok(s) => Ok(s.into_raw()),
                        Err(_) => Ok(std::ptr::null_mut()),
                    }
                })
                .into_outcome();
            settle_jni(outcome, |msg| {
                set_meta_error(msg);
                std::ptr::null_mut()
            })
        },
        |_msg| std::ptr::null_mut(),
    )
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn shared_string_pool_buffer_encodes_bmp_and_supplementary_as_java_utf16() {
        let mut utf16 = vec![0xFFFF, 0xEEEE];
        encode_java_string_utf16("A中😀𝄞", &mut utf16);
        assert_eq!(utf16, [0x0041, 0x4E2D, 0xD83D, 0xDE00, 0xD834, 0xDD1E]);
        // 缓冲复用必须清掉上一次较长字符串的尾部残留。
        encode_java_string_utf16("Z", &mut utf16);
        assert_eq!(utf16, [0x005A]);
        encode_java_string_utf16("", &mut utf16);
        assert!(utf16.is_empty());
    }

    #[test]
    fn settle_jni_maps_outcome_panic_to_sentinel_and_last_error_without_java_throw() {
        let ok_outcome: Outcome<jlong, jni::errors::Error> = Outcome::Ok(42);
        let ok = settle_jni(ok_outcome, |_| 0);
        assert_eq!(ok, 42);
        let payload: Box<dyn std::any::Any + Send> = Box::new("native panic probe");
        let panic_outcome: Outcome<jlong, jni::errors::Error> = Outcome::Panic(payload);
        let mut seen = String::new();
        let failed = settle_jni(panic_outcome, |msg| {
            seen = msg;
            0
        });
        assert_eq!(
            failed, 0,
            "Outcome::Panic must become Rust-side sentinel, not RuntimeException"
        );
        assert!(seen.contains("native panic probe"));
    }

    #[test]
    fn guard_returns_value_without_invoking_fallback_on_success() {
        let called = std::cell::Cell::new(false);
        let v = guard_jni(
            || 42i64,
            |_| {
                called.set(true);
                0
            },
        );
        assert_eq!(v, 42);
        assert!(!called.get());
    }

    #[test]
    fn guard_catches_str_and_string_panics_into_last_error() {
        let mut seen = String::new();
        let h = guard_jni(
            || -> jlong { panic!("simulated slice index out of bounds") },
            |msg| {
                seen = format!("openImage Rust panic: {msg}");
                0
            },
        );
        assert_eq!(h, 0);
        assert!(seen.contains("simulated slice index out of bounds"));

        let mut seen2 = String::new();
        let p: jobjectArray = guard_jni(
            || -> jobjectArray { panic!("{}", String::from("string payload")) },
            |msg| {
                seen2 = msg;
                std::ptr::null_mut()
            },
        );
        assert!(p.is_null());
        assert!(seen2.contains("string payload"));
    }

    #[test]
    fn guard_handles_non_string_payload_and_poisoned_locks() {
        let mut seen = String::new();
        let h = guard_jni(
            || -> jlong { std::panic::panic_any(7usize) },
            |msg| {
                seen = msg;
                0
            },
        );
        assert_eq!(h, 0);
        assert!(seen.contains("非字符串"));

        let slot = Arc::new(Mutex::new(String::new()));
        let worker = Arc::clone(&slot);
        let _ = thread::spawn(move || {
            let _g = worker.lock().unwrap();
            panic!("poison mutex");
        })
        .join();
        assert!(lock_slot(&slot).is_empty());
        *lock_slot(&slot) = "recovered".to_owned();
        assert_eq!(lock_slot(&slot).as_str(), "recovered");
    }

    #[test]
    fn every_jni_export_is_wrapped_by_guard_jni() {
        let src = include_str!("jni.rs");
        let parts: Vec<&str> = src.split("#[no_mangle]").collect();
        let mut count = 0usize;
        for part in parts.iter().skip(1) {
            if part.contains("pub extern \"system\" fn Java_") {
                count += 1;
                assert!(part.contains("guard_jni("), "JNI 导出缺少 guard_jni");
            }
        }
        assert_eq!(count, 6, "vm-native JNI 导出数变更，需同步核对契约");
    }

    #[test]
    fn java_string_utf16_preserves_nul_and_expands_four_byte_scalars() {
        let mut buf = vec![0xFFFFu16; 9];
        let text = "A\0B😀𠮷\u{10FFFF}Z";
        encode_java_string_utf16(text, &mut buf);
        let expected: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(
            buf, expected,
            "reused buffer must clear old content and encode exact units"
        );
        assert_eq!(buf[0], 0x0041);
        assert_eq!(buf[1], 0x0000, "embedded NUL is a normal UTF-16 code unit");
        assert_eq!(buf[2], 0x0042);
        assert_eq!(&buf[3..5], &[0xD83D, 0xDE00]);
        assert_eq!(&buf[5..7], &[0xD842, 0xDFB7]);
        assert_eq!(&buf[7..9], &[0xDBFF, 0xDFFF]);
        assert_eq!(
            buf.len(),
            expected.len(),
            "explicit length is passed to NewString"
        );

        encode_java_string_utf16("", &mut buf);
        assert!(buf.is_empty(), "empty input clears the reusable buffer");
    }
}
