use crate::layout::Rect;

/// 第三方没有展开状态 API；以稳定收起尺寸为基线，增长即隐藏，收回稳定后显示。
#[derive(Default)]
pub struct IslandGate {
    identity: Option<isize>,
    compact: Option<(i32, i32)>,
    observed: Option<(i32, i32)>,
    changed_at: u64,
    shown: bool,
    deadline: Option<u64>,
}
impl IslandGate {
    pub fn deadline(&self) -> Option<u64> {
        self.deadline
    }
    pub fn observe(&mut self, identity: isize, rect: Rect, dpi: u32, now_ms: u64) -> bool {
        self.observe_with_limits(identity, rect, dpi, now_ms, (600, 56))
    }
    pub fn observe_with_limits(
        &mut self,
        identity: isize,
        rect: Rect,
        dpi: u32,
        now_ms: u64,
        limits: (u32, u32),
    ) -> bool {
        if self.identity != Some(identity) {
            *self = Self {
                identity: Some(identity),
                ..Self::default()
            };
        }
        let size = (
            rect.w * 96 / dpi.max(96) as i32,
            rect.h * 96 / dpi.max(96) as i32,
        );
        if self.observed != Some(size) {
            self.observed = Some(size);
            self.changed_at = now_ms;
        }
        // 启动时已经展开/处于初始缩放动画不能误学为收起态。设计稿收起高度约 40 DIP。
        let plausible =
            (24..=limits.1 as i32).contains(&size.1) && (60..=limits.0 as i32).contains(&size.0);
        let compact = plausible
            && self.compact.is_none_or(|(w, h)| {
                size.0 <= w + if self.shown { 8 } else { 4 }
                    && size.1 <= h + if self.shown { 2 } else { 1 }
            });
        if !compact {
            self.shown = false;
            self.deadline = None;
            return false;
        }
        let stable_at = self.changed_at.saturating_add(400);
        if now_ms >= stable_at {
            self.compact = Some(
                self.compact
                    .map(|(w, h)| (w.min(size.0), h.min(size.1)))
                    .unwrap_or(size),
            );
            self.shown = true;
            self.deadline = None;
        } else if !self.shown {
            self.deadline = Some(stable_at);
        }
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn r(w: i32, h: i32) -> Rect {
        Rect { x: 300, y: 0, w, h }
    }
    #[test]
    fn expansion_hides_immediately_and_collapse_waits_until_stable() {
        let mut gate = IslandGate::default();
        assert!(!gate.observe(1, r(410, 40), 96, 0));
        assert_eq!(gate.deadline(), Some(400));
        assert!(gate.observe(1, r(410, 40), 96, 400));
        assert!(gate.observe(1, r(411, 41), 96, 420));
        assert!(!gate.observe(1, r(412, 43), 96, 500));
        assert_eq!(gate.deadline(), None);
        assert!(!gate.observe(1, r(600, 200), 96, 600));
        assert!(!gate.observe(1, r(410, 40), 96, 700));
        assert!(gate.observe(1, r(410, 40), 96, 1100));
        assert!(!gate.observe(1, r(480, 40), 96, 1200));
    }
    #[test]
    fn custom_compact_size_and_animation_settling_are_supported() {
        let mut gate = IslandGate::default();
        for at in (0..400).step_by(50) {
            assert!(!gate.observe_with_limits(1, r(700 + at as i32, 64), 96, at, (1200, 70)));
        }
        assert!(!gate.observe_with_limits(1, r(700, 64), 96, 400, (1200, 70)));
        assert!(gate.observe_with_limits(1, r(700, 64), 96, 800, (1200, 70)));
        assert!(!gate.observe_with_limits(1, r(750, 64), 96, 900, (1200, 70)));
    }
    #[test]
    fn expanded_startup_dpi_and_new_window_do_not_poison_baseline() {
        let mut gate = IslandGate::default();
        assert!(!gate.observe(1, r(700, 240), 96, 0));
        assert!(!gate.observe(1, r(410, 40), 96, 500));
        assert!(gate.observe(1, r(410, 40), 96, 900));
        assert!(gate.observe(1, r(615, 60), 144, 1000));
        assert!(!gate.observe(2, r(500, 40), 96, 1100));
        assert!(gate.observe(2, r(500, 40), 96, 1500));
    }
}

// 编号：1：新增
// 主要修改内容：增加 DIP 尺寸基线、展开立即隐藏、收回 400ms 稳定门控。
// 修改目的：尾巴不随展开窗口挤到右下角，避免动画中学习错误尺寸。
// 完成后简述：使用既有窗口事件和必要的一次性期限，缺少公开展开 API 的边界另行记录。
