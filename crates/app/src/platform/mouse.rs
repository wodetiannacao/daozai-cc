use super::util::hwnd;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicIsize, Ordering},
};
use windows::{
    Win32::{
        Foundation::*, Graphics::Gdi::*, System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

pub const CORNER_CHANGED: u32 = WM_APP + 14;
static SINK: AtomicIsize = AtomicIsize::new(0);
static POSTED: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<State> = Mutex::new(State {
    areas: Vec::new(),
    inside: false,
});
struct State {
    areas: Vec<RECT>,
    inside: bool,
}
pub struct MouseHook {
    hook: Option<HHOOK>,
    sink: HWND,
}
impl MouseHook {
    pub fn new(sink: HWND) -> Self {
        Self { hook: None, sink }
    }
    pub fn configure(&mut self, enabled: bool, monitor: Option<HMONITOR>, pixels: i32) -> bool {
        if !enabled {
            SINK.store(0, Ordering::Release);
            if let Some(hook) = self.hook.take() {
                unsafe {
                    let _ = UnhookWindowsHookEx(hook);
                }
            }
            STATE.lock().unwrap_or_else(|e| e.into_inner()).inside = false;
            return true;
        }
        let mut areas: Vec<RECT> = Vec::new();
        unsafe extern "system" fn enumerate(
            monitor: HMONITOR,
            _: HDC,
            _: *mut RECT,
            data: LPARAM,
        ) -> BOOL {
            let areas = &mut *(data.0 as *mut Vec<RECT>);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if areas.len() < 16 && GetMonitorInfoW(monitor, &mut info).as_bool() {
                areas.push(info.rcMonitor);
            }
            TRUE
        }
        unsafe {
            if let Some(monitor) = monitor {
                let _ = enumerate(
                    monitor,
                    HDC::default(),
                    std::ptr::null_mut(),
                    LPARAM(&mut areas as *mut _ as isize),
                );
            } else {
                let _ = EnumDisplayMonitors(
                    None,
                    None,
                    Some(enumerate),
                    LPARAM(&mut areas as *mut _ as isize),
                );
            }
        }
        for area in &mut areas {
            area.left = area.right - pixels.max(1);
            area.bottom = area.top + pixels.max(1);
        }
        STATE.lock().unwrap_or_else(|e| e.into_inner()).areas = areas;
        SINK.store(self.sink.0 as isize, Ordering::Release);
        if self.hook.is_none() {
            self.hook = unsafe {
                SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(mouse_proc),
                    Some(
                        GetModuleHandleW(None)
                            .ok()
                            .map(HINSTANCE::from)
                            .unwrap_or_default(),
                    ),
                    0,
                )
            }
            .ok();
        }
        self.sample();
        self.hook.is_some()
    }
    pub fn sample(&self) {
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_ok() {
            observe(point);
        }
    }
}
impl Drop for MouseHook {
    fn drop(&mut self) {
        self.configure(false, None, 1);
    }
}
pub fn inside() -> bool {
    POSTED.store(false, Ordering::Release);
    STATE.lock().unwrap_or_else(|e| e.into_inner()).inside
}
fn observe(point: POINT) {
    let sink = SINK.load(Ordering::Acquire);
    if sink == 0 {
        return;
    }
    if let Ok(mut state) = STATE.try_lock() {
        let inside = state.areas.iter().any(|r| {
            point.x >= r.left && point.x < r.right && point.y >= r.top && point.y < r.bottom
        });
        if state.inside != inside {
            state.inside = inside;
            if !POSTED.swap(true, Ordering::AcqRel)
                && unsafe { PostMessageW(Some(hwnd(sink)), CORNER_CHANGED, WPARAM(0), LPARAM(0)) }
                    .is_err()
            {
                POSTED.store(false, Ordering::Release);
            }
        }
    }
}
unsafe extern "system" fn mouse_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && w.0 as u32 == WM_MOUSEMOVE && l.0 != 0 {
        observe(unsafe { (*(l.0 as *const MSLLHOOKSTRUCT)).pt });
    }
    // 永不拦截输入；回调只比较最多 16 个缓存矩形，离开/进入时才唤醒 UI。
    unsafe { CallNextHookEx(None, code, w, l) }
}

// 编号：1：新增
// 主要修改内容：热区使用鼠标事件和最多 16 个缓存角落矩形，进入/离开消息合并。
// 修改目的：移除常驻 GetCursorPos 轮询，不创建会挡点击的热区覆盖窗。
// 完成后简述：回调不吞输入、不查询进程/显示器；只有驻留操作使用一次性计时。
