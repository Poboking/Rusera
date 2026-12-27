//! W22-L3 定向：`stmtidx::crc32` 表驱动重写必须与旧逐位实现逐位一致（语义守门）。
//!
//! 优化只改实现（256 项查表替代每字节 8 次迭代），多项式/初值/末异或不变；
//! 本用例用独立的逐位参考实现 + 标准向量交叉验证，防止表生成或索引写错导致 CRC 漂移。

mod common;
use common::crc32_table as crc32;

/// 旧实现口径的独立逐位参考（反射多项式 0xEDB88320，初值/末异或 0xFFFFFFFF）。
fn crc32_bitwise(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
fn w22_l3_crc_standard_vectors() {
    assert_eq!(crc32(b""), 0x0000_0000);
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926); // CRC-32/ISO-HDLC 标准校验串
    assert_eq!(crc32(b"abc"), 0x3524_41C2);
}

#[test]
fn w22_l3_crc_table_matches_bitwise_on_deterministic_inputs() {
    let mut cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0u8],
        vec![0xFF],
        (0..=255u32).map(|i| i as u8).collect(),
        vec![0xDE, 0xAD, 0xBE, 0xEF],
    ];
    // 确定性伪随机长输入：覆盖多字节迭代与全部表项索引路径。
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
            crc32(data),
            crc32_bitwise(data),
            "len={} 表驱动与逐位参考不一致",
            data.len()
        );
    }
}
