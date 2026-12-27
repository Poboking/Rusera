//! Low-overhead eager `ProgramBuilder` transactions (L05-P4-5).
//!
//! The closure boundary is deliberate: `?` and early `return Err(...)` inside it
//! all converge on the single `Err` arm below, which rolls back exactly once and
//! returns the original error unchanged. `Ok` commits exactly once.

use rusera_vm_exec::ProgramBuilder;

pub(crate) fn with_program_builder_tx<T, E>(
    builder: &mut ProgramBuilder,
    body: impl FnOnce(&mut ProgramBuilder) -> Result<T, E>,
) -> Result<T, E> {
    let mark = builder.checkpoint();
    match body(builder) {
        Ok(value) => {
            builder.commit(mark);
            Ok(value)
        }
        Err(error) => {
            builder.rollback_to(mark);
            Err(error)
        }
    }
}
