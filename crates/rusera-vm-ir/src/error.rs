//! `rusera-vm-ir` 装载面错误（CONTRACT-RUST-KERNEL §4.3 的 `LoadError` 子集）。

use std::fmt;

/// 装载/块窗错误。`Display` 前缀固定：`io:` / `format:` / `meta:` / `stmtidx:` / `budget:`，
/// M0 不要求与 Kotlin 文案逐字等同（契约 §4.3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// 文件 I/O 失败（路径 + 原因）。
    Io(String),
    /// 容器格式非法（`ERBC` 头/段表/段体/引用/版本之外的格式问题）。
    Format(String),
    /// 容器版本不受支持。`expected = "1|2"`。
    UnsupportedVersion { got: u16, expected: &'static str },
    /// 读取越过输入长度（`at` = 失败处文件/流内偏移，`need` = 至少还需的字节数）。
    Truncated { at: u64, need: u64 },
    /// 语句池引用越界（`stmt` = 语句下标，`id` = 越界下标；`what` = 被引用的池名）。
    PoolIndex { stmt: u32, id: u32, what: &'static str },
    /// `program.meta` 文本解码/格式错误。
    Meta(String),
    /// `program.stmt.idx` 侧车解码错误（v1/畸形 → 装载层回落顺序扫描）。
    StmtIdx(String),
    /// 块窗内存预算不足（`committed`/`requested`/`limit` 字节）。
    Budget { requested: u64, committed: u64, limit: u64 },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io(m) => write!(f, "io: {}", Self::io_message_of(m)),
            LoadError::Format(m) => write!(f, "format: {m}"),
            LoadError::UnsupportedVersion { got, expected } => {
                write!(f, "format: unsupported container version {got} (expected {expected})")
            }
            LoadError::Truncated { at, need } => write!(f, "format: truncated input at {at} (need {need} more bytes)"),
            LoadError::PoolIndex { stmt, id, what } => {
                write!(f, "format: statement {stmt} references out-of-range {what} index {id}")
            }
            LoadError::Meta(m) => write!(f, "meta: {m}"),
            LoadError::StmtIdx(m) => write!(f, "stmtidx: {m}"),
            LoadError::Budget { requested, committed, limit } => {
                write!(f, "budget: block window requested {requested} bytes (committed {committed}, limit {limit})")
            }
        }
    }
}

impl std::error::Error for LoadError {}

impl From<std::io::Error> for LoadError {
    fn from(e: std::io::Error) -> Self {
        Self::io(e.kind(), e.to_string())
    }
}

impl LoadError {
    const IO_KIND_PREFIX: &'static str = "\u{1e}io-kind=";
    const IO_KIND_END: char = '\u{1f}';

    /// 保留 `std::io::ErrorKind` 的 IO 变体构造；载荷为内部标记+原文，不改变公开枚举形态。
    pub fn io(kind: std::io::ErrorKind, message: impl Into<String>) -> Self {
        LoadError::Io(format!("{}{:?}{}{}", Self::IO_KIND_PREFIX, kind, Self::IO_KIND_END, message.into()))
    }

    /// 取回 IO 失败种类；直接手工构造的无标记 `Io(String)` 返回 None（按其它映射失败处理）。
    pub fn io_kind(&self) -> Option<std::io::ErrorKind> {
        let LoadError::Io(m) = self else { return None };
        let rest = m.strip_prefix(Self::IO_KIND_PREFIX)?;
        let (name, _) = rest.split_once(Self::IO_KIND_END)?;
        Some(match name {
            "NotFound" => std::io::ErrorKind::NotFound,
            "PermissionDenied" => std::io::ErrorKind::PermissionDenied,
            "AlreadyExists" => std::io::ErrorKind::AlreadyExists,
            "InvalidInput" => std::io::ErrorKind::InvalidInput,
            "InvalidData" => std::io::ErrorKind::InvalidData,
            "Interrupted" => std::io::ErrorKind::Interrupted,
            "UnexpectedEof" => std::io::ErrorKind::UnexpectedEof,
            "Other" => std::io::ErrorKind::Other,
            _ => std::io::ErrorKind::Other,
        })
    }

    fn io_message_of(m: &str) -> &str {
        if let Some(rest) = m.strip_prefix(Self::IO_KIND_PREFIX) {
            if let Some((_, msg)) = rest.split_once(Self::IO_KIND_END) {
                return msg;
            }
        }
        m
    }

    /// IO 失败原文（去掉内部 kind 标记）；其它变体返回 None。
    pub fn io_message(&self) -> Option<&str> {
        let LoadError::Io(m) = self else { return None };
        Some(Self::io_message_of(m))
    }
}

/// 函数名查找结果（契约 §4.3 `Lookup<T>`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup<T> {
    Found(T),
    NotFound,
    /// 同名多条（解码器本身应拒重名；保留给未校验输入）。
    Ambiguous,
}

impl<T> Lookup<T> {
    pub fn found(self) -> Option<T> {
        match self {
            Lookup::Found(v) => Some(v),
            _ => None,
        }
    }
}
