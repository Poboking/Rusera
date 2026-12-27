//! Structured fail-closed errors shared by the legacy mod compat codecs.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    BadMagic,
    UnsupportedVersion,
    Truncated,
    InvalidUtf8,
    InvalidCount,
    UnknownValueType,
    NonCanonicalOrder,
    DuplicatePackage,
    DuplicateKey,
    TrailingData,
    InvalidDataVersion,
    InvalidField,
    InvalidState,
    InvalidChecksum,
    LimitExceeded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModCompatError {
    pub kind: ErrorKind,
    pub offset: Option<usize>,
    pub message: String,
}

impl ModCompatError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            offset: None,
            message: message.into(),
        }
    }

    pub fn at(kind: ErrorKind, offset: usize, message: impl Into<String>) -> Self {
        Self {
            kind,
            offset: Some(offset),
            message: message.into(),
        }
    }

    pub fn field(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidField, message)
    }
}

impl fmt::Display for ModCompatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.offset {
            Some(offset) => write!(f, "{:?} at offset {}: {}", self.kind, offset, self.message),
            None => write!(f, "{:?}: {}", self.kind, self.message),
        }
    }
}

impl std::error::Error for ModCompatError {}
