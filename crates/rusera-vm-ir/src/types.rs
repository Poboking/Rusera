/// 容器编译错误边界（供 container 使用）；不承载仓库路径探测。
#[derive(Debug)]
pub enum ErbccError {
    /// 本路未移植/未实现（骨架态；闸把它当作红，不许静默跳过）
    NotPorted(&'static str),
    /// 参数错误（退出码 2）
    Usage(String),
    /// 读写/定位失败（退出码 1）
    Io(String),
    /// 与 Kotlin 侧对拍不等（闸用）
    Parity(String),
}

impl std::fmt::Display for ErbccError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPorted(what) => write!(f, "not ported: {what}"),
            Self::Usage(message) => write!(f, "usage: {message}"),
            Self::Io(message) => write!(f, "io: {message}"),
            Self::Parity(message) => write!(f, "parity: {message}"),
        }
    }
}

impl std::error::Error for ErbccError {}

pub type Outcome<T> = Result<T, ErbccError>;
