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
    const HIDE_GRACE_MS: u64 = 90;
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
            assert_eq!(s.resolve(now + 60, false, None), Some(r));
            assert_eq!(s.hide_at_ms(), None);
        }
    }
    #[test]
    fn same_window_show_before_geometry_recovers_uses_its_last_anchor() {
        let mut s = FollowVisibility::default();
        s.resolve(0, false, Some(R));
        s.resolve(10, true, None);
        assert_eq!(s.resolve(100, true, None), None);
        assert_eq!(s.resolve(9000, false, None), Some(R));
        assert_eq!(s.hide_at_ms(), None);
    }
    #[test]
    fn stable_hide_is_confirmed_once_then_show_is_immediate() {
        let mut s = FollowVisibility::default();
        s.resolve(0, false, Some(R));
        for ms in [10, 60, 99] {
            assert_eq!(s.resolve(ms, true, Some(R)), Some(R));
            assert_eq!(s.hide_at_ms(), Some(100));
        }
        assert_eq!(s.resolve(100, true, None), None);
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

/// 上游在兼容路径将输入窗 alpha 设为 1，像素由另一个 HWND 显示。
/// NULLREGION 是已成功读取的空区；GetWindowRgn 的 ERROR/无自定义区不能算空区。
pub fn render_hidden(
    empty_region: bool,
    zero_size: bool,
    alpha: Option<u8>,
    display: Option<bool>,
) -> Option<&'static str> {
    if display == Some(true) {
        None
    } else if empty_region {
        Some("empty-region")
    } else if zero_size {
        Some("zero-size")
    } else if alpha == Some(0) {
        Some("alpha-zero")
    } else if alpha == Some(1) && display == Some(false) {
        Some("layer-hidden")
    } else {
        None
    }
}

/// 可见区与 HWND 同尺寸、同位移才是纯拖动。仅 region 位移也可能是旧画布交接。
pub fn translated_together(
    old_frame: Rect,
    new_frame: Rect,
    old_body: Rect,
    new_body: Rect,
) -> bool {
    let delta = |a: Rect, b: Rect| {
        (
            i64::from(b.x) - i64::from(a.x),
            i64::from(b.y) - i64::from(a.y),
        )
    };
    (old_frame.w, old_frame.h) == (new_frame.w, new_frame.h)
        && (old_body.w, old_body.h) == (new_body.w, new_body.h)
        && delta(old_frame, new_frame) == delta(old_body, new_body)
}
/// 上游增长时先换为预留画布，紧框在其自己的 160ms 稳定期后才可能到达。
/// 首显/跨屏及拖动直接跟随；外形变化只在最后一个候选稳定后提交一次。
#[derive(Default)]
pub struct ShapeSettle<T = Rect> {
    pending: Option<(T, u64)>,
}
impl<T: Copy + Eq> ShapeSettle<T> {
    pub const QUIET_MS: u64 = 210;
    pub fn deadline(&self) -> Option<u64> {
        self.pending.map(|(_, d)| d)
    }
    pub fn observe(
        &mut self,
        now: u64,
        current: Option<T>,
        sample: Option<T>,
        immediate: bool,
    ) -> Option<T> {
        let (Some(old), Some(next)) = (current, sample) else {
            self.pending = None;
            return sample;
        };
        if immediate || old == next {
            self.pending = None;
            return Some(next);
        }
        match self.pending {
            Some((candidate, at)) if candidate == next && now >= at => {
                self.pending = None;
                Some(next)
            }
            Some((candidate, _)) if candidate == next => Some(old),
            _ => {
                self.pending = Some((next, now.saturating_add(Self::QUIET_MS)));
                Some(old)
            }
        }
    }
}
#[cfg(test)]
mod handoff_tests {
    use super::*;
    #[test]
    fn empty_region_and_hidden_layer_confirm_but_bridge_and_transient_frames_do_not_flash() {
        let r = Rect {
            x: 100,
            y: 10,
            w: 500,
            h: 650,
        };
        let mut v = FollowVisibility::default();
        assert_eq!(render_hidden(false, false, Some(1), None), None);
        assert_eq!(render_hidden(true, false, Some(1), Some(true)), None);
        for (i, reason) in [
            render_hidden(true, false, None, None),
            render_hidden(false, false, Some(1), Some(false)),
            render_hidden(false, false, Some(0), None),
            render_hidden(false, true, None, None),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(reason.is_some());
            let t = i as u64 * 1000;
            assert_eq!(v.resolve(t, false, Some(r)), Some(r));
            assert_eq!(v.resolve(t + 1, true, None), Some(r));
            assert_eq!(v.resolve(t + 65, false, Some(r)), Some(r));
            assert_eq!(v.hide_at_ms(), None);
            assert_eq!(v.resolve(t + 100, true, None), Some(r));
            assert_eq!(v.resolve(t + 190, true, None), None);
            assert_eq!(v.resolve(t + 191, false, Some(r)), Some(r));
        }
    }
    #[test]
    fn same_size_region_shift_inside_a_resizing_frame_is_not_a_drag() {
        let r = Rect {
            x: 300,
            y: 0,
            w: 220,
            h: 45,
        };
        let shifted = Rect { x: 235, ..r };
        let wider = Rect {
            x: 235,
            w: 650,
            ..r
        };
        assert!(!translated_together(r, wider, r, shifted));
        assert!(!translated_together(r, r, r, shifted));
        let mut s = ShapeSettle::default();
        assert_eq!(s.observe(0, Some(r), Some(shifted), false), Some(r));
        assert_eq!(s.observe(80, Some(r), Some(r), false), Some(r));
        assert!(s.deadline().is_none());
    }
    #[test]
    fn expansion_and_contraction_publish_one_final_shape_including_late_crop() {
        let small = Rect {
            x: 400,
            y: 8,
            w: 200,
            h: 40,
        };
        let large = Rect {
            x: 180,
            y: 8,
            w: 640,
            h: 600,
        };
        let reserve = Rect {
            x: 10,
            y: 8,
            w: 980,
            h: 720,
        };
        for (from, to) in [(small, large), (large, small)] {
            let mut s = ShapeSettle::default();
            for (ms, r) in [
                (0, reserve),
                (110, Rect { w: 930, ..reserve }),
                (270, to),
                (310, to),
                (479, to),
            ] {
                assert_eq!(s.observe(ms, Some(from), Some(r), false), Some(from));
            }
            assert_eq!(s.observe(480, Some(from), Some(to), false), Some(to));
            assert_eq!(s.deadline(), None);
            let drag = Rect { x: to.x + 70, ..to };
            assert_eq!(
                s.observe(
                    481,
                    Some(to),
                    Some(drag),
                    translated_together(to, drag, to, drag)
                ),
                Some(drag)
            );
        }
    }
}
// 编号：6：修改；主要修改内容：区分透明输入窗、真实显示层和持续空区；独立合并外形交接；修改目的：真隐藏快速收起，展开不闪、不把预留画布当终点；完成后简述：90ms 隐藏复核与 210ms 几何截止分离。

use crate::layout::{Positions, SideLayout, px};

/// 外框被用于识别预留画布，region 缺失时仍允许原有保守摆位，但不认领终点。
#[derive(Clone, Copy)]
pub struct Geometry {
    pub body: Rect,
    pub frame: Option<Rect>,
    pub region: Option<Rect>,
}
impl Geometry {
    // 上游横向画布最少约 960×402 DIP（宽常驻条还会增长），不是可见面板尺寸。
    // 上游的岛尺寸为 80–140%，步进 5%。同时核对高度和宽高关系；只校准岛，不缩放控件。
    pub fn canvas_scale(frame: Rect, dpi: u32) -> Option<f64> {
        let os = dpi.max(96) as f64 / 96.;
        let steps = (f64::from(frame.h) / (402. * os) * 20.).round();
        let scale = os * steps / 20.;
        ((16. ..=28.).contains(&steps)
            && (f64::from(frame.h) - 402. * scale).abs() <= 3. * scale
            && f64::from(frame.w) >= 900. * scale)
            .then_some(scale)
    }
    fn reserved_frame(frame: Rect, dpi: u32) -> bool {
        Self::canvas_scale(frame, dpi).is_some()
    }
    fn evidenced(self, dpi: u32) -> bool {
        self.frame
            .zip(self.region)
            .is_some_and(|(f, r)| usable_size(r, dpi) && f.contains(r) && r.contains(self.body))
    }
    pub fn whole_canvas(self, dpi: u32) -> bool {
        self.frame.is_some_and(|f| {
            Self::reserved_frame(f, dpi)
                && (!self.evidenced(dpi)
                    || self
                        .region
                        .is_none_or(|r| r.w >= f.w - px(4., dpi) && r.h >= f.h - px(4., dpi)))
        })
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AnchorKey {
    pub hwnd: isize,
    pub pid: u32,
    pub monitor: isize,
    pub dpi: u32,
    pub work: Rect,
    pub insets: [u32; 4],
    pub offset: (i32, i32),
}
// 以顶部中心为锚，保存 1/64 DIP，避免 125% 等缩放下跨次开合累计像素误差。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Profile {
    width: i32,
    height: i32,
    top: i32,
}
impl Profile {
    fn of(r: Rect, env: SideLayout) -> Self {
        let dip = |v: i32| (v as f64 * 6144. / env.dpi as f64).round() as i32;
        Self {
            width: dip(r.w),
            height: dip(r.h),
            top: dip(r.y - env.work.y),
        }
    }
    fn at(self, anchor: Rect, env: SideLayout, shift_dip: f64) -> Rect {
        let to_px = |v: i32| (v as f64 * env.dpi as f64 / 6144.).round() as i32;
        let w = to_px(self.width);
        Rect {
            x: (2 * anchor.x + anchor.w + (shift_dip * env.dpi as f64 / 48.).round() as i32 - w)
                .div_euclid(2),
            y: env.work.y + to_px(self.top),
            w,
            h: to_px(self.height),
        }
    }
    fn near(self, other: Self) -> bool {
        self.width.abs_diff(other.width) <= 128
            && self.height.abs_diff(other.height) <= 128
            && self.top.abs_diff(other.top) <= 128
    }
    // 只加速普通顶部短条 / 常规展开面板。侧停靠、通知、极简及特别高的面板走完整避让。
    fn phase(self, island_zoom: f64) -> Option<usize> {
        if !(-8 * 64..=32 * 64).contains(&self.top) {
            return None;
        }
        let logical = |v| (f64::from(v) / (64. * island_zoom)).floor() as i32;
        match (logical(self.width), logical(self.height)) {
            (64..=400, 12..=64) => Some(0),
            (396..=524, 76..=348) => Some(1),
            _ => None,
        }
    }
}
#[derive(Clone, Copy)]
struct Endpoint {
    end: Profile,
    // 经收框验证的早期 region，以及从它的中心到真正终点中心的水平 DIP 偏移。
    early: Option<(Profile, f64)>,
}
#[derive(Default)]
pub struct SideFollow {
    key: Option<AnchorKey>,
    settle: ShapeSettle<Positions>,
    ends: [Option<Endpoint>; 2],
    early: Option<Rect>,
    fast_hold: Option<Profile>,
    training: Option<(Profile, u64)>,
    stable_frame: Option<Rect>,
    crop_guard: Option<(Positions, u64)>,
    candidate: Option<(Profile, u64)>,
    probe: Option<(u64, u8)>,
    conservative_read: Option<u64>,
    last_event: Option<u64>,
    last_output: Option<Positions>,
}
#[derive(Clone, Copy)]
pub struct Decision {
    pub body: Rect,
    pub source: &'static str,
    pub cache: bool,
    pub cache_reason: &'static str,
    pub trusted: bool,
}
impl SideFollow {
    /// 用相对已摆位的宽度方向分组；整数像素的边缘尾差不另算一次开合。
    pub fn direction(old: Rect, next: Rect) -> i32 {
        if old.w.abs_diff(next.w) > 4 {
            (next.w - old.w).signum()
        } else if old.h.abs_diff(next.h) > 4 {
            (next.h - old.h).signum()
        } else {
            0
        }
    }
    pub fn placed(&mut self, actual: Option<Positions>) {
        self.last_output = actual;
    }
    pub fn context(&mut self, key: AnchorKey) {
        if self.key != Some(key) {
            *self = Self {
                key: Some(key),
                ..Default::default()
            };
        }
    }
    pub fn deadline(&self) -> Option<u64> {
        self.settle
            .deadline()
            .into_iter()
            .chain(self.conservative_read)
            .chain(self.crop_guard.map(|(_, t)| t))
            .chain(self.probe.map(|(t, i)| t + if i == 0 { 20 } else { 45 }))
            .min()
    }
    pub fn settling(&self) -> bool {
        self.settle.deadline().is_some() || self.crop_guard.is_some() || self.candidate.is_some()
    }
    pub fn interrupt(&mut self) {
        self.conservative_read = None;
        self.crop_guard = None;
        self.probe = None;
        self.last_event = None;
        self.settle = Default::default();
        self.early = None;
        self.candidate = None;
        self.fast_hold = None;
        self.training = None;
    }
    pub fn missing(&mut self, now: u64, event: bool) {
        self.crop_guard = None;
        self.settle = Default::default();
        self.candidate = None;
        self.probes(now, event);
    }
    fn probes(&mut self, now: u64, start: bool) {
        if self.conservative_read.is_some_and(|at| now >= at) {
            self.conservative_read = None;
        }
        // 以相邻 WinEvent 的间隔划分事件簇，而非定期重置配额；连续事件不会再开两次尾读。
        let fresh = start
            && self
                .last_event
                .is_none_or(|at| now.saturating_sub(at) >= ShapeSettle::<Positions>::QUIET_MS);
        if start {
            self.last_event = Some(now);
        }
        if let Some((at, i)) = self.probe {
            if now >= at + 45 {
                self.probe = None;
                // 两次快读只见旧区域时回到原保守截止。这里只约一次，避免直接掉到 5 秒维护。
                let quiet = at + ShapeSettle::<Positions>::QUIET_MS;
                if now < quiet && !self.settling() {
                    self.conservative_read = Some(quiet);
                }
            } else if i == 0 && now >= at + 20 {
                self.probe = Some((at, 1));
            }
        } else if fresh && !self.settling() {
            self.probe = Some((now, 0));
        }
    }
    pub fn observe(
        &mut self,
        now: u64,
        old: Option<Rect>,
        g: Geometry,
        env: SideLayout,
        immediate: bool,
        event: bool,
    ) -> Decision {
        let next = g.body;
        let zoom = g
            .frame
            .and_then(|f| Geometry::canvas_scale(f, env.dpi))
            .unwrap_or(env.dpi as f64 / 96.)
            * 96.
            / env.dpi as f64;
        let reserve = g
            .frame
            .is_some_and(|f| Geometry::reserved_frame(f, env.dpi));
        let cover = g.whole_canvas(env.dpi);
        let has_region = g.evidenced(env.dpi) && !cover;
        let np = Profile::of(next, env);
        let cache_reason = match np.phase(zoom) {
            _ if !has_region => "no-region-evidence",
            None => "unclassified-shape",
            Some(i) => match self.ends[i] {
                None => "untrained",
                Some(end) if !end.end.near(np) => "different-profile",
                _ => "no-verified-transition",
            },
        };
        let decision = |body, source, cache| Decision {
            body,
            source,
            cache,
            cache_reason: if cache { "hit" } else { cache_reason },
            trusted: has_region
                && matches!(
                    source,
                    "trusted-out"
                        | "trusted-in"
                        | "trusted-layout"
                        | "pixel-deadband"
                        | "verified-region"
                        | "stable-placement"
                        | "show"
                        | "same-placement"
                        | "translation/screen"
                ),
        };
        let Some(old) = old else {
            self.interrupt();
            self.training = Some((np, now));
            self.stable_frame = g.frame;
            return decision(next, "show", false);
        };
        let op = Profile::of(old, env);
        let centered = (old.x + old.w / 2).abs_diff(next.x + next.w / 2) <= px(4., env.dpi) as u32;
        // 清除不再属于顶部停靠的学习记录；仅遇到全画布交接不能推断停靠方向改变。
        if !reserve
            && (np.top > 32 * 64
                || np.top < -8 * 64
                || next.x <= env.work.x + px(4., env.dpi)
                || next.right() >= env.work.right() - px(4., env.dpi))
        {
            self.ends = [None; 2];
            self.fast_hold = None;
            self.early = None;
        }
        let wake_start = self.probe.map(|(at, _)| at);
        if cover || !has_region && (reserve || next.w < old.w || next.h < old.h) {
            self.missing(now, event);
            return decision(
                old,
                if cover {
                    "reserve-canvas"
                } else {
                    "unproven-region"
                },
                false,
            );
        }
        self.probes(now, event);
        let a = env.project(old);
        let b = env.project(next);
        let comparable = self.last_output == Some(a);
        if old != next && a != b && comparable && has_region && a.within_deadband(b, next, env) {
            self.interrupt();
            return decision(old, "pixel-deadband", false);
        }
        if immediate {
            self.interrupt();
            self.training = Some((np, now));
            self.stable_frame = g.frame;
            return decision(next, "translation/screen", false);
        }
        // 固定大画布内的真实小区域，与「从紧框刚切到预留画布」分开；后者仍走交接验证。
        // 顶锚允许页面形态造成的小幅偏心，但不把侧停靠/完全无关的区域当成开合。
        let interior = g
            .frame
            .zip(g.region)
            .is_some_and(|(f, r)| r.w <= f.w - px(24., env.dpi) && r.h <= f.h - px(8., env.dpi));
        let top_anchor = |r: Rect| (r.y - env.work.y).abs() <= px(32., env.dpi);
        let aligned = top_anchor(old)
            && top_anchor(next)
            && (old.x + old.w / 2).abs_diff(next.x + next.w / 2)
                <= (old.w.min(next.w) / 8).max(px(4., env.dpi)) as u32;
        let crop_transition = reserve
            && self
                .stable_frame
                .is_some_and(|f| !Geometry::reserved_frame(f, env.dpi));
        if a != b && has_region && interior && aligned && !crop_transition && b.clear(next, env) {
            let blocked = a.rects().into_iter().flatten().any(|r| r.intersects(next));
            if blocked || next.w < old.w || a.sides_changed(b) {
                self.interrupt();
                self.stable_frame = g.frame;
                self.training = Some((np, now));
                return decision(
                    next,
                    if blocked {
                        "trusted-out"
                    } else if next.w < old.w {
                        "trusted-in"
                    } else {
                        "trusted-layout"
                    },
                    false,
                );
            }
        }
        if a == b {
            self.early = None;
            self.crop_guard = None;
            self.settle = Default::default();
            self.candidate = None;
            // 仅碰到原样本时，位置事件可能早于 region；几何不同但输出相同不需补读。
            if old != next {
                self.conservative_read = None;
                self.probe = None;
            }
            let since = match self.training {
                Some((p, t)) if p.near(np) => t,
                _ => now,
            };
            self.training = has_region.then_some((np, since));
            if let Some(i) = np.phase(zoom)
                && has_region
                && env.fits_top(next)
                && now.saturating_sub(since) >= ShapeSettle::<Positions>::QUIET_MS
                && self.ends[i].is_none_or(|p| !p.end.near(np))
            {
                self.ends[i] = Some(Endpoint {
                    end: np,
                    early: None,
                });
            }
            if !reserve || self.stable_frame.is_none() {
                self.stable_frame = g.frame;
            }

            if self.fast_hold.is_some() && has_region && !reserve && old == next {
                self.fast_hold = None;
                self.conservative_read = None;
                self.probe = None;
            }
            return decision(next, "same-placement", false);
        }
        self.conservative_read = None; // 已有新候选，接下来的复核由候选自己的截止负责。
        if self.fast_hold.is_some_and(|early| {
            has_region && centered && early.near(np) && env.fits_top(old) && env.fits_top(next)
        }) {
            self.probe = None;
            return decision(old, "verified-handoff", true);
        }
        if let (Some(from), Some(to)) = (op.phase(zoom), np.phase(zoom))
            && from != to
            && centered
            && has_region
            && let (Some(origin), Some(dest)) = (self.ends[from], self.ends[to])
            && origin.end.near(op)
            && (dest.end.near(np) || dest.early.is_some_and(|(p, _)| p.near(np)))
        {
            let target = dest
                .early
                .filter(|(p, _)| p.near(np) && (reserve || !dest.end.near(np)))
                .map_or(next, |(_, shift)| dest.end.at(next, env, shift));
            if env.fits_top(target) && env.fits_top(next) {
                self.crop_guard = None;
                self.settle = Default::default();
                // 区域在第二次尾读才出现时不续开新一轮；严格命中已学习的方向和尺寸即可提交。
                let start = wake_start.or(self.probe.map(|(at, _)| at)).unwrap_or(now);
                let since = match self.candidate {
                    Some((p, t)) if p.near(np) => t,
                    _ => start,
                };
                self.candidate = Some((np, since));
                if now.saturating_sub(since) >= 20 {
                    self.interrupt();
                    self.training = Some((Profile::of(next, env), now));
                    self.fast_hold = Some(np);
                    if !reserve && dest.end.near(np) {
                        self.stable_frame = g.frame;
                    }
                    return decision(target, "verified-region", true);
                }
                if self.probe.is_none() {
                    self.probe = Some((now, 0));
                }
                return decision(old, "verify-cache", false);
            }
        }
        self.candidate = None;
        // 已验证紧框的岛先恢复大画布，或在未收紧的旧外框内先缩小 region。
        // 即使这块 region 在上游 160ms 收框前停留超过 210ms，也不能先提交它。
        // 若运行中真的改为固定画布，留一个有界慢路径，只接纳持续有效的内区，绝不接纳整块画布。
        let handoff = self.stable_frame.is_some_and(|f| {
            !Geometry::reserved_frame(f, env.dpi)
                && (reserve
                    || Some(f) == g.frame
                        && op.phase(zoom) == Some(1)
                        && np.phase(zoom) == Some(0)
                        && next.w < old.w - px(16., env.dpi))
        });
        if handoff && has_region {
            if centered && op.phase(zoom) != np.phase(zoom) {
                self.early = Some(next);
            }
            let until = match self.crop_guard {
                Some((p, t)) if p == b => t,
                _ => now + 900,
            };
            self.crop_guard = Some((b, until));
            self.settle = Default::default();
            if now < until {
                return decision(old, "crop-handoff", false);
            }
        } else {
            self.crop_guard = None;
            if self.settle.observe(now, Some(a), Some(b), false) != Some(b) {
                return decision(old, "quiet-placement", false);
            }
        }
        if let Some(i) = np.phase(zoom)
            && has_region
            && env.fits_top(next)
        {
            self.ends[i] = Some(Endpoint {
                end: np,
                early: self.early.and_then(|r| {
                    let p = Profile::of(r, env);
                    (p.phase(zoom) == Some(i)).then_some((
                        p,
                        ((next.x - r.x) * 2 + next.w - r.w) as f64 * 48. / env.dpi as f64,
                    ))
                }),
            });
        }
        self.interrupt();
        self.training = Some((Profile::of(next, env), now));
        self.stable_frame = g.frame;
        decision(next, "stable-placement", false)
    }
}
// 编号：7：修改；主要修改内容：按双侧投影稳定，分开记录普通顶部开合终点，20/45ms 有限复核；修改目的：快速重访且不把整块透明画布当作位置。

#[cfg(test)]
mod projection_tests {
    use super::*;
    const WORK: Rect = Rect {
        x: -960,
        y: 0,
        w: 1920,
        h: 1080,
    };
    const ENV: SideLayout = SideLayout {
        work: WORK,
        dpi: 96,
        offset: (0, 0),
        count: 3,
        apps: 8,
        music: true,
    };
    const fn r(w: i32, h: i32) -> Rect {
        Rect {
            x: -w / 2,
            y: 0,
            w,
            h,
        }
    }
    const SMALL: Rect = r(180, 36);
    const OPEN: Rect = r(456, 182);
    const EARLY: Rect = Rect {
        x: -253,
        ..r(510, 190)
    }; // 阴影使中心比最终紧框偏右 2px。
    const FRAME: Rect = Rect {
        x: -320,
        y: 0,
        w: 960,
        h: 402,
    };
    fn geometry(body: Rect, frame: Rect) -> Geometry {
        Geometry {
            body,
            frame: Some(frame),
            region: Some(body),
        }
    }
    fn read(
        s: &mut SideFollow,
        t: u64,
        old: Rect,
        next: Rect,
        frame: Rect,
        event: bool,
    ) -> Decision {
        s.observe(t, Some(old), geometry(next, frame), ENV, false, event)
    }
    #[test]
    fn shadow_or_height_keeps_pending_projection_deadline() {
        let mut s = SideFollow::default();
        let taller = r(456, 330);
        assert_eq!(read(&mut s, 0, SMALL, OPEN, OPEN, true).body, SMALL);
        assert_eq!(read(&mut s, 180, SMALL, taller, taller, false).body, SMALL);
        assert_eq!(s.deadline(), Some(210));
        assert_eq!(read(&mut s, 210, SMALL, taller, taller, false).body, taller);
        let equal = read(&mut s, 220, taller, OPEN, OPEN, true);
        assert_eq!(equal.source, "same-placement");
        assert_eq!(s.deadline(), None);
        // 同样改变高度，若屏边空间不足导致避让行变化，不能直接等同。
        let narrow = SideLayout {
            work: r(440, 900),
            ..ENV
        };
        assert_ne!(narrow.project(OPEN), narrow.project(taller));
    }
    fn trained() -> SideFollow {
        let mut s = SideFollow::default();
        s.observe(0, None, geometry(SMALL, SMALL), ENV, false, false);
        read(&mut s, 300, SMALL, SMALL, SMALL, false);
        assert_eq!(
            read(&mut s, 400, SMALL, FRAME, FRAME, true).source,
            "reserve-canvas"
        );
        for ms in [420, 445, 670, 950] {
            assert_eq!(read(&mut s, ms, SMALL, EARLY, FRAME, false).body, SMALL);
        }
        assert_eq!(read(&mut s, 1020, SMALL, OPEN, OPEN, true).body, SMALL);
        assert_eq!(read(&mut s, 1230, SMALL, OPEN, OPEN, false).body, OPEN);
        s
    }
    #[test]
    fn learned_open_and_close_commit_once_with_late_region() {
        let mut s = trained();
        assert_eq!(read(&mut s, 2000, OPEN, SMALL, SMALL, true).body, OPEN);
        assert_eq!(s.deadline(), Some(2020));
        let close = read(&mut s, 2020, OPEN, SMALL, SMALL, false);
        assert!(close.cache);
        assert_eq!(close.body, SMALL);
        assert_eq!(s.deadline(), None);
        read(&mut s, 3000, SMALL, FRAME, FRAME, true);
        read(&mut s, 3020, SMALL, FRAME, FRAME, false);
        let open = read(&mut s, 3045, SMALL, EARLY, FRAME, false);
        assert!(open.cache);
        assert_eq!(open.body, OPEN);
        assert_eq!(s.deadline(), None);
        assert_eq!(read(&mut s, 3325, OPEN, EARLY, FRAME, false).body, OPEN);
        assert_eq!(read(&mut s, 3660, OPEN, OPEN, OPEN, true).body, OPEN);
        assert_eq!(s.deadline(), None);
    }
    #[test]
    fn entire_canvas_and_missing_geometry_never_become_endpoints_or_frame_loops() {
        let mut s = trained();
        for (t, due) in [
            (2000, Some(2020)),
            (2020, Some(2045)),
            (2045, Some(2210)),
            (2210, None),
            (5000, None),
        ] {
            assert_eq!(read(&mut s, t, OPEN, FRAME, FRAME, t == 2000).body, OPEN);
            assert_eq!(s.deadline(), due);
        }
        s.missing(6000, true);
        s.missing(6020, false);
        s.missing(6045, false);
        assert_eq!(s.deadline(), Some(6210));
        s.missing(6210, false);
        assert_eq!(s.deadline(), None);
    }
    #[test]
    fn a_new_context_or_ambiguous_region_does_not_use_known_endpoints() {
        let mut s = trained();
        let mut unknown = geometry(SMALL, SMALL);
        unknown.region = None;
        assert!(!s.observe(2000, Some(OPEN), unknown, ENV, false, true).cache);
        s.context(AnchorKey {
            hwnd: 2,
            pid: 1,
            monitor: 1,
            dpi: 96,
            work: WORK,
            insets: [0; 4],
            offset: (0, 0),
        });
        for t in [3000, 3020, 3045] {
            let d = read(&mut s, t, OPEN, SMALL, SMALL, t == 3000);
            assert_eq!(d.body, OPEN);
            assert!(!d.cache);
        }
    }
}
// 编号：8：新增；主要修改内容：回放晚到区域、双向缓存命中、换目标及高展开避让；修改目的：在非 Windows 上验证单次提交与有限唤醒。

#[cfg(test)]
mod fixed_canvas_replay {
    use super::*;
    const ENV: SideLayout = SideLayout {
        work: Rect {
            x: 0,
            y: 0,
            w: 3120,
            h: 2080,
        },
        dpi: 192,
        count: 5,
        apps: 9,
        music: true,
        offset: (0, 0),
    };
    const FRAME: Rect = Rect {
        x: 728,
        y: 0,
        w: 2496,
        h: 1045,
    };
    fn body(w: i32, h: i32) -> Rect {
        Rect {
            x: 1560 - w / 2,
            y: 0,
            w,
            h,
        }
    }
    fn read(s: &mut SideFollow, t: u64, old: Option<Rect>, r: Rect) -> Decision {
        let decision = s.observe(
            t,
            old,
            Geometry {
                body: r,
                region: Some(r),
                frame: Some(FRAME),
            },
            ENV,
            false,
            true,
        );
        s.placed(Some(ENV.project(decision.body)));
        decision
    }
    #[test]
    fn first_large_region_yields_without_training_then_ignores_one_pixel_return() {
        let mut s = SideFollow::default();
        let small = body(716, 80);
        let big = body(1326, 502);
        let tail_end = body(718, 80);
        read(&mut s, 0, None, small);
        let open = read(&mut s, 10, Some(small), big);
        assert!(open.trusted && !open.cache);
        assert_eq!(open.body, big);
        assert_eq!(s.deadline(), None);
        let p = ENV.project(open.body);
        assert!(p.clear(big, ENV));
        assert_eq!(p.tail.unwrap().rect.x, 2229);
        assert_eq!(p.music.unwrap().x, 347);
        let close = read(&mut s, 249, Some(big), tail_end);
        assert_eq!(close.body, tail_end);
        assert!(close.trusted);
        for t in [709, 927, 3000] {
            assert_eq!(read(&mut s, t, Some(close.body), small).body, tail_end);
            assert_eq!(s.deadline(), None);
        }
        assert_eq!(Geometry::canvas_scale(FRAME, 192), Some(2.6));
    }
    #[test]
    fn medium_regions_do_not_require_opposite_cache_phases() {
        let mut s = SideFollow::default();
        let mut old = body(716, 80);
        read(&mut s, 0, None, old);
        for (t, r) in [
            (1, body(996, 160)),
            (295, body(898, 116)),
            (500, body(800, 119)),
        ] {
            let d = read(&mut s, t, Some(old), r);
            assert_eq!(d.body, r);
            assert!(d.trusted);
            assert_eq!(s.deadline(), None);
            old = d.body;
        }
    }
    #[test]
    fn ambiguous_samples_only_recheck_twice_then_hold_and_never_hide() {
        let old = body(1326, 502);
        for region in [Some(FRAME), None, Some(Rect::default())] {
            let mut s = SideFollow::default();
            let mut visibility = FollowVisibility::default();
            read(&mut s, 0, None, old);
            for (t, due) in [
                (100, Some(120)),
                (120, Some(145)),
                (145, Some(310)),
                (310, None),
                (900, None),
            ] {
                let g = Geometry {
                    frame: Some(FRAME),
                    region,
                    body: if region == Some(FRAME) {
                        FRAME
                    } else {
                        body(718, 80)
                    },
                };
                let d = s.observe(t, Some(old), g, ENV, false, t == 100);
                assert_eq!(d.body, old);
                assert_eq!(s.deadline(), due);
                assert_eq!(visibility.resolve(t, false, Some(d.body)), Some(old));
            }
        }
    }
    #[test]
    fn deadband_is_based_on_committed_positions_and_never_accumulates_drift() {
        let mut s = SideFollow::default();
        let old = body(716, 80);
        read(&mut s, 0, None, old);
        // HWND 和区域一起移动；每次 1px，以已提交位置为基准，第三个像素必须跟上。
        for step in 1..=3 {
            let next = Rect {
                x: old.x + step,
                ..old
            };
            let frame = Rect {
                x: FRAME.x + step,
                ..FRAME
            };
            let d = s.observe(
                step as u64,
                Some(old),
                Geometry {
                    body: next,
                    frame: Some(frame),
                    region: Some(next),
                },
                ENV,
                true,
                true,
            );
            assert_eq!(d.body, if step <= 2 { old } else { next });
            s.placed(Some(ENV.project(d.body)));
        }
    }
    #[test]
    fn a_shrinking_outer_frame_alone_cannot_pull_controls_in() {
        let mut s = SideFollow::default();
        let big = body(1326, 502);
        let small = body(716, 80);
        read(&mut s, 0, None, big);
        for (t, event) in [(10, true), (30, false), (55, false), (220, false)] {
            let d = s.observe(
                t,
                Some(big),
                Geometry {
                    body: small,
                    frame: Some(small),
                    region: None,
                },
                ENV,
                false,
                event,
            );
            assert_eq!(d.body, big);
            assert!(!d.trusted);
        }
        assert_eq!(s.deadline(), None);
        assert_eq!(read(&mut s, 240, Some(big), small).body, small);
    }
    #[test]
    fn height_only_collision_requires_new_safe_row_not_deadband() {
        let env = SideLayout {
            work: Rect {
                w: 1500,
                ..ENV.work
            },
            ..ENV
        };
        let mut s = SideFollow::default();
        let old = Rect {
            x: 110,
            y: 0,
            w: 1260,
            h: 80,
        };
        let big = Rect { h: 600, ..old };
        let f = Rect { x: -450, ..FRAME };
        let g = |r| Geometry {
            frame: Some(f),
            region: Some(r),
            body: r,
        };
        s.observe(0, None, g(old), env, false, true);
        assert!(!env.project(old).clear(big, env));
        let d = s.observe(10, Some(old), g(big), env, false, true);
        assert_eq!(d.body, big);
        assert!(env.project(d.body).clear(big, env));
        assert_eq!(s.deadline(), None);
    }
}
// 编号：9：修改；主要修改内容：识别独立缩放画布，按可信内区碰撞外让、证据内收并回放实机序列；修改目的：不等终点资格，仍过滤预留画布和取整尾差。
