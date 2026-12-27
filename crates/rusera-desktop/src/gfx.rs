//! 桌面宿主图形像素存储：`rusera_present::GfxBlobSource` 的宿主侧实现骨架。
//!
//! 契约 §2.6.2：`DisplaySnapshot.gfx` 里的 `GfxBufferRef` 只带 `blob: Option<BlobId>`
//! 句柄，像素归宿主（`rusera-present` 合成器经 [`GfxBlobSource`] 取 RGBA8 紧排字节）。
//! 本模块做「句柄 → 字节」登记表；写入方目前是宿主资源加载器（[`crate::assets`]）
//! 与测试夹具；内核 `GRAPHICS`/`PUTGFX` 落点由 runtime lane 接。
//!
//! 消费侧已接：窗口 `WindowPump::present_now` 与离屏 `pipeline::pump` 都经
//! `compose_with_blobs` 读本表（blob 表为空时帧字节与 `compose()` 一致）。
//!
//! 现状（2026-12-20）：`rusera-vm-runtime` 尚未产出 `gfx` 条目；宿主侧端口已通
//! （`NativeSession` / `WindowPump` ↔ `GfxBlobStore` ↔ `compose_with_blobs`）。

use std::collections::HashMap;

use rusera_present::{BlobId, GfxBlobSource};

use crate::assets::DecodedImage;

/// 宿主侧 blob 表：`BlobId` → RGBA8 紧排字节（行主序，`w*h*4`）。
///
/// 长度核对在合成器（`ConsoleFrameComposer::compose_with_blobs`）做：长度不符的
/// 缓冲本帧不画，不在这里拒绝，便于替换内容时先插入后换代。
#[derive(Default, Debug, Clone)]
pub struct GfxBlobStore {
    blobs: HashMap<BlobId, Vec<u8>>,
}

impl GfxBlobStore {
    /// 空表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记/替换一个 blob 的 RGBA8 字节；返回被替换的旧字节（若有）。
    pub fn insert(&mut self, blob: BlobId, rgba8: Vec<u8>) -> Option<Vec<u8>> {
        self.blobs.insert(blob, rgba8)
    }

    /// 移除一个 blob，返回其字节（若有）。
    pub fn remove(&mut self, blob: BlobId) -> Option<Vec<u8>> {
        self.blobs.remove(&blob)
    }

    /// 借出某个 blob 的字节。
    pub fn get(&self, blob: BlobId) -> Option<&[u8]> {
        self.blobs.get(&blob).map(Vec::as_slice)
    }

    /// 是否登记过该句柄。
    pub fn contains(&self, blob: BlobId) -> bool {
        self.blobs.contains_key(&blob)
    }

    /// 已登记 blob 数。
    pub fn len(&self) -> usize {
        self.blobs.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.blobs.is_empty()
    }

    /// 清空全部 blob（会话重置/换场景时用）。
    pub fn clear(&mut self) {
        self.blobs.clear();
    }

    /// 登记一个解码位图的 RGBA8 字节；返回被替换的旧字节（若有）。
    pub fn insert_decoded(&mut self, blob: BlobId, img: &DecodedImage) -> Option<Vec<u8>> {
        self.insert(blob, img.rgba8.clone())
    }

    /// 从资源根解码一张位图并登记；返回像素宽高。解码/读盘失败不写表（返回 `Err`）。
    ///
    /// 调用方（会话投影桥）拿到宽高后自行构造 [`rusera_present::GfxBufferRef`] 落点；
    /// 本助手不碰会话状态。
    pub fn insert_resource(
        &mut self,
        game_root: &std::path::Path,
        rel: &std::path::Path,
        blob_id: BlobId,
    ) -> Result<(u32, u32), String> {
        let img = crate::assets::load_resource(game_root, rel)?;
        self.insert_decoded(blob_id, &img);
        Ok((img.width, img.height))
    }
}

impl GfxBlobSource for GfxBlobStore {
    fn rgba8(&self, blob: BlobId) -> Option<&[u8]> {
        self.get(blob)
    }
}
