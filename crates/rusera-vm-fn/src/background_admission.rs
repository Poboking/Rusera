//! `SETBGIMAGE` 背景层准入判定（源 `core/fn/BackgroundAdmission.kt:48-67`）。
//!
//! 对应原版 `EmueraConsole.AddBackgroundImage`（`EmueraConsole.cs:897-907`）外的条件
//! `if (AppContents.GetSprite(name) is SpriteF spr)`（`EmueraConsole.cs:899`）。
//! 纯函数：只读入参字段，无 IO/随机/静态可变状态。
//!
//! 宿主装配时把 `SpritePool.Sprite` 的登记字段与 buffer 尺寸映射成 [`BackgroundSpriteView`]
//! （字典查找本身是 app 侧装配细节：调用方先 `aux.peek` 到 SpritePool 再 `find(name)`）。

/// 准入判定所需的 sprite 字段投影（Kotlin `SpritePool.Sprite` + `buffer`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackgroundSpriteView {
    /// 基图已创建（SpriteG 释放后转 false；SpriteF 恒 true，由末道整幅判定兜底）。
    pub is_created: bool,
    /// 动画 sprite（帧表不进背景层）。
    pub is_anime: bool,
    pub src_x: i64,
    pub src_y: i64,
    pub src_w: i64,
    pub src_h: i64,
    /// buffer 宽高；宿主在 buffer 缺失时传 0。
    pub buffer_width: i64,
    pub buffer_height: i64,
}

/// 五态判定（`BackgroundAdmission.kt:62-66`，短路顺序与原 lambda 一致：先 isCreated 后 isAnime）。
///
/// - `None`（字典未命中）→ false；
/// - 未创建 → false；
/// - 动画 → false；
/// - src 矩形不覆盖整幅 buffer → false；
/// - 整幅 src（`srcX==0 && srcY==0 && srcW==buffer.width && srcH==buffer.height`）→ true。
///
/// 与 Kotlin 的唯一实现差异：显式要求 buffer 宽高 > 0（Kotlin 靠登记 `srcW>0` 与
/// `srcW==g.width` 间接挡住 0x0 父图；这里把同一结论写显式，宿主传 0 时语义不变）。
pub fn admissible(sprite: Option<&BackgroundSpriteView>) -> bool {
    let Some(s) = sprite else { return false };
    s.is_created
        && !s.is_anime
        && s.buffer_width > 0
        && s.buffer_height > 0
        && s.src_x == 0
        && s.src_y == 0
        && s.src_w == s.buffer_width
        && s.src_h == s.buffer_height
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> BackgroundSpriteView {
        BackgroundSpriteView {
            is_created: true,
            is_anime: false,
            src_x: 0,
            src_y: 0,
            src_w: 100,
            src_h: 80,
            buffer_width: 100,
            buffer_height: 80,
        }
    }

    #[test]
    fn five_states() {
        assert!(!admissible(None));
        let mut s = full();
        s.is_created = false;
        assert!(!admissible(Some(&s)));
        let mut s = full();
        s.is_anime = true;
        assert!(!admissible(Some(&s)));
        let mut s = full();
        s.src_w = 50;
        assert!(!admissible(Some(&s)));
        assert!(admissible(Some(&full())));
    }
}
