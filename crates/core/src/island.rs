use crate::layout::Rect;
/// 此门槛仅筛选可用于摆位的几何，不能单独证明窗口隐藏。
pub fn usable_size(rect: Rect, dpi: u32) -> bool {
    rect.w as i64 * 96 >= 16 * dpi.max(96) as i64 && rect.h as i64 * 96 >= 8 * dpi.max(96) as i64
}
#[cfg(test)]
fn visible_rect(rect: Rect, work: Rect, dpi: u32) -> bool {
    usable_size(rect, dpi) && rect.intersects(work)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expanded_and_collapsed_are_visible_without_settling_delay() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        for (w, h) in [(410, 40), (700, 280), (410, 40)] {
            assert!(visible_rect(Rect { x: 400, y: 0, w, h }, work, 96));
        }
        assert!(!visible_rect(
            Rect {
                x: -32000,
                y: -32000,
                w: 410,
                h: 40
            },
            work,
            96
        ));
        assert!(!visible_rect(
            Rect {
                x: 400,
                y: 0,
                w: 1,
                h: 1
            },
            work,
            96
        ));
        assert!(!visible_rect(
            Rect {
                x: 400,
                y: 0,
                w: 20,
                h: 10
            },
            work,
            192
        ));
        assert!(visible_rect(
            Rect {
                x: -10,
                y: 0,
                w: 410,
                h: 40
            },
            work,
            96
        ));
    }
}
// 编号：1：新增（历史：0.1.1 曾用展开门控）。
// 编号：2：修改
// 主要修改内容：按 0.1.3 决定删除展开/收回稳定门控，改为最小可见尺寸和工作区判定。
// 修改目的：展开不隐藏，也不等待 400ms；仅岛整体不可见时隐藏尾巴。
// 完成后简述：旧 compact_max_* 配置兼容保留但不再参与跟随。

/// 缺少几何不等于隐藏。仅持续的窗口级隐藏证据可以结束一次显示。
#[derive(Default)]
pub struct FollowVisibility {
    last: Option<Rect>,
    shown: bool,
    hide_at: Option<u64>,
}
impl FollowVisibility {
    /// 毫秒，单次截止复核；重复 HIDE 不会延后截止，任何非隐藏采样都撤销它。
    const HIDE_GRACE_MS: u64 = 250;
    pub fn resolve(&mut self, now: u64, hidden: bool, body: Option<Rect>) -> Option<Rect> {
        if !hidden {
            self.hide_at = None;
            self.last = body.or(self.last);
            self.shown = self.last.is_some();
        } else if self.shown {
            let deadline = self
                .hide_at
                .get_or_insert_with(|| now.saturating_add(Self::HIDE_GRACE_MS));
            if now >= *deadline {
                self.shown = false;
                self.hide_at = None;
            }
        }
        if self.shown { self.last } else { None }
    }
    pub fn hide_at_ms(&self) -> Option<u64> {
        self.hide_at
    }
}
#[cfg(test)]
mod visibility_tests {
    use super::*;
    const R: Rect = Rect {
        x: 220,
        y: 4,
        w: 250,
        h: 48,
    };
    #[test]
    fn visible_without_geometry_never_expires_or_arms_a_timer() {
        let mut s = FollowVisibility::default();
        assert_eq!(s.resolve(0, false, None), None);
        assert_eq!(s.resolve(1, false, Some(R)), Some(R));
        for ms in [16, 220, 250, 5000, 30000, 86400000] {
            assert_eq!(s.resolve(ms, false, None), Some(R));
            assert_eq!(s.hide_at_ms(), None);
        }
    }
    #[test]
    fn expanding_moving_and_transient_cloak_never_toggle_visibility() {
        let mut s = FollowVisibility::default();
        for i in 0..180 {
            let now = i as u64 * 300;
            let r = Rect {
                x: R.x - i,
                w: R.w + i,
                ..R
            };
            assert_eq!(s.resolve(now, false, Some(r)), Some(r));
            assert_eq!(s.resolve(now + 1, true, None), Some(r));
            assert_eq!(s.resolve(now + 240, false, None), Some(r));
            assert_eq!(s.hide_at_ms(), None);
        }
    }
    #[test]
    fn same_window_show_before_geometry_recovers_uses_its_last_anchor() {
        let mut s = FollowVisibility::default();
        s.resolve(0, false, Some(R));
        s.resolve(10, true, None);
        assert_eq!(s.resolve(260, true, None), None);
        assert_eq!(s.resolve(9000, false, None), Some(R));
        assert_eq!(s.hide_at_ms(), None);
    }
    #[test]
    fn stable_hide_is_confirmed_once_then_show_is_immediate() {
        let mut s = FollowVisibility::default();
        s.resolve(0, false, Some(R));
        for ms in [10, 60, 259] {
            assert_eq!(s.resolve(ms, true, Some(R)), Some(R));
            assert_eq!(s.hide_at_ms(), Some(260));
        }
        assert_eq!(s.resolve(260, true, None), None);
        assert_eq!(s.resolve(300, true, Some(R)), None);
        assert_eq!(s.hide_at_ms(), None);
        assert_eq!(s.resolve(301, false, Some(R)), Some(R));
    }
}
// 编号：3：修改
// 主要修改内容：区分真实隐藏和220ms以内空区域/微小尺寸等过渡帧，保留有效几何。
// 修改目的：动画过渡不销毁附属画布，真正HIDE/CLOAK仍立即隐藏。
// 完成后简述：平台仅不确定期/运动期短时采样；纯逻辑覆盖展开和收回序列。

/// 已确认的区域留白按DIP缓存。动画临时移除region时沿用留白，而非突然切成整个透明HWND。
#[derive(Default)]
pub struct RegionBounds {
    margins: Option<[f32; 4]>,
}
impl RegionBounds {
    /// 只在窗口级证据允许摆位时调用。region 不可用时保持已知 DIP 留白或使用 HWND；
    /// 所有来源过小则返回 None，由可见性状态机保留上一次位置（含原显示器）。
    pub fn anchor(
        &mut self,
        actual: Option<Rect>,
        region: Option<Rect>,
        dpi: u32,
        insets: [u32; 4],
        work: Rect,
    ) -> Option<Rect> {
        let raw = actual.filter(|r| usable_size(*r, dpi))?;
        let mut r = self
            .body(raw, region.filter(|r| usable_size(*r, dpi)), dpi)
            .filter(|r| usable_size(*r, dpi))
            .unwrap_or(raw);
        let [left, top, right, bottom] = insets.map(|v| crate::layout::px(v as f32, dpi));
        r.x += left;
        r.y += top;
        r.w -= left + right;
        r.h -= top + bottom;
        usable_size(r, dpi).then(|| {
            if r.intersects(work) {
                r
            } else {
                crate::layout::clamp_to_work(r, work)
            }
        })
    }
    pub fn body(&mut self, actual: Rect, region: Option<Rect>, dpi: u32) -> Option<Rect> {
        let scale = dpi.max(96) as f32 / 96.;
        if let Some(r) = region.filter(|r| {
            r.w > 0
                && r.h > 0
                && r.x >= actual.x
                && r.y >= actual.y
                && r.right() <= actual.right()
                && r.bottom() <= actual.bottom()
        }) {
            self.margins = Some([
                (r.x - actual.x) as f32 / scale,
                (r.y - actual.y) as f32 / scale,
                (actual.right() - r.right()) as f32 / scale,
                (actual.bottom() - r.bottom()) as f32 / scale,
            ]);
            return Some(r);
        }
        let margin = self
            .margins
            .unwrap_or([0.; 4])
            .map(|m| (m * scale).round() as i32);
        let r = Rect {
            x: actual.x + margin[0],
            y: actual.y + margin[1],
            w: actual.w - margin[0] - margin[2],
            h: actual.h - margin[1] - margin[3],
        };
        (r.w > 0 && r.h > 0).then_some(r)
    }
}
#[cfg(test)]
mod region_tests {
    use super::*;
    #[test]
    fn visible_layered_window_needs_neither_valid_region_nor_compositor_metadata() {
        let mut bounds = RegionBounds::default();
        let mut state = FollowVisibility::default();
        let screen = Rect {
            x: -1920,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let raw = Rect {
            x: -600,
            y: 6,
            w: 280,
            h: 48,
        };
        let valid = bounds.anchor(Some(raw), None, 96, [0; 4], screen);
        assert_eq!(valid, Some(raw));
        assert_eq!(state.resolve(0, false, valid), valid);
        let tiny = Rect { w: 1, h: 1, ..raw };
        for (ms, actual, region) in [
            (50, Some(tiny), Some(tiny)),
            (6000, None, None),
            (30000, Some(raw), Some(tiny)),
        ] {
            let body = bounds.anchor(actual, region, 96, [0; 4], screen);
            assert_eq!(state.resolve(ms, false, body), valid);
            assert_eq!(state.hide_at_ms(), None);
        }
    }
    #[test]
    fn temporary_region_removal_keeps_visible_margins_while_width_follows_immediately() {
        let mut bounds = RegionBounds::default();
        let raw = Rect {
            x: 300,
            y: 0,
            w: 240,
            h: 70,
        };
        let body = Rect {
            x: 310,
            y: 5,
            w: 220,
            h: 60,
        };
        assert_eq!(bounds.body(raw, Some(body), 96), Some(body));
        let expanded = Rect {
            x: 200,
            w: 600,
            h: 280,
            ..raw
        };
        assert_eq!(
            bounds.body(expanded, None, 96),
            Some(Rect {
                x: 210,
                y: 5,
                w: 580,
                h: 270
            })
        );
        assert_eq!(
            bounds.body(
                Rect {
                    x: 400,
                    y: 0,
                    w: 900,
                    h: 420
                },
                None,
                144
            ),
            Some(Rect {
                x: 415,
                y: 8,
                w: 870,
                h: 404
            })
        );
    }
}
// 编号：4：修改
// 主要修改内容：区域边界暂失时缓存DIP留白并随实际矩形立即移动/缩放。
// 修改目的：避免region与整个透明HWND边界切换造成横跳。
// 完成后简述：更换目标重置缓存；没有区域历史时仍以实际HWND为基准。

// 编号：5：修改
// 主要修改内容：按持续隐藏证据而非几何缺失计时，新增静止、运动抖动和隐藏恢复测试。
// 修改目的：不让可见的合成窗口因空帧反复释放附属窗口。
// 完成后简述：显示立即、隐藏复核一次、没有运动帧定时器。
