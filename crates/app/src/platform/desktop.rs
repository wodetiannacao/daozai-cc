use super::util::*;
use daozai_cc_core::{
    config::Island,
    layout::Rect,
    model::{App, AppWindow},
};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicIsize, Ordering},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::Threading::*,
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const DIRTY_MESSAGE: u32 = WM_APP + 10;
static SINK: AtomicIsize = AtomicIsize::new(0);
pub struct Hooks(Vec<HWINEVENTHOOK>);
impl Hooks {
    pub fn new(sink: HWND) -> Self {
        SINK.store(sink.0 as isize, Ordering::Relaxed);
        let mut hooks = Vec::new();
        for (start, end) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ] {
            let hook = unsafe {
                SetWinEventHook(
                    start,
                    end,
                    None,
                    Some(event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.is_invalid() {
                hooks.push(hook);
            }
        }
        Self(hooks)
    }
}
impl Drop for Hooks {
    fn drop(&mut self) {
        SINK.store(0, Ordering::Relaxed);
        for hook in &self.0 {
            unsafe {
                let _ = UnhookWinEvent(*hook);
            }
        }
    }
}
unsafe extern "system" fn event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if window.is_invalid()
        || event >= EVENT_OBJECT_CREATE
            && (object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32)
    {
        return;
    }
    if !matches!(
        event,
        EVENT_SYSTEM_FOREGROUND
            | EVENT_SYSTEM_MINIMIZESTART
            | EVENT_SYSTEM_MINIMIZEEND
            | EVENT_OBJECT_CREATE
            | EVENT_OBJECT_DESTROY
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_HIDE
            | EVENT_OBJECT_LOCATIONCHANGE
            | EVENT_OBJECT_NAMECHANGE
            | EVENT_OBJECT_CLOAKED
            | EVENT_OBJECT_UNCLOAKED
    ) {
        return;
    }
    let sink = SINK.load(Ordering::Relaxed);
    if sink != 0 {
        let _ = PostMessageW(
            Some(hwnd(sink)),
            DIRTY_MESSAGE,
            WPARAM(event as usize),
            LPARAM(window.0 as isize),
        );
    }
}

pub fn window_rect(window: HWND) -> Option<Rect> {
    unsafe {
        let mut r = RECT::default();
        if DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_err()
        {
            GetWindowRect(window, &mut r).ok()?;
        }
        Some(rect(r))
    }
}
pub fn work_area(window: Option<HWND>) -> (Rect, HMONITOR) {
    unsafe {
        let monitor = window
            .map(|h| MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
            .unwrap_or_else(|| MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY));
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            (rect(info.rcWork), monitor)
        } else {
            (
                Rect {
                    x: 0,
                    y: 0,
                    w: GetSystemMetrics(SM_CXSCREEN),
                    h: GetSystemMetrics(SM_CYSCREEN),
                },
                monitor,
            )
        }
    }
}
pub fn visible(window: HWND) -> bool {
    unsafe {
        if !IsWindow(Some(window)).as_bool()
            || !IsWindowVisible(window).as_bool()
            || IsIconic(window).as_bool()
        {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        if cloaked != 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        if ex & WS_EX_LAYERED.0 != 0 {
            let mut alpha = 255u8;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            if GetLayeredWindowAttributes(window, None, Some(&mut alpha), Some(&mut flags)).is_ok()
                && flags.0 & LWA_ALPHA.0 != 0
                && alpha == 0
            {
                return false;
            }
        }
        window_rect(window).is_some_and(|r| {
            let (work, _) = work_area(Some(window));
            r.intersects(work)
        })
    }
}
pub struct IslandMatch {
    pub candidates: Vec<isize>,
    pub selected: Option<isize>,
    pub rect: Option<Rect>,
    pub error: Option<String>,
}
pub fn find_island(config: &Island, previous: Option<isize>) -> IslandMatch {
    struct Search<'a> {
        config: &'a Island,
        found: Vec<isize>,
    }
    unsafe extern "system" fn enumerate(window: HWND, param: LPARAM) -> BOOL {
        let search = &mut *(param.0 as *mut Search<'_>);
        if title(window) == search.config.window_title {
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            let path = process_path(pid).unwrap_or_default();
            if search.config.process_hint.is_empty()
                || path
                    .to_lowercase()
                    .ends_with(&search.config.process_hint.to_lowercase())
            {
                search.found.push(window.0 as isize);
            }
        }
        TRUE
    }
    let mut search = Search {
        config,
        found: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enumerate), LPARAM(&mut search as *mut _ as isize));
    }
    let selected = if search.found.len() == 1 {
        search.found.first().copied()
    } else {
        previous.filter(|h| search.found.contains(h))
    };
    let error = if search.found.len() > 1 && selected.is_none() {
        Some("找到多个同名窗口，请在设置选择进程".into())
    } else {
        None
    };
    let r = selected
        .filter(|h| visible(hwnd(*h)))
        .and_then(|h| window_rect(hwnd(h)));
    IslandMatch {
        candidates: search.found,
        selected,
        rect: r,
        error,
    }
}

pub fn enumerate_apps(island: Option<isize>) -> Vec<App> {
    struct Context {
        own: u32,
        island: Option<isize>,
        apps: HashMap<String, App>,
    }
    unsafe extern "system" fn enumerate(window: HWND, param: LPARAM) -> BOOL {
        let ctx = &mut *(param.0 as *mut Context);
        if Some(window.0 as isize) == ctx.island || !IsWindowVisible(window).as_bool() {
            return TRUE;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == ctx.own || pid == 0 {
            return TRUE;
        }
        let ex = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        if ex & WS_EX_APPWINDOW.0 == 0
            && (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0
                || GetWindow(window, GW_OWNER).is_ok_and(|h| !h.is_invalid()))
        {
            return TRUE;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
        if cloaked != 0 {
            return TRUE;
        }
        let name = title(window);
        if name.is_empty() {
            return TRUE;
        }
        let cls = class(window);
        if [
            "Progman",
            "WorkerW",
            "ApplicationManager_DesktopShellWindow",
            "Xaml_WindowedPopupClass",
        ]
        .contains(&cls.as_str())
        {
            return TRUE;
        }
        let mut app_pid = pid;
        let mut exe = process_path(pid).unwrap_or_default();
        // 旧 UWP 宿主的进程不能用于应用聚合，查询其 CoreWindow 子窗口的真实应用。
        if exe.to_lowercase().ends_with("\\applicationframehost.exe")
            && let Ok(child) =
                FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), None)
        {
            GetWindowThreadProcessId(child, Some(&mut app_pid));
            exe = process_path(app_pid).unwrap_or(exe);
        }
        let filename = exe.rsplit('\\').next().unwrap_or("").to_ascii_lowercase();
        if [
            "shellexperiencehost.exe",
            "shellhost.exe",
            "searchhost.exe",
            "startmenuexperiencehost.exe",
            "textinputhost.exe",
            "lockapp.exe",
        ]
        .contains(&filename.as_str())
        {
            return TRUE;
        }
        let aumid = app_id(app_pid).unwrap_or_default();
        if exe.is_empty() && aumid.is_empty() {
            return TRUE;
        }
        let key = if !aumid.is_empty() {
            format!("aumid:{}", aumid.to_lowercase())
        } else {
            format!("exe:{}", exe.to_lowercase())
        };
        let app = ctx.apps.entry(key.clone()).or_insert_with(|| App {
            key,
            name: exe
                .rsplit('\\')
                .next()
                .unwrap_or(&name)
                .trim_end_matches(".exe")
                .to_string(),
            exe,
            aumid,
            ..Default::default()
        });
        app.windows.push(AppWindow {
            handle: window.0 as isize,
            pid,
            title: name,
            minimized: IsIconic(window).as_bool(),
        });
        TRUE
    }
    let mut ctx = Context {
        own: unsafe { GetCurrentProcessId() },
        island,
        apps: HashMap::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enumerate), LPARAM(&mut ctx as *mut _ as isize));
    }
    ctx.apps.into_values().collect()
}
fn app_id(pid: u32) -> Option<String> {
    unsafe {
        let handle = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut len = 0;
        let _ = GetApplicationUserModelId(handle.0, &mut len, None);
        if len == 0 || len > 1024 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if GetApplicationUserModelId(handle.0, &mut len, Some(PWSTR(buf.as_mut_ptr())))
            != ERROR_SUCCESS
        {
            return None;
        }
        Some(String::from_utf16_lossy(
            &buf[..len.saturating_sub(1) as usize],
        ))
    }
}
pub fn activate(window: &AppWindow) -> bool {
    unsafe {
        let target = hwnd(window.handle);
        let mut pid = 0;
        let target_thread = GetWindowThreadProcessId(target, Some(&mut pid));
        if !IsWindow(Some(target)).as_bool() || pid != window.pid {
            return false;
        }
        if IsIconic(target).as_bool() {
            let _ = ShowWindowAsync(target, SW_RESTORE);
        }
        if SetForegroundWindow(target).as_bool() {
            return true;
        }
        let current = GetCurrentThreadId();
        let foreground = GetForegroundWindow();
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        struct Attached(u32, u32);
        impl Drop for Attached {
            fn drop(&mut self) {
                unsafe {
                    let _ = AttachThreadInput(self.0, self.1, false);
                }
            }
        }
        let attach = |thread| {
            if thread != 0
                && thread != current
                && AttachThreadInput(current, thread, true).as_bool()
            {
                Some(Attached(current, thread))
            } else {
                None
            }
        };
        let _front = attach(foreground_thread);
        let _target = if target_thread != foreground_thread {
            attach(target_thread)
        } else {
            None
        };
        let _ = SetForegroundWindow(target);
        GetForegroundWindow() == target
    }
}

// 编号：1：新增
// 主要修改内容：实现岛仔发现/隐藏跟随、窗口事件、应用聚合及受限前台切换。
// 修改目的：只读取第三方窗口，所有位置操作只作用于本程序；输入队列附加自动解绑。
