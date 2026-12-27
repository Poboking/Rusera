//! 定向单测：字体目录选择（`pick_font_dir`）与游戏根资源路径根化
//! （`GameResourceKind::{root,resolve}`）。
//!
//! 锚：真实游戏根 eraTW 4.981 的字体目录是单数 `font/`（重组时确认的目录清单：
//! `font/ resources/ sound/ CSV/ ...`）；旧 bin 的 `pick_font_dir` 只试
//! `assets/fonts` 与复数 `fonts`，装真实游戏根时字体目录选不中而回落到随包字体。
//! 资源根 `resources/` `font/` `sound/` 为只读路径根，`resolve` 对 `..` / 绝对路径
//! / 空相对路径一律拒收（返回 `None`），不做任何写盘。

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_desktop::fonts::{default_font_dir, pick_font_dir, GameResourceKind};

fn fresh_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "rusera-w12-display2-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

#[test]
fn pick_font_dir_prefers_singular_game_font_dir_then_fallbacks() {
    let game = fresh_temp_dir("game");
    let font = game.join("font");
    let assets_fonts = game.join("assets").join("fonts");
    let plural_fonts = game.join("fonts");

    // 三者都在：真实游戏根的单数 font/ 优先于旧回退。
    fs::create_dir_all(&font).unwrap();
    fs::create_dir_all(&assets_fonts).unwrap();
    fs::create_dir_all(&plural_fonts).unwrap();
    assert_eq!(pick_font_dir(None, Some(&game)), Some(font.clone()));

    // 去掉 font/：退到 assets/fonts。
    fs::remove_dir_all(&font).unwrap();
    assert_eq!(pick_font_dir(None, Some(&game)), Some(assets_fonts.clone()));

    // 再去掉 assets/fonts：退到复数 fonts。
    fs::remove_dir_all(&assets_fonts).unwrap();
    assert_eq!(pick_font_dir(None, Some(&game)), Some(plural_fonts.clone()));

    // 全部候选都没有：退回随包默认目录（与 default_font_dir 同源）。
    fs::remove_dir_all(&plural_fonts).unwrap();
    assert_eq!(pick_font_dir(None, Some(&game)), default_font_dir());

    let _ = fs::remove_dir_all(&game);
}

#[test]
fn pick_font_dir_assets_flag_overrides_game_dir() {
    let game = fresh_temp_dir("game-assets");
    fs::create_dir_all(game.join("font")).unwrap();
    let explicit = game.join("my-assets");
    // --assets 原样返回（不要求存在），不再探测 game_dir。
    assert_eq!(
        pick_font_dir(Some(&explicit), Some(&game)),
        Some(explicit.clone())
    );
    let _ = fs::remove_dir_all(&game);
}

#[test]
fn resource_kinds_have_fixed_readonly_roots() {
    let game = Path::new("/tmp/rusera-game");
    assert_eq!(
        GameResourceKind::Resources.root(game),
        game.join("resources")
    );
    assert_eq!(GameResourceKind::Font.root(game), game.join("font"));
    assert_eq!(GameResourceKind::Sound.root(game), game.join("sound"));
    assert_eq!(GameResourceKind::Resources.dir_name(), "resources");
    assert_eq!(GameResourceKind::Font.dir_name(), "font");
    assert_eq!(GameResourceKind::Sound.dir_name(), "sound");
}

#[test]
fn resource_resolve_accepts_in_root_paths_and_rejects_escapes() {
    let game = fresh_temp_dir("resolve");
    let kind = GameResourceKind::Resources;

    // 正常相对路径：拼到 <game>/resources/...，接受 `.` 前缀与子目录。
    let ok = kind.resolve(&game, Path::new("title/cg.png")).unwrap();
    assert_eq!(ok, kind.root(&game).join("title").join("cg.png"));
    let ok2 = kind.resolve(&game, Path::new("./bg/a.webp")).unwrap();
    assert_eq!(ok2, kind.root(&game).join("bg").join("a.webp"));

    // 越界拒收：父目录分量、绝对路径、盘符前缀、空/纯点路径。
    assert_eq!(kind.resolve(&game, Path::new("../secret.png")), None);
    assert_eq!(kind.resolve(&game, Path::new("a/../../secret.png")), None);
    assert_eq!(kind.resolve(&game, Path::new("")), None);
    assert_eq!(kind.resolve(&game, Path::new(".")), None);
    assert_eq!(kind.resolve(&game, Path::new("/etc/passwd")), None);
    #[cfg(windows)]
    {
        assert_eq!(kind.resolve(&game, Path::new(r"C:\Windows\win.ini")), None);
        assert_eq!(kind.resolve(&game, Path::new(r"..\secret.png")), None);
        assert_eq!(kind.resolve(&game, Path::new(r"font\..\..\x")), None);
    }

    // 字体/音频同口径：越界同样拒收。
    assert_eq!(
        GameResourceKind::Font.resolve(&game, Path::new("../a.ttf")),
        None
    );
    assert_eq!(
        GameResourceKind::Sound.resolve(&game, Path::new("bgm/title.ogg")),
        Some(game.join("sound").join("bgm").join("title.ogg"))
    );

    let _ = fs::remove_dir_all(&game);
}
