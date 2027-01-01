//! Pure (context-free) expression builtins for the Rust VM kernel.
//!
//! Dispatch names and argument signatures come from the generated
//! `rusera-vm-tables` registry; handlers are grouped under [`pure`].
#![forbid(unsafe_code)]

mod args;
pub mod dotnet_regex;
pub mod pure;
pub mod stateful;

pub use pure::{
    builtin_row, check_arity, dump_pure_profile, handler_group, invoke_named, invoke_pure,
    invoke_pure_with_warnings, reset_pure_profile, resolve_id, supported_ids, table_coverage, try_invoke_hot, PureGroup,
    PureInvokeError, PureWarning,
};
