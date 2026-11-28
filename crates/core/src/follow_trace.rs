//! 跟随诊断只存一次转换的数值，不保存窗口标题；时间均为同源的系统毫秒。
use crate::layout::Rect;
#[derive(Default)]
pub struct Flight {
    pub seq: u64,
    pub direction: i32,
    pub event: Option<u64>,
    pub source: Option<(u32, isize)>,
    pub first_region: Option<(u64, Rect)>,
    pub first_trusted: Option<(u64, Rect)>,
    pub last_trusted: Option<(u64, Rect)>,
    pub effective: Option<u64>,
    pub commit: Option<u64>,
    pub commits: u32,
    pub merged: u32,
    last: u64,
    empty_closed: bool,
}
pub struct Sample {
    pub opening_probe: bool,
    pub pending: bool,
    pub now: u64,
    pub event: Option<u64>,
    pub source: Option<(u32, isize)>,
    pub region: Option<Rect>,
    pub trusted: Option<Rect>,
    pub direction: i32,
    pub merged: u32,
}
impl Flight {
    pub fn sample(&mut self, s: Sample) {
        if self.empty_closed
            || s.opening_probe && self.commits > 0
            || self.event.is_none()
            || s.now.saturating_sub(self.last) > 1200
            || s.direction * self.direction < 0
        {
            *self = Self {
                seq: self.seq.saturating_add(1),
                event: Some(s.event.unwrap_or(s.now)),
                source: s.source,
                ..Default::default()
            };
        }
        // 一次无进展复核已结束；不能用它的旧毫秒戳给下一次真实开合计时。
        self.empty_closed =
            !s.pending && s.direction == 0 && self.direction == 0 && self.commits == 0;
        self.last = s.now;
        self.merged = self.merged.saturating_add(s.merged);
        if s.direction != 0 {
            self.direction = s.direction;
        }
        if let Some(r) = s.region {
            self.first_region.get_or_insert((s.now, r));
        }
        if let Some(r) = s.trusted {
            self.first_trusted.get_or_insert((s.now, r));
            if self.last_trusted.is_none_or(|(_, old)| old != r) {
                self.last_trusted = Some((s.now, r));
            }
        }
    }
    pub fn placed(&mut self, now: u64, effective: bool) {
        self.empty_closed = false;
        self.commit = Some(now);
        self.commits = self.commits.saturating_add(1);
        if effective {
            self.effective.get_or_insert(now);
        }
    }
    pub fn effective_elapsed(&self) -> Option<u64> {
        self.effective
            .zip(self.event)
            .map(|(t, start)| t.saturating_sub(start))
    }
}
pub type Sides = [Option<Rect>; 2];
pub fn collision(sides: Sides, body: Rect) -> i64 {
    sides.iter().flatten().map(|r| r.overlap_px2(body)).sum()
}
/// 只数朝候选位置的实际运动；缩放、显隐和纯 1px 尾差不冒充“首移”。
pub fn effective_move(old: Sides, new: Sides, candidate: Sides, body: Rect) -> bool {
    let cleared = collision(old, body) > 0 && collision(new, body) == 0;
    old.into_iter().zip(new).zip(candidate).any(|((a, b), c)| {
        let (Some(a), Some(b), Some(c)) = (a, b, c) else {
            return false;
        };
        let progress = |a: i32, b: i32, c: i32| i64::from(a.abs_diff(c)) - i64::from(b.abs_diff(c));
        progress(a.x, b.x, c.x).max(progress(a.y, b.y, c.y)) >= 8
            || cleared && a.x.abs_diff(b.x).max(a.y.abs_diff(b.y)) > 2
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: i32) -> Rect {
        Rect {
            x,
            y: 0,
            w: 30,
            h: 40,
        }
    }
    #[test]
    fn noise_and_wrong_direction_do_not_count_as_latency_success() {
        let sides = |x| [Some(rect(x)), None];
        let body = rect(0);
        assert!(!effective_move(sides(29), sides(30), sides(30), body));
        assert!(effective_move(sides(25), sides(31), sides(31), body));
        assert!(effective_move(sides(51), sides(42), sides(40), body));
        assert!(!effective_move(sides(51), sides(65), sides(40), body));
    }
    #[test]
    fn delayed_evidence_keeps_first_event_origin_and_reverse_has_new_sequence() {
        let mut f = Flight::default();
        let sample = |now, direction, trusted| Sample {
            now,
            opening_probe: direction == 0,
            pending: direction == 0,
            event: Some(now - 2),
            source: Some((1, 2)),
            region: Some(rect(1)),
            trusted,
            direction,
            merged: 1,
        };
        f.sample(sample(100, 0, None));
        f.sample(sample(120, 1, Some(rect(2))));
        f.placed(121, true);
        assert_eq!(
            (f.effective_elapsed(), f.first_trusted, f.merged),
            (Some(23), Some((120, rect(2))), 2)
        );
        f.sample(sample(380, 0, None)); // 反向的 WinEvent 早于新区域；不能从 400 才起算。
        f.sample(sample(400, -1, Some(rect(1))));
        assert_eq!((f.seq, f.event, f.effective), (2, Some(378), None));
    }
}
// 编号：1：新增；主要修改内容：跟随转换序号、时间和有效位移计量；修改目的：区分等事件、等证据与实际摆位，剔除像素噪声。
