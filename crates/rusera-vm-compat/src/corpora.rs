//! 测试装置跨模块读取语料身份的最小公开门面（源 `core/compat/EngineProfileCorpora.kt`）。
//!
//! [`crate::profile_data::CORPORA`] 是生成大对象，不整体升 public；这里只暴露
//! 语料根目录名与认根标记两个字符串视图，避免把生成类型泄漏到模块外。

use crate::profile_data::{corpus_keys, corpus_spec};

/// 语料身份视图（`EngineProfileCorpora.kt:10-13`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineCorpusView {
    pub root_dir: &'static str,
    pub marker_file: Option<&'static str>,
}

/// 按语料版本 id 取身份视图；未知 id 返回 `None`（显式失败，不静默回落）。
/// （`EngineProfileCorpora.kt:17-18`）
pub fn corpus(id: &str) -> Option<EngineCorpusView> {
    corpus_spec(id).map(|c| EngineCorpusView {
        root_dir: c.root_dir,
        marker_file: c.marker_file,
    })
}

/// 生成物内全部语料版本 id（用于错误文案列出可用键）。
/// （`EngineProfileCorpora.kt:21`）
pub fn corpus_keys_view() -> Vec<&'static str> {
    corpus_keys().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facade_exposes_only_root_and_marker() {
        let v = corpus("V4_981").expect("known corpus");
        assert_eq!(v.root_dir, "eraTW4.981-261116-EAGLOV3");
        assert_eq!(v.marker_file, Some("ERB/DLC/AI对话补丁/对话调用.erb"));
        assert!(corpus("missing").is_none());
        assert_eq!(corpus_keys_view().len(), 4);
    }
}
