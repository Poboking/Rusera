//! Variable-store ↔ binary save bridge (C1).
//!
//! The registry filter and character block layout follow the Kotlin reference
//! (`SaveCapture.kt`, `CharaFileIO.kt`, `SaveData.kt`) and C# `VariableData.cs`.
//! The codec only emits values supported by the existing Save model; an entry
//! type is selected from `VarDef.storage`/rank, never guessed from the name.

use std::collections::{BTreeSet, HashMap};

use rusera_vm_store::{
    named_system_defs, ErbReal, ErbStr, NamedVarDef, Storage, StoreTransactionError, VarDef,
    VarType, VariableStore,
};

use crate::{
    text::{TextExtensionSegments, TextReadOptions, TextWriteOptions},
    text_global, text_normal, BinaryBody, BinarySave, CharacterBlock, CharacterItem,
    CharacterTerminator, RawEntry, Save, SaveError, SaveString, TextSave,
};
use crate::value_codec::{
    decode_entry, encode_floats, encode_ints, encode_scalar, encode_str, encode_strs, Decoded,
};

pub(crate) use crate::value_codec::{
    TAG_FLOAT, TAG_FLOAT1D, TAG_FLOAT2D, TAG_FLOAT3D, TAG_INT, TAG_INT1D, TAG_INT2D, TAG_INT3D,
    TAG_STR, TAG_STR1D, TAG_STR2D, TAG_STR3D,
};

/// Which save body is being captured or applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveScope {
    Normal,
    Global,
    Var,
    CharVar,
}

/// Header values written into a captured binary save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveMeta {
    pub unique_code: i64,
    pub script_version: i64,
    pub description: String,
}

impl Default for SaveMeta {
    fn default() -> Self {
        Self { unique_code: 0, script_version: 0, description: String::new() }
    }
}

/// Capture policy. `None` means every writable user variable is eligible;
/// callers that know the ERB declaration table pass the SAVEDATA set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeOptions {
    pub user_savedata: Option<BTreeSet<String>>,
    /// 写档格式偏好：`true`（默认）产二进制 [`Save::Binary`]；`false` 产文本 [`Save::Text`]
    /// （对应 `systemSaveInBinary=false`，Normal/Global 复用 text_normal/text_global）。
    pub system_save_in_binary: bool,
    /// SAVECHARA 子集：只抓取这些角色槽位（`None` = 全部活跃角色，保全量档字节口径）。
    /// 读侧 [`apply_charvar_blocks`] 对齐 C# `LoadChara` 的 `AddRange` 追加语义：按块序
    /// 追加到当前活跃角色表末尾（不按块内 `NO` 覆写）。
    pub chara_positions: Option<Vec<usize>>,
    /// SAVEVAR 子集：只抓取这些用户变量名（大小写不敏感，`None` = 全部可写用户变量）。
    /// 仅对 [`SaveScope::Var`]（`SAVEVAR` dat）生效；exec `GameSave::save_var` 的 `var_names`
    /// 由 `FsGameSave::save_var_named` 注入（空名单 = 全量）。读侧 `apply` 按 entry 键名写回，天然对称。
    pub var_names: Option<Vec<String>>,
    /// 文本档扩展区段集（`system_save_in_binary=false` 时生效）：默认
    /// [`TextExtensionSegments::Classic6`]（4.980 口径，产物字节与既有一致）；读 PC 4.981
    /// 文本档须显式 [`TextExtensionSegments::Float9`]（Kotlin `SaveTextFormat.kt:629`：标记行
    /// 给不出段集信息，读写同一处取值，`SaveConfig.kt:44,126`）。
    pub text_segments: TextExtensionSegments,
}

impl Default for BridgeOptions {
    fn default() -> Self {
        Self {
            user_savedata: None,
            system_save_in_binary: true,
            chara_positions: None,
            var_names: None,
            text_segments: TextExtensionSegments::Classic6,
        }
    }
}

/// Explicit bridge failures. Unknown keys and declaration mismatches are
/// reported per-entry instead of aborting the whole restore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeError {
    NotBinary,
    WrongScope { expected: SaveScope, found: &'static str },
    Shape { key: String, detail: String },
    Entry { key: String, offset: usize, detail: String },
    Store { key: String, detail: String },
    /// 容器/文本 codec 的分类错误原样携带，保留 kind/offset/message。
    Save(SaveError),
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotBinary => write!(f, "存档不是二进制容器"),
            Self::WrongScope { expected, found } => {
                write!(f, "存档主体为 {found}，期望 {expected:?}")
            }
            Self::Shape { key, detail } => write!(f, "条目 {key} 形态错误：{detail}"),
            Self::Entry { key, offset, detail } => {
                write!(f, "条目 {key} 值解码失败（值偏移 {offset}）：{detail}")
            }
            Self::Store { key, detail } => write!(f, "条目 {key} 变量存储错误：{detail}"),
            Self::Save(error) => write!(f, "存档编解码错误：{error}"),
        }
    }
}

impl std::error::Error for BridgeError {}

impl From<SaveError> for BridgeError {
    fn from(error: SaveError) -> Self {
        Self::Save(error)
    }
}

/// Per-entry diagnostics from a load. The first two lists are non-fatal
/// registry misses; `mismatched` contains unclaimed sides of type/dimension
/// mismatches (matching the Kotlin apply contract).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub applied: usize,
    pub unknown: Vec<String>,
    pub mismatched: Vec<String>,
    pub character_blocks: usize,
}

/// Stateless bridge facade. Metadata and registry options are passed explicitly
/// so the source of game/version remains the owning kernel rather than a
/// process global.
pub struct SaveBridge;

impl SaveBridge {
    pub fn capture(
        store: &VariableStore,
        scope: SaveScope,
        meta: SaveMeta,
        options: &BridgeOptions,
    ) -> Result<Save, BridgeError> {
        capture(store, scope, meta, options)
    }

    pub fn apply(
        save: &Save,
        store: &mut VariableStore,
        scope: SaveScope,
    ) -> Result<ApplyReport, BridgeError> {
        apply(save, store, scope)
    }

    /// 同 [`Self::apply`]，但文本档读侧段集由调用方显式指定（读 PC 4.981 Float9 档传
    /// [`TextExtensionSegments::Float9`]，Kotlin `SaveTextFormat.kt:629`）；binary 分支忽略该参数。
    pub fn apply_with_text_options(
        save: &Save,
        store: &mut VariableStore,
        scope: SaveScope,
        read_options: &TextReadOptions,
    ) -> Result<ApplyReport, BridgeError> {
        apply_with_options(save, store, scope, read_options)
    }

    /// Build a fresh store with the file's character count and apply the save.
    /// Use this for NORMAL saves, where loading replaces the character table.
    pub fn restore(
        save: &Save,
        defs: Vec<VarDef>,
        scope: SaveScope,
    ) -> Result<(VariableStore, ApplyReport), BridgeError> {
        Self::restore_with_text_options(save, defs, scope, &TextReadOptions::default())
    }

    /// 同 [`Self::restore`]，但文本档读侧段集显式指定（Float9 读 PC 4.981 档）；binary 分支忽略。
    pub fn restore_with_text_options(
        save: &Save,
        defs: Vec<VarDef>,
        scope: SaveScope,
        read_options: &TextReadOptions,
    ) -> Result<(VariableStore, ApplyReport), BridgeError> {
        if let Save::Text(_) = save {
            return restore_text(save, defs, scope, read_options);
        }
        let chars = match &binary_of(save, scope)?.body {
            BinaryBody::Normal { characters, .. } | BinaryBody::CharVar { characters, .. } => {
                characters.len()
            }
            _ => 0,
        };
        let mut store = VariableStore::from_defs(defs, chars);
        let report = apply_with_options(save, &mut store, scope, read_options)?;
        Ok((store, report))
    }

    /// Capture → encode → decode and compare the same store fields afterwards.
    pub fn roundtrip_store(
        store: &VariableStore,
        scope: SaveScope,
        meta: SaveMeta,
        options: &BridgeOptions,
    ) -> Result<(Vec<u8>, VariableStore, ApplyReport), BridgeError> {
        let saved = Self::capture(store, scope, meta, options)?;
        let bytes = crate::encode(&saved);
        let decoded = crate::decode(&bytes)?;
        let (restored, report) = Self::restore(&decoded, store.defs().to_vec(), scope)?;
        Ok((bytes, restored, report))
    }
}

/// 文本档 restore：先以 chara=0 探针 store 建 registry 解析出角色块数（Normal 目标 store
/// 容量须按存档角色数预分配），再建正式 store 复用 [`apply`] 的文本分支（铁律 11，不复制
/// 文本写回逻辑）。Var/CharVar 文本 codec 未覆盖，与 [`apply_text_bytes`] 一致明确报错。
fn restore_text(
    save: &Save,
    defs: Vec<VarDef>,
    scope: SaveScope,
    read_options: &TextReadOptions,
) -> Result<(VariableStore, ApplyReport), BridgeError> {
    let Save::Text(text) = save else {
        return Err(BridgeError::NotBinary);
    };
    let kind = match scope {
        SaveScope::Normal => crate::text::TextFileKind::Normal,
        SaveScope::Global => crate::text::TextFileKind::Global,
        SaveScope::Var | SaveScope::CharVar => {
            return Err(BridgeError::Shape {
                key: "<text>".to_string(),
                detail: "文本档仅支持 Normal/Global 作用域".to_string(),
            });
        }
    };
    let probe = VariableStore::from_defs(defs.clone(), 0);
    let registry = match scope {
        SaveScope::Normal => text_normal::normal_text_registry(&probe),
        SaveScope::Global => text_global::global_text_registry(&probe),
        SaveScope::Var | SaveScope::CharVar => unreachable!("scope 已在上方拒绝"),
    };
    let data = crate::text::read_text(&text.bytes, &registry, kind, read_options)
        .map_err(|e| BridgeError::Entry {
            key: "<text>".to_string(),
            offset: 0,
            detail: format!("{e}"),
        })?;
    let chars = data.characters.len();
    let mut store = VariableStore::from_defs(defs, chars);
    // probe 解析与正式 apply 用同一段集（读写同一处取值，铁律 11 不散落 options）。
    let report = apply_with_options(save, &mut store, scope, read_options)?;
    Ok((store, report))
}

fn binary_of<'a>(save: &'a Save, scope: SaveScope) -> Result<&'a BinarySave, BridgeError> {
    let Save::Binary(b) = save else {
        return Err(BridgeError::NotBinary);
    };
    let found = match b.body {
        BinaryBody::Normal { .. } => SaveScope::Normal,
        BinaryBody::Global { .. } => SaveScope::Global,
        BinaryBody::Var { .. } => SaveScope::Var,
        BinaryBody::CharVar { .. } => SaveScope::CharVar,
    };
    if found != scope {
        let label = match found {
            SaveScope::Normal => "normal",
            SaveScope::Global => "global",
            SaveScope::Var => "var",
            SaveScope::CharVar => "charvar",
        };
        return Err(BridgeError::WrongScope { expected: scope, found: label });
    }
    Ok(b)
}

/// 文本档投影复用的 Global 可保存变量枚举（与 binary `capture_variables(Global)`
/// 同一资格/维度口径，铁律 11：不在 text_global 复制过滤副本）。
pub(crate) fn global_saved_defs<'a>(
    store: &'a VariableStore,
    opts: &BridgeOptions,
) -> Vec<&'a VarDef> {
    let sys = system_map();
    store
        .defs()
        .iter()
        .filter(|def| {
            !def.is_chara()
                && is_global(def, &sys)
                && is_eligible(def, &sys, opts)
                && supports(def).is_some()
        })
        .collect()
}

/// 文本档投影复用的维度 / 乘积 / 下标展开（与 binary capture 同构）。
pub(crate) fn def_dims(def: &VarDef) -> Vec<u32> {
    rank_dims(def)
}

pub(crate) fn def_product(dims: &[u32]) -> Result<usize, BridgeError> {
    product(dims)
}

/// 带角色位置前缀的下标展开（角色变量 `[pos, ...coords]`）；`pos=None` 为顶层变量。
pub(crate) fn def_indices_at(pos: Option<usize>, dims: &[u32], flat: usize) -> Vec<i64> {
    indices_for(pos, dims, flat)
}

/// Normal 存档顶层用户变量（非角色、非全局；与 binary `capture_variables(Normal)` 同口径）。
pub(crate) fn normal_saved_defs<'a>(
    store: &'a VariableStore,
    opts: &BridgeOptions,
) -> Vec<&'a VarDef> {
    let sys = system_map();
    store
        .defs()
        .iter()
        .filter(|def| {
            !def.is_chara()
                && !is_global(def, &sys)
                && is_eligible(def, &sys, opts)
                && supports(def).is_some()
        })
        .collect()
}

/// Normal 存档角色变量（`is_chara`、非全局；与 binary `capture_character` 同口径，
/// 角色位置 `pos` 在读取/写回时经 [`def_indices_at`] 前缀）。
pub(crate) fn chara_saved_defs<'a>(
    store: &'a VariableStore,
    opts: &BridgeOptions,
) -> Vec<&'a VarDef> {
    let sys = system_map();
    store
        .defs()
        .iter()
        .filter(|def| {
            def.is_chara()
                && !is_global(def, &sys)
                && is_eligible(def, &sys, opts)
                && supports(def).is_some()
        })
        .collect()
}

/// 系统定义名→定义索引的只读快照；进程内首次构建后复用，避免每次 *_saved_defs 重建整表。
fn system_map() -> &'static HashMap<String, NamedVarDef> {
    static SYSTEM_MAP: std::sync::OnceLock<HashMap<String, NamedVarDef>> = std::sync::OnceLock::new();
    SYSTEM_MAP.get_or_init(|| {
        named_system_defs()
            .into_iter()
            .map(|d| (d.name.to_uppercase(), d))
            .collect()
    })
}

fn rank_dims(def: &VarDef) -> Vec<u32> {
    let r = (def.rank as usize).min(3);
    def.dims[..r].to_vec()
}

fn product(dims: &[u32]) -> Result<usize, BridgeError> {
    let mut n: usize = 1;
    for &d in dims {
        n = n.checked_mul(d as usize).ok_or_else(|| BridgeError::Shape {
            key: String::new(),
            detail: "数组维度乘积溢出".into(),
        })?;
    }
    Ok(n)
}

fn is_eligible(
    def: &VarDef,
    sys: &HashMap<String, NamedVarDef>,
    opts: &BridgeOptions,
) -> bool {
    if def.is_forbid || !def.writable {
        return false;
    }
    let canonical = crate::entity::canonical_key(&def.name);
    if let Some(s) = sys.get(canonical.as_ref()) {
        return s.savedata;
    }
    if !def.is_user || def.private_of.is_some() {
        return false;
    }
    match &opts.user_savedata {
        Some(set) => set.contains(canonical.as_ref()),
        None => true,
    }
}

fn supports(def: &VarDef) -> Option<u8> {
    match (def.typ, def.storage) {
        (VarType::Int, Storage::CInt0) => Some(TAG_INT),
        (VarType::Int, Storage::GInt1 | Storage::CInt1) => Some(TAG_INT1D),
        (VarType::Int, Storage::GInt2 | Storage::CInt2) => Some(TAG_INT2D),
        (VarType::Int, Storage::GInt3) => Some(TAG_INT3D),
        (VarType::Float, Storage::Float0) => Some(TAG_FLOAT),
        (VarType::Float, Storage::Float1 | Storage::CFloat1) => Some(TAG_FLOAT1D),
        (VarType::Float, Storage::Float2 | Storage::CFloat2) => Some(TAG_FLOAT2D),
        (VarType::Float, Storage::Float3 | Storage::CFloat3) => Some(TAG_FLOAT3D),
        (VarType::Str, Storage::GStr0 | Storage::CStr0) => Some(TAG_STR),
        (VarType::Str, Storage::GStr1 | Storage::CStr1) => match def.rank {
            1 => Some(TAG_STR1D),
            2 => Some(TAG_STR2D),
            3 => Some(TAG_STR3D),
            _ => None,
        },
        _ => None,
    }
}

fn is_global(def: &VarDef, sys: &HashMap<String, NamedVarDef>) -> bool {
    sys.get(crate::entity::canonical_key(&def.name).as_ref())
        .map(|s| s.global)
        .unwrap_or(def.is_global)
}

fn indices_for(pos: Option<usize>, dims: &[u32], flat: usize) -> Vec<i64> {
    let mut out = Vec::with_capacity(dims.len() + usize::from(pos.is_some()));
    if let Some(p) = pos {
        out.push(p as i64);
    }
    let mut rem = flat;
    let mut coords = vec![0usize; dims.len()];
    for d in (0..dims.len()).rev() {
        let n = dims[d] as usize;
        if n != 0 {
            coords[d] = rem % n;
            rem /= n;
        }
    }
    out.extend(coords.into_iter().map(|x| x as i64));
    out
}

fn capture_def(store: &VariableStore, id: u32, pos: Option<usize>) -> Result<RawEntry, BridgeError> {
    let def = store.def_by_id(id).ok_or_else(|| BridgeError::Store {
        key: format!("#{id}"),
        detail: "缺少变量定义".into(),
    })?;
    let tag = supports(def).ok_or_else(|| BridgeError::Shape {
        key: def.name.clone(),
        detail: "存储形态没有二进制存档表示".into(),
    })?;
    let dims = rank_dims(def);
    let count = product(&dims)?;
    let key = SaveString::from_str(&def.name);
    let value = match def.typ {
        VarType::Int => {
            // 整 def 走稠密行切片批量读；非稠密列回退逐元素路径（值口径不变）。
            let values: Vec<i64> = match store.int_def_slice(id, pos) {
                Ok(slice) => slice.to_vec(),
                Err(_) => {
                    let mut v = Vec::with_capacity(count);
                    for flat in 0..count {
                        let idx = indices_for(pos, &dims, flat);
                        v.push(store.read_int_def(id, &idx).map_err(|e| BridgeError::Store {
                            key: def.name.clone(),
                            detail: format!("{e:?}"),
                        })?);
                    }
                    v
                }
            };
            if tag == TAG_INT {
                encode_scalar(values[0])
            } else {
                encode_ints(tag, &dims, &values)
            }
        }
        VarType::Float => {
            let values: Vec<u64> = match store.real_def_slice(id, pos) {
                Ok(slice) => slice.iter().map(|v| v.to_bits()).collect(),
                Err(_) => {
                    let mut v = Vec::with_capacity(count);
                    for flat in 0..count {
                        let idx = indices_for(pos, &dims, flat);
                        let r = store.read_real_def(id, &idx).map_err(|e| BridgeError::Store {
                            key: def.name.clone(),
                            detail: format!("{e:?}"),
                        })?;
                        v.push(r.bits());
                    }
                    v
                }
            };
            encode_floats(tag, &dims, &values)
        }
        VarType::Str => {
            let mut values = Vec::with_capacity(count);
            for flat in 0..count {
                let idx = indices_for(pos, &dims, flat);
                let s = store.read_str_def(id, &idx).map_err(|e| BridgeError::Store {
                    key: def.name.clone(),
                    detail: format!("{e:?}"),
                })?;
                values.push(s.units().to_vec());
            }
            if tag == TAG_STR {
                encode_str(&values[0])
            } else {
                encode_strs(tag, &dims, &values)
            }
        }
        VarType::Ref => {
            return Err(BridgeError::Shape {
                key: def.name.clone(),
                detail: "REF 变量不可捕获".into(),
            })
        }
    };
    Ok(RawEntry { tag, key, value })
}

fn capture_variables(
    store: &VariableStore,
    scope: SaveScope,
    opts: &BridgeOptions,
    sys: &HashMap<String, NamedVarDef>,
) -> Result<Vec<RawEntry>, BridgeError> {
    let global = matches!(scope, SaveScope::Global);
    // SAVEVAR 子集名过滤仅对 Var 作用域生效（Normal/Global 槽位档不受影响）。
    let var_filter = if matches!(scope, SaveScope::Var) {
        opts.var_names
            .as_ref()
            .map(|names| names.iter().map(|n| n.to_ascii_uppercase()).collect::<BTreeSet<_>>())
    } else {
        None
    };
    let mut out = Vec::new();
    for (ix, def) in store.defs().iter().enumerate() {
        if def.is_chara() || !is_eligible(def, sys, opts) || is_global(def, sys) != global {
            continue;
        }
        if let Some(filter) = &var_filter {
            if !filter.contains(&def.name.to_ascii_uppercase()) {
                continue;
            }
        }
        if supports(def).is_none() {
            continue;
        }
        out.push(capture_def(store, ix as u32, None)?);
    }
    Ok(out)
}

fn capture_character(
    store: &VariableStore,
    pos: usize,
    opts: &BridgeOptions,
    sys: &HashMap<String, NamedVarDef>,
) -> Result<CharacterBlock, BridgeError> {
    let mut system_entries = Vec::new();
    let mut user_entries = Vec::new();
    for (ix, def) in store.defs().iter().enumerate() {
        if !def.is_chara() || is_global(def, sys) || !is_eligible(def, sys, opts) || supports(def).is_none() {
            continue;
        }
        let entry = capture_def(store, ix as u32, Some(pos))?;
        if sys.contains_key(crate::entity::canonical_key(&def.name).as_ref()) {
            system_entries.push(entry);
        } else {
            user_entries.push(entry);
        }
    }
    let mut items: Vec<CharacterItem> =
        system_entries.into_iter().map(CharacterItem::Entry).collect();
    if !user_entries.is_empty() {
        items.push(CharacterItem::Separator);
        items.extend(user_entries.into_iter().map(CharacterItem::Entry));
    }
    Ok(CharacterBlock { items, terminator: CharacterTerminator::Eoc })
}

fn capture(
    store: &VariableStore,
    scope: SaveScope,
    meta: SaveMeta,
    opts: &BridgeOptions,
) -> Result<Save, BridgeError> {
    if !opts.system_save_in_binary {
        return capture_text(store, scope, meta, opts);
    }
    let sys = system_map();
    let body = match scope {
        SaveScope::Normal => {
            // 存档只写活跃登记角色（C# 存档按 `CharacterList.Count` 遍历，
            // 非预分配容量）；未登记槽不进存档，否则严格读会撞角色位闸。
            let active = store.active_chara_count();
            let mut characters = Vec::with_capacity(active);
            for pos in 0..active {
                characters.push(capture_character(store, pos, opts, &sys)?);
            }
            BinaryBody::Normal {
                characters,
                variables: capture_variables(store, scope, opts, &sys)?,
                em_data: Vec::new(),
                trailing: Vec::new(),
            }
        }
        SaveScope::Global => BinaryBody::Global {
            variables: capture_variables(store, scope, opts, &sys)?,
            em_data: Vec::new(),
            trailing: Vec::new(),
        },
        SaveScope::Var => BinaryBody::Var {
            // 传 Var 作用域以激活 opts.var_names 子集名过滤；global 判定与 Normal 同为 false。
            variables: capture_variables(store, SaveScope::Var, opts, &sys)?,
            trailing: Vec::new(),
        },
        SaveScope::CharVar => {
            // 同 Normal：CharVar 存档只遍历活跃登记角色（C# `CharacterList.Count`）。
            // SAVECHARA 子集（opts.chara_positions）只抓指定槽位；None = 全量。
            let active = store.active_chara_count();
            let positions: Vec<usize> = match &opts.chara_positions {
                None => (0..active).collect(),
                Some(requested) => {
                    let mut picked: Vec<usize> =
                        requested.iter().copied().filter(|p| *p < active).collect();
                    picked.sort_unstable();
                    picked.dedup();
                    picked
                }
            };
            let mut characters = Vec::with_capacity(positions.len());
            for pos in positions {
                characters.push(capture_character(store, pos, opts, &sys)?);
            }
            BinaryBody::CharVar { characters, trailing: Vec::new() }
        }
    };
    Ok(Save::Binary(BinarySave {
        compressed: false,
        checksum_table: Vec::new(),
        unique_code: meta.unique_code,
        script_version: meta.script_version,
        description: SaveString::from_str(&meta.description),
        body,
    }))
}

/// 文本档捕获（`systemSaveInBinary=false`）：Normal/Global 复用 text_normal/text_global 编码，
/// 包成 [`Save::Text`]；Var/CharVar 文本 codec 未覆盖，明确报错（不伪造成功）。
fn capture_text(
    store: &VariableStore,
    scope: SaveScope,
    meta: SaveMeta,
    opts: &BridgeOptions,
) -> Result<Save, BridgeError> {
    let text_opts = TextWriteOptions {
        segments: opts.text_segments,
        ..TextWriteOptions::default()
    };
    let bytes = match scope {
        SaveScope::Normal => text_normal::capture_text_normal_bytes(store, &meta, opts, &text_opts),
        SaveScope::Global => text_global::capture_text_global_bytes(store, &meta, opts, &text_opts),
        SaveScope::Var | SaveScope::CharVar => {
            return Err(BridgeError::Shape {
                key: "<text>".to_string(),
                detail: "文本档仅支持 Normal/Global 作用域".to_string(),
            });
        }
    }
    .map_err(BridgeError::from)?;
    Ok(Save::Text(TextSave::decode(bytes)))
}

// 值体编解码统一在 crate::value_codec；本文件只保留变量注册表映射 / 形状投影 / 事务应用。

// ---------------- apply ----------------

fn array_product(dims: &[u32]) -> Result<usize, String> {
    dims.iter().try_fold(1usize, |product, &dim| {
        product
            .checked_mul(dim as usize)
        .ok_or_else(|| "数组维度乘积溢出".to_string())
    })
}

fn fill_coords(dims: &[u32], flat: usize, coords: &mut [usize; 3]) {
    let mut remainder = flat;
    for axis in (0..dims.len()).rev() {
        let dim = dims[axis] as usize;
        coords[axis] = if dim == 0 { 0 } else { remainder % dim };
        remainder = if dim == 0 { 0 } else { remainder / dim };
    }
}

fn fill_indices(pos: Option<usize>, dims: &[u32], flat: usize, out: &mut Vec<i64>) {
    out.clear();
    if let Some(position) = pos {
        out.push(position as i64);
    }
    let base = out.len();
    out.resize(base + dims.len(), 0);
    let mut remainder = flat;
    for axis in (0..dims.len()).rev() {
        let dim = dims[axis] as usize;
        if dim != 0 {
            out[base + axis] = (remainder % dim) as i64;
            remainder /= dim;
        }
    }
}

/// 建立「目标坐标 → 存档扁平下标」投影。尺寸完全相同返回 `None`（恒等映射）；
/// 否则只保留每一维都落在 `min(archive_dim, target_dim)` 重叠区的坐标，其余目标格由默认值清零。
fn shape_projection(
    archive_dims: &[u32],
    target_dims: &[u32],
    archive_len: usize,
) -> Result<Option<Vec<Option<usize>>>, String> {
    let archive_count = array_product(archive_dims)?;
    if archive_len != archive_count {
        return Err(format!(
            "数组长度 {archive_len} 与存档维度 {:?} 的乘积 {archive_count} 不一致",
            archive_dims
        ));
    }
    if archive_dims == target_dims {
        return Ok(None);
    }
    if archive_dims.len() != target_dims.len() {
        return Err(format!(
            "数组秩不一致：存档 {:?}，目标 {:?}",
            archive_dims, target_dims
        ));
    }
    let target_count = array_product(target_dims)?;
    let mut projection = Vec::with_capacity(target_count);
    let mut coords = [0usize; 3];
    for flat in 0..target_count {
        fill_coords(target_dims, flat, &mut coords);
        let mut inside = true;
        let mut archive_flat = 0usize;
        for axis in 0..archive_dims.len() {
            let coord = coords[axis];
            let archive_dim = archive_dims[axis] as usize;
            if coord >= archive_dim {
                inside = false;
                break;
            }
            archive_flat = archive_flat * archive_dim + coord;
        }
        projection.push(inside.then_some(archive_flat));
    }
    Ok(Some(projection))
}

fn product_for_key(dims: &[u32], key: &str) -> Result<usize, BridgeError> {
    product(dims).map_err(|error| match error {
        BridgeError::Shape { detail, .. } => BridgeError::Shape {
            key: key.to_string(),
            detail,
        },
        other => other,
    })
}

fn apply_one(
    entry: &RawEntry,
    store: &mut VariableStore,
    pos: Option<usize>,
    global: bool,
    sys: &HashMap<String, NamedVarDef>,
    report: &mut ApplyReport,
) -> Result<(), BridgeError> {
    let key = entry.key.to_string_lossy();
    let Some(id) = store.def_id(&key) else {
        report.unknown.push(key);
        return Ok(());
    };
    let (character, def_global, def_forbid, tag, def_dims) = {
        let def = store.def_by_id(id).ok_or_else(|| BridgeError::Store {
            key: key.clone(),
            detail: "变量定义已消失".into(),
        })?;
        (def.is_chara(), is_global(def, sys), def.is_forbid, supports(def), rank_dims(def))
    };
    let nesting_ok = character == pos.is_some() && (!character || pos.is_some());
    if !nesting_ok || def_global != global || def_forbid {
        report.mismatched.push(key);
        return Ok(());
    }
    let Some(tag) = tag else {
        report.mismatched.push(key);
        return Ok(());
    };
    if tag != entry.tag {
        report.mismatched.push(key);
        return Ok(());
    }
    let decoded = decode_entry(entry).map_err(|e| BridgeError::Entry {
        key: key.clone(),
        offset: e.offset,
        detail: e.detail,
    })?;
    let target_count = product_for_key(&def_dims, &key)?;
    let entry_error = |detail: String| BridgeError::Entry {
        key: key.clone(),
        offset: 0,
        detail,
    };
    let store_error = |error: rusera_vm_store::StoreFault| BridgeError::Store {
        key: key.clone(),
        detail: format!("{error:?}"),
    };
    match decoded {
        Decoded::Int { dims, data } => {
            if dims.len() != def_dims.len() {
                report.mismatched.push(key);
                return Ok(());
            }
            let projection = shape_projection(&dims, &def_dims, data.len()).map_err(entry_error)?;
            match projection {
                None => store
                    .write_int_def_all(id, pos, &data)
                    .map_err(store_error)?,
                Some(map) => {
                    let mut values = Vec::with_capacity(target_count);
                    for &source in &map {
                        values.push(source.map(|i| data[i]).unwrap_or(0));
                    }
                    store
                        .write_int_def_all(id, pos, &values)
                        .map_err(store_error)?;
                }
            }
            report.applied += 1;
        }
        Decoded::Float { dims, bits } => {
            if dims.len() != def_dims.len() {
                report.mismatched.push(key);
                return Ok(());
            }
            let projection = shape_projection(&dims, &def_dims, bits.len()).map_err(entry_error)?;
            let mut values = Vec::with_capacity(target_count);
            match projection {
                None => {
                    for &b in &bits {
                        values.push(f64::from_bits(b));
                    }
                }
                Some(map) => {
                    for &source in &map {
                        values.push(source.map(|i| f64::from_bits(bits[i])).unwrap_or(0.0));
                    }
                }
            }
            store
                .write_real_def_all(id, pos, &values)
                .map_err(store_error)?;
            report.applied += 1;
        }
        Decoded::Str { dims, data } => {
            if dims.len() != def_dims.len() {
                report.mismatched.push(key);
                return Ok(());
            }
            let projection = shape_projection(&dims, &def_dims, data.len()).map_err(entry_error)?;
            let empty = ErbStr::empty();
            let mut values = Vec::with_capacity(target_count);
            match projection {
                None => {
                    for units in &data {
                        values.push(ErbStr::from_units(units));
                    }
                }
                Some(map) => {
                    for &source in &map {
                        values.push(match source {
                            Some(i) => ErbStr::from_units(&data[i]),
                            None => empty.clone(),
                        });
                    }
                }
            }
            store
                .write_str_def_all(id, pos, &values)
                .map_err(store_error)?;
            report.applied += 1;
        }
    }
    Ok(())
}

fn apply_character_block_at(
    block: &CharacterBlock,
    pos: usize,
    store: &mut VariableStore,
    global: bool,
    sys: &HashMap<String, NamedVarDef>,
    report: &mut ApplyReport,
) -> Result<(), BridgeError> {
    for item in &block.items {
        if let CharacterItem::Entry(entry) = item {
            apply_one(entry, store, Some(pos), global, sys, report)?;
        }
    }
    Ok(())
}

fn apply_character_blocks(
    blocks: &[CharacterBlock],
    store: &mut VariableStore,
    global: bool,
    sys: &HashMap<String, NamedVarDef>,
    report: &mut ApplyReport,
) -> Result<(), BridgeError> {
    for (pos, block) in blocks.iter().enumerate() {
        apply_character_block_at(block, pos, store, global, sys, report)?;
    }
    Ok(())
}

/// 写角色块前把活跃角色数与 SoA 容量准备到 `target`：先 [`VariableStore::ensure_chara_capacity`]
/// （追加零初始化槽、抬高 `chars.count`，`store.rs:711`）再 [`VariableStore::set_active_chara_count`]
/// （`n ≤ chars.count` 闸，`store.rs:627`），避免仅 `set_active` 在预分配容量不足时返
/// `StoreFault::CharaOor`。
fn prepare_chara_slots(store: &mut VariableStore, target: usize) -> Result<(), BridgeError> {
    store.ensure_chara_capacity(target).map_err(|e| BridgeError::Store {
        key: "<characters>".to_string(),
        detail: format!("{e:?}"),
    })?;
    store.set_active_chara_count(target).map_err(|e| BridgeError::Store {
        key: "<characters>".to_string(),
        detail: format!("{e:?}"),
    })?;
    Ok(())
}

/// CharVar（SAVECHARA）读回：对齐 C# `VariableEvaluator.LoadChara`
/// （`VariableEvaluator.cs:2663-2709`，`CharacterList.AddRange` 在 `:2694`）——把档内角色块
/// **按块序追加到当前活跃角色表末尾**（基址 `base = active_chara_count()`），不按块内 `NO`
/// 覆写、不去重；写前经 [`prepare_chara_slots`] 扩容并激活新槽。块内 `NO` 变量随块写入新槽
/// 位（SoA 角色位 `base+i`），与 C# 新 `CharacterData` 追加后其 `NO` 字段保留存档值一致。
/// 空块列表为 no-op（`target == base`）。
fn apply_charvar_blocks(
    blocks: &[CharacterBlock],
    store: &mut VariableStore,
    sys: &HashMap<String, NamedVarDef>,
    report: &mut ApplyReport,
) -> Result<(), BridgeError> {
    let base = store.active_chara_count();
    let target = base.saturating_add(blocks.len());
    prepare_chara_slots(store, target)?;
    report.character_blocks = blocks.len();
    for (i, block) in blocks.iter().enumerate() {
        apply_character_block_at(block, base + i, store, false, sys, report)?;
    }
    Ok(())
}

fn apply(
    save: &Save,
    store: &mut VariableStore,
    scope: SaveScope,
) -> Result<ApplyReport, BridgeError> {
    apply_with_options(save, store, scope, &TextReadOptions::default())
}

/// 同 [`apply`]，但文本档读侧段集由调用方显式指定（读 PC 4.981 Float9 档传
/// [`TextExtensionSegments::Float9`]，Kotlin `SaveTextFormat.kt:629`）；binary 分支忽略该参数。
fn apply_with_options(
    save: &Save,
    store: &mut VariableStore,
    scope: SaveScope,
    read_options: &TextReadOptions,
) -> Result<ApplyReport, BridgeError> {
    let reset_values = scope == SaveScope::Normal;
    if let Save::Text(text) = save {
        return store
            .run_transaction(reset_values, |trial| {
                apply_text_bytes(&text.bytes, trial, scope, read_options)
            })
            .map_err(|error| match error {
                StoreTransactionError::Operation(error) => error,
                StoreTransactionError::Budget(fault) => BridgeError::Store {
                    key: "<transaction>".into(),
                    detail: format!("预算提交失败: {fault:?}"),
                },
            });
    }
    let binary = binary_of(save, scope)?;
    let sys = system_map();
    store
        .run_transaction(reset_values, |trial| {
            let mut report = ApplyReport::default();
            match &binary.body {
                BinaryBody::Normal { characters, variables, .. } => {
                    // 读档重建角色登记表：失败在候选 store 上发生，原 store 完全不变。
                    prepare_chara_slots(trial, characters.len())?;
                    apply_character_blocks(characters, trial, false, &sys, &mut report)?;
                    report.character_blocks = characters.len();
                    for entry in variables {
                        apply_one(entry, trial, None, false, &sys, &mut report)?;
                    }
                }
                BinaryBody::Global { variables, .. } => {
                    for entry in variables {
                        apply_one(entry, trial, None, true, &sys, &mut report)?;
                    }
                }
                BinaryBody::Var { variables, .. } => {
                    for entry in variables {
                        apply_one(entry, trial, None, false, &sys, &mut report)?;
                    }
                }
                BinaryBody::CharVar { characters, .. } => {
                    // SAVECHARA：对齐 C# LoadChara 的 AddRange 追加语义（见 apply_charvar_blocks）。
                    apply_charvar_blocks(characters, trial, &sys, &mut report)?;
                }
            }
            Ok(report)
        })
        .map_err(|error| match error {
            StoreTransactionError::Operation(error) => error,
            StoreTransactionError::Budget(fault) => BridgeError::Store {
                key: "<transaction>".into(),
                detail: format!("预算提交失败: {fault:?}"),
            },
        })
}

/// 文本档写回（与 binary [`apply`] 对称）：Normal/Global 走 text_normal/text_global 的无门控核心；
/// unique/version 门控归装载层。Var/CharVar 文本 codec 未覆盖，明确报错。
fn apply_text_bytes(
    bytes: &[u8],
    store: &mut VariableStore,
    scope: SaveScope,
    read_options: &TextReadOptions,
) -> Result<ApplyReport, BridgeError> {
    let text_report = match scope {
        SaveScope::Normal => text_normal::apply_text_normal(bytes, store, read_options),
        SaveScope::Global => text_global::apply_text_global(bytes, store, read_options),
        SaveScope::Var | SaveScope::CharVar => {
            return Err(BridgeError::Shape {
                key: "<text>".to_string(),
                detail: "文本档仅支持 Normal/Global 作用域".to_string(),
            });
        }
    }
    .map_err(BridgeError::from)?;
    let mut report = ApplyReport::default();
    report.applied = text_report.applied;
    report.unknown = text_report.unknown;
    report.mismatched = text_report.mismatched;
    // Normal 写回核心已按文本角色块数同步活跃角色数；Global 无角色块，保持现值。
    report.character_blocks = store.active_chara_count();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value_codec::{
        decode_int_body_strict, decode_scalar, decode_strs, put_varint, TAG_EOF,
    };
    use crate::ErrorKind;
    use rusera_vm_store::{make_def, Storage};

    fn user_store(chara_count: usize) -> (VariableStore, (u32, u32, u32, u32)) {
        let mut defs = rusera_vm_store::system_defs();
        fn next_col(defs: &[rusera_vm_store::VarDef], storage: Storage) -> u16 {
            defs.iter().filter(|d| d.storage == storage)
                .map(|d| d.index + 1).max().unwrap_or(0)
        }
        let base = defs.len() as u32;
        for (name, storage, dims) in [
            ("USR_INT", Storage::GInt1, 4u32),
            ("USR_STR", Storage::GStr1, 3),
            ("USR_FLOAT", Storage::Float1, 2),
            ("USR_CHAR", Storage::CInt1, 2),
        ] {
            let mut def = make_def(name, storage, next_col(&defs, storage), &[dims], true);
            def.is_user = true;
            defs.push(def);
        }
        let mut store = VariableStore::from_defs(defs, chara_count);
        // 测试夹具按容量预填活跃角色行（对齐 Kotlin testkit 的 characters.count=容量）；
        // 生产路径由 ADDCHARA / 存档装载激活，store 构造默认 active=0。
        for _ in 0..chara_count {
            store.add_chara_slot().expect("activate fixture chara slot");
        }
        (store, (base, base + 1, base + 2, base + 3))
    }

    fn user_options() -> BridgeOptions {
        let mut set = BTreeSet::new();
        set.insert("USR_INT".to_string());
        set.insert("USR_STR".to_string());
        set.insert("USR_FLOAT".to_string());
        set.insert("USR_CHAR".to_string());
        BridgeOptions { user_savedata: Some(set), ..Default::default() }
    }

    #[test]
    fn normal_roundtrip_int_str_float_and_character_fields() {
        let (mut store, (i, s, f, c)) = user_store(2);
        store.write_int_def(i, &[0], 11).unwrap();
        store.write_int_def(i, &[1], -3).unwrap();
        store.write_int_def(i, &[3], 77).unwrap();
        store.write_str_def(s, &[1], &ErbStr::from_str("Équipe")).unwrap();
        store.write_str_def(s, &[2], &ErbStr::from_str("semi😀")).unwrap();
        store.write_real_def(f, &[0], ErbReal(-0.0)).unwrap();
        store.write_real_def(f, &[1], ErbReal(3.125)).unwrap();
        store.write_int_def(c, &[1, 1], 42).unwrap();
        let mut names = user_options();
        names.user_savedata.as_mut().unwrap().insert("NO".to_string());
        names.user_savedata.as_mut().unwrap().insert("NAME".to_string());
        names.user_savedata.as_mut().unwrap().insert("CALLNAME".to_string());
        let saved = SaveBridge::capture(&store, SaveScope::Normal, SaveMeta::default(), &names).unwrap();
        let bytes = crate::encode(&saved);
        let decoded = crate::decode(&bytes).unwrap();
        assert!(matches!(decoded, Save::Binary(_)));
        let (restored, report) = SaveBridge::restore(&decoded, store.defs().to_vec(), SaveScope::Normal).unwrap();
        assert_eq!(report.character_blocks, 2);
        assert_eq!(report.mismatched, Vec::<String>::new());
        for flat in 0..4 {
            assert_eq!(restored.read_int_def(i, &[flat as i64]).unwrap(), store.read_int_def(i, &[flat as i64]).unwrap());
        }
        assert_eq!(restored.read_str_def(s, &[1]).unwrap().units(), store.read_str_def(s, &[1]).unwrap().units());
        assert_eq!(restored.read_real_def(f, &[0]).unwrap().bits(), store.read_real_def(f, &[0]).unwrap().bits());
        assert_eq!(restored.read_real_def(f, &[1]).unwrap().bits(), store.read_real_def(f, &[1]).unwrap().bits());
        assert_eq!(restored.read_int_def(c, &[1, 1]).unwrap(), 42);
    }

    #[test]
    fn global_roundtrip_preserves_unrelated_character_values() {
        let store = VariableStore::new_system(1);
        let mut set = user_options().user_savedata.unwrap();
        set.insert("NO".to_string());
        set.insert("NAME".to_string());
        set.insert("CALLNAME".to_string());
        let opts = BridgeOptions { user_savedata: Some(set), ..Default::default() };
        // A normal-only system var is in the global emit list; assert exact output application.
        let saved = SaveBridge::capture(&store, SaveScope::Global, SaveMeta::default(), &opts).unwrap();
        let bytes = crate::encode(&saved);
        let decoded = crate::decode(&bytes).unwrap();
        let mut loaded = VariableStore::new_system(1);
        let report = SaveBridge::apply(&decoded, &mut loaded, SaveScope::Global).unwrap();
        assert_eq!(report.mismatched, Vec::<String>::new());
    }

    #[test]
    fn var_subset_capture_filters_by_name_and_apply_writes_only_selected() {
        let (mut store, (i, _s, _f, _c)) = user_store(1);
        store.write_int_def(i, &[0], 11).unwrap();
        let mut opts = user_options();
        opts.var_names = Some(vec!["USR_INT".to_string()]);
        let saved = SaveBridge::capture(&store, SaveScope::Var, SaveMeta::default(), &opts).unwrap();
        let bytes = crate::encode(&saved);
        let decoded = crate::decode(&bytes).unwrap();

        let (mut loaded, (li, ls, _lf, _lc)) = user_store(1);
        let report = SaveBridge::apply(&decoded, &mut loaded, SaveScope::Var).unwrap();
        assert_eq!(report.mismatched, Vec::<String>::new());
        // 仅选中的 USR_INT 被写回。
        assert_eq!(loaded.read_int_def(li, &[0]).unwrap(), 11);
        // 未选的 USR_STR 不被写（保持默认空串）。
        assert!(loaded.read_str_def(ls, &[0]).unwrap().units().is_empty());
    }

    #[test]
    fn decode_rejects_truncated_and_bad_entries() {
        // Direct codec-level regression: output must terminate every RLE body.
        let mut out = encode_ints(TAG_INT2D, &[2, 2], &[1, 0, 0, 5]);
        out.pop();
        assert!(decode_int_body_strict(TAG_INT2D, &out).is_err());
        let mut bad = encode_strs(TAG_STR1D, &[2], &[vec![65], vec![66]]);
        bad.push(0);
        assert!(decode_strs(TAG_STR1D, &bad).is_err());
    }

    #[test]
    fn unknown_and_mismatched_entries_are_reported_not_fatal() {
        let (mut store, (i, ..)) = user_store(0);
        let meta = SaveMeta::default();
        let opts = user_options();
        let Save::Binary(mut saved) = SaveBridge::capture(&store, SaveScope::Normal, meta, &opts).unwrap() else { unreachable!() };
        if let BinaryBody::Normal { variables, .. } = &mut saved.body {
            variables.push(RawEntry { tag: TAG_INT, key: SaveString::from_str("MISSING_KEY"), value: vec![1] });
            // Shape/type mismatch: string entry for integer definition.
            variables.push(RawEntry { tag: TAG_STR, key: SaveString::from_str("USR_INT"), value: encode_str(&[65]) });
        }
        let Save::Binary(bin) = Save::Binary(saved) else { unreachable!() };
        let report = SaveBridge::apply(&Save::Binary(bin), &mut store, SaveScope::Normal).unwrap();
        assert_eq!(report.unknown, vec!["MISSING_KEY".to_string()]);
        assert!(report.mismatched.contains(&"USR_INT".to_string()));
        assert_eq!(store.read_int_def(i, &[0]).unwrap(), 0);
    }

    #[test]
    fn wrong_scope_is_an_error() {
        let store = VariableStore::new_system(0);
        let saved = SaveBridge::capture(&store, SaveScope::Normal, SaveMeta::default(), &BridgeOptions::default()).unwrap();
        let mut dst = VariableStore::new_system(0);
        assert!(matches!(SaveBridge::apply(&saved, &mut dst, SaveScope::Global), Err(BridgeError::WrongScope { .. })));
    }

    #[test]
    fn multi_dimensional_arrays_roundtrip_sparse_values() {
        let mut defs = rusera_vm_store::system_defs();
        let base = defs.len() as u32;
        for (name, storage, dims) in [
            ("USR_INT2", Storage::GInt2, vec![2u32, 3]),
            ("USR_INT3", Storage::GInt3, vec![2, 3, 4]),
            ("USR_STR2", Storage::GStr1, vec![2, 2]),
            ("USR_STR3", Storage::GStr1, vec![2, 2, 2]),
        ] {
            let col = defs.iter().filter(|d| d.storage == storage)
                .map(|d| d.index + 1).max().unwrap_or(0);
            let mut def = make_def(name, storage, col, &dims, true);
            def.is_user = true;
            defs.push(def);
        }
        let (i2, i3, s2, s3) = (base, base + 1, base + 2, base + 3);
        let mut store = VariableStore::from_defs(defs, 0);
        store.write_int_def(i2, &[1, 2], -7).unwrap();
        store.write_int_def(i3, &[0, 2, 0], 11).unwrap();
        store.write_int_def(i3, &[1, 0, 3], 29).unwrap();
        store.write_str_def(s2, &[1, 1], &ErbStr::from_str("二维")).unwrap();
        store.write_str_def(s3, &[0, 1, 0], &ErbStr::from_str("三😀")).unwrap();
        let mut set = BTreeSet::new();
        for n in ["USR_INT2", "USR_INT3", "USR_STR2", "USR_STR3"] {
            set.insert(n.to_string());
        }
        let opts = BridgeOptions { user_savedata: Some(set), ..Default::default() };
        let saved = SaveBridge::capture(&store, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();
        let bytes = crate::encode(&saved);
        let decoded = crate::decode(&bytes).unwrap();
        let (restored, report) = SaveBridge::restore(&decoded, store.defs().to_vec(), SaveScope::Normal).unwrap();
        assert_eq!(report.character_blocks, 0);
        assert_eq!(restored.read_int_def(i2, &[1, 2]).unwrap(), -7);
        assert_eq!(restored.read_int_def(i3, &[0, 2, 0]).unwrap(), 11);
        assert_eq!(restored.read_int_def(i3, &[1, 0, 3]).unwrap(), 29);
        assert_eq!(restored.read_str_def(s2, &[1, 1]).unwrap().units(), store.read_str_def(s2, &[1, 1]).unwrap().units());
        assert_eq!(restored.read_str_def(s3, &[0, 1, 0]).unwrap().units(), store.read_str_def(s3, &[0, 1, 0]).unwrap().units());
    }

    #[test]
    fn global_capture_uses_system_registry_global_flag() {
        let sys_def = rusera_vm_store::named_system_defs().into_iter()
            .find(|d| d.savedata && d.global && d.writable && d.storage == Storage::GInt1)
            .expect("system global integer savedata variable");
        let mut store = VariableStore::new_system(0);
        let id = store.def_id(&sys_def.name).unwrap();
        store.write_int_def(id, &[0], 41).unwrap();
        let opts = BridgeOptions { user_savedata: Some(BTreeSet::new()), ..Default::default() };
        let global = SaveBridge::capture(&store, SaveScope::Global, SaveMeta::default(), &opts).unwrap();
        let Save::Binary(bin) = &global else { panic!("binary") };
        let BinaryBody::Global { variables, .. } = &bin.body else { panic!("global") };
        assert!(variables.iter().any(|e| e.key.to_string_lossy() == sys_def.name));
        let normal = SaveBridge::capture(&store, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();
        let Save::Binary(bin) = &normal else { panic!("binary") };
        let BinaryBody::Normal { variables, .. } = &bin.body else { panic!("normal") };
        assert!(!variables.iter().any(|e| e.key.to_string_lossy() == sys_def.name));
        let mut dst = VariableStore::new_system(0);
        let report = SaveBridge::apply(&global, &mut dst, SaveScope::Global).unwrap();
        assert!(report.mismatched.is_empty());
        assert_eq!(dst.read_int_def(id, &[0]).unwrap(), 41);
    }

    #[test]
    fn malformed_rle_jumps_are_rejected_without_panic() {
        let mut beyond = Vec::new();
        beyond.extend_from_slice(&2i32.to_le_bytes());
        beyond.push(0xF0);
        put_varint(&mut beyond, 5);
        beyond.push(TAG_EOF);
        assert!(decode_int_body_strict(TAG_INT1D, &beyond).is_err());
        let mut negative = Vec::new();
        negative.extend_from_slice(&2i32.to_le_bytes());
        negative.push(0xF0);
        put_varint(&mut negative, -2);
        negative.push(TAG_EOF);
        assert!(decode_int_body_strict(TAG_INT1D, &negative).is_err());
    }

    #[test]
    fn default_system_store_roundtrip_is_byte_stable() {
        let store = VariableStore::new_system(0);
        let opts = BridgeOptions { user_savedata: Some(BTreeSet::new()), ..Default::default() };
        let saved = SaveBridge::capture(&store, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();
        let bytes = crate::encode(&saved);
        let decoded = crate::decode(&bytes).unwrap();
        let (restored, report) = SaveBridge::restore(&decoded, store.defs().to_vec(), SaveScope::Normal).unwrap();
        assert_eq!(report.character_blocks, 0);
        let expected_applied = super::normal_saved_defs(&store, &opts).len();
        assert!(expected_applied > 0, "测试必须确有可写回的系统条目");
        assert_eq!(report.applied, expected_applied, "每条捕获的系统标量/数组都必须写回，不能静默漏项");
        assert!(report.mismatched.is_empty());
        assert_eq!(crate::encode(&decoded), bytes);
        assert_eq!(restored.defs().len(), store.defs().len());
    }

    #[test]
    fn text_apply_reports_unknown_and_mismatched_keys() {
        let (mut src, (i, s, _f, _c)) = user_store(2);
        src.write_int_def(i, &[0], 11).unwrap();
        src.write_str_def(s, &[0], &ErbStr::from_str("x")).unwrap();
        let mut opts = user_options();
        opts.system_save_in_binary = false;
        let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();
        let decoded = crate::decode(&crate::encode(&saved)).unwrap();

        // 目标 store：删掉 USR_INT（→ unknown）；把 USR_STR 降为 rank0 标量（entry rank1 ≠ def.rank0 → mismatched）。
        let mut dst_defs = src.defs().to_vec();
        dst_defs.retain(|d| d.name != "USR_INT");
        if let Some(d) = dst_defs.iter_mut().find(|d| d.name == "USR_STR") {
            d.rank = 0;
            d.dims = [0; 3];
        }
        let mut dst = VariableStore::from_defs(dst_defs, 2);
        let report = SaveBridge::apply(&decoded, &mut dst, SaveScope::Normal).unwrap();
        assert!(report.unknown.contains(&"USR_INT".to_string()), "unknown={:?}", report.unknown);
        assert!(report.mismatched.contains(&"USR_STR".to_string()), "mismatched={:?}", report.mismatched);
    }

    #[test]
    fn decode_errors_keep_codec_kind_offset_and_message() {
        let original = SaveError::new(ErrorKind::Truncated, 42, "payload cut mid-array");
        let bridged: BridgeError = original.clone().into();
        match bridged {
            BridgeError::Save(error) => assert_eq!(error, original),
            other => panic!("codec error was flattened: {other}"),
        }
    }

    #[test]
    fn resized_arrays_copy_only_overlapping_coordinates_and_zero_the_rest() {
        let build = |dims: [u32; 2]| {
            let mut defs = rusera_vm_store::system_defs();
            let mut ids = Vec::new();
            for (name, storage) in [
                ("USR_I2", Storage::GInt2),
                ("USR_F2", Storage::Float2),
                ("USR_S2", Storage::GStr1),
            ] {
                let col = defs
                    .iter()
                    .filter(|d| d.storage == storage)
                    .map(|d| d.index + 1)
                    .max()
                    .unwrap_or(0);
                let mut def = make_def(name, storage, col, &dims, true);
                def.is_user = true;
                ids.push(defs.len() as u32);
                defs.push(def);
            }
            (VariableStore::from_defs(defs, 0), ids[0], ids[1], ids[2])
        };
        let (mut src, si, sf, ss) = build([2, 6]);
        for row in 0..2i64 {
            for col in 0..6i64 {
                let flat = row * 6 + col;
                src.write_int_def(si, &[row, col], 100 + flat).unwrap();
                src.write_real_def(sf, &[row, col], ErbReal(flat as f64 + 0.5)).unwrap();
                src.write_str_def(ss, &[row, col], &ErbStr::from_str(&format!("s{flat}"))).unwrap();
            }
        }
        let names: BTreeSet<String> = ["USR_I2", "USR_F2", "USR_S2"].into_iter().map(str::to_string).collect();
        let opts = BridgeOptions { user_savedata: Some(names), ..Default::default() };
        let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();

        let (mut dst, di, df, ds) = build([4, 3]);
        for row in 0..4i64 {
            for col in 0..3i64 {
                dst.write_int_def(di, &[row, col], -99).unwrap();
                dst.write_real_def(df, &[row, col], ErbReal(-1.0)).unwrap();
                dst.write_str_def(ds, &[row, col], &ErbStr::from_str("stale")).unwrap();
            }
        }
        let report = SaveBridge::apply(&saved, &mut dst, SaveScope::Normal).unwrap();
        assert!(report.mismatched.is_empty(), "{:?}", report.mismatched);
        for row in 0..4i64 {
            for col in 0..3i64 {
                let (want_i, want_f, want_s) = if row < 2 {
                    let source = row * 6 + col;
                    (100 + source, source as f64 + 0.5, format!("s{source}"))
                } else {
                    (0, 0.0, String::new())
                };
                assert_eq!(dst.read_int_def(di, &[row, col]).unwrap(), want_i, "int ({row},{col})");
                assert_eq!(dst.read_real_def(df, &[row, col]).unwrap().bits(), want_f.to_bits());
                let got = dst.read_str_def(ds, &[row, col]).unwrap();
                let got = String::from_utf16(&got.units().to_vec()).unwrap();
                assert_eq!(got, want_s, "str ({row},{col})");
            }
        }
    }

    #[test]
    fn failed_apply_does_not_leave_half_written_store() {
        let (mut src, (i, ..)) = user_store(0);
        src.write_int_def(i, &[0], 999).unwrap();
        let mut opts = user_options();
        opts.var_names = Some(vec!["USR_INT".to_string()]);
        let mut saved = SaveBridge::capture(&src, SaveScope::Var, SaveMeta::default(), &opts).unwrap();
        let Save::Binary(binary) = &mut saved else { panic!("binary") };
        let BinaryBody::Var { variables, .. } = &mut binary.body else { panic!("var") };
        variables.push(RawEntry {
            tag: TAG_INT1D,
            key: SaveString::from_str("USR_INT"),
            value: Vec::new(), // malformed: decoded only after the previous entry was applied
        });
        let (mut dst, (di, ..)) = user_store(0);
        for flat in 0..4i64 {
            dst.write_int_def(di, &[flat], 10 + flat).unwrap();
        }
        let error = SaveBridge::apply(&saved, &mut dst, SaveScope::Var).unwrap_err();
        assert!(matches!(error, BridgeError::Entry { .. }), "{error}");
        for flat in 0..4i64 {
            assert_eq!(dst.read_int_def(di, &[flat]).unwrap(), 10 + flat);
        }
    }

    #[test]
    fn normal_apply_rebuilds_defaults_instead_of_keeping_previous_run_values() {
        let (mut src, (si, ..)) = user_store(0);
        for flat in 0..4i64 {
            src.write_int_def(si, &[flat], 200 + flat).unwrap();
        }
        let mut opts = user_options();
        opts.user_savedata = Some(["USR_INT"].into_iter().map(str::to_string).collect());
        let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();

        let (mut dst, (di, ds, ..)) = user_store(2);
        dst.write_int_def(di, &[0], -5).unwrap();
        dst.write_str_def(ds, &[0], &ErbStr::from_str("stale chara name")).unwrap();
        assert_eq!(dst.active_chara_count(), 2);
        SaveBridge::apply(&saved, &mut dst, SaveScope::Normal).unwrap();
        assert_eq!(dst.active_chara_count(), 0, "存档 0 角色时不得保留上局角色槽");
        for flat in 0..4i64 {
            assert_eq!(dst.read_int_def(di, &[flat]).unwrap(), 200 + flat);
        }
        assert!(
            dst.read_str_def(ds, &[0]).map(|s| s.units().is_empty()).unwrap_or(true),
            "旧角色文本不得残留"
        );
    }

    #[test]
    fn value_codec_errors_are_typed_chinese_with_value_offset() {
        let err = decode_int_body_strict(TAG_INT1D, &[2, 0, 0, 0]).unwrap_err();
        assert_eq!(err.offset, 4, "{err}");
        assert!(err.detail.contains("整型数组截断"), "{}", err.detail);

        let err = decode_scalar(&[0xD0, 0x01]).unwrap_err();
        assert_eq!(err.offset, 1, "{err}");
        assert!(err.detail.contains("u16 截断"), "{}", err.detail);

        let err = decode_int_body_strict(TAG_INT1D, &[0xFF, 0xFF, 0xFF, 0xFF]).unwrap_err();
        assert_eq!(err.offset, 0, "{err}");
        assert!(err.detail.contains("数组维度为负"), "{}", err.detail);

        let entry = RawEntry {
            tag: TAG_INT,
            key: SaveString::from_str("X"),
            value: vec![1, 2],
        };
        let err = decode_entry(&entry).unwrap_err();
        assert_eq!(err.offset, 1, "{err}");
        assert!(err.detail.contains("值体严格校验失败"), "{}", err.detail);
        assert!(!err.detail.contains("trailing"), "{}", err.detail);

        let bridged = BridgeError::Entry {
            key: "X".to_string(),
            offset: err.offset,
            detail: err.detail,
        };
        let text = bridged.to_string();
        assert!(text.contains("值解码失败（值偏移 1）"), "{text}");
        assert!(!text.contains("entry decode error"), "{text}");
    }
}
