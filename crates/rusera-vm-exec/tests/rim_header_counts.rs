//! ERIM decode must bound header counts by payload bytes before allocating.

use rusera_vm_exec::ProgramBuilder;

fn truncated_header(count_offset: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; 56];
    bytes[0..4].copy_from_slice(b"ERIM");
    bytes[4..6].copy_from_slice(&1u16.to_le_bytes());
    bytes[count_offset..count_offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    bytes
}

#[test]
fn forged_string_and_function_counts_fail_before_preallocation() {
    for offset in [32usize, 36] {
        let err = ProgramBuilder::decode(&truncated_header(offset))
            .expect_err("forged count must be a decode error");
        assert!(err.contains("truncated section") || err.contains("size overflow"), "{err}");
    }
}
