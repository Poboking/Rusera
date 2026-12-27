//! 宿主侧图片解码通道（M10-GFX）：core 自带 PNG 解码器之外的宿主最优解码口。
//!
//! 移植自 `core/host/ImageDecoderHost.kt:36-64`。宿主（desktop/Android）拿到磁盘/assets
//! 原始字节后自行解码，core 把 `0xAARRGGBB` 像素灌进 `GraphicsBuffer`；未安装时行为与
//! 今天逐项相同（core 自带 `png` 解码）。解不出来返回 `None`，调用方按既有分支折 0，不造假像素。

/// 解码出的 ARGB 图像（`pixels` 长度 = `width*height`，`0xAARRGGBB` 布局）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

/// 宿主图片解码通道。锚：ImageDecoderHost.kt:36-57。
pub trait ImageDecoderHost {
    /// 解 `bytes`（宿主按 `path` 读到的原始字节）；格式不认/损坏/超尺寸返回 `None`。
    fn decode(&self, path: &str, bytes: &[u8]) -> Option<DecodedImage>;

    /// 只读文件头取 `[width,height]`，不分配像素；默认 `None` = 宿主无此能力，回落立即解码。
    fn probe(&self, _path: &str, _bytes: &[u8]) -> Option<(i32, i32)> {
        None
    }
}

/// `ImageDecoderHost` 在 store.aux / HostBundle 里的槽名。锚：ImageDecoderHost.kt:64。
pub const IMAGE_DECODER_SLOT: &str = "imageDecoder";
