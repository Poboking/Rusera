//! W25-L4 磁盘素材解码定向测试：GCREATEFROMFILE 把真实 PNG 解进共享图形池，
//! 供 SPRITECREATE/SPRITEGETCOLOR 读取（不调用图片生成；PNG 由测试程序用 `png` 编码构造）。
//!
//! 语义锚：4.981 蛇版 `Creator.Method.cs:7865-7926`（SKBitmap.Decode + 已建返 0 +
//! 失败折 0）；池查找 `FunctionMethodCreator.cs:9325-9337`（ReadGraphics → AppContents.GetGraphics）；
//! 共享池供 SPRITECREATE 读（W24-L4 `sprite_pixels.rs` 同链）。
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::cell::RefCell;
use std::rc::Rc;

use rusera_vm_host::{GraphicsFileReader, HostBundle};
use rusera_vm_types::{ErbStr, Value};

fn s(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}
fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

/// 程序构造 2x2 RGBA PNG：(0,0) 红、(1,0) 绿、(0,1) 蓝、(1,1) 全透明。
fn write_rgba_png(path: &std::path::Path) {
    let rgba: [u8; 16] = [
        255, 0, 0, 255, // 红
        0, 255, 0, 255, // 绿
        0, 0, 255, 255, // 蓝
        0, 0, 0, 0, // 透明
    ];
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(file, 2, 2);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().unwrap();
    w.write_image_data(&rgba).unwrap();
}

#[test]
fn gcreatefromfile_decodes_png_into_shared_pool_for_sprite() {
    let dir: PathBuf = std::env::temp_dir().join(format!("w25-l4-gfx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let png_path = dir.join("tile.png");
    write_rgba_png(&png_path);
    std::fs::write(dir.join("bad.png"), b"not a png").unwrap();

    let mut h = HostBundle::new();
    h.graphics_mut().set_asset_root(&dir);

    // 真实解码入池：返 1，宽高可读。
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(1), s("tile.png")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(h.invoke_stateful_named("GWIDTH", &[i(1)]).unwrap(), Value::Int(2));
    assert_eq!(h.invoke_stateful_named("GHEIGHT", &[i(1)]).unwrap(), Value::Int(2));

    // SPRITECREATE 从同一共享池取父图，SPRITEGETCOLOR 读回真实 ARGB（非哨兵）。
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("T"), i(1)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("T"), i(0), i(0)]).unwrap(),
        Value::Int(0xFFFF_0000)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("T"), i(1), i(0)]).unwrap(),
        Value::Int(0xFF00_FF00)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("T"), i(0), i(1)]).unwrap(),
        Value::Int(0xFF00_00FF)
    );
    // 全透明源像素解码归零（Kotlin alpha==0 → 0）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("T"), i(1), i(1)]).unwrap(),
        Value::Int(0)
    );

    // 已创建编号再建 → 0（C# :7880-7882）。
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(1), s("tile.png")]).unwrap(),
        Value::Int(0)
    );
    // 文件缺失 → 0（官方空 catch 折 0，不抛错）。
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(2), s("missing.png")]).unwrap(),
        Value::Int(0)
    );
    // 坏字节 → 0。
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(3), s("bad.png")]).unwrap(),
        Value::Int(0)
    );
    // 绝对路径原样可用（isRelative 缺省 0 但绝对路径不拼根）。
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(4), s(png_path.to_str().unwrap())])
            .unwrap(),
        Value::Int(1)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

struct MemReader {
    bytes: Vec<u8>,
    reads: RefCell<Vec<String>>,
}

impl GraphicsFileReader for MemReader {
    fn read_file(&self, path: &std::path::Path) -> std::io::Result<Vec<u8>> {
        self.reads.borrow_mut().push(path.to_string_lossy().into_owned());
        if path.ends_with("virtual.png") {
            Ok(self.bytes.clone())
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "not in memory image"))
        }
    }
}

#[test]
fn gcreatefromfile_reads_through_injected_port_instead_of_std_fs() {
    let mut bytes = Vec::new();
    {
        let rgba: [u8; 16] = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0,
        ];
        let mut enc = png::Encoder::new(&mut bytes, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
    }
    let reader = Rc::new(MemReader {
        bytes,
        reads: RefCell::new(Vec::new()),
    });
    let mut h = HostBundle::new();
    h.graphics_mut().set_asset_root("/virtual-assets");
    h.set_graphics_file_reader(Some(reader.clone()));
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(1), s("virtual.png")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(h.invoke_stateful_named("GWIDTH", &[i(1)]).unwrap(), Value::Int(2));
    assert_eq!(
        h.invoke_stateful_named("GGETCOLOR", &[i(1), i(0), i(0)]).unwrap(),
        Value::Int(0xFFFF_0000)
    );
    {
        let reads = reader.reads.borrow();
        assert_eq!(reads.len(), 1);
        assert!(reads[0].contains("virtual-assets"));
        assert!(reads[0].ends_with("virtual.png"));
    }

    // 注入端口报缺失仍保持官方「解码/读取失败 → 0」，不落回磁盘。
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(2), s("missing.png")]).unwrap(),
        Value::Int(0)
    );
    assert_eq!(reader.reads.borrow().len(), 2);

    // 卸下注入端口恢复默认标准文件系统实现（对不存在的虚拟根返回 0）。
    h.set_graphics_file_reader(None);
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(3), s("virtual.png")]).unwrap(),
        Value::Int(0)
    );
    assert_eq!(reader.reads.borrow().len(), 2, "default reader must not call injected port");
}
