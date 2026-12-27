//! Configuration file-system port.
//!
//! Parser/settings/source layers consume this abstraction instead of touching
//! the host file system. A host can back it with Android assets, a sandboxed
//! virtual root or a test double. The legacy std-backed adapter lives in
//! `std_fs` only for pre-port call sites.

use std::path::Path;

pub trait ConfigFsPort: Send + Sync {
    /// True when `path` is an existing directory.
    fn is_dir(&self, path: &Path) -> bool;

    /// True when `path` is an existing regular file (or an equivalent asset).
    fn is_file(&self, path: &Path) -> bool;

    /// Read all bytes. `Ok(None)` means definitively absent; I/O failures are `Err`.
    fn read(&self, path: &Path) -> Result<Option<Vec<u8>>, String>;

    /// Replace a UTF-8+BOM configuration file atomically.
    fn write_bom_atomic(&self, path: &Path, text: &str) -> Result<(), String>;
}
