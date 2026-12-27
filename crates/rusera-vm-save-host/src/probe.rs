//! 存档槽头探测的宿主无关核（`CHKDATA` / 槽位描述读取）。
//!
//! 对齐 Kotlin `SaveDataProbe`（`core-vm/src/jvmMain/kotlin/com/rusera/port/core/save/SaveDataProbe.kt`）、
//! `SaveFormat.peek` / `peekHeader`（`SaveFormat.kt:400-529`）、`GameBaseGate`
//! （`compat.rs`，`GameBase.cs:60-80`）与 `VariableEvaluator.cs:2159-2246`：
//!
//! - 槽头探测只读容器头 + payload 前段（gzip 档只解压前缀 16 KiB，不够才回退整档读取）；
//! - 纯文本旧档只读前三行（`uniqueCode` / `scriptVersion` / 描述）；
//! - 状态判定：档不存在 → `FILENOTFOUND`；解码失败或二进制档类型与槽不符 → `ETC_ERROR`；
//!   `uniqueCode` 不等（存档侧写 0 豁免）→ `GAME_ERROR`；版本闸不过 → `VIRSION_ERROR`。
//!
//! 本模块不碰文件系统：路径候选与文件读取由调用方经 [`check`] 的闭包注入。
//!
//! 证据：`SaveDataProbe.kt:109-256`；`SaveFormat.kt:400-529`；`GameBase.cs:60-80`；
//! `VariableEvaluator.cs:2165`（`"----"`）、`:2193`（描述文本）。

use std::io::Read;

use flate2::read::GzDecoder;

use crate::compat::{check_version, unique_code_equal_to, GameBaseData};
use crate::container::{decode_binary, inspect_container};
use crate::model::{Limits, MAGIC_GZIP, MAGIC_PLAIN, VERSION};
use crate::text::decode_detected_text;

/// 文件不存在时原版给的描述（`VariableEvaluator.cs:2165`）。
pub const MES_NOT_FOUND: &str = "----";
/// 解码失败（`SaveDataProbe.kt` / lang `存档数据已损坏`）。
pub const MES_CORRUPTED: &str = "存档数据已损坏";
/// 文件存在但读取失败（`SaveDataProbe.kt` / lang `加载时发生错误`）。
pub const MES_LOAD_ERROR: &str = "加载时发生错误";
/// `uniqueCode` 不符（`SaveDataProbe.kt` / lang `试图读取的存档属于另一个游戏`）。
pub const MES_DIFFERENT_GAME: &str = "试图读取的存档属于另一个游戏";
/// 版本闸不过（`SaveDataProbe.kt` / lang `存档版本不同`）。
pub const MES_DIFFERENT_VERSION: &str = "存档版本不同";

/// gzip 档前缀探测窗口（Kotlin `PEEK_PREFIX_BYTES`）。
pub const PEEK_PREFIX_BYTES: usize = 16 * 1024;

/// 二进制档类型码（`SaveFileKind`：`SaveFormat.kt`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaveFileKind {
    Normal,
    Global,
    Var,
    CharVar,
}

impl SaveFileKind {
    /// 由 payload 首字节类型码构造；未知码返回 `None`（Kotlin `values().getOrNull`）。
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Normal),
            1 => Some(Self::Global),
            2 => Some(Self::Var),
            3 => Some(Self::CharVar),
            _ => None,
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Global => 1,
            Self::Var => 2,
            Self::CharVar => 3,
        }
    }
}

/// 探测状态（对应 Kotlin `EraDataState`，`Builtins.kt`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveDataState {
    Ok,
    FileNotFound,
    GameError,
    VersionError,
    EtcError,
}

impl SaveDataState {
    /// 对应 Kotlin `EraDataState.code`。
    pub fn code(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::FileNotFound => 1,
            Self::GameError => 2,
            Self::VersionError => 3,
            Self::EtcError => 4,
        }
    }
}

/// `SaveHeader`（`SaveFormat.kt`）：档头只读结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveHeader {
    pub binary: bool,
    pub gzip: bool,
    pub version: u32,
    pub file_type: SaveFileKind,
    pub unique_code: i64,
    pub script_version: i64,
    pub text: String,
}

/// `SaveDataCheck` 的 Rust 形态（`Builtins.kt`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveDataCheck {
    pub state: SaveDataState,
    pub mes: String,
}

impl SaveDataCheck {
    fn new(state: SaveDataState, mes: &str) -> Self {
        Self {
            state,
            mes: mes.to_string(),
        }
    }
}

/// `sn` 槽的档名：`save00.sav`（`SaveDataProbe.kt` `saveName`）。
pub fn save_name(no: i64) -> String {
    format!("save{no:02}.sav")
}

/// 槽位文件名候选（`SaveDataProbe.kt` `candidatePaths`）。
///
/// `dat_dir` 对应宿主 `datDir`；`use_save_folder` 的 `None` 表示「sav 子目录优先、
/// 根目录兜底」双候选顺序，与 Kotlin 缺省参数 `useSaveFolder = null` 一致。
pub fn candidate_paths(
    dat_dir: &str,
    kind: SaveFileKind,
    no: i64,
    use_save_folder: Option<bool>,
) -> Vec<String> {
    let dat = dat_dir.trim_end_matches(['/', '\\']);
    match kind {
        SaveFileKind::Normal => save_candidates(&save_name(no), use_save_folder),
        SaveFileKind::Global => save_candidates("global.sav", use_save_folder),
        SaveFileKind::Var => vec![format!("{dat}/var_{no:02}.dat")],
        SaveFileKind::CharVar => vec![format!("{dat}/chara_{no:02}.dat")],
    }
}

fn save_candidates(name: &str, use_save_folder: Option<bool>) -> Vec<String> {
    match use_save_folder {
        Some(true) => vec![format!("sav/{name}")],
        Some(false) => vec![name.to_string()],
        None => vec![name.to_string(), format!("sav/{name}")],
    }
}

/// 槽头探测入口（`SaveDataProbe.kt` `check`）：候选路径 + 存在/读取回调。
///
/// - `exists(path)` 对应宿主 `ops.exists`；`read(path)` 返回 `None` 表示读失败
///   （`MES_LOAD_ERROR`），返回 `Some(bytes)` 表示读到内容。
/// - 候选全不存在 → `FileNotFound` / [`MES_NOT_FOUND`]。
pub fn check<E, R>(
    paths: &[String],
    exists: E,
    read: R,
    kind: SaveFileKind,
    game_base: &GameBaseData,
    script_version_defined: Option<bool>,
    header_only: bool,
) -> SaveDataCheck
where
    E: Fn(&str) -> bool,
    R: Fn(&str) -> Option<Vec<u8>>,
{
    let found = paths.iter().find(|path| exists(path));
    let Some(path) = found else {
        return SaveDataCheck::new(SaveDataState::FileNotFound, MES_NOT_FOUND);
    };
    let Some(bytes) = read(path) else {
        return SaveDataCheck::new(SaveDataState::EtcError, MES_LOAD_ERROR);
    };
    check_bytes(
        &bytes,
        kind,
        game_base,
        script_version_defined,
        header_only,
    )
}

/// 字节级槽头探测（`SaveDataProbe.kt:220-256` `checkBytes`）。
///
/// 对齐 `VariableEvaluator.cs:2159-2246`：二进制档先核类型码是否等于槽类型；
/// 再核 `uniqueCode`（存档侧 0 豁免，`GameBase.cs:60-67`）与版本闸（`:69-80`）。
/// 纯文本旧档不做槽类型检查。
pub fn check_bytes(
    bytes: &[u8],
    kind: SaveFileKind,
    game_base: &GameBaseData,
    script_version_defined: Option<bool>,
    header_only: bool,
) -> SaveDataCheck {
    let head = if header_only {
        peek_header(bytes)
    } else {
        peek(bytes)
    };
    let Some(head) = head else {
        return SaveDataCheck::new(SaveDataState::EtcError, MES_CORRUPTED);
    };
    if head.binary && head.file_type != kind {
        return SaveDataCheck::new(SaveDataState::EtcError, MES_CORRUPTED);
    }
    if !unique_code_equal_to(game_base, head.unique_code) {
        return SaveDataCheck::new(SaveDataState::GameError, MES_DIFFERENT_GAME);
    }
    if !check_version(game_base, head.script_version, script_version_defined) {
        return SaveDataCheck::new(SaveDataState::VersionError, MES_DIFFERENT_VERSION);
    }
    SaveDataCheck::new(SaveDataState::Ok, &head.text)
}

/// 完整档头探测（`SaveFormat.kt` `peek`）：整档解码成功才返回头。
pub fn peek(bytes: &[u8]) -> Option<SaveHeader> {
    let magic = magic_of(bytes)?;
    if magic != MAGIC_PLAIN && magic != MAGIC_GZIP {
        return peek_text(bytes);
    }
    if bytes.len() < 16 {
        return None;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    if version != VERSION {
        return None;
    }
    let save = decode_binary(bytes, Limits::default()).ok()?;
    let file_type = SaveFileKind::from_code(save.file_type())?;
    Some(SaveHeader {
        binary: true,
        gzip: save.compressed,
        version: VERSION,
        file_type,
        unique_code: save.unique_code,
        script_version: save.script_version,
        text: save.description.to_string_lossy(),
    })
}

/// 只读档头探测（`SaveFormat.kt` `peekHeader`）：只解容器壳 + payload 前段。
///
/// gzip 档只解压前 [`PEEK_PREFIX_BYTES`] 字节来解析档头；前缀不足以解析档头时
/// 回退整档解码（Kotlin `peekGzipHeader`）。损坏的 gzip 尾部不影响本函数。
pub fn peek_header(bytes: &[u8]) -> Option<SaveHeader> {
    let magic = magic_of(bytes)?;
    if magic != MAGIC_PLAIN && magic != MAGIC_GZIP {
        return peek_text(bytes);
    }
    if bytes.len() < 16 {
        return None;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    if version != VERSION {
        return None;
    }
    let shell = inspect_container(bytes).ok()?;
    let gzip = magic == MAGIC_GZIP;
    let body = &bytes[shell.body_offset..];
    if !gzip {
        return parse_binary_header(body, false, version);
    }
    let prefix = gzip_prefix(body, PEEK_PREFIX_BYTES);
    if let Some(header) = parse_binary_header(&prefix, true, version) {
        return Some(header);
    }
    if prefix.len() < PEEK_PREFIX_BYTES {
        return None;
    }
    // 前缀窗口不足以解析档头：回退整档读取（Kotlin `peekGzipHeader` 同口径）。
    let save = decode_binary(bytes, Limits::default()).ok()?;
    let file_type = SaveFileKind::from_code(save.file_type())?;
    Some(SaveHeader {
        binary: true,
        gzip: true,
        version,
        file_type,
        unique_code: save.unique_code,
        script_version: save.script_version,
        text: save.description.to_string_lossy(),
    })
}

fn magic_of(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 8 {
        return None;
    }
    Some(u64::from_le_bytes(bytes[..8].try_into().ok()?))
}

/// 解压 gzip 流前 `cap` 字节；解压器的尾部错误（CRC/长度）在已取满前缀或中途
/// 出错时被忽略，只保留已得到的字节——探测只需要档头。
fn gzip_prefix(body: &[u8], cap: usize) -> Vec<u8> {
    let mut decoder = GzDecoder::new(body);
    let mut prefix = Vec::with_capacity(cap.min(64 * 1024));
    let mut chunk = [0u8; 4096];
    while prefix.len() < cap {
        let want = (cap - prefix.len()).min(chunk.len());
        match decoder.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => prefix.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    prefix
}

/// `parseBinaryHeader`（`SaveFormat.kt:467-529`）：从 payload 开头读
/// `typeCode(u8) + uniqueCode(i64) + scriptVersion(i64) + text(s7 len + UTF-16LE)`。
///
/// 长度前缀按 Kotlin `readS7` 的宽容口径解析（不要求最短编码）。
/// 孤立代理码元经 [`String::from_utf16_lossy`] 落为 U+FFFD（Rust `String` 不可承载
/// 未配对代理；Kotlin 侧可原样保留，见交付 TODO(verify)）。
fn parse_binary_header(payload: &[u8], gzip: bool, version: u32) -> Option<SaveHeader> {
    if payload.is_empty() {
        return None;
    }
    let file_type = SaveFileKind::from_code(payload[0])?;
    let mut pos = 1usize;
    let unique_code = read_i64(payload, &mut pos)?;
    let script_version = read_i64(payload, &mut pos)?;
    let text = read_text_string(payload, &mut pos)?;
    Some(SaveHeader {
        binary: true,
        gzip,
        version,
        file_type,
        unique_code,
        script_version,
        text,
    })
}

fn read_i64(payload: &[u8], pos: &mut usize) -> Option<i64> {
    let end = pos.checked_add(8)?;
    if end > payload.len() {
        return None;
    }
    let value = i64::from_le_bytes(payload[*pos..end].try_into().ok()?);
    *pos = end;
    Some(value)
}

fn read_text_string(payload: &[u8], pos: &mut usize) -> Option<String> {
    // Kotlin `readS7`：最多 5 字节、不检查最短编码。
    let mut byte_len: usize = 0;
    let mut shift = 0u32;
    loop {
        let byte = *payload.get(*pos)?;
        *pos += 1;
        byte_len |= ((byte & 0x7F) as usize) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
    if byte_len % 2 != 0 {
        return None;
    }
    let bytes_len = byte_len;
    let end = pos.checked_add(bytes_len)?;
    if end > payload.len() {
        return None;
    }
    let units: Vec<u16> = payload[*pos..end]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    *pos = end;
    Some(String::from_utf16_lossy(&units))
}

/// `peekText`（`SaveFormat.kt:430-461`）：旧纯文本档前三行
/// `uniqueCode` / `scriptVersion` / 描述。
fn peek_text(bytes: &[u8]) -> Option<SaveHeader> {
    let text = decode_detected_text(bytes).ok()?;
    let mut lines = text.split('\n');
    let first = lines.next()?;
    let second = lines.next()?;
    let third = lines.next()?;
    let unique_code = first.trim().parse::<i64>().ok()?;
    let script_version = second.trim().parse::<i64>().ok()?;
    Some(SaveHeader {
        binary: false,
        gzip: false,
        version: 0,
        file_type: SaveFileKind::Normal,
        unique_code,
        script_version,
        text: third.trim_end_matches('\r').to_string(),
    })
}
