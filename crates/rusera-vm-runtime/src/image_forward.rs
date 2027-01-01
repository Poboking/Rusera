//! `AdaptedImage` 的 `FlatSourceHooks` 委托声明。
//!
//! 83 个读接口由 exec `FlatStmtSource` 的单一方法清单生成：`FlatSourceHooks`
//! 默认把所有读取转发给 `self.inner`（含带默认体的侧表/元数据读法），本文件
//! 只声明两类内容——两个零开销内层访问器，以及 AdaptedImage 自身状态的 14 个
//! 真正特化读法。普通转发不再逐方法手写；新增读方法由默认体自动覆盖。

use rusera_vm_exec::{FlatSourceHooks, PrepareError};

use crate::{deferred_gap_info, AdaptedImage, FlatImage, FnId, GapNeutral, StmtIdx, VarDims};

impl FlatSourceHooks for AdaptedImage {
    type Inner = FlatImage;

    #[inline]
    fn inner(&self) -> &FlatImage {
        &self.inner
    }

    #[inline]
    fn inner_mut(&mut self) -> &mut FlatImage {
        &mut self.inner
    }

    #[inline]
    fn func_local_window(&self, fn_id: FnId) -> Option<u32> {
        AdaptedImage::func_local_window(self, fn_id)
    }

    #[inline]
    fn var_dims(&self, name: &str, fn_id: u32) -> Option<VarDims> {
        self.var_dims_table.lookup(name, fn_id)
    }

    #[inline]
    fn private_int_init(&self, fn_id: FnId) -> &[(u32, i64)] {
        self.private_init.int_slots(fn_id as usize).unwrap_or(&[])
    }

    #[inline]
    fn private_str_init(&self, fn_id: FnId) -> &[(u32, String)] {
        self.private_init.str_slots(fn_id as usize).unwrap_or(&[])
    }

    #[inline]
    fn private_const_locals(&self, fn_id: FnId) -> &[(u32, u32, bool)] {
        self.private_init
            .const_locals(fn_id as usize)
            .unwrap_or(&[])
    }

    #[inline]
    fn mapped_bytes(&self) -> u64 {
        self.mapped_bytes
    }

    #[inline]
    fn strings_bytes(&self) -> u64 {
        self.strings_bytes
    }

    #[inline]
    fn block_window_bytes(&self) -> u64 {
        self.block_window_bytes
    }

    #[inline]
    fn block_blocks(&self) -> u32 {
        self.block_blocks
    }

    #[inline]
    fn gap_info(&self, stmt: StmtIdx) -> Option<(u32, &str)> {
        deferred_gap_info(&self.deferred, stmt)
    }

    #[inline]
    fn gap_class(&self, stmt: StmtIdx) -> Option<GapNeutral> {
        let idx = self.deferred.partition_point(|g| g.stmt < stmt);
        self.deferred
            .get(idx)
            .filter(|g| g.stmt == stmt)
            .and_then(|_| self.gap_classes.get(idx).copied())
    }

    #[inline]
    fn w21_l5_unbound_ref_name(&self, fn_id: u32, _stmt: StmtIdx) -> Option<String> {
        self.private_init.unbound_ref_name(fn_id)
    }

    #[inline]
    fn prepare_function(&mut self, fn_id: FnId) -> Result<(), PrepareError> {
        self.ensure_function(fn_id)
    }

    #[inline]
    fn is_lazy_image(&self) -> bool {
        self.lazy.is_some()
    }
}
