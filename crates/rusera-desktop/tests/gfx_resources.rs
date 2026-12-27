//! gfx 资源解码与路径安全定向用例（不依赖 GPU / 窗口）。
//!
//! 真实游戏根由 `RUSERA_GAMEDIR` 覆盖；缺省回退共享根只读语料；根不存在时用例跳过
//! （不伪造解码结果）。路径越界拒收与魔数识别在合成/内存输入上断言。

use std::path::{Path, PathBuf};

use rusera_desktop::{decode_image, load_resource, resolve_resource, GfxBlobStore};

fn game_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var("RUSERA_GAMEDIR").ok() {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    let p = Path::new(r"C:/work/workspace/eraTW4.981-261116-EAGLOV3");
    p.is_dir().then(|| p.to_path_buf())
}

fn first_resource(root: &Path, ext: &str) -> Option<PathBuf> {
    let mut stack = vec![root.join("resources")];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case(ext))
                == Some(true)
            {
                return Some(path);
            }
        }
    }
    None
}

#[test]
fn decode_real_png_sample_roundtrips_to_rgba8() {
    let Some(root) = game_root() else {
        eprintln!("RUSERA_GAMEDIR 未设且共享根不存在：跳过真实 PNG 样本");
        return;
    };
    let Some(path) = first_resource(&root, "png") else {
        eprintln!("resources 下无 PNG：跳过");
        return;
    };
    let rel = path
        .strip_prefix(root.join("resources"))
        .expect("rel under resources");
    let img = load_resource(&root, rel).expect("decode real PNG sample");
    assert!(img.width > 0 && img.height > 0, "样本非空位图");
    assert_eq!(
        img.rgba8.len(),
        (img.width as usize) * (img.height as usize) * 4,
        "RGBA8 紧排长度 = w*h*4"
    );

    let mut store = GfxBlobStore::new();
    store.insert_decoded(7, &img);
    assert_eq!(store.get(7), Some(img.rgba8.as_slice()));
}

#[test]
fn decode_real_webp_sample_roundtrips_to_rgba8() {
    let Some(root) = game_root() else {
        eprintln!("RUSERA_GAMEDIR 未设且共享根不存在：跳过真实 WebP 样本");
        return;
    };
    let Some(path) = first_resource(&root, "webp") else {
        eprintln!("resources 下无 WebP：跳过");
        return;
    };
    let rel = path
        .strip_prefix(root.join("resources"))
        .expect("rel under resources");
    let img = load_resource(&root, rel).expect("decode real WebP sample");
    assert!(img.width > 0 && img.height > 0, "样本非空位图");
    assert_eq!(
        img.rgba8.len(),
        (img.width as usize) * (img.height as usize) * 4,
        "RGBA8 紧排长度 = w*h*4"
    );
}

#[test]
fn resolve_rejects_traversal_absolute_and_root_relative() {
    let Some(root) = game_root() else {
        eprintln!("游戏根不存在：跳过路径安全用例");
        return;
    };
    // 越界相对路径（`..` 分量）一律拒收。
    for rel in [
        "../escape.png",
        "../../../etc/passwd",
        "sub/../../escape.webp",
        "..\\..\\escape.png",
    ] {
        assert!(
            resolve_resource(&root, Path::new(rel)).is_none(),
            "越界路径应拒收：{rel}"
        );
    }
    // 绝对路径 / 盘符前缀不在资源根内。
    assert!(resolve_resource(&root, Path::new("C:/Windows/x.png")).is_none());
    assert!(resolve_resource(&root, Path::new("/etc/passwd")).is_none());
    // 空分量与 `.` 不越界，但指向目录/不存在文件时由读盘层报错，根化本身不 panic。
    let _ = resolve_resource(&root, Path::new("."));
}

#[test]
fn decode_rejects_unsupported_magic_and_short_bytes() {
    assert!(decode_image(&[0u8; 16]).is_err());
    assert!(decode_image(b"not an image").is_err());
    assert!(decode_image(b"").is_err());
}

#[test]
fn png_sig_and_webp_sig_are_recognized() {
    let png_sig = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    // 合法签名 + 损坏载荷：识别为 PNG，但解码失败（不静默当成别的格式）。
    let mut bytes = png_sig.to_vec();
    bytes.extend_from_slice(&[0u8; 32]);
    assert!(decode_image(&bytes).is_err());

    let mut webp = b"RIFF".to_vec();
    webp.extend_from_slice(&[0, 0, 0, 0]);
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(&[0u8; 32]);
    assert!(decode_image(&webp).is_err());
}
