//! 内核壳层使用的存档槽端口。
//!
//! 这里只是边界：槽命名、文件系统权限与 Android URI 授权都留在宿主；
//! 二进制载荷在端口层保持不透明，容器格式与变量捕获归 save crate。
//!
//! 语义锚：`SaveData.cs` / `SaveFile` 的槽路径见 `FileSystemOps.kt`
//! （`loadSlot`、`saveSlot`）及二进制/文本写入路径；C# `VariableEvaluator.cs`
//! 2483-2493（全局存档流）与 2591-2607（文本分派）。Kotlin
//! `SaveRoundTripTest.kt` 驱动同一存读槽位划分。

/// 宿主文件系统报告的一条可发现槽位。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveSlot {
    /// 文件名编码的槽号（`save00.sav` → 0）。
    pub id: i32,
    /// 宿主可见名称（`save00.sav` 或其显示标签）。
    pub name: String,
    /// 目录扫描可得时的文件字节数。
    pub bytes: u64,
}

/// 宿主中立错误；任何 Android 或文件系统类型都不跨端口。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavePortError {
    Io(String),
    InvalidSlot(i32),
    Unsupported(&'static str),
}

impl std::fmt::Display for SavePortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "save slot I/O: {msg}"),
            Self::InvalidSlot(slot) => write!(f, "invalid save slot {slot}"),
            Self::Unsupported(what) => write!(f, "host does not support save operation {what}"),
        }
    }
}

impl std::error::Error for SavePortError {}

/// 内核消费的最小槽位面。
///
/// `load_slot` 对缺失槽返回 `None`（缺失存档是否致命由调用方决定），
/// `delete` 返回是否确实移除了文件；`text_save` / `text_load` 面向旧式文本存档，
/// 与编号二进制槽分离，口径同 `SaveFileKind`。
pub trait SavePort {
    fn save_slot(&mut self, slot: i32, payload: &[u8]) -> Result<(), SavePortError>;
    fn load_slot(&mut self, slot: i32) -> Result<Option<Vec<u8>>, SavePortError>;
    fn list_slots(&mut self) -> Result<Vec<SaveSlot>, SavePortError>;
    fn exists(&mut self, slot: i32) -> Result<bool, SavePortError>;
    fn delete(&mut self, slot: i32) -> Result<bool, SavePortError>;
    fn text_save(&mut self, text: &str) -> Result<(), SavePortError>;
    fn text_load(&mut self) -> Result<Option<String>, SavePortError>;
}
