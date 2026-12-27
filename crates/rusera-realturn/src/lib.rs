//! W2-E2E：真实 erbc 回合驱动库。
//!
//! 库层只做可单测的采集与序列化：控制台显示行模型（UTF-16 code unit）、
//! 脚本输入选择、golden 同 schema 的 JSON 片段、blocked 错误解析与 SHA-256。
//! 真实 `Session` 驱动在 `driver` 模块，bin 入口是 `realturn-driver`。
#![forbid(unsafe_code)]

pub mod collect_gaps;
pub mod display;
pub mod driver;
pub mod report;
pub mod script;
pub mod sha256;
pub mod survey;
