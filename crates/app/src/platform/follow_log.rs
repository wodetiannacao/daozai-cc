use super::toast_log::ToastLog;
use std::{
    path::PathBuf,
    sync::mpsc::{SyncSender, sync_channel},
    time::{Duration, Instant},
};

/// UI 不等待磁盘；连续移动每 150ms 最多记录一帧，显隐和待复核的变化立即入队。
pub struct FollowLog {
    tx: SyncSender<String>,
    last: Option<Instant>,
    skipped: u64,
}
impl FollowLog {
    pub fn new(path: PathBuf) -> Self {
        let (tx, rx) = sync_channel::<String>(64);
        let _ = std::thread::Builder::new()
            .name("follow-log".into())
            .spawn(move || {
                let log = ToastLog { path };
                log.write(
                    "start; WinEvent own=true ignored by WINEVENT_SKIPOWNPROCESS; no frame timer",
                );
                for row in rx {
                    log.write(&row);
                }
            });
        Self {
            tx,
            last: None,
            skipped: 0,
        }
    }
    pub fn record(&mut self, transition: bool, build: impl FnOnce() -> String) {
        if !transition
            && self
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_millis(150))
        {
            self.skipped = self.skipped.saturating_add(1);
            return;
        }
        if self
            .tx
            .try_send(format!("{} coalesced={}", build(), self.skipped))
            .is_ok()
        {
            self.skipped = 0;
            self.last = Some(Instant::now());
        } else {
            self.skipped = self.skipped.saturating_add(1);
        }
    }
}
// 编号：1：新增；主要修改内容：有界异步跟随诊断；修改目的：磁盘等待不能阻塞点击和移动；完成后简述：仅记录窗口数值/决策，后台无消息时阻塞等待。

/// 时钟使用 WinEvent 同源系统毫秒。一次开合可包含多次 WINDOWPOS/region 交接。
#[derive(Default)]
pub struct Flight {
    pub event: Option<u64>,
    pub first_region: Option<(u64, daozai_cc_core::layout::Rect)>,
    pub recognizable: Option<u64>,
    pub commit: Option<u64>,
    pub commits: u32,
    last: u64,
    direction: i8,
}
impl Flight {
    pub fn sample(
        &mut self,
        now: u64,
        event: Option<u64>,
        region: Option<daozai_cc_core::layout::Rect>,
        delta: i32,
        recognized: bool,
    ) {
        let direction = delta.signum() as i8;
        if self.event.is_none()
            || now.saturating_sub(self.last) > 1200
            || direction != 0
                && self.direction != 0
                && direction != self.direction
                && self.commits > 0
        {
            *self = Self {
                event: Some(event.unwrap_or(now)),
                ..Default::default()
            };
        }
        self.last = now;
        if direction != 0 {
            self.direction = direction;
        }
        if let Some(r) = region {
            self.first_region.get_or_insert((now, r));
        }
        if recognized {
            self.recognizable.get_or_insert(now);
        }
    }
    pub fn placed(&mut self, now: u64) {
        self.commit = Some(now);
        self.commits = self.commits.saturating_add(1);
    }
}
// 编号：2：新增；主要修改内容：记录开合事件、首个有效区域、可辨识时刻及成功摆位次数；修改目的：实机区分投递、识别与提交耗时。
