//! `png-encode`：ARGB 原始像素 → PNG（Rust 版，批量出图的 IO 段提速件）。
//!
//! 两种用法：
//! - 单发：`png-encode <in.argb|-> <width> <height> <out.png>`
//! - 常驻：`png-encode --serve` —— 从 stdin 读帧、逐帧编码，省掉每页一次进程启动（Windows 上约 100 ms）。
//!
//! 常驻协议（全小端）：
//! `[u32 w][u32 h][u32 pathLen][path utf8][w*h*4 ARGB]` → 回 1 字节 `0`=ok / `1`=失败（后随一行错误文本）。

use std::env;
use std::fs;
use std::io::{Read, Write};

fn encode(argb: &[u8], w: u32, h: u32, out_path: &str) -> Result<(), String> {
    let need = (w as usize) * (h as usize) * 4;
    if argb.len() < need {
        return Err(format!("像素字节不足: {} < {need}", argb.len()));
    }
    let mut rgba = vec![0u8; need];
    for i in 0..(w as usize * h as usize) {
        let v = u32::from_le_bytes([argb[i * 4], argb[i * 4 + 1], argb[i * 4 + 2], argb[i * 4 + 3]]);
        rgba[i * 4] = (v >> 16) as u8;
        rgba[i * 4 + 1] = (v >> 8) as u8;
        rgba[i * 4 + 2] = v as u8;
        rgba[i * 4 + 3] = (v >> 24) as u8;
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(|e| format!("PNG 头: {e}"))?;
        writer.write_image_data(&rgba).map_err(|e| format!("PNG 数据: {e}"))?;
    }
    fs::write(out_path, &out).map_err(|e| format!("写 {out_path}: {e}"))
}

fn read_u32(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn serve() -> ! {
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    loop {
        let w = match read_u32(&mut stdin) { Ok(v) => v, Err(_) => std::process::exit(0) };
        let h = match read_u32(&mut stdin) { Ok(v) => v, Err(_) => std::process::exit(0) };
        let plen = match read_u32(&mut stdin) { Ok(v) => v, Err(_) => std::process::exit(0) };
        let mut path = vec![0u8; plen as usize];
        if stdin.read_exact(&mut path).is_err() { std::process::exit(0); }
        let need = (w as usize) * (h as usize) * 4;
        let mut pixels = vec![0u8; need];
        if stdin.read_exact(&mut pixels).is_err() { std::process::exit(0); }
        let path = String::from_utf8_lossy(&path).to_string();
        match encode(&pixels, w, h, &path) {
            Ok(()) => { let _ = stdout.write_all(&[0u8]); }
            Err(msg) => {
                let _ = stdout.write_all(&[1u8]);
                let _ = stdout.write_all(msg.as_bytes());
                let _ = stdout.write_all(b"\n");
            }
        }
        let _ = stdout.flush();
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(|s| s.as_str()) == Some("--serve") {
        serve();
    }
    if args.len() != 4 {
        eprintln!("用法: png-encode <in.argb|-> <width> <height> <out.png> | png-encode --serve");
        std::process::exit(2);
    }
    let raw = if args[0] == "-" {
        let mut buf = Vec::new();
        std::io::stdin().read_to_end(&mut buf).expect("读 stdin 失败");
        buf
    } else {
        fs::read(&args[0]).unwrap_or_else(|e| {
            eprintln!("读 {} 失败: {e}", args[0]);
            std::process::exit(1);
        })
    };
    let w: u32 = args[1].parse().expect("width 不是整数");
    let h: u32 = args[2].parse().expect("height 不是整数");
    if let Err(msg) = encode(&raw, w, h, &args[3]) {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}
