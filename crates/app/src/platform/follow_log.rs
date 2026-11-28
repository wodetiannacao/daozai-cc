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
            .try_send(format!("{} log_rows_skipped={}", build(), self.skipped))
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

pub use daozai_cc_core::follow_trace::Flight;
// 编号：3：修改；主要修改内容：单列省略日志数，计时迁入可回放的核心模块；修改目的：不再把日志限流误认作漏事件。
