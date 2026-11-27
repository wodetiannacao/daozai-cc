use std::{
    sync::{Condvar, Mutex},
    time::Duration,
};

#[derive(Default)]
struct State {
    pending: bool,
    stopped: bool,
}
/// 容量为 1 的合并信号；暂停时用无超时等待，没有 sleep 轮询。
#[derive(Default)]
pub struct Signal {
    state: Mutex<State>,
    changed: Condvar,
}
impl Signal {
    pub fn notify(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.pending {
            state.pending = true;
            self.changed.notify_one();
        }
    }
    pub fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stopped = true;
        self.changed.notify_all();
    }
    /// 返回 false 表示停止；事件合并，超时仅供秒级权限/事件缺失兜底。
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ready = |s: &mut State| !s.pending && !s.stopped;
        let mut state = if let Some(timeout) = timeout {
            self.changed
                .wait_timeout_while(state, timeout, ready)
                .unwrap_or_else(|e| e.into_inner())
                .0
        } else {
            self.changed
                .wait_while(state, ready)
                .unwrap_or_else(|e| e.into_inner())
        };
        state.pending = false;
        !state.stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signal_coalesces_and_stop_releases_waiter() {
        let signal = std::sync::Arc::new(Signal::default());
        signal.notify();
        signal.notify();
        assert!(signal.wait(None));
        let worker = {
            let signal = signal.clone();
            std::thread::spawn(move || signal.wait(None))
        };
        signal.stop();
        assert!(!worker.join().unwrap());
    }
    #[test]
    fn timeout_does_not_create_pending_work() {
        let signal = Signal::default();
        assert!(signal.wait(Some(Duration::ZERO)));
        signal.stop();
        assert!(!signal.wait(None));
    }
}

// 编号：1：新增
// 主要修改内容：实现可停止、合并唤醒的条件变量信号。
// 修改目的：后台线程在没有工作或暂停时真正阻塞，不以短 sleep 空转。
// 完成后简述：信号固定一位，处理预先通知、伪唤醒和停止竞争。
