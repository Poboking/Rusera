//! 屏识别服务：结构指纹（[`identity`]）与状态词表（[`vocabulary`]）。
//!
//! 移植自 Kotlin `core/screen/ScreenIdentity.kt`、`core/screen/ScreenVocabulary.kt`。
//! 纯域 crate：无 Android API、无静态可变全局（缺省正则用 `LazyLock` 不可变缓存）。
//!
//! 未移植（需宿主接线，见交付报告）：
//! - `ScreenKeyBuilder.build(function, frame: &[DisplayLine], options, names)` 生产帧重载：
//!   依赖 `host.LineBufferConsoleSink`/`ConsoleOption`（host 面本 lane 禁改），
//!   宿主把 DisplayLine 投影成 [`identity::ScreenRow`] 后调 [`identity::ScreenKeyBuilder::build`]。

pub mod frame_reload;
pub mod identity;
pub mod vocabulary;

pub use frame_reload::{decide_frame_reload, FrameReloadDecision, FrameReloadReason};
pub use identity::{ScreenKey, ScreenKeyBuilder, ScreenRow, ScreenRowControl, RowShape};
pub use vocabulary::{
    ScreenVocabulary, ScreenVocabularyProfile, DEFAULT_PROFILE, CHINESE_PROFILE, JAPANESE_PROFILE,
    ENGLISH_PROFILE, DEFAULT_STATUS_MARKERS, CHINESE_STATUS_MARKERS, JAPANESE_STATUS_MARKERS,
    ENGLISH_STATUS_MARKERS,
};
