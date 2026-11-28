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
                rect: Rect {
                    x,
                    y: y.clamp(work.y, (work.bottom() - h).max(work.y)),
                    w: width,
                    h,
                },
                visible,
                overflow,
            });
        }
        if visible == 0 {
            return Some(TailLayout {
                rect: Rect {
                    x,
                    y,
                    w: unit(30.),
                    h,
                },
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
pub fn music(island: Rect, work: Rect, dpi: u32, offset: (i32, i32)) -> Option<Rect> {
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
    Some(Rect {
        x: (right - w).clamp(work.x, work.right() - w),
        y: (island.y + px(15., dpi) - h / 2 + px(offset.1 as f32, dpi))
            .clamp(work.y, (work.bottom() - h).max(work.y)),
        w,
        h,
    })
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
        let m = music(r, work, 144, (0, 0)).unwrap();
        assert_eq!(m.right(), r.x - px(3., 144));
        assert_eq!(m.w, px(272., 144));
        let at_edge = music(Rect { x: work.x + 5, ..r }, work, 144, (0, 0)).unwrap();
        assert_eq!((at_edge.x, at_edge.w), (work.x, px(156., 144)));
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
