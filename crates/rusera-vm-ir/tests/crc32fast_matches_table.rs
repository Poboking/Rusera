//! W24-L3 定向：生产 `StmtIdx::verify_against` 改用 `crc32fast::hash`（硬件加速）后，
//! 必须与本 crate 保留的表驱动 `stmtidx::crc32`（及 CRC-32/ISO-HDLC 标准向量）逐位一致。
//!
//! 纯性能优化：多项式 0xEDB88320、初值 0xFFFFFFFF、末异或 0xFFFFFFFF 均不变；
//! 若 crc32fast 特性/版本或调用口径漂移，本用例在装载期即红，避免 stmt.idx 校验误拒/漏拒。

mod common;
use common::crc32_table as crc32;

#[test]
fn w24_l3_crc32fast_matches_table_and_standard_vectors() {
    // 标准 CRC-32/ISO-HDLC 校验串（与 w22_l3_crc 同口径）。
    for (data, expected) in [
        (&b""[..], 0x0000_0000u32),
        (b"123456789", 0xCBF4_3926),
        (b"abc", 0x3524_41C2),
    ] {
        assert_eq!(crc32fast::hash(data), expected);
        assert_eq!(crc32(data), expected);
    }

    // 确定性输入：空 / 单字节 / 全字节表 / 伪随机长缓冲（覆盖多字节与全部表项路径）。
    let mut cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0u8],
        vec![0xFF],
        (0..=255u32).map(|i| i as u8).collect(),
        vec![0xDE, 0xAD, 0xBE, 0xEF],
    ];
    let mut x = 0x1234_5678u32;
    let mut long = Vec::with_capacity(200_000);
    for _ in 0..200_000 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        long.push((x & 0xFF) as u8);
    }
    cases.push(long);

    for data in &cases {
        assert_eq!(
            crc32fast::hash(data),
            crc32(data),
            "len={} crc32fast 与表驱动 crc32 不一致",
            data.len()
        );
    }
}
