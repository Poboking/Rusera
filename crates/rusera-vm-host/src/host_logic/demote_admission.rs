//! 「压 PNG 降级」这一笔的堆准入（图形状态机层）。
//!
//! 移植自 `core/host/DemoteAdmission.kt:51-138`。降级编码产物峰值最多物化三份
//! （倍增扩容容量 `C < 2×成品` + 最后精确分配一份 `S` ⇒ `C+S < 3S`），故产物预算取
//! 「可支配额度 − 工作集」的 1/3；额度扣不掉工作集时返回 0（一次分配都不发起）。
//! 生产堆读数由宿主经 [`HeapReserve::spendable_bytes`] 注入；本结构只装 `spendable_bytes`。

/// 单笔降级 PNG 的准入器。锚：DemoteAdmission.kt:51-54。
///
/// `Denied` 与正预算分开，`max_encoded_bytes` 用 `None` 表示本笔不许发起，不再让 0 兼作
/// 「排除工作集后算得 0」与「无预算」两种含义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoteAdmission {
    /// 不允许发起（spendable <= 0）。
    Denied,
    /// 这一笔最多能动的空闲字节（`HeapReserve::spendable_bytes` 口径，恒 > 0）。
    Budget { spendable_bytes: i64 },
}

impl DemoteAdmission {
    /// deflate 输出缓冲 16 KiB（压缩产物与缓冲大小无关）。锚：DemoteAdmission.kt:85。
    pub const DEFLATE_OUTPUT_BUFFER_BYTES: i64 = 1 << 14;
    /// PNG 容器开销 57 B（签名 8 + IHDR 25 + IDAT 头 8 + IDAT CRC 4 + IEND 12）。锚：:92。
    pub const PNG_CONTAINER_BYTES: i64 = 57;
    /// 压缩数据后追加字节（IDAT CRC 4 + IEND 12）。锚：DemoteAdmission.kt:98。
    pub const PNG_TAIL_BYTES: i64 = 16;
    /// 编码产物最大同时存活份数。锚：DemoteAdmission.kt:104。
    pub const MATERIALIZATIONS: i64 = 3;
    /// 「不设上限」额度取 `i64::MAX/4`，避免后续加减溢出。锚：DemoteAdmission.kt:113。
    pub const UNLIMITED_SPENDABLE: i64 = i64::MAX / 4;

    /// 从可支配额度构造；非正值归一为 [`Self::Denied`]。
    pub fn from_spendable(spendable_bytes: i64) -> Self {
        if spendable_bytes > 0 {
            Self::Budget { spendable_bytes }
        } else {
            Self::Denied
        }
    }

    /// 单张降级 PNG 的字节上限（含容器开销）；`None` = 本笔不许发起。
    /// `row_bytes` = 一行像素字节数（`1 + 宽×4`）。锚：DemoteAdmission.kt:73-77。
    pub fn max_encoded_bytes(&self, row_bytes: i64) -> Option<i64> {
        let Self::Budget { spendable_bytes } = *self else {
            return None;
        };
        let working =
            Self::DEFLATE_OUTPUT_BUFFER_BYTES + row_bytes + Self::PNG_CONTAINER_BYTES;
        if spendable_bytes <= working {
            return None;
        }
        Some((spendable_bytes - working) / Self::MATERIALIZATIONS)
    }

    /// 不设上限（仅不涉及堆压力的定向测试用）。锚：DemoteAdmission.kt:136。
    pub fn unlimited() -> Self {
        Self::Budget { spendable_bytes: Self::UNLIMITED_SPENDABLE }
    }
}
