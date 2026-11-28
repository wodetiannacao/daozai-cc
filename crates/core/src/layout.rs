use crate::config::NotificationPosition;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Rect {
    pub fn right(self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(self) -> i32 {
        self.y + self.h
    }
    pub fn intersects(self, other: Self) -> bool {
        self.w > 0
            && self.h > 0
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}
pub fn px(dip: f32, dpi: u32) -> i32 {
    (dip * dpi.max(96) as f32 / 96.).round() as i32
}
/// 透明圆角/阴影不属于卡片命中区，供 Windows 命中和通知悬停使用同一规则。
pub fn rounded_contains(x: f32, y: f32, width: f32, height: f32, radius: f32) -> bool {
    if x < 0. || y < 0. || x >= width || y >= height {
        return false;
    }
    let radius = radius.min(width / 2.).min(height / 2.).max(0.);
    let nearest_x = x.clamp(radius, width - radius);
    let nearest_y = y.clamp(radius, height - radius);
    (x - nearest_x).powi(2) + (y - nearest_y).powi(2) <= radius.powi(2)
}
pub fn clamp_to_work(mut r: Rect, work: Rect) -> Rect {
    r.w = r.w.min(work.w).max(0);
    r.h = r.h.min(work.h).max(0);
    r.x = r.x.clamp(work.x, (work.right() - r.w).max(work.x));
    r.y = r.y.clamp(work.y, (work.bottom() - r.h).max(work.y));
    r
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TailLayout {
    pub rect: Rect,
    pub visible: usize,
    pub overflow: usize,
}
/// 保持完整命中区；优先岛外的顶部带，再考虑相邻上下行。只在岛占满可用屏幕时才允许叠放。
/// sibling 是已摆好的入口，音乐条不得盖住它。候选数固定，不随屏幕像素数增长。
fn outside(desired: Rect, island: Rect, work: Rect, sibling: Option<Rect>, gap: i32) -> Rect {
    let r = clamp_to_work(desired, work);
    if !r.intersects(island) && !sibling.is_some_and(|s| r.intersects(s)) {
        return r;
    }
    let (mut best, mut score) = (r, (true, true, i64::MAX, i64::MAX));
    let other = sibling.unwrap_or(island);
    for y in [
        r.y,
        island.y - r.h - gap,
        island.bottom() + gap,
        other.y - r.h - gap,
        other.bottom() + gap,
    ] {
        for x in [
            r.x,
            island.x - r.w - gap,
            island.right() + gap,
            other.x - r.w - gap,
            other.right() + gap,
            work.x,
            work.right() - r.w,
        ] {
            let spot = clamp_to_work(Rect { x, y, ..r }, work);
            let rank = (
                sibling.is_some_and(|s| spot.intersects(s)),
                spot.intersects(island),
                i64::from((spot.y - r.y).abs()),
                i64::from((spot.x - r.x).abs()),
            );
            if rank < score {
                best = spot;
                score = rank;
            }
        }
    }
    best
}
/// 先保留 30 DIP 圆点与必要的 +N；只减少图标，不移动岛或跨过屏幕边缘。
pub fn tail(
    island: Rect,
    work: Rect,
    dpi: u32,
    requested: usize,
    total: usize,
    offset: (i32, i32),
) -> Option<TailLayout> {
    let unit = |n| px(n, dpi);
    let desired_x = island.right() + unit(3.) + unit(offset.0 as f32);
    let minimum = unit(if total > 0 { 78. } else { 30. }).min(work.w);
    let x = desired_x.clamp(work.x, (work.right() - minimum).max(work.x));
    let h = unit(40.);
    let y = island.y + unit(15.) - h / 2 + unit(offset.1 as f32);
    if !island.intersects(work) || work.w < unit(30.) || work.h <= 0 {
        return None;
    }
    let y = y.clamp(work.y, (work.bottom() - h).max(work.y));
    let available = work.right() - x;
    let mut visible = requested.min(total);
    loop {
        let overflow = total.saturating_sub(visible);
        let width = unit(30.)
            + if total > 0 {
                unit(12.) + (visible + usize::from(overflow > 0)) as i32 * unit(36.)
            } else {
                0
            };
        if width <= available {
            return Some(TailLayout {
                rect: outside(Rect { x, y, w: width, h }, island, work, None, unit(3.)),
                visible,
                overflow,
            });
        }
        if visible == 0 {
            return Some(TailLayout {
                rect: outside(
                    Rect {
                        x,
                        y,
                        w: unit(30.),
                        h,
                    },
                    island,
                    work,
                    None,
                    unit(3.),
                ),
                visible: 0,
                overflow: 0,
            });
        }
        visible -= 1;
    }
}

pub fn notifications(
    work: Rect,
    island: Option<Rect>,
    panel: Option<Rect>,
    dpi: u32,
    position: NotificationPosition,
    count: usize,
) -> Vec<Rect> {
    let margin = px(16., dpi);
    let gap = px(8., dpi);
    let w = px(334., dpi).min((work.w - 2 * margin).max(1));
    let h = px(86., dpi);
    let center = position == NotificationPosition::BelowIsland && island.is_some();
    let x = if center {
        let i = island.unwrap();
        i.x + (i.w - w) / 2
    } else {
        work.right() - margin - w
    };
    let mut y = if center {
        island.unwrap().bottom() + gap
    } else {
        work.y + margin
    };
    if center && let Some(p) = panel {
        y = y.max(p.bottom() + gap);
    }
    let capacity = ((work.h - 2 * margin + gap) / (h + gap)).max(0) as usize;
    (0..count.min(capacity))
        .map(|index| {
            let top = if position == NotificationPosition::BottomRight {
                work.bottom() - margin - h - index as i32 * (h + gap)
            } else {
                y + index as i32 * (h + gap)
            };
            Rect { x, y: top, w, h }
        })
        .take_while(|r| r.y >= work.y && r.bottom() <= work.bottom())
        .map(|r| clamp_to_work(r, work))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shadow_and_transparent_corners_are_not_clickable_or_hovered() {
        assert!(!rounded_contains(-1., 20., 334., 86., 20.));
        assert!(!rounded_contains(0., 0., 334., 86., 20.));
        assert!(!rounded_contains(334., 40., 334., 86., 20.));
        assert!(rounded_contains(20., 0., 334., 86., 20.));
        assert!(rounded_contains(167., 43., 334., 86., 20.));
    }
    #[test]
    fn expanded_island_near_edge_keeps_entry_and_overflow() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let tail = tail(
            Rect {
                x: 400,
                y: 0,
                w: 1510,
                h: 300,
            },
            work,
            96,
            3,
            6,
            (0, 0),
        )
        .unwrap();
        assert_eq!(tail.overflow, 6);
        assert!(tail.rect.right() <= work.right());
        assert!(tail.rect.x >= work.x);
    }
    #[test]
    fn narrow_monitor_folds_icons_without_moving_island() {
        let work = Rect {
            x: -1920,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let island = Rect {
            x: -500,
            y: 0,
            w: 410,
            h: 42,
        };
        let r = tail(island, work, 96, 3, 8, (0, 0)).unwrap();
        assert!(r.rect.right() <= 0);
        assert!(r.visible < 3);
        assert_eq!(r.visible + r.overflow, 8);
        let edge = tail(
            Rect {
                x: -20,
                w: 20,
                ..island
            },
            work,
            96,
            3,
            8,
            (0, 0),
        )
        .unwrap();
        assert_eq!(edge.overflow, 8);
        assert!(edge.rect.right() <= work.right());
    }
    #[test]
    fn bottom_notifications_respect_work_area_and_dpi() {
        let work = Rect {
            x: 100,
            y: 0,
            w: 1920,
            h: 1000,
        };
        let cards = notifications(work, None, None, 144, NotificationPosition::BottomRight, 3);
        assert_eq!(cards[0].bottom(), 976);
        assert!(
            cards
                .iter()
                .all(|r| r.x >= work.x && r.right() <= work.right() && r.bottom() <= work.bottom())
        );
    }
    #[test]
    fn below_island_avoids_panel_and_missing_anchor_falls_back() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1560,
            h: 1040,
        };
        let island = Rect {
            x: 575,
            y: 0,
            w: 410,
            h: 42,
        };
        let panel = Rect {
            x: 700,
            y: 56,
            w: 372,
            h: 478,
        };
        assert!(
            notifications(
                work,
                Some(island),
                Some(panel),
                96,
                NotificationPosition::BelowIsland,
                1
            )[0]
            .y >= panel.bottom()
        );
        assert_eq!(
            notifications(work, None, None, 96, NotificationPosition::BelowIsland, 1),
            notifications(work, None, None, 96, NotificationPosition::TopRight, 1)
        );
    }
}

// 编号：1：新增
// 主要修改内容：实现 DIP 布局、空间不足折叠及三种通知排布。
// 修改目的：让多屏负坐标、缩放和任务栏工作区边界可在 Linux 验证。

// 编号：2：修改
// 主要修改内容：通知采用 MacDock 的 334×86 DIP 横幅尺寸，统一圆角卡片命中规则。
// 修改目的：统一卡片排布与实际绘制、点击区域，正文按完整行省略。
// 完成后简述：继续遵守工作区、DPI、堆叠和岛下避让规则。

// 编号：3：修改
// 主要修改内容：岛展开靠近屏幕边缘仍保留入口和溢出按钮，尾巴位置限于工作区。
// 修改目的：展开不再导致布局无空间就消失。
// 完成后简述：必要时折叠图标，可能贴在岛右缘内侧；不移动岛或任务栏。

/// 左侧音乐胶囊，MacDock 视觉适配，含三个常显按钮的 272×48 DIP；空间不足只缩短文字，不跨到屏幕其它边。
pub fn music(
    island: Rect,
    work: Rect,
    dpi: u32,
    offset: (i32, i32),
    tail: Option<Rect>,
) -> Option<Rect> {
    if !island.intersects(work) {
        return None;
    }
    let gap = px(3., dpi);
    let right = island.x - gap + px(offset.0 as f32, dpi);
    let minimum = px(156., dpi);
    if work.w < minimum {
        return None;
    }
    let w = (right - work.x).clamp(minimum, px(272., dpi)).min(work.w);
    let h = px(48., dpi);
    Some(outside(
        Rect {
            x: right - w,
            y: (island.y + px(15., dpi) - h / 2 + px(offset.1 as f32, dpi))
                .clamp(work.y, (work.bottom() - h).max(work.y)),
            w,
            h,
        },
        island,
        work,
        tail,
        gap,
    ))
}
#[cfg(test)]
mod follow_tests {
    use super::*;
    #[test]
    fn expanded_height_does_not_drop_tail_and_music_stays_adjacent() {
        let work = Rect {
            x: -1920,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let r = Rect {
            x: -1000,
            y: 10,
            w: 240,
            h: 30,
        };
        let a = tail(r, work, 144, 3, 5, (0, 0)).unwrap();
        let b = tail(Rect { h: 300, ..r }, work, 144, 3, 5, (0, 0)).unwrap();
        assert_eq!(a.rect.y, b.rect.y);
        assert_eq!(a.rect.x, r.right() + px(3., 144));
        let m = music(r, work, 144, (0, 0), Some(a.rect)).unwrap();
        assert_eq!(m.right(), r.x - px(3., 144));
        assert_eq!(m.w, px(272., 144));
        let at_edge = music(Rect { x: work.x + 5, ..r }, work, 144, (0, 0), None).unwrap();
        assert!(at_edge.x >= work.x + 5 + r.w);
        assert_eq!(at_edge.w, px(156., 144));
    }
}
// 编号：4：修改
// 主要修改内容：1A 顶部控制带对齐、左侧 212 DIP 音乐布局。
// 修改目的：展开只随右缘立即让位，不跟大面板中心向下移动。
// 完成后简述：不引入动画或高频定时器，边缘继续折叠。

/// 胶囊右侧三个28×32 DIP命中区；空间优先给控制按钮，不与封面/文字激活区重叠。
pub fn music_controls(width: f32) -> [(f32, f32, f32, f32); 3] {
    std::array::from_fn(|i| (width - 92. + i as f32 * 29., 8., 28., 32.))
}
#[cfg(test)]
mod music_control_tests {
    use super::*;
    #[test]
    fn direct_controls_fit_and_do_not_overlap_at_all_supported_widths() {
        for w in [156., 212., 272.] {
            let controls = music_controls(w);
            assert!(controls[0].0 >= 51.);
            for (x, y, cw, ch) in controls {
                assert!(x + cw <= w && y + ch <= 48. && cw >= 28.);
            }
            assert!(controls.windows(2).all(|p| p[0].0 + p[0].2 < p[1].0));
        }
    }
}
// 编号：5：修改
// 主要修改内容：272×48音乐胶囊，右侧三个常显大命中区，最小156DIP保证控制优先。
// 修改目的：无需悬停控台即可前后切歌/播放暂停，保持玻璃圆角与封面样式。
// 完成后简述：空间不足压缩文字；放不下最小控制布局时不跳到别处。

// 编号：6：修改；主要修改内容：左缘不足时最小内收保留三个按钮；修改目的：展开不隐藏音乐条；完成后简述：负坐标与混合 DPI 均按工作区计算。

#[cfg(test)]
mod tall_layout_tests {
    use super::*;
    #[test]
    fn tall_and_edge_aligned_controls_fit_without_covering_each_other_or_island() {
        for dpi in [96, 144, 192] {
            let work = Rect {
                x: -3000,
                y: -50,
                w: px(1500., dpi),
                h: px(900., dpi),
            };
            for x in [5, 350, 810] {
                let i = Rect {
                    x: work.x + px(x as f32, dpi),
                    y: work.y + px(35., dpi),
                    w: px(680., dpi),
                    h: px(700., dpi),
                };
                let t = tail(i, work, dpi, 3, 8, (0, 0)).unwrap().rect;
                let m = music(i, work, dpi, (0, 0), Some(t)).unwrap();
                for r in [t, m] {
                    assert_eq!(r, clamp_to_work(r, work));
                    assert!(!r.intersects(i));
                    assert_eq!(r.y + r.h / 2, i.y + px(15., dpi));
                }
                assert!(!m.intersects(t));
            }
        }
    }
    #[test]
    fn full_width_panel_uses_nearest_free_row_before_overlay() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1250,
            h: 900,
        };
        let i = Rect { h: 590, ..work };
        let t = tail(i, work, 96, 10, 12, (0, 0)).unwrap().rect;
        let m = music(i, work, 96, (0, 0), Some(t)).unwrap();
        assert!(!m.intersects(t));
        for r in [m, t] {
            assert_eq!(clamp_to_work(r, work), r);
            assert!(r.y >= i.bottom());
        }
    }
}
// 编号：7：修改；主要修改内容：顶部带避让岛体和另一侧控件，无侧向净空才换行；修改目的：避免高展开把控件夹进岛内；完成后简述：覆盖负坐标、多 DPI 及双边退路。

/// 同一组输入既用来预演摆位，也用来实际提交；隐藏的音乐条不占位。
#[derive(Clone, Copy)]
pub struct SideLayout {
    pub work: Rect,
    pub dpi: u32,
    pub offset: (i32, i32),
    pub count: usize,
    pub apps: usize,
    pub music: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Positions {
    pub tail: Option<TailLayout>,
    pub music: Option<Rect>,
    dpi: u32,
    // 负/正 X 是左右避让；其余为上/下或被迫重叠。高度变化可能改变避让方向。
    sides: [i8; 2],
}
impl SideLayout {
    pub fn project(self, body: Rect) -> Positions {
        let tail = tail(
            body,
            self.work,
            self.dpi,
            self.count,
            self.apps,
            self.offset,
        );
        let music = self
            .music
            .then(|| music(body, self.work, self.dpi, self.offset, tail.map(|t| t.rect)))
            .flatten();
        let side = |r: Rect| {
            if r.right() <= body.x {
                -1
            } else if r.x >= body.right() {
                1
            } else if r.bottom() <= body.y {
                -2
            } else if r.y >= body.bottom() {
                2
            } else {
                3
            }
        };
        Positions {
            tail,
            music,
            dpi: self.dpi,
            sides: [tail.map_or(0, |t| side(t.rect)), music.map_or(0, side)],
        }
    }
    pub fn fits_top(self, body: Rect) -> bool {
        let p = self.project(body);
        let inside = |r: Rect| r == clamp_to_work(r, self.work);
        p.sides[0] == 1
            && p.tail.is_some_and(|t| inside(t.rect))
            && (!self.music || p.sides[1] == -1 && p.music.is_some_and(inside))
    }
}
// 编号：8：新增；主要修改内容：共用双侧摆位投影和空间校验；修改目的：用实际矩形、方向和折叠数识别无效外形变化。

impl Rect {
    pub fn contains(self, r: Rect) -> bool {
        r.w > 0
            && r.h > 0
            && r.x >= self.x
            && r.y >= self.y
            && r.right() <= self.right()
            && r.bottom() <= self.bottom()
    }
    pub fn overlap_px2(self, other: Rect) -> i64 {
        i64::from((self.right().min(other.right()) - self.x.max(other.x)).max(0))
            * i64::from((self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0))
    }
}
impl Positions {
    pub fn sides_changed(self, other: Self) -> bool {
        self.sides != other.sides
            || self.tail.map(|t| (t.visible, t.overflow))
                != other.tail.map(|t| (t.visible, t.overflow))
    }
    pub fn rects(self) -> [Option<Rect>; 2] {
        [self.tail.map(|t| t.rect), self.music]
    }
    pub fn clear(self, body: Rect, env: SideLayout) -> bool {
        let [tail, music] = self.rects();
        tail.is_some()
            && music.is_some() == env.music
            && self
                .rects()
                .into_iter()
                .flatten()
                .all(|r| env.work.contains(r) && !r.intersects(body))
            && !tail.zip(music).is_some_and(|(a, b)| a.intersects(b))
    }
    // 比较已摆位输出，而不是上一帧。只容忍平移尾差，不吞掉尺寸、折叠或避让变化。
    pub fn within_deadband(self, next: Self, body: Rect, env: SideLayout) -> bool {
        self.dpi == next.dpi
            && self.sides == next.sides
            && self.clear(body, env)
            && self.tail.map(|t| (t.visible, t.overflow))
                == next.tail.map(|t| (t.visible, t.overflow))
            && self
                .rects()
                .into_iter()
                .zip(next.rects())
                .all(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => {
                        (a.w, a.h) == (b.w, b.h) && a.x.abs_diff(b.x) <= 2 && a.y.abs_diff(b.y) <= 2
                    }
                    (None, None) => true,
                    _ => false,
                })
    }
}
// 编号：9：修改；主要修改内容：投影检查双侧净空、工作区和物理像素尾差；修改目的：保持控件完整且避免 1px 往返。
