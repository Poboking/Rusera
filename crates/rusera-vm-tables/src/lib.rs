#![forbid(unsafe_code)]
//! Cross-language VM tables for the Rust kernel.
//!
//! Every table in [`generated`] starts from `tools/kernel-tables/gen_tables.py`
//! reading the live Kotlin registry dumps (`tools/erbcc-rs/tests/data/*.tsv`,
//! produced by `dump-opcodes` / `dump-funcodes` / `dump-builtins` / `dump-fold`)
//! plus `specs/isa.yaml`, `specs/error-texts.yaml` and the Kotlin enum/constant
//! sources. The crate-local `tools/normalize_tables.py` step then applies the
//! deterministic review normalization (sorted lookup indexes, single-source
//! projections, unique aliases, live-registry ISA projection, clean docs).
//! `tools/normalize_tables.py --check` (run by `tests/replay.rs`) proves the
//! committed Rust is byte-identical to a fresh replay of that pipeline.
//!
//! Layout invariants:
//! - `OPCODES[i].id == i` (0..250); `FUNCTION_CODES[FunctionCode::ordinal() as usize]`
//!   is the row for that code; `BUILTINS[i]` is the single source for the builtin
//!   row, while `METHOD_NAMES[i]` and `BUILTIN_FUNCS[i]` are compile-time
//!   projections of it plus the `can_return_float` bitset.
//! - `#[repr]` discriminants on `ArgType`, `FunctionCode`, `OperatorCode`,
//!   `OperandType`, `StmtKind`, `OpcodeClass` match the Kotlin declaration order.
//! - Every lookup helper below is allocation-free binary search over a generated
//!   sorted index (including opcodes, aliases, funcodes, funcs-by-key, builtins,
//!   fold probes, error texts, the ISA compatibility view and variable codes).
//!   Registry name lookups in the Kotlin compiler are ASCII-case-insensitive
//!   (`builtin_id_ci`, `opcode_by_name_ci`, ...).

pub mod generated;

use std::cmp::Ordering;

pub use generated::builtins::*;
pub use generated::enums::*;
pub use generated::error_texts::*;
pub use generated::fold::*;
pub use generated::funcodes::*;
pub use generated::isa::*;
pub use generated::opcodes::*;
pub use generated::variable_codes::*;
pub use generated::SOURCE_MANIFEST;

/// ASCII 大小写不敏感键比较（零分配；表内键为大写 ASCII 注册名）。
#[inline]
fn cmp_ascii_ci(table_key: &str, needle: &str) -> std::cmp::Ordering {
    table_key
        .bytes()
        .map(|b| b.to_ascii_uppercase())
        .cmp(needle.bytes().map(|b| b.to_ascii_uppercase()))
}

/// Opcode row by numeric id (0..=249); `None` beyond the table.
pub fn opcode(id: u16) -> Option<&'static OpcodeRow> {
    OPCODES.get(id as usize)
}

/// Statement/alias name to opcode id (exact, uppercase registry spelling).
pub fn opcode_by_name(name: &str) -> Option<u16> {
    let order = &OPCODE_BY_NAME;
    order
        .binary_search_by(|&i| OPCODES[i as usize].name.cmp(name))
        .ok()
        .map(|pos| OPCODES[order[pos] as usize].id)
}

/// ASCII-case-insensitive name lookup over the 250 numbered opcodes.
pub fn opcode_by_name_ci(name: &str) -> Option<u16> {
    let order = &OPCODE_BY_NAME;
    order
        .binary_search_by(|&i| cmp_ascii_ci(OPCODES[i as usize].name, name))
        .ok()
        .map(|pos| OPCODES[order[pos] as usize].id)
}

/// Alias row (315 entries) by exact name.
pub fn statement_alias(name: &str) -> Option<&'static StatementAlias> {
    STATEMENT_ALIASES
        .binary_search_by(|a| a.name.cmp(name))
        .ok()
        .map(|i| &STATEMENT_ALIASES[i])
}

/// Alias row by ASCII-case-insensitive name.
pub fn statement_alias_ci(name: &str) -> Option<&'static StatementAlias> {
    STATEMENT_ALIASES
        .binary_search_by(|a| cmp_ascii_ci(a.name, name))
        .ok()
        .map(|i| &STATEMENT_ALIASES[i])
}

/// Statement class range containing `id` (29..=197); stack/extension/internal
/// opcodes and unknown ids return `None`.
pub fn opcode_kind(id: u16) -> Option<OpcodeClass> {
    OPCODE_KIND_RANGES
        .binary_search_by(|r| {
            if id < r.lo {
                Ordering::Greater
            } else if id > r.hi {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
        .ok()
        .map(|i| OPCODE_KIND_RANGES[i].kind)
}

/// Convenience: the `class` field of an opcode row.
pub fn opcode_class(id: u16) -> Option<OpcodeClass> {
    opcode(id).map(|o| o.class)
}

impl OpcodeClass {
    /// True for the nine statement classes covered by `OPCODE_KIND_RANGES`.
    pub const fn is_statement_class(self) -> bool {
        matches!(
            self,
            OpcodeClass::Flow
                | OpcodeClass::Display
                | OpcodeClass::Variable
                | OpcodeClass::Call
                | OpcodeClass::Input
                | OpcodeClass::Io
                | OpcodeClass::Data
                | OpcodeClass::Debug
                | OpcodeClass::Other
        )
    }
}

impl FunctionCode {
    /// Registry row for this code (indexed by its dense ordinal 0..=316).
    pub fn row(self) -> &'static FunctionCodeRow {
        &FUNCTION_CODES[self as usize]
    }
}

/// Function code by uppercase registry name (317 codes incl. `__NULL__`).
pub fn function_code_by_name(name: &str) -> Option<FunctionCode> {
    FunctionCode::from_name(name)
}

/// Function code by its statement key (`byname` table, 315 entries).
pub fn func_by_key(key: &str) -> Option<FunctionCode> {
    FUNC_BY_NAME
        .binary_search_by(|b| b.key.cmp(key))
        .ok()
        .map(|i| FUNC_BY_NAME[i].code)
}

/// Builtin id (index into `BUILTINS` / `METHOD_NAMES` / `BUILTIN_FUNCS`, all 340 entries).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct BuiltinId(pub u16);

impl BuiltinId {
    /// Builtin signature row.
    pub fn row(self) -> Option<&'static BuiltinRow> {
        BUILTINS.get(self.0 as usize)
    }

    /// Method name (thin delegation to the single-source `BUILTINS` row).
    pub fn method_name(self) -> Option<&'static str> {
        self.row().map(|r| r.name)
    }
}

/// Exact-case builtin lookup.
pub fn builtin_by_name(name: &str) -> Option<&'static BuiltinRow> {
    BUILTINS
        .binary_search_by(|b| b.name.cmp(name))
        .ok()
        .map(|i| &BUILTINS[i])
}

/// ASCII-case-insensitive builtin lookup (the compiler's lookup rule).
pub fn builtin_by_name_ci(name: &str) -> Option<&'static BuiltinRow> {
    BUILTINS
        .binary_search_by(|b| cmp_ascii_ci(b.name, name))
        .ok()
        .map(|i| &BUILTINS[i])
}

/// Builtin id by ASCII-case-insensitive name.
pub fn builtin_id_ci(name: &str) -> Option<BuiltinId> {
    BUILTINS
        .binary_search_by(|b| cmp_ascii_ci(b.name, name))
        .ok()
        .map(|i| BuiltinId(i as u16))
}

/// Fold oracle probe row for exact `(fn_name, entry, args)`.
pub fn fold_probe(
    fn_name: &str,
    entry: FoldEntry,
    args: &str,
) -> Option<&'static FoldProbeRow> {
    let entry_rank = |e: FoldEntry| match e {
        FoldEntry::Int => 0u8,
        FoldEntry::Str => 1u8,
    };
    let target_rank = entry_rank(entry);
    let pos = FOLD_PROBES_BY_KEY
        .binary_search_by(|&i| {
            let p = &FOLD_PROBES[i as usize];
            p.fn_name
                .cmp(fn_name)
                .then_with(|| entry_rank(p.entry).cmp(&target_rank))
                .then_with(|| p.args.cmp(args))
        })
        .ok()?;
    Some(&FOLD_PROBES[FOLD_PROBES_BY_KEY[pos] as usize])
}

/// Error text row (104 entries) by exact id.
pub fn error_text(id: &str) -> Option<&'static ErrorTextRow> {
    let pos = ERROR_TEXTS_BY_ID
        .binary_search_by(|&i| ERROR_TEXTS[i as usize].id.cmp(id))
        .ok()?;
    Some(&ERROR_TEXTS[ERROR_TEXTS_BY_ID[pos] as usize])
}

/// Error text row by ASCII-case-insensitive id.
pub fn error_text_ci(id: &str) -> Option<&'static ErrorTextRow> {
    let pos = ERROR_TEXTS_BY_ID_CI
        .binary_search_by(|&i| cmp_ascii_ci(ERROR_TEXTS[i as usize].id, id))
        .ok()?;
    Some(&ERROR_TEXTS[ERROR_TEXTS_BY_ID_CI[pos] as usize])
}

/// Live-registry ISA compatibility row (177 legacy families) by exact name.
pub fn isa_instruction(name: &str) -> Option<&'static IsaInstruction> {
    let pos = ISA_BY_NAME
        .binary_search_by(|&i| ISA_INSTRUCTIONS[i as usize].name.cmp(name))
        .ok()?;
    Some(&ISA_INSTRUCTIONS[ISA_BY_NAME[pos] as usize])
}

/// Live-registry ISA compatibility row by ASCII-case-insensitive name.
pub fn isa_instruction_ci(name: &str) -> Option<&'static IsaInstruction> {
    let pos = ISA_BY_NAME
        .binary_search_by(|&i| cmp_ascii_ci(ISA_INSTRUCTIONS[i as usize].name, name))
        .ok()?;
    Some(&ISA_INSTRUCTIONS[ISA_BY_NAME[pos] as usize])
}

/// VariableCode.kt constant value by name.
pub fn variable_code(name: &str) -> Option<u32> {
    let pos = VARIABLE_CODE_BY_NAME
        .binary_search_by(|&i| VARIABLE_CODE_CONSTANTS[i as usize].0.cmp(name))
        .ok()?;
    Some(VARIABLE_CODE_CONSTANTS[VARIABLE_CODE_BY_NAME[pos] as usize].1)
}

#[cfg(test)]
mod lookup_tests {
    use super::*;

    #[test]
    fn binary_search_tables_are_sorted_and_match_linear_oracle() {
        assert!(STATEMENT_ALIASES.windows(2).all(|w| w[0].name < w[1].name), "STATEMENT_ALIASES sorted by name");
        assert!(FUNC_BY_NAME.windows(2).all(|w| w[0].key < w[1].key), "FUNC_BY_NAME sorted by key");
        assert!(BUILTINS.windows(2).all(|w| w[0].name < w[1].name), "BUILTINS sorted by name");
        for row in STATEMENT_ALIASES {
            assert_eq!(statement_alias(row.name).map(|a| a.name), Some(row.name));
            assert_eq!(statement_alias_ci(&row.name.to_ascii_lowercase()).map(|a| a.name), Some(row.name));
        }
        for row in FUNC_BY_NAME {
            assert_eq!(func_by_key(row.key), Some(row.code));
        }
        for (i, row) in BUILTINS.iter().enumerate() {
            assert_eq!(builtin_by_name(row.name).map(|b| b as *const _), Some(row as *const _));
            assert_eq!(builtin_by_name_ci(&row.name.to_ascii_lowercase()).map(|b| b as *const _), Some(row as *const _));
            assert_eq!(builtin_id_ci(&row.name.to_ascii_lowercase()), Some(BuiltinId(i as u16)));
        }
        assert!(builtin_by_name("__definitely_missing__").is_none());
    }
}
