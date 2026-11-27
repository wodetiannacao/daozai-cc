use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicIsize, Ordering},
    mpsc::{self, Receiver, SendError, SyncSender, TrySendError},
};
use windows::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

pub const DATA_READY: u32 = WM_APP + 13;
#[derive(Clone)]
pub struct Wake(Arc<State>);
struct State {
    window: AtomicIsize,
    posted: AtomicBool,
}
impl Wake {
    pub fn new(window: HWND) -> Self {
        Self(Arc::new(State {
            window: AtomicIsize::new(window.0 as isize),
            posted: AtomicBool::new(false),
        }))
    }
    pub fn post(&self) {
        let raw = self.0.window.load(Ordering::Acquire);
        if raw != 0
            && !self.0.posted.swap(true, Ordering::AcqRel)
            && unsafe { PostMessageW(Some(HWND(raw as *mut _)), DATA_READY, WPARAM(0), LPARAM(0)) }
                .is_err()
        {
            self.0.posted.store(false, Ordering::Release);
        }
    }
    /// 必须在 drain 前清除：并发生产者随后会另发一条消息，避免丢失唤醒。
    pub fn acknowledge(&self) {
        self.0.posted.store(false, Ordering::Release);
    }
    pub fn close(&self) {
        self.0.window.store(0, Ordering::Release);
    }
}
pub struct Sender<T> {
    tx: SyncSender<T>,
    wake: Wake,
}
impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            wake: self.wake.clone(),
        }
    }
}
impl<T> Sender<T> {
    pub fn channel(capacity: usize, wake: Wake) -> (Self, Receiver<T>) {
        let (tx, rx) = mpsc::sync_channel(capacity);
        (Self { tx, wake }, rx)
    }
    pub fn try_send(&self, value: T) -> Result<(), TrySendError<T>> {
        self.tx.try_send(value).map(|()| self.wake.post())
    }
    pub fn send(&self, value: T) -> Result<(), SendError<T>> {
        self.tx.send(value).map(|()| self.wake.post())
    }
}

// 编号：1：新增
// 主要修改内容：有界工作结果通道在写入后合并投递 Windows 唤醒消息。
// 修改目的：替代 UI 每 100ms 对全部通道轮询，退出后不向旧 HWND 投递。
// 完成后简述：工作线程可阻塞发送，系统/UI 回调用非阻塞发送，OS 消息最多一个待处理唤醒。
