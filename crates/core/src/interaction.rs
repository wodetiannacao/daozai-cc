/// 最新值邮箱的时间策略：连续输入只延后目标，绝不累积历史硬件写入。
#[derive(Debug)]
pub struct Debounced<T> {
    pending: Option<(T, u64)>,
    last_written: Option<u64>,
    quiet_ms: u64,
    minimum_ms: u64,
}
impl<T> Debounced<T> {
    pub fn new(quiet_ms: u64, minimum_ms: u64) -> Self {
        Self {
            pending: None,
            last_written: None,
            quiet_ms,
            minimum_ms,
        }
    }
    pub fn push(&mut self, value: T, now_ms: u64) {
        let due = now_ms.saturating_add(self.quiet_ms).max(
            self.last_written
                .map(|at| at.saturating_add(self.minimum_ms))
                .unwrap_or(0),
        );
        self.pending = Some((value, due));
    }
    pub fn deadline(&self) -> Option<u64> {
        self.pending.as_ref().map(|(_, at)| *at)
    }
    pub fn take_due(&mut self, now_ms: u64) -> Option<T> {
        if self.deadline().is_some_and(|at| now_ms >= at) {
            self.last_written = Some(now_ms);
            self.pending.take().map(|(value, _)| value)
        } else {
            None
        }
    }
    pub fn clear(&mut self) {
        self.pending = None;
    }
}

/// 将正文高度量化为完整行；DirectWrite 的 layout 高度不再截到下一行中间。
pub fn text_lines(size: f32, height: f32) -> (f32, usize) {
    let line = (size * 1.5).ceil().max(1.);
    (line, (height / line).floor().max(0.) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hardware_mailbox_debounces_keeps_final_value_and_limits_writes() {
        let mut values = Debounced::new(250, 350);
        for at in (0..1000).step_by(10) {
            values.push(at, at);
            assert!(values.take_due(at).is_none());
        }
        assert_eq!(values.deadline(), Some(1240));
        assert_eq!(values.take_due(1240), Some(990));
        assert!(values.take_due(1241).is_none());
        values.push(7, 1250);
        assert_eq!(values.deadline(), Some(1590));
        assert_eq!(values.take_due(1589), None);
        assert_eq!(values.take_due(1590), Some(7));
        values.push(8, 1600);
        values.clear();
        assert_eq!(values.deadline(), None);
    }
    #[test]
    fn body_layout_only_admits_whole_lines() {
        assert_eq!(text_lines(11.4, 34.), (18., 1));
        assert_eq!(text_lines(11.4, 36.), (18., 2));
        assert_eq!(text_lines(12.6, 42.), (19., 2));
    }
}

// 编号：1：新增
// 主要修改内容：实现容量一的去抖/最短写间隔策略及正文整行预算。
// 修改目的：避免亮度历史命令堆积和半行裁切，供 Linux 回归验证。
// 完成后简述：亮度默认 250ms 静默去抖、至少 350ms 写间隔；不创建线程或定时器。
