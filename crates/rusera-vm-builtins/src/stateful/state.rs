//! 内建自身持有的显式状态（无静态可变全局；由 exec 生命周期持有并传入）。

use crate::stateful::datatable::DataTableStates;
use crate::stateful::map::MapStates;
use crate::stateful::sprite::SpriteLedger;
use rusera_vm_sql::xpath_methods::XmlMethodCore;

/// 有状态内建的显式状态容器。
///
/// - `key_toggle`：C# `GetKeyStateMethod` 的 `static readonly short[] keytoggle = new short[256]`
///   （Creator.Method.cs:8954）；`GETKEY`/`GETKEYTRIGGERED` 共用同一张表。初值 0；
///   每次调用写入 `(low_bit ? 1 : 0) + 1`（1 或 2）。
/// - `maps`：C# `VEvaluator.VariableData.DataStringMaps`
///   （`Dictionary<string, Dictionary<string, string>>`，插入序）。
/// - `sprites`：无渲染宿主时的最小内存精灵台账（SPRITECREATED/WIDTH/.../DISPOSE）；
///   宿主显式注入 `SpritePort` 时优先用端口，本台账不参与（见 `stateful/sprite.rs`）。
pub struct StatefulState {
    pub(crate) key_toggle: [i64; 256],
    pub(crate) maps: MapStates,
    /// `DT_*` 数据表池（C# `Utils.DataTable`，`FunctionMethodCreator.cs:1988-2762`）。
    pub(crate) data_tables: DataTableStates,
    /// headless 精灵状态台账（缺失/未创建按 C# 返 0；图像创建仍归渲染宿主）。
    pub(crate) sprites: SpriteLedger,
    /// XML 方法核（W28-L4：18 方法纯求值核，内部持 XmlPool，含写族编辑与序列化；
    /// 随 StatefulState 生命周期，exec/host 每 VM 持有一份）。
    pub(crate) xml_core: XmlMethodCore,
}

// `[i64; 256]` 未实现 `Default`（标准库数组 Default 仅到长度 32），故不能 derive，
// 必须手写 Default 以让 key_toggle 零初始化；其余字段均走各自 Default。
impl Default for StatefulState {
    fn default() -> Self {
        Self {
            key_toggle: [0i64; 256],
            maps: MapStates::default(),
            data_tables: DataTableStates::default(),
            sprites: SpriteLedger::default(),
            xml_core: XmlMethodCore::default(),
        }
    }
}

impl StatefulState {
    pub fn new() -> Self {
        Self::default()
    }

    /// `GETKEY` 的当前 toggle 值（测试/调试观测用；初值 0）。
    pub fn key_toggle_at(&self, key_code: usize) -> Option<i64> {
        self.key_toggle.get(key_code).copied()
    }
}
