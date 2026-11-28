use crate::layout::Rect;
/// 展开仍跟随；只剔除已经不可见/缩至退场尺寸/离开工作区的矩形。
pub fn visible_rect(rect: Rect, work: Rect, dpi: u32) -> bool {
    rect.w as i64 * 96 >= 16 * dpi.max(96) as i64
        && rect.h as i64 * 96 >= 8 * dpi.max(96) as i64
        && rect.intersects(work)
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

/// 可查询的 HIDE/CLOAK/最小化立即隐藏；空区域/alpha/微小矩形只是不确定帧。
/// 静止后最多保留有效几何220ms；实际几何持续变化可续期，避免动画每帧销毁交换链。
#[derive(Default)]
pub struct FollowVisibility {
    last: Option<Rect>,
    uncertain_since: Option<u64>,
}
impl FollowVisibility {
    /// 实际几何仍变化时延长暂态保护；仅事件触发的短时采样调用，静止不续期。
    pub fn motion(&mut self, now_ms: u64) {
        if self.last.is_some() && self.uncertain_since.is_some() {
            self.uncertain_since = Some(now_ms);
        }
    }
    pub fn resolve(&mut self, now_ms: u64, hard_hidden: bool, body: Option<Rect>) -> Option<Rect> {
        if hard_hidden {
            self.last = None;
            self.uncertain_since = None;
            return None;
        }
        if let Some(body) = body {
            self.last = Some(body);
            self.uncertain_since = None;
            return Some(body);
        }
        let since = *self.uncertain_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) < 220 {
            self.last
        } else {
            self.last = None;
            None
        }
    }
    pub fn retry_ms(&self, now_ms: u64) -> Option<u64> {
        self.uncertain_since
            .filter(|_| self.last.is_some())
            .map(|since| 220u64.saturating_sub(now_ms.saturating_sub(since)))
    }
}
#[cfg(test)]
mod animation_tests {
    use super::*;
    #[test]
    fn continuous_expansion_and_temporary_invalid_frames_keep_resources_visible() {
        let mut state = FollowVisibility::default();
        for (ms, width) in [(0, 200), (16, 240), (32, 300), (64, 500), (120, 200)] {
            let rect = Rect {
                x: 400,
                y: 0,
                w: width,
                h: 48,
            };
            assert_eq!(state.resolve(ms, false, Some(rect)), Some(rect));
            assert_eq!(state.resolve(ms + 1, false, None), Some(rect));
        }
        assert!(state.resolve(200, false, None).is_some());
        assert_eq!(state.retry_ms(200), Some(141));
        assert_eq!(state.resolve(341, false, None), None);
    }
    #[test]
    fn invalid_region_during_long_motion_keeps_last_body_until_motion_stops() {
        let mut state = FollowVisibility::default();
        let rect = Rect {
            x: 400,
            y: 0,
            w: 200,
            h: 40,
        };
        state.resolve(0, false, Some(rect));
        for ms in (16..1000).step_by(16) {
            state.motion(ms);
            assert_eq!(state.resolve(ms, false, None), Some(rect));
        }
        assert_eq!(state.resolve(1220, false, None), None);
        assert_eq!(state.retry_ms(1220), None);
    }
    #[test]
    fn true_hide_is_immediate_and_show_does_not_wait() {
        let mut state = FollowVisibility::default();
        let rect = Rect {
            x: 400,
            y: 0,
            w: 200,
            h: 40,
        };
        state.resolve(0, false, Some(rect));
        assert_eq!(state.resolve(1, true, Some(rect)), None);
        assert_eq!(state.resolve(2, false, Some(rect)), Some(rect));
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
