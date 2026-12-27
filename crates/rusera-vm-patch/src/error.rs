//! Structured fail-closed errors for patch-side codecs.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchErrorKind {
    TooShort,
    BadMagic,
    Header,
    UnsupportedVersion,
    InvalidField,
    Truncated,
    InvalidFeature,
    Relocation,
    CallTarget,
    Limit,
    Utf8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchError {
    pub kind: PatchErrorKind,
    pub field: String,
    pub message: String,
}

impl PatchError {
    pub fn new(kind: PatchErrorKind, field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind,
            field: field.into(),
            message: message.into(),
        }
    }

    pub fn header(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(PatchErrorKind::Header, field, message)
    }
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.field.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "[{}] {}", self.field, self.message)
        }
    }
}

impl std::error::Error for PatchError {}
