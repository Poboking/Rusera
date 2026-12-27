//! W28-L4：Kotlin `core/patch/ManifestCodec.kt`（1648 行）完整 Rust 移植。
//!
//! RT2 自研 Manifest 载体（`RT2MANIFEST/3` 至 `/11`）的确定性编解码。段顺序、段内字段
//! 顺序写死；Set/Map 写侧按键自然序排序、读侧严格校验升序无重复；字符串/枚举走 UTF-8
//! 字节小写 hex，Double 走原始位小写 hex；任一坏档抛 [`ManifestFormatException`]，
//! 解码器绝不返回半成品。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/patch/ManifestCodec.kt:199`
//! （`object ManifestCodec`）、`:330`（encode）、`:1454`（decodeAll）。
//!
//! 本模块仅用标准库与 crate 内模型、`#![forbid(unsafe_code)]`；解码复用作用域用 `thread_local!`，探针用
//! `OnceLock<Mutex<_>>`（安全 Rust，无静态可变全局）。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use crate::model::{
    CharaRouteDeclaration, ComponentFieldSpec, ComponentFieldType, ComponentSchema, CsvPatchOp,
    CsvKeywordPatch, CsvValuePatch, DimSpec, EntityArchetype, HookDeclaration, HookPhase,
    InteractionHookDeclaration, InteractionPhase, JobCatchUp, JobDeclaration, JobTemplateDeclaration,
    ModuleDescriptor, ModelError, PhaseDeclaration, RelationshipSchema, ScreenManifestRef,
    SettingDeclaration, SettingType, WriteGrantDeclaration,
};

/// Manifest 载体格式错误（ManifestCodec.kt:18）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFormatException(pub String);

impl ManifestFormatException {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
    pub fn at(line: usize, message: impl Into<String>) -> Self {
        Self(format!("第 {line} 行：{}", message.into()))
    }
}

impl std::fmt::Display for ManifestFormatException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ManifestFormatException {}

/// 解码探针读数（ManifestCodec.kt:522）。
#[derive(Debug, Clone, Copy)]
pub struct DecodeProbe {
    pub elapsed_nanos: u64,
    /// false = 复用作用域缓存实例。
    pub parsed: bool,
}

// ===========================================================================
// 线格式小工具（ManifestCodec.kt:37-89）
// ===========================================================================

const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";

fn hex_of(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX_CHARS[(b >> 4) as usize] as char);
        out.push(HEX_CHARS[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_nibble(c: char, where_: &str) -> Result<u8, ManifestFormatException> {
    match c {
        '0'..='9' => Ok(c as u8 - b'0'),
        'a'..='f' => Ok(c as u8 - b'a' + 10),
        _ => Err(ManifestFormatException::new(format!(
            "{where_}：hex 字符「{c}」非法（只允许小写 0-9a-f，不做大小写归一）"
        ))),
    }
}

/// Kotlin String 的码元字典序（UTF-16），与 Rust str 的 UTF-8 字节序在增补平面上不同。
fn cmp_utf16(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn bytes_of_hex(s: &str, where_: &str) -> Result<Vec<u8>, ManifestFormatException> {
    if !s.is_ascii() {
        return Err(ManifestFormatException::new(format!(
            "{where_}：hex 含非 ASCII 字符（只允许小写 0-9a-f）"
        )));
    }
    if s.len() % 2 != 0 {
        return Err(ManifestFormatException::new(format!(
            "{where_}：hex 长度必须为偶数，实际 {}（「{s}」）",
            s.len()
        )));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in s.as_bytes().chunks_exact(2) {
        let hi = hex_nibble(pair[0] as char, where_)?;
        let lo = hex_nibble(pair[1] as char, where_)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

/// 严格 UTF-8 解码：非法字节序列即坏档（ManifestCodec.kt:70）。
fn utf8_strict(bytes: &[u8]) -> Result<String, ManifestFormatException> {
    String::from_utf8(bytes.to_vec())
        .map_err(|_| ManifestFormatException::new("Manifest 含非法 UTF-8 字节序列（坏档）"))
}

static CSV_OP_MAP: std::sync::LazyLock<HashMap<String, CsvPatchOp>> = std::sync::LazyLock::new(|| [
        (CsvPatchOp::Add.wire_name().to_string(), CsvPatchOp::Add),
        (CsvPatchOp::Replace.wire_name().to_string(), CsvPatchOp::Replace),
        (CsvPatchOp::Remove.wire_name().to_string(), CsvPatchOp::Remove),
    ]
    .into_iter()
    .collect());
static FIELD_TYPE_MAP: std::sync::LazyLock<HashMap<String, ComponentFieldType>> = std::sync::LazyLock::new(|| [
        (ComponentFieldType::Int.wire_name().to_string(), ComponentFieldType::Int),
        (ComponentFieldType::Str.wire_name().to_string(), ComponentFieldType::Str),
    ]
    .into_iter()
    .collect());
static HOOK_PHASE_MAP: std::sync::LazyLock<HashMap<String, HookPhase>> = std::sync::LazyLock::new(|| [
        (HookPhase::Prefix.wire_name().to_string(), HookPhase::Prefix),
        (HookPhase::Postfix.wire_name().to_string(), HookPhase::Postfix),
    ]
    .into_iter()
    .collect());
static INTERACTION_PHASE_MAP: std::sync::LazyLock<HashMap<String, InteractionPhase>> = std::sync::LazyLock::new(|| [
        (InteractionPhase::Precondition.wire_name().to_string(), InteractionPhase::Precondition),
        (InteractionPhase::Pre.wire_name().to_string(), InteractionPhase::Pre),
        (InteractionPhase::Main.wire_name().to_string(), InteractionPhase::Main),
        (InteractionPhase::Post.wire_name().to_string(), InteractionPhase::Post),
        (InteractionPhase::Settlement.wire_name().to_string(), InteractionPhase::Settlement),
    ]
    .into_iter()
    .collect());
static JOB_CATCH_UP_MAP: std::sync::LazyLock<HashMap<String, JobCatchUp>> = std::sync::LazyLock::new(|| [
        (JobCatchUp::MissOnce.wire_name().to_string(), JobCatchUp::MissOnce),
        (JobCatchUp::MissSkip.wire_name().to_string(), JobCatchUp::MissSkip),
        (JobCatchUp::Replay.wire_name().to_string(), JobCatchUp::Replay),
    ]
    .into_iter()
    .collect());
static SETTING_TYPE_MAP: std::sync::LazyLock<HashMap<String, SettingType>> = std::sync::LazyLock::new(|| [
        (SettingType::Int.wire_name().to_string(), SettingType::Int),
        (SettingType::Str.wire_name().to_string(), SettingType::Str),
        (SettingType::Bool.wire_name().to_string(), SettingType::Bool),
        (SettingType::Enum.wire_name().to_string(), SettingType::Enum),
    ]
    .into_iter()
    .collect());

/// hook-targets 侧表补丁（ManifestCodec.kt:97）。
#[derive(Debug, Clone, Copy)]
struct HookTargetPatch {
    index: i32,
    min_matches: i32,
    allow_empty: bool,
    line: usize,
}

/// 从声明序列表算非缺省补丁（ManifestCodec.kt:110）。
fn hook_target_patches(hooks: &[HookDeclaration]) -> Vec<HookTargetPatch> {
    hooks
        .iter()
        .enumerate()
        .filter_map(|(i, h)| {
            if h.min_matches == 1 && !h.allow_empty {
                None
            } else {
                Some(HookTargetPatch { index: i as i32, min_matches: h.min_matches, allow_empty: h.allow_empty, line: 0 })
            }
        })
        .collect()
}

// ===========================================================================
// 顶层段表（ManifestCodec.kt:287-327）
// ===========================================================================

const SECTIONS: &[&str] = &[
    "meta",
    "requires",
    "load-after",
    "external-calls",
    "override-functions",
    "global-dims",
    "private-dims",
    "csv-patches",
    "csv-value-patches",
    "entity-refs",
    "component-schemas",
    "entity-archetypes",
    "relationship-schemas",
    "hooks",
    "interaction-hooks",
    "phase-jobs",
    "exported-macros",
    "artifact-sha256",
];
const SETTINGS_SECTIONS: &[&str] = &["meta", "requires", "load-after", "external-calls", "override-functions", "global-dims", "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas", "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs", "exported-macros", "artifact-sha256", "settings"];
const MINAPI_SECTIONS: &[&str] = &[
    "meta", "requires", "load-after", "external-calls", "override-functions", "global-dims",
    "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas",
    "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs",
    "exported-macros", "artifact-sha256", "settings", "min-api",
];
const POSITION_SECTIONS: &[&str] = &[
    "meta", "requires", "load-after", "external-calls", "override-functions", "global-dims",
    "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas",
    "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs",
    "exported-macros", "artifact-sha256", "settings", "min-api", "declaration-positions",
];
const GRANT_SECTIONS: &[&str] = &[
    "meta", "requires", "load-after", "external-calls", "override-functions", "global-dims",
    "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas",
    "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs",
    "exported-macros", "artifact-sha256", "settings", "min-api", "declaration-positions",
    "write-grants",
];
const SCREEN_SECTIONS: &[&str] = &[
    "meta", "requires", "load-after", "external-calls", "override-functions", "global-dims",
    "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas",
    "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs",
    "exported-macros", "artifact-sha256", "settings", "min-api", "declaration-positions",
    "write-grants", "screens",
];
const HOOK_TARGET_SECTIONS: &[&str] = &[
    "meta", "requires", "load-after", "external-calls", "override-functions", "global-dims",
    "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas",
    "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs",
    "exported-macros", "artifact-sha256", "settings", "min-api", "declaration-positions",
    "write-grants", "screens", "hook-targets",
];
const SCOPED_WRITE_SECTIONS: &[&str] = &[
    "meta", "requires", "load-after", "external-calls", "override-functions", "global-dims",
    "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas",
    "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs",
    "exported-macros", "artifact-sha256", "settings", "min-api", "declaration-positions",
    "write-grants", "screens", "hook-targets", "character-write-grants", "array-write-grants",
];

const MAGIC: &str = "RT2MANIFEST/3";
const MAGIC_META: &str = "RT2MANIFEST/4";
const MAGIC_SETTINGS: &str = "RT2MANIFEST/5";
const MAGIC_MINAPI: &str = "RT2MANIFEST/6";
const MAGIC_POSITION: &str = "RT2MANIFEST/7";
const MAGIC_GRANTS: &str = "RT2MANIFEST/8";
const MAGIC_SCREENS: &str = "RT2MANIFEST/9";
const MAGIC_HOOK_TARGETS: &str = "RT2MANIFEST/10";
const MAGIC_SCOPED_WRITES: &str = "RT2MANIFEST/11";
const MAGIC_HOOK_CONTINUATION: &str = "RT2MANIFEST/12";
const HOOK_CONTINUATION_SECTIONS: &[&str] = &[
    "meta", "requires", "load-after", "external-calls", "override-functions", "global-dims",
    "private-dims", "csv-patches", "csv-value-patches", "entity-refs", "component-schemas",
    "entity-archetypes", "relationship-schemas", "hooks", "interaction-hooks", "phase-jobs",
    "exported-macros", "artifact-sha256", "settings", "min-api", "declaration-positions",
    "write-grants", "screens", "hook-targets", "character-write-grants", "array-write-grants",
    "hook-continuation",
];

// ===========================================================================
// 解码复用作用域 + 探针（ManifestCodec.kt:518-573）
// ===========================================================================

thread_local! {
    static DECODE_SCOPE: RefCell<Option<HashMap<Vec<u8>, ModuleDescriptor>>> = const { RefCell::new(None) };
}

/// 线程局部复用缓存硬上限：防止长生命周期作用域持有无界整份字节键+描述符值。
const MAX_DECODE_SCOPE_ENTRIES: usize = 16;

static PROBE: OnceLock<Mutex<Option<Arc<dyn Fn(&DecodeProbe) + Send + Sync>>>> = OnceLock::new();

/// 挂解码探针（生产恒 None；定向单测用）。
pub fn set_probe<F>(f: Option<F>)
where
    F: Fn(&DecodeProbe) + Send + Sync + 'static,
{
    let slot = PROBE.get_or_init(|| Mutex::new(None));
    *slot.lock().expect("probe lock poisoned") = f.map(|f| Arc::new(f) as Arc<dyn Fn(&DecodeProbe) + Send + Sync>);
}

/// 开一次解码复用作用域（丢弃上一份；ManifestCodec.kt:539）。
pub fn open_decode_scope() {
    DECODE_SCOPE.with(|s| *s.borrow_mut() = Some(HashMap::new()));
}
/// 幂等开：本线程已有作用域则保留（ManifestCodec.kt:544）。
pub fn ensure_decode_scope() {
    DECODE_SCOPE.with(|s| {
        if s.borrow().is_none() {
            *s.borrow_mut() = Some(HashMap::new());
        }
    });
}
/// 收口本线程解码复用作用域（ManifestCodec.kt:549）。
pub fn close_decode_scope() {
    DECODE_SCOPE.with(|s| *s.borrow_mut() = None);
}
/// 本线程当前是否处于解码复用作用域（ManifestCodec.kt:554）。
pub fn is_decode_scope_open() -> bool {
    DECODE_SCOPE.with(|s| s.borrow().is_some())
}

// ===========================================================================
// 顶层入口
// ===========================================================================

/// 确定性 Manifest 编解码器（ManifestCodec.kt:199）。
pub struct ManifestCodec;

/// 写侧选择的最小规范 magic：可选段全空/缺省时不得升级版本。
fn canonical_magic(d: &ModuleDescriptor) -> &'static str {
    let hook_targets = hook_target_patches(&d.hook_declarations);
    let has_continuation = d.hook_declarations.iter().any(|h| !h.continue_on_handler_failure);
    let has_scoped_writes =
        !d.character_write_grants.is_empty() || !d.array_write_grants.is_empty();
    let has_hook_targets = has_scoped_writes || !hook_targets.is_empty();
    let has_screens = has_hook_targets || d.screen_manifest.is_some();
    let has_grants = has_screens || !d.write_grants.is_empty();
    let has_positions = has_grants || !d.declaration_positions.is_empty();
    let has_min_api = has_positions || d.min_api != 0;
    let has_settings = has_min_api || !d.settings.is_empty();
    let has_metadata = has_settings
        || !d.display_name.is_empty()
        || !d.author.is_empty()
        || !d.description.is_empty();
    if has_continuation {
        MAGIC_HOOK_CONTINUATION
    } else if has_scoped_writes {
        MAGIC_SCOPED_WRITES
    } else if has_hook_targets {
        MAGIC_HOOK_TARGETS
    } else if has_screens {
        MAGIC_SCREENS
    } else if has_grants {
        MAGIC_GRANTS
    } else if has_positions {
        MAGIC_POSITION
    } else if has_min_api {
        MAGIC_MINAPI
    } else if !d.settings.is_empty() {
        MAGIC_SETTINGS
    } else if has_metadata {
        MAGIC_META
    } else {
        MAGIC
    }
}

impl ManifestCodec {
    /// 把描述符编码成确定性 Manifest 字节流（ManifestCodec.kt:330）。
    pub fn encode(d: &ModuleDescriptor) -> Vec<u8> {
        let mut w = Writer::new();
        let hook_targets = hook_target_patches(&d.hook_declarations);
        let has_continuation = d.hook_declarations.iter().any(|h| !h.continue_on_handler_failure);
        let has_scoped_writes = has_continuation
            ||
            !d.character_write_grants.is_empty() || !d.array_write_grants.is_empty();
        let has_hook_targets = has_scoped_writes || !hook_targets.is_empty();
        let has_screens = has_hook_targets || d.screen_manifest.is_some();
        let has_grants = has_screens || !d.write_grants.is_empty();
        let has_positions = has_grants || !d.declaration_positions.is_empty();
        let has_min_api = has_positions || d.min_api != 0;
        let has_settings = has_min_api || !d.settings.is_empty();
        let has_metadata = has_settings
            || !d.display_name.is_empty()
            || !d.author.is_empty()
            || !d.description.is_empty();

        w.line(canonical_magic(d));

        w.head("meta");
        w.str(&d.package_id);
        w.str(&d.version);
        if has_metadata {
            w.str(&d.display_name);
            w.str(&d.author);
            w.str(&d.description);
        }
        w.tail();

        w.head("requires");
        w.str_list(&d.requires);
        w.tail();

        w.head("load-after");
        w.str_list(&d.load_after);
        w.tail();

        w.head("external-calls");
        w.str_list(&d.external_calls);
        w.tail();

        w.head("override-functions");
        w.str_set(&d.override_functions);
        w.tail();

        w.head("global-dims");
        w.list_each(&d.global_dims, |w, dim| w.dim_spec(dim));
        w.tail();

        w.head("private-dims");
        w.private_dims(&d.private_dims);
        w.tail();

        w.head("csv-patches");
        w.list_each(&d.csv_patches, |w, p| w.csv_keyword(p));
        w.tail();

        w.head("csv-value-patches");
        w.list_each(&d.csv_value_patches, |w, p| w.csv_value(p));
        w.tail();

        w.head("entity-refs");
        w.str_set(&d.entity_refs);
        w.tail();

        w.head("component-schemas");
        w.long((d.component_schemas.len() + d.chara_routes.len()) as i64);
        for s in &d.component_schemas {
            w.component_schema(s);
        }
        for r in &d.chara_routes {
            w.chara_route(r);
        }
        w.tail();

        w.head("entity-archetypes");
        w.list_each(&d.entity_archetypes, |w, a| w.archetype(a));
        w.tail();

        w.head("relationship-schemas");
        w.list_each(&d.relationship_schemas, |w, r| w.relationship(r));
        w.tail();

        w.head("hooks");
        w.list_each(&d.hook_declarations, |w, h| w.hook(h));
        w.tail();

        w.head("interaction-hooks");
        w.list_each(&d.interaction_hook_declarations, |w, h| w.interaction_hook(h));
        w.tail();

        w.head("phase-jobs");
        w.phase_jobs(
            &d.phase_declarations,
            &d.job_declarations,
            &d.job_template_declarations,
        );
        w.tail();

        w.head("exported-macros");
        w.str_map(&d.exported_macros);
        w.tail();

        w.head("artifact-sha256");
        w.str(&d.artifact_sha256);
        w.tail();

        if has_settings {
            w.head("settings");
            w.settings(&d.settings);
            w.tail();
        }
        if has_min_api {
            w.head("min-api");
            w.long(d.min_api as i64);
            w.tail();
        }
        if has_positions {
            w.head("declaration-positions");
            w.str_map(&d.declaration_positions);
            w.tail();
        }
        if has_grants {
            w.head("write-grants");
            w.write_grants(&d.write_grants);
            w.tail();
        }
        if has_screens {
            w.head("screens");
            match &d.screen_manifest {
                None => w.line("Z"),
                Some(sm) => {
                    w.str(&sm.file_name);
                    w.str(&sm.sha256);
                }
            }
            w.tail();
        }
        if has_hook_targets {
            w.head("hook-targets");
            w.hook_targets(&hook_targets);
            w.tail();
        }
        if has_scoped_writes {
            w.head("character-write-grants");
            w.write_grants(&d.character_write_grants);
            w.tail();
            w.head("array-write-grants");
            w.write_grants(&d.array_write_grants);
            w.tail();
        }
        if has_continuation {
            w.head("hook-continuation");
            let explicit: Vec<usize> = d.hook_declarations.iter().enumerate()
                .filter_map(|(i, h)| (!h.continue_on_handler_failure).then_some(i)).collect();
            w.long(explicit.len() as i64);
            for idx in explicit {
                w.long(idx as i64);
                w.bool(false);
            }
            w.tail();
        }

        w.bytes()
    }

    /// 把 Manifest 字节流解码成描述符；任一坏档抛异常，不返回半成品（ManifestCodec.kt:564）。
    pub fn decode(bytes: &[u8]) -> Result<ModuleDescriptor, ManifestFormatException> {
        let started = Instant::now();
        let scope_open = DECODE_SCOPE.with(|s| s.borrow().is_some());
        let cached = if scope_open {
            DECODE_SCOPE.with(|s| s.borrow().as_ref().and_then(|m| m.get(bytes).cloned()))
        } else {
            None
        };
        let parsed = cached.is_none();
        let descriptor = match cached {
            Some(d) => d,
            None => Reader::new(bytes)?.decode_all()?,
        };
        if scope_open && parsed {
            DECODE_SCOPE.with(|s| {
                if let Some(m) = s.borrow_mut().as_mut() {
                    if !m.contains_key(bytes) && m.len() >= MAX_DECODE_SCOPE_ENTRIES {
                        if let Some(victim) = m.keys().next().cloned() {
                            m.remove(&victim);
                        }
                    }
                    m.insert(bytes.to_vec(), descriptor.clone());
                }
            });
        }
        if let Some(slot) = PROBE.get() {
            if let Some(f) = slot.lock().expect("probe lock poisoned").as_ref() {
                f(&DecodeProbe { elapsed_nanos: started.elapsed().as_nanos() as u64, parsed });
            }
        }
        Ok(descriptor)
    }
}

// ===========================================================================
// 写侧 Writer（ManifestCodec.kt:578-836）
// ===========================================================================

struct Writer {
    sb: String,
}

impl Writer {
    fn new() -> Self {
        Self { sb: String::new() }
    }
    fn line(&mut self, s: &str) {
        self.sb.push_str(s);
        self.sb.push('\n');
    }
    fn head(&mut self, name: &str) {
        self.line(&format!("@{name}"));
    }
    fn tail(&mut self) {
        self.line("/");
    }
    fn str(&mut self, v: &str) {
        self.line(&format!("S{}", hex_of(v.as_bytes())));
    }
    fn nstr(&mut self, v: Option<&str>) {
        match v {
            None => self.line("Z"),
            Some(s) => self.str(s),
        }
    }
    fn long(&mut self, v: i64) {
        self.line(&format!("I{v}"));
    }
    fn int(&mut self, v: i32) {
        self.long(v as i64);
    }
    fn bool(&mut self, v: bool) {
        self.line(if v { "B1" } else { "B0" });
    }
    fn nlong(&mut self, v: Option<i64>) {
        match v {
            None => self.line("Z"),
            Some(x) => self.long(x),
        }
    }
    fn nfloat(&mut self, v: Option<f64>) {
        match v {
            None => self.line("Z"),
            Some(x) => self.line(&format!("F{:016x}", x.to_bits())),
        }
    }
    fn enum_name(&mut self, name: &str) {
        self.line(&format!("E{}", hex_of(name.as_bytes())));
    }
    fn list_each<T>(&mut self, items: &[T], mut body: impl FnMut(&mut Writer, &T)) {
        self.long(items.len() as i64);
        for x in items {
            body(self, x);
        }
    }
    fn str_list(&mut self, items: &[String]) {
        self.long(items.len() as i64);
        for x in items {
            self.str(x);
        }
    }
    fn str_set(&mut self, items: &HashSet<String>) {
        let mut sorted: Vec<&String> = items.iter().collect();
        sorted.sort_by(|a, b| cmp_utf16(a, b));
        self.long(sorted.len() as i64);
        for x in sorted {
            self.str(x);
        }
    }
    fn str_map(&mut self, items: &HashMap<String, String>) {
        let mut sorted: Vec<(&String, &String)> = items.iter().collect();
        sorted.sort_by(|a, b| cmp_utf16(a.0, b.0));
        self.long(sorted.len() as i64);
        for (k, v) in sorted {
            self.str(k);
            self.str(v);
        }
    }
    fn private_dims(&mut self, items: &HashMap<String, Vec<DimSpec>>) {
        let mut sorted: Vec<(&String, &Vec<DimSpec>)> = items.iter().collect();
        sorted.sort_by(|a, b| cmp_utf16(a.0, b.0));
        self.long(sorted.len() as i64);
        for (k, dims) in sorted {
            self.str(k);
            self.long(dims.len() as i64);
            for d in dims {
                self.dim_spec(d);
            }
        }
    }
    fn dim_spec(&mut self, d: &DimSpec) {
        self.str(&d.name);
        self.bool(d.is_str);
        self.long(d.dims.len() as i64);
        for x in &d.dims {
            self.long(*x as i64);
        }
        self.bool(d.is_const);
        self.bool(d.is_ref);
        self.bool(d.is_global);
        self.bool(d.is_savedata);
        self.bool(d.is_chara_data);
        self.bool(d.is_static);
        self.bool(d.is_private);
        match &d.defaults_int {
            None => self.line("Z"),
            Some(xs) => {
                self.long(xs.len() as i64);
                for x in xs {
                    self.long(*x);
                }
            }
        }
        match &d.defaults_str {
            None => self.line("Z"),
            Some(xs) => {
                self.long(xs.len() as i64);
                for x in xs {
                    self.str(x);
                }
            }
        }
        self.nfloat(d.defaults_float);
        self.bool(d.is_float);
    }
    fn csv_keyword(&mut self, p: &CsvKeywordPatch) {
        self.str(&p.table_name);
        self.int(p.index);
        self.str(&p.keyword);
        self.bool(p.is_alias);
    }
    fn csv_value(&mut self, p: &CsvValuePatch) {
        self.str(&p.table);
        self.str(&p.row);
        self.str(&p.column);
        self.enum_name(p.op.wire_name());
        self.nstr(p.value.as_deref());
    }
    fn component_schema(&mut self, s: &ComponentSchema) {
        self.str(&s.package_id);
        self.str(&s.name);
        self.long(s.fields.len() as i64);
        for f in &s.fields {
            self.str(&f.name);
            self.enum_name(f.r#type.wire_name());
            self.bool(f.is_entity_ref);
        }
    }
    fn chara_route(&mut self, r: &CharaRouteDeclaration) {
        self.line("B1");
        self.str(&r.variable);
        self.long(r.cells.len() as i64);
        for c in &r.cells {
            self.long(*c as i64);
        }
    }
    fn archetype(&mut self, a: &EntityArchetype) {
        self.str(&a.name);
        self.long(a.components.len() as i64);
        for c in &a.components {
            self.str(c);
        }
    }
    fn relationship(&mut self, r: &RelationshipSchema) {
        self.str(&r.name);
        self.bool(r.directed);
        self.bool(r.dedupe_edges);
        self.bool(r.cascade_on_destroy);
        self.bool(r.auto_inverse);
        self.nstr(r.inverse_name.as_deref());
    }
    fn hook(&mut self, h: &HookDeclaration) {
        self.str(&h.target_key);
        self.enum_name(h.phase.wire_name());
        self.int(h.priority);
        self.bool(h.may_mutate_args);
        self.bool(h.may_mutate_return);
        self.bool(h.run_on_failure);
    }
    fn hook_targets(&mut self, patches: &[HookTargetPatch]) {
        self.long(patches.len() as i64);
        for p in patches {
            self.int(p.index);
            self.int(p.min_matches);
            self.bool(p.allow_empty);
        }
    }
    fn interaction_hook(&mut self, h: &InteractionHookDeclaration) {
        self.enum_name(h.phase.wire_name());
        self.int(h.priority);
    }
    fn phase_jobs(
        &mut self,
        phases: &[PhaseDeclaration],
        jobs: &[JobDeclaration],
        templates: &[JobTemplateDeclaration],
    ) {
        self.long((phases.len() + jobs.len() + templates.len()) as i64);
        for p in phases {
            self.line("B0");
            self.str(&p.name);
            self.int(p.priority);
        }
        for j in jobs {
            self.line("B1");
            self.str(&j.job_id);
            self.str(&j.phase);
            self.long(j.first_day);
            self.nlong(j.every_days);
            self.int(j.priority);
        }
        for t in templates {
            self.line("B2");
            self.str(&t.template_key);
            self.str(&t.phase);
            self.int(t.priority);
            self.enum_name(t.catch_up.wire_name());
            self.nlong(t.max_catch_up);
        }
    }
    fn settings(&mut self, items: &[SettingDeclaration]) {
        self.long(items.len() as i64);
        for s in items {
            self.enum_name(s.setting_type().wire_name());
            self.str(s.key());
            self.str(s.title());
            self.str(s.description());
            match s {
                SettingDeclaration::Int { default, min, max, .. } => {
                    self.long(*default);
                    self.nlong(*min);
                    self.nlong(*max);
                }
                SettingDeclaration::Str { default, .. } => self.str(default),
                SettingDeclaration::Bool { default, .. } => self.bool(*default),
                SettingDeclaration::Enum { default, candidates, .. } => {
                    self.str(default);
                    self.str_list(candidates);
                }
            }
        }
    }
    fn write_grants(&mut self, items: &[WriteGrantDeclaration]) {
        self.long(items.len() as i64);
        for g in items {
            self.str(&g.name);
            self.bool(g.is_str);
        }
    }
    fn bytes(self) -> Vec<u8> {
        self.sb.into_bytes()
    }
}

// ===========================================================================
// 读侧 Reader（ManifestCodec.kt:840-1646）
// ===========================================================================

struct Reader {
    lines: Vec<String>,
    index: usize,
    last_line_no: usize,
}

impl Reader {
    fn new(bytes: &[u8]) -> Result<Self, ManifestFormatException> {
        let text = utf8_strict(bytes)?;
        if text.contains('\r') {
            return Err(ManifestFormatException::new("Manifest 含 CR（只接受 LF 行尾，不做归一）"));
        }
        if !text.ends_with('\n') {
            return Err(ManifestFormatException::new("Manifest 未以 LF 收口（截断或尾部多余字节）"));
        }
        let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        lines.pop(); // dropLast(1)：末尾 LF 产生的空串
        Ok(Self { lines, index: 0, last_line_no: 0 })
    }

    fn next(&mut self) -> Result<String, ManifestFormatException> {
        if self.index >= self.lines.len() {
            return Err(ManifestFormatException::at(
                self.index + 1,
                "Manifest 在声明结束前截断（缺 token）",
            ));
        }
        self.last_line_no = self.index + 1;
        // 每行只消费一次；移出 String 避免为每个 token 整行 clone（Reader 出错后即弃）。
        let line = std::mem::take(&mut self.lines[self.index]);
        self.index += 1;
        Ok(line)
    }

    fn peek_token(&self) -> Result<&str, ManifestFormatException> {
        if self.index >= self.lines.len() {
            return Err(ManifestFormatException::at(
                self.index + 1,
                "Manifest 在声明结束前截断（缺 token）",
            ));
        }
        Ok(&self.lines[self.index])
    }

    fn fail(&self, msg: impl Into<String>) -> ManifestFormatException {
        ManifestFormatException::at(self.last_line_no, msg)
    }

    fn fail_at(&self, line: usize, msg: impl Into<String>) -> ManifestFormatException {
        ManifestFormatException::at(line, msg)
    }

    fn guarded<T>(
        &self,
        where_: &str,
        at_line: usize,
        result: Result<T, impl std::fmt::Display>,
    ) -> Result<T, ManifestFormatException> {
        result.map_err(|e| {
            ManifestFormatException::at(at_line, format!("构造 {where_} 失败（坏档）：{e}"))
        })
    }

    fn parse_dec(&self, s: &str) -> Result<i64, ManifestFormatException> {
        if s.is_empty() {
            return Err(self.fail("整数字面量为空"));
        }
        let neg = s.starts_with('-');
        let digits = if neg { &s[1..] } else { s };
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(self.fail(format!(
                "整数字面量非法：「{s}」（只接受十进制，无加号 / 无 0x / 无前导 0）"
            )));
        }
        if digits.len() > 1 && digits.starts_with('0') {
            return Err(self.fail(format!("整数字面量含前导 0：「{s}」")));
        }
        let value = s
            .parse::<i64>()
            .map_err(|_| self.fail(format!("整数越出 Long 范围：「{s}」")))?;
        Ok(value)
    }

    fn expect_long(&mut self) -> Result<i64, ManifestFormatException> {
        let line = self.next()?;
        if line.is_empty() || !line.starts_with('I') {
            return Err(self.fail(format!("期望整数 token(I)，实际「{line}」")));
        }
        self.parse_dec(&line[1..])
    }

    fn count_of(&self, v: i64) -> Result<usize, ManifestFormatException> {
        if v < 0 || v > i32::MAX as i64 {
            return Err(self.fail(format!("计数越界（须 0..{}）：{v}", i32::MAX)));
        }
        Ok(v as usize)
    }
    fn expect_count(&mut self) -> Result<usize, ManifestFormatException> {
        let v = self.expect_long()?;
        self.count_of(v)
    }

    /// 集合元素至少消费一行；先以剩余行数作为保守上界，避免坏计数直接巨额预分配。
    fn ensure_item_budget(&self, count: usize) -> Result<(), ManifestFormatException> {
        let remaining = self.lines.len().saturating_sub(self.index);
        if count > remaining {
            return Err(ManifestFormatException::at(
                self.index + 1,
                format!("声明条数 {count} 超过剩余 {remaining} 行可容纳数量"),
            ));
        }
        Ok(())
    }
    fn expect_int(&mut self) -> Result<i32, ManifestFormatException> {
        let v = self.expect_long()?;
        if v < i32::MIN as i64 || v > i32::MAX as i64 {
            return Err(self.fail(format!("整数越出 Int 范围：{v}")));
        }
        Ok(v as i32)
    }

    fn expect_str(&mut self) -> Result<String, ManifestFormatException> {
        let line = self.next()?;
        if line.is_empty() || !line.starts_with('S') {
            return Err(self.fail(format!("期望字符串 token(S)，实际「{line}」")));
        }
        let bytes = bytes_of_hex(&line[1..], "字符串")?;
        utf8_strict(&bytes)
    }

    fn expect_nstr(&mut self) -> Result<Option<String>, ManifestFormatException> {
        let line = self.next()?;
        if line == "Z" {
            return Ok(None);
        }
        if !line.is_empty() && line.starts_with('S') {
            let bytes = bytes_of_hex(&line[1..], "可空字符串")?;
            return Ok(Some(utf8_strict(&bytes)?));
        }
        Err(self.fail(format!("期望可空字符串 token(S 或 Z)，实际「{line}」")))
    }

    fn expect_bool(&mut self) -> Result<bool, ManifestFormatException> {
        match self.next()?.as_str() {
            "B0" => Ok(false),
            "B1" => Ok(true),
            other => Err(self.fail(format!("期望布尔 token(B0 或 B1)，实际「{other}」"))),
        }
    }

    fn expect_nfloat(&mut self) -> Result<Option<f64>, ManifestFormatException> {
        let line = self.next()?;
        if line == "Z" {
            return Ok(None);
        }
        if line.is_empty() || !line.starts_with('F') {
            return Err(self.fail(format!("期望可空浮点 token(F 或 Z)，实际「{line}」")));
        }
        let hex = &line[1..];
        if hex.len() != 16 {
            return Err(self.fail(format!("浮点 token 必须是 16 位小写 hex，实际 {} 位（「{hex}」）", hex.len())));
        }
        if !hex.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)) {
            return Err(self.fail(format!("浮点 token 只允许小写 hex（不做大小写归一）：「{hex}」")));
        }
        let bits = u64::from_str_radix(hex, 16)
            .map_err(|_| self.fail(format!("浮点 token hex 非法：「{hex}」")))?;
        Ok(Some(f64::from_bits(bits)))
    }

    fn expect_enum<T: Clone>(
        &mut self,
        allowed: &HashMap<String, T>,
        label: &str,
    ) -> Result<T, ManifestFormatException> {
        let line = self.next()?;
        if line.is_empty() || !line.starts_with('E') {
            return Err(self.fail(format!("期望枚举 token(E)，实际「{line}」")));
        }
        let bytes = bytes_of_hex(&line[1..], &format!("枚举 {label}"))?;
        let name = utf8_strict(&bytes)?;
        allowed.get(&name).cloned().ok_or_else(|| {
            let mut keys: Vec<&String> = allowed.keys().collect();
            keys.sort_by(|a, b| cmp_utf16(a, b));
            self.fail(format!(
                "非法枚举值「{name}」（{label} 合法值：{}；精确匹配，不做大小写归一）",
                keys.into_iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",")
            ))
        })
    }

    fn expect_nlong_array(&mut self) -> Result<Option<Vec<i64>>, ManifestFormatException> {
        let line = self.next()?;
        if line == "Z" {
            return Ok(None);
        }
        if line.is_empty() || !line.starts_with('I') {
            return Err(self.fail(format!("期望可空长整型数组(I计数 或 Z)，实际「{line}」")));
        }
        let n = self.count_of(self.parse_dec(&line[1..])?)?;
        self.ensure_item_budget(n)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.expect_long()?);
        }
        Ok(Some(out))
    }

    fn expect_nlong(&mut self) -> Result<Option<i64>, ManifestFormatException> {
        let line = self.next()?;
        if line == "Z" {
            return Ok(None);
        }
        if line.is_empty() || !line.starts_with('I') {
            return Err(self.fail(format!("期望可空长整型(I 或 Z)，实际「{line}」")));
        }
        Ok(Some(self.parse_dec(&line[1..])?))
    }

    fn expect_nstr_list(&mut self) -> Result<Option<Vec<String>>, ManifestFormatException> {
        let line = self.next()?;
        if line == "Z" {
            return Ok(None);
        }
        if line.is_empty() || !line.starts_with('I') {
            return Err(self.fail(format!("期望可空字符串表(I计数 或 Z)，实际「{line}」")));
        }
        let n = self.count_of(self.parse_dec(&line[1..])?)?;
        self.ensure_item_budget(n)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.expect_str()?);
        }
        Ok(Some(out))
    }

    fn expect_write_grants(&mut self) -> Result<Vec<WriteGrantDeclaration>, ManifestFormatException> {
        let count = self.expect_count()?;
        self.ensure_item_budget(count)?;
        let mut grants = Vec::with_capacity(count);
        for _ in 0..count {
            let name = self.expect_str()?;
            let is_str = self.expect_bool()?;
            let at = self.last_line_no;
            grants.push(self.guarded("WriteGrantDeclaration", at, WriteGrantDeclaration::new(name, is_str))?);
        }
        Ok(grants)
    }

    fn expect_screen_manifest(
        &mut self,
        allow_absent: bool,
    ) -> Result<Option<ScreenManifestRef>, ManifestFormatException> {
        if allow_absent && self.peek_token()? == "Z" {
            self.next()?;
            return Ok(None);
        }
        let file_name = self.expect_str()?;
        let sha256 = self.expect_str()?;
        let at = self.last_line_no;
        Ok(Some(self.guarded("ScreenManifestRef", at, ScreenManifestRef::new(file_name, sha256))?))
    }

    fn expect_hook_targets(
        &mut self,
        allow_empty: bool,
    ) -> Result<Vec<HookTargetPatch>, ManifestFormatException> {
        let count = self.expect_count()?;
        if count == 0 && !allow_empty {
            return Err(self.fail(
                "hook-targets 段计数为 0（坏档）：/10 只在至少一条 hook 声明带非缺省 selector 字段时使用；无补丁请按 /3 至 /9 落盘、不升版本",
            ));
        }
        self.ensure_item_budget(count)?;
        let mut patches = Vec::with_capacity(count);
        for _ in 0..count {
            let index = self.expect_int()?;
            let min_matches = self.expect_int()?;
            let allow_empty = self.expect_bool()?;
            patches.push(HookTargetPatch { index, min_matches, allow_empty, line: self.last_line_no });
        }
        Ok(patches)
    }

    fn apply_hook_target_patches(
        &mut self,
        hooks: Vec<HookDeclaration>,
        patches: Vec<HookTargetPatch>,
    ) -> Result<Vec<HookDeclaration>, ManifestFormatException> {
        let mut out = hooks;
        let mut prev = -1i32;
        for p in patches {
            if p.index < 0 || p.index as usize >= out.len() {
                return Err(self.fail_at(
                    p.line,
                    format!(
                        "hook-targets 补丁下标越界：{}（hooks 段只有 {} 条声明，下标须 ∈ [0, {})",
                        p.index,
                        out.len(),
                        out.len()
                    ),
                ));
            }
            if p.index <= prev {
                return Err(self.fail_at(
                    p.line,
                    format!("hook-targets 补丁下标未按严格升序或重复：{}（写侧按声明序递增；每个下标只出现一次）", p.index),
                ));
            }
            if p.min_matches < 0 {
                return Err(self.fail_at(p.line, format!("hook-targets 补丁 minMatches 不能为负：{}（下标 {}）", p.min_matches, p.index)));
            }
            if p.min_matches == 0 && !p.allow_empty {
                return Err(self.fail_at(p.line, format!("hook-targets 补丁 minMatches=0 必须同时 allowEmpty=true（下标 {}）", p.index)));
            }
            if p.allow_empty && p.min_matches > 0 {
                return Err(self.fail_at(p.line, format!(
                    "hook-targets 补丁 allowEmpty=true 与 minMatches>0 互斥（下标 {}，minMatches={}）",
                    p.index, p.min_matches
                )));
            }
            if p.min_matches == 1 && !p.allow_empty {
                return Err(self.fail_at(p.line, format!(
                    "hook-targets 段不许写缺省补丁（下标 {}：minMatches=1 且 allowEmpty=false）；缺省声明不出现在本段",
                    p.index
                )));
            }
            prev = p.index;
            let old = out[p.index as usize].clone();
            let at = p.line;
            let rebuilt = HookDeclaration::new(
                old.target_key,
                old.phase,
                old.priority,
                old.may_mutate_args,
                old.may_mutate_return,
                old.run_on_failure,
                p.min_matches,
                p.allow_empty,
            );
            out[p.index as usize] = self.guarded("HookDeclaration（hook-targets 回填）", at, rebuilt)?;
        }
        Ok(out)
    }

    fn expect_str_list(&mut self) -> Result<Vec<String>, ManifestFormatException> {
        let n = self.expect_count()?;
        self.ensure_item_budget(n)?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.expect_str()?);
        }
        Ok(out)
    }

    fn expect_str_set(&mut self) -> Result<HashSet<String>, ManifestFormatException> {
        let n = self.expect_count()?;
        self.ensure_item_budget(n)?;
        let mut out = HashSet::with_capacity(n);
        let mut prev: Option<String> = None;
        for _ in 0..n {
            let k = self.expect_str()?;
            if let Some(p) = &prev {
                if cmp_utf16(p, &k) != std::cmp::Ordering::Less {
                    return Err(self.fail(format!("Set 键未按严格升序或重复：「{k}」（写侧须排序去重；不做大小写归一）")));
                }
            }
            out.insert(k.clone());
            prev = Some(k);
        }
        Ok(out)
    }

    fn expect_str_map(&mut self) -> Result<HashMap<String, String>, ManifestFormatException> {
        let n = self.expect_count()?;
        self.ensure_item_budget(n)?;
        let mut out = HashMap::with_capacity(n);
        let mut prev: Option<String> = None;
        for _ in 0..n {
            let k = self.expect_str()?;
            if let Some(p) = &prev {
                if cmp_utf16(p, &k) != std::cmp::Ordering::Less {
                    return Err(self.fail(format!("Map 键未按严格升序或重复：「{k}」（写侧须排序去重；不做大小写归一）")));
                }
            }
            let v = self.expect_str()?;
            out.insert(k.clone(), v);
            prev = Some(k);
        }
        Ok(out)
    }

    fn expect_private_dims(&mut self) -> Result<HashMap<String, Vec<DimSpec>>, ManifestFormatException> {
        let n = self.expect_count()?;
        self.ensure_item_budget(n)?;
        let mut out = HashMap::with_capacity(n);
        let mut prev: Option<String> = None;
        for _ in 0..n {
            let k = self.expect_str()?;
            if let Some(p) = &prev {
                if cmp_utf16(p, &k) != std::cmp::Ordering::Less {
                    return Err(self.fail(format!("private-dims 键未按严格升序或重复：「{k}」（写侧须排序去重；不做大小写归一）")));
                }
            }
            let count = self.expect_count()?;
            self.ensure_item_budget(count)?;
            let mut dims = Vec::with_capacity(count);
            for _ in 0..count {
                dims.push(self.expect_dim_spec()?);
            }
            out.insert(k.clone(), dims);
            prev = Some(k);
        }
        Ok(out)
    }

    fn expect_dim_spec(&mut self) -> Result<DimSpec, ManifestFormatException> {
        let name = self.expect_str()?;
        let is_str = self.expect_bool()?;
        let dim_count = self.expect_count()?;
        self.ensure_item_budget(dim_count)?;
        let mut dims = Vec::with_capacity(dim_count);
        for _ in 0..dim_count {
            dims.push(self.expect_int()?);
        }
        let is_const = self.expect_bool()?;
        let is_ref = self.expect_bool()?;
        let is_global = self.expect_bool()?;
        let is_savedata = self.expect_bool()?;
        let is_chara_data = self.expect_bool()?;
        let is_static = self.expect_bool()?;
        let is_private = self.expect_bool()?;
        let defaults_int = self.expect_nlong_array()?;
        let defaults_str = self.expect_nstr_list()?;
        let defaults_float = self.expect_nfloat()?;
        let is_float = self.expect_bool()?;
        let at = self.last_line_no;
        self.guarded(
            "DimSpec",
            at,
            Ok::<DimSpec, ModelError>(DimSpec {
                name, is_str, dims, is_const, is_ref, is_global, is_savedata, is_chara_data,
                is_static, is_private, defaults_int, defaults_str, defaults_float, is_float,
            }),
        )
    }

    fn expect_csv_keyword(&mut self) -> Result<CsvKeywordPatch, ManifestFormatException> {
        let table_name = self.expect_str()?;
        let index = self.expect_int()?;
        let keyword = self.expect_str()?;
        let is_alias = self.expect_bool()?;
        let at = self.last_line_no;
        self.guarded("CsvKeywordPatch", at, CsvKeywordPatch::new(table_name, index, keyword, is_alias))
    }

    fn expect_csv_value(&mut self) -> Result<CsvValuePatch, ManifestFormatException> {
        let table = self.expect_str()?;
        let row = self.expect_str()?;
        let column = self.expect_str()?;
        let op = self.expect_enum(&CSV_OP_MAP, "CsvPatchOp")?;
        let value = self.expect_nstr()?;
        let at = self.last_line_no;
        self.guarded("CsvValuePatch", at, CsvValuePatch::new(table, row, column, op, value))
    }

    fn expect_component_schema_body(&mut self) -> Result<ComponentSchema, ManifestFormatException> {
        let package_id = self.expect_str()?;
        let name = self.expect_str()?;
        let field_count = self.expect_count()?;
        self.ensure_item_budget(field_count)?;
        let mut fields = Vec::with_capacity(field_count);
        for _ in 0..field_count {
            let f_name = self.expect_str()?;
            let f_type = self.expect_enum(&FIELD_TYPE_MAP, "ComponentFieldType")?;
            let f_is_entity_ref = self.expect_bool()?;
            let at = self.last_line_no;
            fields.push(self.guarded(
                "ComponentFieldSpec",
                at,
                ComponentFieldSpec::new(f_name, f_type, f_is_entity_ref),
            )?);
        }
        let at = self.last_line_no;
        self.guarded("ComponentSchema", at, ComponentSchema::new(package_id, name, fields))
    }

    fn expect_component_schemas_section(
        &mut self,
    ) -> Result<(Vec<ComponentSchema>, Vec<CharaRouteDeclaration>), ManifestFormatException> {
        let n = self.expect_count()?;
        self.ensure_item_budget(n)?;
        let mut schemas = Vec::with_capacity(n);
        let mut routes = Vec::new();
        for _ in 0..n {
            let (schema, route) = self.expect_component_schema_or_route()?;
            if let Some(s) = schema {
                schemas.push(s);
            }
            if let Some(r) = route {
                routes.push(r);
            }
        }
        Ok((schemas, routes))
    }

    fn expect_component_schema_or_route(
        &mut self,
    ) -> Result<(Option<ComponentSchema>, Option<CharaRouteDeclaration>), ManifestFormatException> {
        let head = self.peek_token()?.to_string();
        match head.as_str() {
            "B1" => {
                self.next()?;
                Ok((None, Some(self.expect_chara_route_body()?)))
            }
            "B0" => {
                self.next()?;
                Ok((Some(self.expect_component_schema_body()?), None))
            }
            _ => {
                if head.is_empty() || !head.starts_with('S') {
                    return Err(self.fail(format!(
                        "component-schemas 判别 tag 非法：「{head}」（合法：缺省裸 schema 的 S 行、显式 B0、路由声明 B1；精确匹配，不做大小写归一）"
                    )));
                }
                Ok((Some(self.expect_component_schema_body()?), None))
            }
        }
    }

    fn expect_chara_route_body(&mut self) -> Result<CharaRouteDeclaration, ManifestFormatException> {
        let variable = self.expect_str()?;
        let cell_count = self.expect_count()?;
        self.ensure_item_budget(cell_count)?;
        let mut cells = Vec::with_capacity(cell_count);
        for _ in 0..cell_count {
            cells.push(self.expect_int()?);
        }
        let at = self.last_line_no;
        self.guarded("CharaRouteDeclaration", at, CharaRouteDeclaration::new(variable, cells))
    }

    fn expect_archetype(&mut self) -> Result<EntityArchetype, ManifestFormatException> {
        let name = self.expect_str()?;
        let component_count = self.expect_count()?;
        self.ensure_item_budget(component_count)?;
        let mut components = Vec::with_capacity(component_count);
        for _ in 0..component_count {
            components.push(self.expect_str()?);
        }
        let at = self.last_line_no;
        self.guarded("EntityArchetype", at, EntityArchetype::new(name, components))
    }

    fn expect_relationship(&mut self) -> Result<RelationshipSchema, ManifestFormatException> {
        let name = self.expect_str()?;
        let directed = self.expect_bool()?;
        let dedupe_edges = self.expect_bool()?;
        let cascade_on_destroy = self.expect_bool()?;
        let auto_inverse = self.expect_bool()?;
        let inverse_name = self.expect_nstr()?;
        let at = self.last_line_no;
        self.guarded(
            "RelationshipSchema",
            at,
            RelationshipSchema::new(name, directed, dedupe_edges, cascade_on_destroy, auto_inverse, inverse_name),
        )
    }

    fn expect_hook(&mut self) -> Result<HookDeclaration, ManifestFormatException> {
        let target_key = self.expect_str()?;
        let phase = self.expect_enum(&HOOK_PHASE_MAP, "HookPhase")?;
        let priority = self.expect_int()?;
        let may_mutate_args = self.expect_bool()?;
        let may_mutate_return = self.expect_bool()?;
        let run_on_failure = self.expect_bool()?;
        let at = self.last_line_no;
        self.guarded(
            "HookDeclaration",
            at,
            HookDeclaration::new(target_key, phase, priority, may_mutate_args, may_mutate_return, run_on_failure, 1, false),
        )
    }

    fn expect_interaction_hook(&mut self) -> Result<InteractionHookDeclaration, ManifestFormatException> {
        let phase = self.expect_enum(&INTERACTION_PHASE_MAP, "InteractionPhase")?;
        let priority = self.expect_int()?;
        let at = self.last_line_no;
        self.guarded("InteractionHookDeclaration", at, InteractionHookDeclaration::new(phase, priority))
    }

    fn expect_phase_jobs(
        &mut self,
    ) -> Result<(Vec<PhaseDeclaration>, Vec<JobDeclaration>, Vec<JobTemplateDeclaration>), ManifestFormatException> {
        let n = self.expect_count()?;
        let mut phases = Vec::new();
        let mut jobs = Vec::new();
        let mut templates = Vec::new();
        for _ in 0..n {
            let tag = self.next()?;
            match tag.as_str() {
                "B0" => {
                    let name = self.expect_str()?;
                    let priority = self.expect_int()?;
                    let at = self.last_line_no;
                    phases.push(self.guarded("PhaseDeclaration", at, PhaseDeclaration::new(name, priority))?);
                }
                "B1" => {
                    let job_id = self.expect_str()?;
                    let phase = self.expect_str()?;
                    let first_day = self.expect_long()?;
                    let every_days = self.expect_nlong()?;
                    let priority = self.expect_int()?;
                    let at = self.last_line_no;
                    jobs.push(self.guarded(
                        "JobDeclaration",
                        at,
                        JobDeclaration::new(job_id, phase, first_day, every_days, priority),
                    )?);
                }
                "B2" => {
                    let template_key = self.expect_str()?;
                    let phase = self.expect_str()?;
                    let priority = self.expect_int()?;
                    let catch_up = self.expect_enum(&JOB_CATCH_UP_MAP, "JobCatchUp")?;
                    let max_catch_up = self.expect_nlong()?;
                    let at = self.last_line_no;
                    templates.push(self.guarded(
                        "JobTemplateDeclaration",
                        at,
                        JobTemplateDeclaration::new(template_key, phase, priority, catch_up, max_catch_up),
                    )?);
                }
                other => {
                    return Err(self.fail(format!(
                        "phase-jobs 判别 tag 非法：「{other}」（合法 tag 只有 B0/B1/B2；精确匹配，不做大小写归一）"
                    )));
                }
            }
        }
        Ok((phases, jobs, templates))
    }

    fn expect_settings(&mut self) -> Result<Vec<SettingDeclaration>, ManifestFormatException> {
        let count = self.expect_count()?;
        self.ensure_item_budget(count)?;
        let mut settings = Vec::with_capacity(count);
        for _ in 0..count {
            let type_ = self.expect_enum(&SETTING_TYPE_MAP, "SettingType")?;
            let key = self.expect_str()?;
            let title = self.expect_str()?;
            let description = self.expect_str()?;
            let at = self.last_line_no;
            let setting = match type_ {
                SettingType::Int => {
                    let default = self.expect_long()?;
                    let min = self.expect_nlong()?;
                    let max = self.expect_nlong()?;
                    self.guarded("IntSettingDeclaration", at, SettingDeclaration::try_new_int(key, default, min, max, title, description))?
                }
                SettingType::Str => {
                    let default = self.expect_str()?;
                    self.guarded("StrSettingDeclaration", at, SettingDeclaration::try_new_str(key, default, title, description))?
                }
                SettingType::Bool => {
                    let default = self.expect_bool()?;
                    self.guarded("BoolSettingDeclaration", at, SettingDeclaration::try_new_bool(key, default, title, description))?
                }
                SettingType::Enum => {
                    let default = self.expect_str()?;
                    let candidates = self.expect_str_list()?;
                    self.guarded("EnumSettingDeclaration", at, SettingDeclaration::try_new_enum(key, default, candidates, title, description))?
                }
            };
            settings.push(setting);
        }
        Ok(settings)
    }

    fn expect_min_api(&mut self) -> Result<i32, ManifestFormatException> {
        let v = self.expect_int()?;
        if v < 0 {
            return Err(self.fail(format!("min-api 不能为负：{v}（0 = 不设闸）")));
        }
        Ok(v)
    }

    fn decode_all(mut self) -> Result<ModuleDescriptor, ManifestFormatException> {
        let magic = self.next()?;
        if magic == "RT2MANIFEST/1" || magic == "RT2MANIFEST/2" {
            return Err(self.fail(
                "{magic} 已拒载：本解码器只接受 RT2MANIFEST/3 至 /12。请用 /3 至 /12 的编码器重出 Manifest；旧版不静默兼容、不猜缺段、不按旧段表补空声明",
            ));
        }
        let has_continuation = magic == MAGIC_HOOK_CONTINUATION;
        let has_scoped_writes = has_continuation || magic == MAGIC_SCOPED_WRITES;
        let has_hook_targets = has_scoped_writes || magic == MAGIC_HOOK_TARGETS;
        let has_screens = has_hook_targets || magic == MAGIC_SCREENS;
        let has_grants = has_screens || magic == MAGIC_GRANTS;
        let has_positions = has_grants || magic == MAGIC_POSITION;
        let has_min_api = has_positions || magic == MAGIC_MINAPI;
        let has_settings = has_min_api || magic == MAGIC_SETTINGS;
        let has_metadata = has_settings || magic == MAGIC_META;
        if !has_metadata && magic != MAGIC {
            return Err(self.fail(format!(
                "首行必须为 {MAGIC}、{MAGIC_META}、{MAGIC_SETTINGS}、{MAGIC_MINAPI}、{MAGIC_POSITION}、{MAGIC_GRANTS}、{MAGIC_SCREENS}、{MAGIC_HOOK_TARGETS}、{MAGIC_SCOPED_WRITES} 或 {MAGIC_HOOK_CONTINUATION}，实际「{magic}」"
            )));
        }

        let mut package_id = String::new();
        let mut version = String::new();
        let mut display_name = String::new();
        let mut author = String::new();
        let mut description = String::new();
        let mut requires = Vec::new();
        let mut load_after = Vec::new();
        let mut external_calls = Vec::new();
        let mut override_functions = HashSet::new();
        let mut global_dims = Vec::new();
        let mut private_dims = HashMap::new();
        let mut csv_patches = Vec::new();
        let mut csv_value_patches = Vec::new();
        let mut entity_refs = HashSet::new();
        let mut component_schemas = Vec::new();
        let mut chara_routes = Vec::new();
        let mut entity_archetypes = Vec::new();
        let mut relationship_schemas = Vec::new();
        let mut hook_declarations = Vec::new();
        let mut interaction_hook_declarations = Vec::new();
        let mut phase_declarations = Vec::new();
        let mut job_declarations = Vec::new();
        let mut job_template_declarations = Vec::new();
        let mut exported_macros = HashMap::new();
        let mut artifact_sha256 = String::new();
        let mut settings = Vec::new();
        let mut min_api = 0i32;
        let mut declaration_positions = HashMap::new();
        let mut write_grants = Vec::new();
        let mut screen_manifest: Option<ScreenManifestRef> = None;
        let mut hook_target_patches = Vec::new();
        let mut character_write_grants = Vec::new();
        let mut array_write_grants = Vec::new();

        let section_table: &[&str] = if has_continuation {
            HOOK_CONTINUATION_SECTIONS
        } else if has_scoped_writes {
            SCOPED_WRITE_SECTIONS
        } else if has_hook_targets {
            HOOK_TARGET_SECTIONS
        } else if has_screens {
            SCREEN_SECTIONS
        } else if has_grants {
            GRANT_SECTIONS
        } else if has_positions {
            POSITION_SECTIONS
        } else if has_min_api {
            MINAPI_SECTIONS
        } else if has_settings {
            SETTINGS_SECTIONS
        } else {
            SECTIONS
        };

        for name in section_table {
            let head = self.next()?;
            if head != format!("@{name}") {
                return Err(self.fail(format!(
                    "期望段 @{name}，实际「{head}」（乱序 / 缺段 / 未知段 / 重复键；段名精确匹配，不做大小写归一）"
                )));
            }
            match *name {
                "meta" => {
                    package_id = self.expect_str()?;
                    version = self.expect_str()?;
                    if has_metadata {
                        display_name = self.expect_str()?;
                        author = self.expect_str()?;
                        description = self.expect_str()?;
                    }
                }
                "requires" => requires = self.expect_str_list()?,
                "load-after" => load_after = self.expect_str_list()?,
                "external-calls" => external_calls = self.expect_str_list()?,
                "override-functions" => override_functions = self.expect_str_set()?,
                "global-dims" => {
                    let n = self.expect_count()?;
                    for _ in 0..n {
                        global_dims.push(self.expect_dim_spec()?);
                    }
                }
                "private-dims" => private_dims = self.expect_private_dims()?,
                "csv-patches" => {
                    let n = self.expect_count()?;
                    for _ in 0..n {
                        csv_patches.push(self.expect_csv_keyword()?);
                    }
                }
                "csv-value-patches" => {
                    let n = self.expect_count()?;
                    for _ in 0..n {
                        csv_value_patches.push(self.expect_csv_value()?);
                    }
                }
                "entity-refs" => entity_refs = self.expect_str_set()?,
                "component-schemas" => {
                    let (schemas, routes) = self.expect_component_schemas_section()?;
                    component_schemas = schemas;
                    chara_routes = routes;
                }
                "entity-archetypes" => {
                    let n = self.expect_count()?;
                    for _ in 0..n {
                        entity_archetypes.push(self.expect_archetype()?);
                    }
                }
                "relationship-schemas" => {
                    let n = self.expect_count()?;
                    for _ in 0..n {
                        relationship_schemas.push(self.expect_relationship()?);
                    }
                }
                "hooks" => {
                    let n = self.expect_count()?;
                    for _ in 0..n {
                        hook_declarations.push(self.expect_hook()?);
                    }
                }
                "interaction-hooks" => {
                    let n = self.expect_count()?;
                    for _ in 0..n {
                        interaction_hook_declarations.push(self.expect_interaction_hook()?);
                    }
                }
                "phase-jobs" => {
                    let (phases, jobs, templates) = self.expect_phase_jobs()?;
                    phase_declarations = phases;
                    job_declarations = jobs;
                    job_template_declarations = templates;
                }
                "exported-macros" => exported_macros = self.expect_str_map()?,
                "artifact-sha256" => artifact_sha256 = self.expect_str()?,
                "settings" => settings = self.expect_settings()?,
                "min-api" => min_api = self.expect_min_api()?,
                "declaration-positions" => declaration_positions = self.expect_str_map()?,
                "write-grants" => write_grants = self.expect_write_grants()?,
                "screens" => screen_manifest = self.expect_screen_manifest(has_hook_targets)?,
                "hook-targets" => {
                    hook_target_patches = self.expect_hook_targets(has_scoped_writes)?
                }
                "character-write-grants" => character_write_grants = self.expect_write_grants()?,
                "array-write-grants" => array_write_grants = self.expect_write_grants()?,
                "hook-continuation" => {
                    let n = self.expect_count()?;
                    self.ensure_item_budget(n)?;
                    let mut prev = -1i64;
                    for _ in 0..n {
                        let idx = self.expect_int()? as i64;
                        if idx <= prev || idx < 0 || idx as usize >= hook_declarations.len() {
                            return Err(self.fail(format!("hook-continuation 下标 {idx} 越界或非严格递增")));
                        }
                        if self.expect_bool()? {
                            return Err(self.fail(format!("hook-continuation 下标 {idx} 显式 true 属非最小编码")));
                        }
                        hook_declarations[idx as usize].continue_on_handler_failure = false;
                        prev = idx;
                    }
                }
                other => return Err(self.fail(format!("未知段「{other}」（fail-closed，不跳过）"))),
            }
            let tail = self.next()?;
            if tail != "/" {
                return Err(self.fail(format!("期望段尾 /，实际「{tail}」")));
            }
        }

        if has_hook_targets {
            hook_declarations = self.apply_hook_target_patches(hook_declarations, hook_target_patches)?;
        }

        if self.index != self.lines.len() {
            return Err(self.fail_at(
                self.index + 1,
                format!(
                    "段结束后仍有 {} 行多余内容（尾部多余字节），首行实际「{}」",
                    self.lines.len() - self.index,
                    self.lines[self.index]
                ),
            ));
        }

        let descriptor = ModuleDescriptor {
            package_id,
            version,
            requires,
            load_after,
            external_calls,
            override_functions,
            global_dims,
            private_dims,
            csv_patches,
            csv_value_patches,
            entity_refs,
            component_schemas,
            entity_archetypes,
            relationship_schemas,
            hook_declarations,
            interaction_hook_declarations,
            phase_declarations,
            job_declarations,
            job_template_declarations,
            exported_macros,
            artifact_sha256,
            chara_routes,
            display_name,
            author,
            description,
            settings,
            min_api,
            declaration_positions,
            write_grants,
            screen_manifest,
            character_write_grants,
            array_write_grants,
        };
        let at = self.last_line_no;
        self.guarded("ModuleDescriptor", at, descriptor.validate())?;
        let canonical = canonical_magic(&descriptor);
        if magic != canonical {
            return Err(ManifestFormatException::at(
                at,
                format!(
                    "Manifest 非最小规范编码：输入 magic {magic}，对应描述符应使用 {canonical}（空/缺省可选段不得升级版本）"
                ),
            ));
        }
        Ok(descriptor)
    }
}

#[cfg(test)]
mod reader_budget_tests {
    use super::{
        canonical_magic, cmp_utf16, ManifestCodec, ModuleDescriptor, Reader, DECODE_SCOPE, MAGIC,
        MAGIC_META, MAGIC_MINAPI, MAX_DECODE_SCOPE_ENTRIES,
    };

    #[test]
    fn untrusted_collection_counts_cannot_force_unbounded_preallocation() {
        let mut array = Reader::new(b"I2147483647\n").unwrap();
        assert!(array.expect_nlong_array().unwrap_err().to_string().contains("超过剩余"));
        let mut list = Reader::new(b"I2147483647\n").unwrap();
        assert!(list.expect_str_list().unwrap_err().to_string().contains("超过剩余"));
    }

    #[test]
    fn key_order_is_kotlin_utf16_not_rust_utf8_bytes() {
        // U+1F600 的 UTF-16 首码元 D83D < E000；UTF-8 字节序恰好相反。
        assert_eq!(cmp_utf16("\u{1F600}", "\u{E000}"), std::cmp::Ordering::Less);
        assert_eq!("\u{1F600}".as_bytes().cmp("\u{E000}".as_bytes()), std::cmp::Ordering::Greater);
    }

    #[test]
    fn canonical_magic_uses_lowest_version_with_real_payload() {
        let d = ModuleDescriptor::default();
        assert_eq!(canonical_magic(&d), MAGIC);
        let mut min_api = d.clone();
        min_api.min_api = 1;
        assert_eq!(canonical_magic(&min_api), MAGIC_MINAPI);
        let mut meta = d;
        meta.author = "A".to_string();
        assert_eq!(canonical_magic(&meta), MAGIC_META);
    }

    #[test]
    fn decode_scope_cache_is_bounded_and_can_be_closed() {
        super::open_decode_scope();
        for i in 0..(MAX_DECODE_SCOPE_ENTRIES + 4) {
            let mut d = ModuleDescriptor::default();
            d.package_id = format!("bounded.pkg.{i}");
            let bytes = ManifestCodec::encode(&d);
            assert_eq!(ManifestCodec::decode(&bytes).unwrap().package_id, d.package_id);
            let len = DECODE_SCOPE.with(|s| s.borrow().as_ref().map(|m| m.len()).unwrap_or(0));
            assert!(len <= MAX_DECODE_SCOPE_ENTRIES, "decode scope grew past cap: {len}");
        }
        super::close_decode_scope();
        assert!(!super::is_decode_scope_open());
    }

    #[test]
    fn hook_continuation_extension_is_opt_in_and_roundtrips() {
        use crate::model::{HookDeclaration, HookPhase};
        fn hook() -> HookDeclaration {
            HookDeclaration::new("EVENTTRAIN", HookPhase::Prefix, 0, false, false, false, 1, false).unwrap()
        }
        // 默认 true：旧 magic/字节形态，不含扩展段。
        let mut d = ModuleDescriptor::default();
        d.package_id = "continuation.pkg".into();
        d.hook_declarations = vec![hook(), hook()];
        let old = ManifestCodec::encode(&d);
        assert!(old.starts_with(b"RT2MANIFEST/3\n"));
        assert!(!String::from_utf8_lossy(&old).contains("hook-continuation"));
        let old_back = ManifestCodec::decode(&old).unwrap_or_else(|e| panic!("{e}\n{}", String::from_utf8_lossy(&old)));
        assert_eq!(old_back, d);
        // 仅 false flag 升 /12，混合 true/false 往返保持。
        d.hook_declarations[1].continue_on_handler_failure = false;
        let new = ManifestCodec::encode(&d);
        assert!(new.starts_with(b"RT2MANIFEST/12\n"));
        assert!(String::from_utf8_lossy(&new).contains("@hook-continuation\nI1\nI1\nB0\n/"));
        let back = ManifestCodec::decode(&new).unwrap_or_else(|e| panic!("{e}\n{}", String::from_utf8_lossy(&new)));
        assert!(back.hook_declarations[0].continue_on_handler_failure);
        assert!(!back.hook_declarations[1].continue_on_handler_failure);
        assert_eq!(back, d);
        assert_eq!(ManifestCodec::encode(&back), new);
        // 坏形态：非布尔、显式 true、重复/越界下标全部拒。
        let text = String::from_utf8(new.clone()).unwrap();
        assert!(ManifestCodec::decode(text.replace("I1\nB0\n/\n", "I1\nBX\n/\n").as_bytes()).is_err());
        assert!(ManifestCodec::decode(text.replace("I1\nB0\n/\n", "I1\nB1\n/\n").as_bytes()).is_err());
        assert!(ManifestCodec::decode(text.replace("I1\nI1\nB0\n/\n", "I1\nI1\nB0\nI1\nB0\n/\n").as_bytes()).is_err());
        assert!(ManifestCodec::decode(text.replace("I1\nI1\nB0\n/\n", "I1\nI9\nB0\n/\n").as_bytes()).is_err());
    }
}
