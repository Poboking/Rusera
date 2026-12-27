//! 真实 WebP 资源 → G* 缓冲链路的端到端用例（headless，不依赖 GPU / 窗口）。
//!
//! 链路：HostBundle 注入 [`DesktopImageDecoderHost`] → `GCREATEFROMFILE` 经解码通道
//! 把真实 webp 解进 G* 缓冲 → bulk 导出 RGBA8，与直解结果逐字节比对。
//!
//! 资源根由 `RUSERA_RESOURCES_DIR` 覆盖；缺省回退本机素材镜像；根/样本不存在时跳过
//! （不伪造解码结果）。

use std::path::{Path, PathBuf};

use rusera_desktop::{decode_image, SpriteIndex};
use rusera_vm_host::HostBundle;
use rusera_vm_types::{ErbStr, Value};

fn resources_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var("RUSERA_RESOURCES_DIR").ok() {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    for candidate in [
        Path::new(r"D:\work\shared-resources"),
        Path::new(r"D:\work\_desk-resources"),
    ] {
        if candidate.is_dir() {
            return Some(candidate.to_path_buf());
        }
    }
    None
}

/// 抽样样本（真实语料标题图；立绘四角为透明，首像素断言不适用）。
const SAMPLE_REL: &str = r"MISC\title.webp";

#[test]
fn real_webp_loads_into_gfx_buffer_and_bulk_export_matches() {
    let Some(res_dir) = resources_dir() else {
        eprintln!("素材镜像不存在：跳过真实 WebP 端到端用例");
        return;
    };
    let rel = Path::new(SAMPLE_REL);
    let abs = res_dir.join(rel);
    if !abs.is_file() {
        eprintln!("样本 {} 不存在：跳过", abs.display());
        return;
    }
    let bytes = std::fs::read(&abs).expect("read sample webp");
    let expected = decode_image(&bytes).expect("直解样本 webp");

    let mut host = HostBundle::new();
    host.set_image_decoder_host(Some(Box::new(rusera_desktop::DesktopImageDecoderHost)));
    host.graphics_mut().set_asset_root(res_dir);

    let args = vec![
        Some(Value::Int(1)),
        Some(Value::Str(ErbStr::from_str(rel.to_string_lossy().as_ref()))),
        Some(Value::Int(0)),
    ];
    let loaded = host
        .invoke_stateful_named("GCREATEFROMFILE", &args)
        .expect("dispatch GCREATEFROMFILE");
    assert_eq!(loaded, Value::Int(1), "真实 webp 应解码进 G* 缓冲");

    let buf = host.graphics().buffer(1).expect("缓冲 1 已创建");
    assert_eq!(
        (buf.width(), buf.height()),
        (expected.width as i32, expected.height as i32),
        "缓冲尺寸与解码尺寸一致"
    );
    // bulk 导出 RGBA8，与直解结果整图逐字节比对。
    let mut out = Vec::new();
    assert!(buf.copy_rgba8(&mut out));
    assert_eq!(out.len(), expected.rgba8.len());
    assert_ne!(buf.pixel_at(0, 0), 0, "首像素非空（不是空缓冲）");
    assert_eq!(out, expected.rgba8, "bulk 导出 RGBA8 与直解整图一致");
}

/// A：SpriteIndex 对真实语料的名字 → 文件命中抽查（headless）。
///
/// 样例取自 `リソース作成.ERB:103/117` 两条 SPRITECREATE 调用：精灵名是运行期变量
/// 拼接出来的注册表键，不是 CSV 静态名；本用例验证 SpriteIndex 对这类拼接名查不到，
/// 并把静态表的在册数、在册文件落盘命中率与样例行打出来，区分「数据缺口」还是「解析缺口」。
#[test]
fn sprite_index_real_corpus_hit_sampling() {
    let root = std::env::var("RUSERA_TEST_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(r"D:\work\_desk-test-root"));
    let resources = root.join("resources");
    if !resources.is_dir() {
        eprintln!("测试根 resources 不存在：跳过 SpriteIndex 抽查");
        return;
    }

    let index = SpriteIndex::load(&root);
    eprintln!("SpriteIndex 在册精灵数：{}", index.len());

    // リソース作成.ERB:103 与 :117 的运行期拼接名（% 占位原样保留）。
    let composed = [
        "63別顔_素体%素体:TEMP%",
        "%素体:素体COUNT%%表情:表情COUNT%_63",
    ];
    for name in composed {
        let hit = index.resolve(name);
        assert!(
            hit.is_none(),
            "运行期拼接名不应在静态 CSV 表内：{name} 命中 {hit:?}"
        );
        eprintln!("拼接名 {name} → 未命中（运行期注册表键，非 CSV 静态条目）");
    }

    if index.is_empty() {
        eprintln!("CSV 表为空：跳过落盘命中率统计");
        return;
    }

    // 遍历在册条目，统计解析出的文件是否真实落盘；样例打印前几条命中。
    let mut total = 0usize;
    let mut on_disk = 0usize;
    let mut samples: Vec<(String, PathBuf)> = Vec::new();
    // SpriteIndex 不暴露迭代面：经 resolve_image_src 无法遍历，故这里直接读 CSV 复核样例。
    for csv in walk_csv(&resources) {
        let Ok(text) = std::fs::read_to_string(&csv) else {
            continue;
        };
        let csv_dir = csv
            .parent()
            .and_then(|p| p.strip_prefix(&resources).ok())
            .map(Path::to_path_buf)
            .unwrap_or_default();
        for line in text.lines() {
            let Some((name, rel)) = parse_row(line, &csv_dir) else {
                continue;
            };
            total += 1;
            let abs = resources.join(&rel);
            if abs.is_file() {
                on_disk += 1;
                if samples.len() < 5 {
                    samples.push((name.clone(), rel.clone()));
                }
            }
            let _ = index.resolve(&name);
        }
    }
    eprintln!(
        "CSV 解析行：{total}，落盘文件：{on_disk}，命中率 {:.1}%",
        100.0 * on_disk as f64 / total.max(1) as f64
    );
    for (name, rel) in &samples {
        eprintln!("在册样例：{name} → {}", rel.display());
    }
    assert!(on_disk > 0, "至少有一条在册资源真实落盘");
}

fn walk_csv(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk_csv(&path));
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
        {
            out.push(path);
        }
    }
    out
}

/// 与 assets.rs `parse_csv_row` 同口径的本地复核解析（测试侧副本，不渗入库代码）。
fn parse_row(line: &str, csv_dir: &Path) -> Option<(String, PathBuf)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with(';') {
        return None;
    }
    let mut tokens = line.split(',');
    let name = tokens.next()?.trim().to_ascii_uppercase();
    let second = tokens.next()?.trim().to_string();
    if name.is_empty()
        || second.is_empty()
        || second.eq_ignore_ascii_case("ANIME")
        || !second.contains('.')
    {
        return None;
    }
    let file = second.replace('\\', "/");
    if !is_safe_relative(&file) {
        return None;
    }
    let rel = if csv_dir.as_os_str().is_empty() {
        PathBuf::from(&file)
    } else {
        csv_dir.join(&file)
    };
    Some((name, rel))
}

fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains(':')
        && path.split('/').all(|seg| seg != "." && seg != "..")
}
