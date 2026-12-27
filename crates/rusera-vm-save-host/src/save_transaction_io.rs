//! 存档事务磁盘能力端口（`SaveTransactionIo.kt:25-73` 的 Rust 侧移植）。
//!
//! 与 `SaveFileIo`（exists/read/write/delete/isReadOnly，write 把失败折成 Boolean）不同：
//! 事务需要 fsync、定序换名、可用空间查询与「失败即抛」。本端口全相对路径、纯 std，
//! 不假定工作目录、不碰墙钟/设备 API、不持静态可变全局；生产 NIO 实现由宿主注入
//! （`NioSaveTransactionIo.kt` 属宿主接线），测试侧用 [`MemorySaveTransactionIo`]。
//!
//! 锚点：`SaveTransactionIo.kt:25`（接口）、`:67`（`AVAILABLE_UNKNOWN`）、`:81`（`sha256Hex`）。

use std::cell::RefCell;
use std::collections::HashMap;

/// 事务 I/O 的失败阶段，供调用方不解析文案即可分类处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveIoErrorKind {
    MissingPath,
    InvalidPath,
    EncodeOrLength,
    ReadWrite,
    Sync,
    Rename,
    AtomicReplace,
    JournalParse,
    Other,
}

/// 事务 I/O 失败（Kotlin 侧为直接抛出的 IOException/IllegalStateException；Rust 收口为 Result）。
#[derive(Debug)]
pub struct SaveTransactionIoError {
    kind: SaveIoErrorKind,
    message: String,
    source: Option<std::io::Error>,
}

impl SaveTransactionIoError {
    pub fn new(kind: SaveIoErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), source: None }
    }

    pub fn with_source(kind: SaveIoErrorKind, error: std::io::Error) -> Self {
        Self { kind, message: error.to_string(), source: Some(error) }
    }

    pub fn kind(&self) -> SaveIoErrorKind { self.kind }

    pub fn message(&self) -> &str { &self.message }

    pub fn io_source(&self) -> Option<&std::io::Error> { self.source.as_ref() }
}

impl std::fmt::Display for SaveTransactionIoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SaveTransactionIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_ref().map(|error| error as &(dyn std::error::Error + 'static))
    }
}

/// 存档事务磁盘能力端口（`SaveTransactionIo.kt:25`）。
pub trait SaveTransactionIo {
    /// 读全部字节；文件不存在返回 `Ok(None)`，读失败返回 `Err`（不把错误糊成 None）。
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, SaveTransactionIoError>;

    /// 覆盖写；失败不折 Boolean，直接 `Err`，由编排器 fail-closed 收口。
    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), SaveTransactionIoError>;

    /// 把已写字节刷到持久介质；纯内存假体记一个事件即可。
    fn fsync(&self, path: &str) -> Result<(), SaveTransactionIoError>;

    /// 持久替换整个 journal：默认顺序 write+fsync；真实文件系统覆写为临时件 fsync 后原子换名。
    fn replace_atomic(&self, path: &str, bytes: &[u8]) -> Result<(), SaveTransactionIoError> {
        self.write(path, bytes)?;
        self.fsync(path)
    }

    /// 定序换名：把 `from` 的字节搬到 `to`，`from` 随即不存在。
    fn rename(&self, from: &str, to: &str) -> Result<(), SaveTransactionIoError>;

    /// 删除；文件本来不存在也算成功（幂等）。
    fn delete(&self, path: &str) -> Result<(), SaveTransactionIoError>;

    /// 目标卷当前可用字节；探测不到返回 [`AVAILABLE_UNKNOWN`]，**不许抛**（fail-open + 留痕）。
    fn available_bytes(&self) -> i64;
}

/// 「探测不到可用空间」哨兵（也兼容老实现直接返回 `i64::MAX`）；预算门见它一律放行并留痕。
pub const AVAILABLE_UNKNOWN: i64 = i64::MAX;

/// 事务侧 SHA-256 文本（64 位小写十六进制）；哈希器显式注入（对应 Kotlin `defaultHashingPort`）。
pub fn sha256_hex(bytes: &[u8], hasher: &dyn Fn(&[u8]) -> String) -> String {
    hasher(bytes)
}

/// 内存假体：事务编排 / 恢复执行的定向冒烟用（Kotlin `SaveTransactionFixture` 的最小 Rust 对应）。
pub struct MemorySaveTransactionIo {
    files: RefCell<HashMap<String, Vec<u8>>>,
    events: RefCell<Vec<String>>,
    available: i64,
}

impl MemorySaveTransactionIo {
    pub fn new() -> Self {
        Self {
            files: RefCell::new(HashMap::new()),
            events: RefCell::new(Vec::new()),
            available: AVAILABLE_UNKNOWN,
        }
    }

    /// 配置可用空间（默认 [`AVAILABLE_UNKNOWN`]）。
    pub fn with_available(mut self, bytes: i64) -> Self {
        self.available = bytes;
        self
    }

    /// 预置一个文件字节。
    pub fn seed(&self, path: &str, bytes: &[u8]) {
        self.files.borrow_mut().insert(path.to_string(), bytes.to_vec());
    }

    /// 已发生的 I/O 事件（write/fsync/rename/delete），供冒烟断言写序。
    pub fn events(&self) -> Vec<String> {
        self.events.borrow().clone()
    }

    /// 读回某文件当前字节（测试断言用）。
    pub fn file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.files.borrow().get(path).cloned()
    }
}

impl Default for MemorySaveTransactionIo {
    fn default() -> Self {
        Self::new()
    }
}

impl SaveTransactionIo for MemorySaveTransactionIo {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, SaveTransactionIoError> {
        Ok(self.files.borrow().get(path).cloned())
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), SaveTransactionIoError> {
        self.files
            .borrow_mut()
            .insert(path.to_string(), bytes.to_vec());
        self.events
            .borrow_mut()
            .push(format!("write:{path}"));
        Ok(())
    }

    fn fsync(&self, path: &str) -> Result<(), SaveTransactionIoError> {
        self.events.borrow_mut().push(format!("fsync:{path}"));
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), SaveTransactionIoError> {
        let bytes = self
            .files
            .borrow_mut()
            .remove(from)
            .ok_or_else(|| SaveTransactionIoError::new(SaveIoErrorKind::MissingPath, format!("rename 源缺失: {from}")))?;
        self.files.borrow_mut().insert(to.to_string(), bytes);
        self.events
            .borrow_mut()
            .push(format!("rename:{from}->{to}"));
        Ok(())
    }

    fn delete(&self, path: &str) -> Result<(), SaveTransactionIoError> {
        self.files.borrow_mut().remove(path);
        self.events.borrow_mut().push(format!("delete:{path}"));
        Ok(())
    }

    fn available_bytes(&self) -> i64 {
        self.available
    }
}
