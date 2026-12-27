//! PNG 写出（截图证据用；复用 `png` crate，与 `rusera-tools` 的 `fir-render` 同编码参数）。

use std::path::Path;

/// 把 RGBA8（行主序、无填充）写成 PNG。
pub fn write_png(
    path: impl AsRef<Path>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let path = path.as_ref();
    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return Err(format!(
            "write_png: 像素长度 {} != {}x{}x4",
            rgba.len(),
            width,
            height
        ));
    }
    let file = std::fs::File::create(path)
        .map_err(|e| format!("write_png: 创建 {} 失败: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| format!("write_png: {e}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("write_png: {e}"))?;
    writer.finish().map_err(|e| format!("write_png: {e}"))?;
    Ok(())
}
