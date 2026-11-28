use super::util::*;
use daozai_cc_core::{
    config::Island,
    layout::Rect,
    model::{App, AppWindow},
};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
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

// 前台程序在同一 HWND 内切换全屏时，不一定有 FOREGROUND 事件。仅观察该线程，
// 且只在这个顶层 HWND 的“覆盖整屏”布尔值改变时唤醒；它本身从不是岛隐藏的证据。
pub const FULLSCREEN_EDGE: u32 = WM_APP + 24;
static FG: AtomicIsize = AtomicIsize::new(0);
static COVERS: AtomicBool = AtomicBool::new(false);
unsafe fn covers_monitor(w: HWND) -> bool {
    let mut r = RECT::default();
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetWindowRect(w, &mut r).is_err()
        || !GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
    {
        return false;
    }
    let m = info.rcMonitor;
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}
unsafe extern "system" fn foreground_location(
    _: HWINEVENTHOOK,
    _: u32,
    w: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object != OBJID_WINDOW.0 || child != 0 || w.0 as isize != FG.load(Ordering::Acquire) {
        return;
    }
    let sink = SINK.load(Ordering::Acquire);
    if sink != 0
        && !FG_POSTED.swap(true, Ordering::AcqRel)
        && PostMessageW(Some(hwnd(sink)), FULLSCREEN_EDGE, WPARAM(0), LPARAM(0)).is_err()
    {
        FG_POSTED.store(false, Ordering::Release);
    }
}
static FG_POSTED: AtomicBool = AtomicBool::new(false);
pub fn fullscreen_changed() -> bool {
    unsafe {
        FG_POSTED.store(false, Ordering::Release);
        let w = GetForegroundWindow();
        if w.is_invalid() || w.0 as isize != FG.load(Ordering::Acquire) {
            return false;
        }
        let covers = covers_monitor(w);
        COVERS.swap(covers, Ordering::AcqRel) != covers
    }
}
pub const DIRTY_MESSAGE: u32 = WM_APP + 10;
static SINK: AtomicIsize = AtomicIsize::new(0);
static POSTED: AtomicBool = AtomicBool::new(false);
static SHELL_PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static ISLAND: AtomicIsize = AtomicIsize::new(0);
// 同 PID 的已知分层显示 HWND，独立顶层窗而非主窗的 child。只在发现/事件时更新。
static LAYERS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
fn remember_layer(window: HWND) {
    let mut v = LAYERS.lock().unwrap_or_else(|e| e.into_inner());
    let raw = window.0 as isize;
    if !v.contains(&raw) && v.len() < 16 {
        v.push(raw);
    }
}
fn discover_layers(owner: HWND) {
    let mut list = Vec::new();
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(owner, Some(&mut pid));
        let mut after = None;
        for _ in 0..64 {
            let Ok(w) = FindWindowExW(None, after, w!("DaozaiLayeredDisplay"), PCWSTR::null())
            else {
                break;
            };
            after = Some(w);
            let mut other = 0;
            GetWindowThreadProcessId(w, Some(&mut other));
            if other == pid && list.len() < 16 {
                list.push(w.0 as isize);
            }
        }
    }
    *LAYERS.lock().unwrap_or_else(|e| e.into_inner()) = list;
}
#[derive(Clone, Copy, Debug)]
pub struct DisplayPeer {
    pub hwnd: isize,
    pub visible: bool,
    pub rect: Rect,
}
fn display_peer(owner: HWND, actual: Option<Rect>) -> Option<DisplayPeer> {
    let mut result = None;
    let mut visible_count = 0;
    let mut count = 0;
    let layers = LAYERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    unsafe {
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(owner, Some(&mut pid));
        for &raw in layers.iter() {
            let w = hwnd(raw);
            let mut other = 0;
            let mut box_ = RECT::default();
            if GetWindowThreadProcessId(w, Some(&mut other)) != thread
                || other != pid
                || pid == 0
                || class(w) != "DaozaiLayeredDisplay"
                || GetWindowRect(w, &mut box_).is_err()
                // 极小/空 owner 于交接时仍可能有上一帧；上游令显示窗紧贴 owner 上方。
                || !(actual.is_some_and(|r|r.intersects(rect(box_))) || GetWindow(w,GW_HWNDNEXT).ok()==Some(owner))
            {
                continue;
            }
            count += 1;
            let mut cloak = 0u32;
            let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut cloak as *mut _ as _, 4);
            let visible = IsWindowVisible(w).as_bool()
                && !IsIconic(w).as_bool()
                && cloak == 0
                && box_.right > box_.left
                && box_.bottom > box_.top
                && !MonitorFromRect(&box_, MONITOR_DEFAULTTONULL).is_invalid();
            if visible {
                visible_count += 1;
            }
            if result.is_none() || visible {
                result = Some(DisplayPeer {
                    hwnd: raw,
                    visible,
                    rect: rect(box_),
                });
            }
        }
    }
    if visible_count == 1 || count == 1 {
        result
    } else {
        None
    }
}

/// 只读岛层级：只在本方窗口确实排在岛之后时，把本方窗口放到岛的前一个位置。
/// 返回的 HWND 是插入参考，绝不移动它。保留更上层的其它应用，不反复全局置顶。
pub fn above_island(side: HWND, island: HWND, topmost: bool) -> Option<HWND> {
    unsafe {
        let mut cur = island;
        for _ in 0..256 {
            cur = GetWindow(cur, GW_HWNDNEXT).ok()?;
            if cur == side {
                let prev = GetWindow(island, GW_HWNDPREV).ok().filter(|w| {
                    (GetWindowLongPtrW(*w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0) == topmost
                });
                return Some(prev.unwrap_or(if topmost { HWND_TOPMOST } else { HWND_TOP }));
            }
        }
    }
    None
}
#[derive(Clone, Copy)]
pub struct TimedEvent {
    pub kind: u32,
    pub raw: isize,
    pub first: u32,
    pub count: u32,
    window_object: bool,
}
static PENDING: Mutex<(Vec<TimedEvent>, bool)> = Mutex::new((Vec::new(), false));
pub fn take_events() -> (Vec<TimedEvent>, bool) {
    POSTED.store(false, Ordering::Release);
    std::mem::take(&mut *PENDING.lock().unwrap_or_else(|e| e.into_inner()))
}
impl TimedEvent {
    // 类名、进程以及窗口树只在消费事件的 UI 线程核实。
    pub fn relevant(self) -> bool {
        unsafe {
            let w = hwnd(self.raw);
            let event = self.kind;
            if is_island_event(w) {
                return true;
            }
            if !self.window_object
                || matches!(event, EVENT_OBJECT_REORDER | EVENT_OBJECT_STATECHANGE)
            {
                return false;
            }
            let toast_class = || {
                ["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"]
                    .contains(&class(w).as_str())
            };
            if event == EVENT_OBJECT_LOCATIONCHANGE {
                let mut pid = 0;
                GetWindowThreadProcessId(w, Some(&mut pid));
                return SHELL_PIDS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&pid)
                    && toast_class();
            }
            event == EVENT_SYSTEM_FOREGROUND
                || event == EVENT_OBJECT_DESTROY
                || GetAncestor(w, GA_ROOT) == w
                || toast_class()
        }
    }
}
pub struct Hooks {
    global: Vec<HWINEVENTHOOK>,
    foreground_location: Option<HWINEVENTHOOK>,
    location: Option<HWINEVENTHOOK>,
    state: Option<HWINEVENTHOOK>,
    shell_locations: Vec<(u32, HWINEVENTHOOK)>,
    pid: u32,
    last_hook_attempt: std::time::Instant,
}

impl Hooks {
    pub fn new(sink: HWND) -> Self {
        SINK.store(sink.0 as isize, Ordering::Relaxed);
        let mut hooks = Vec::new();
        for (start, end) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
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
        Self {
            global: hooks,
            foreground_location: None,
            location: None,
            state: None,
            shell_locations: Vec::new(),
            pid: 0,
            last_hook_attempt: std::time::Instant::now() - std::time::Duration::from_secs(60),
        }
    }
}
impl Hooks {
    pub fn watch_foreground(&mut self, enabled: bool) {
        unsafe {
            let w = if enabled {
                GetForegroundWindow()
            } else {
                HWND::default()
            };
            let raw = w.0 as isize;
            if FG.swap(raw, Ordering::AcqRel) == raw {
                return;
            }
            if let Some(h) = self.foreground_location.take() {
                let _ = UnhookWinEvent(h);
            }
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(w, Some(&mut pid));
            if tid != 0 && pid != 0 && pid != GetCurrentProcessId() {
                COVERS.store(covers_monitor(w), Ordering::Release);
                let h = SetWinEventHook(
                    EVENT_OBJECT_LOCATIONCHANGE,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    None,
                    Some(foreground_location),
                    pid,
                    tid,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                if !h.is_invalid() {
                    self.foreground_location = Some(h);
                }
            }
        }
    }
    pub fn watch_shell(&mut self, window: HWND) {
        let cls = class(window);
        if !["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"].contains(&cls.as_str()) {
            return;
        }
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut pid));
        }
        if self.shell_locations.iter().any(|(known, _)| *known == pid)
            || self.shell_locations.len() >= 4
        {
            return;
        }
        let path = process_path(pid).unwrap_or_default().to_ascii_lowercase();
        let name = path.rsplit('\\').next().unwrap_or("");
        if !["shellexperiencehost.exe", "shellhost.exe"].contains(&name) {
            return;
        }
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(event),
                pid,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if !hook.is_invalid() {
            self.shell_locations.push((pid, hook));
            SHELL_PIDS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(pid);
        }
    }
    pub fn watch_island(&mut self, window: Option<isize>, pid: u32) -> bool {
        ISLAND.store(window.unwrap_or(0), Ordering::Release);
        if self.pid == pid
            && ((self.location.is_some() && self.state.is_some())
                || self.last_hook_attempt.elapsed() < std::time::Duration::from_secs(30))
        {
            return pid == 0 || self.location.is_some() && self.state.is_some();
        }
        self.last_hook_attempt = std::time::Instant::now();
        if let Some(hook) = self.location.take() {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        if let Some(hook) = self.state.take() {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        self.pid = pid;
        if pid != 0 {
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_LOCATIONCHANGE,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    None,
                    Some(event),
                    pid,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !hook.is_invalid() {
                self.location = Some(hook);
            }
            let state = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_REORDER,
                    EVENT_OBJECT_STATECHANGE,
                    None,
                    Some(event),
                    pid,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if !state.is_invalid() {
                self.state = Some(state);
            }
        }
        pid == 0 || self.location.is_some() && self.state.is_some()
    }
}
impl Drop for Hooks {
    fn drop(&mut self) {
        self.watch_foreground(false);
        SINK.store(0, Ordering::Relaxed);
        ISLAND.store(0, Ordering::Release);
        if let Some(hook) = self.location.take() {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        if let Some(hook) = self.state.take() {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        for (_, hook) in self.shell_locations.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        SHELL_PIDS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        for hook in &self.global {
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
    event_ms: u32,
) {
    let raw = window.0 as isize;
    // 订阅均带 WINEVENT_SKIPOWNPROCESS；回调不查询 HWND。
    if window.is_invalid()
        || event >= EVENT_OBJECT_CREATE
            && ((object != OBJID_WINDOW.0 && object != OBJID_CLIENT.0)
                || child != CHILDID_SELF as i32)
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
            | EVENT_OBJECT_STATECHANGE
            | EVENT_OBJECT_REORDER
            | EVENT_OBJECT_NAMECHANGE
            | EVENT_OBJECT_CLOAKED
            | EVENT_OBJECT_UNCLOAKED
    ) {
        return;
    }
    let sink = SINK.load(Ordering::Relaxed);
    if sink != 0 {
        let window_object = event < EVENT_OBJECT_CREATE || object == OBJID_WINDOW.0;
        // 过滤无关客户端噪声；子窗口几何仍可通过目标 PID 订阅入队。
        let known = raw == ISLAND.load(Ordering::Acquire)
            || LAYERS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&raw);
        if !window_object
            && !known
            && !matches!(
                event,
                EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_REORDER | EVENT_OBJECT_STATECHANGE
            )
        {
            return;
        }
        {
            let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = pending
                .0
                .iter_mut()
                .find(|e| e.kind == event && e.raw == raw)
            {
                if (event_ms.wrapping_sub(e.first) as i32) < 0 {
                    e.first = event_ms;
                }
                e.count = e.count.saturating_add(1);
                e.window_object |= window_object;
            } else {
                let entry = TimedEvent {
                    kind: event,
                    raw,
                    first: event_ms,
                    count: 1,
                    window_object,
                };
                if pending.0.len() < 128 {
                    pending.0.push(entry);
                } else {
                    pending.1 = true;
                    // 在无关桌面事件突发时仍为已确认的岛留出位置。
                    if known
                        && let Some(slot) = pending.0.iter_mut().rev().find(|e| {
                            e.raw != ISLAND.load(Ordering::Acquire)
                                && !LAYERS
                                    .lock()
                                    .unwrap_or_else(|v| v.into_inner())
                                    .contains(&e.raw)
                        })
                    {
                        *slot = entry;
                    }
                }
            }
        }
        if !POSTED.swap(true, Ordering::AcqRel)
            && PostMessageW(Some(hwnd(sink)), DIRTY_MESSAGE, WPARAM(0), LPARAM(0)).is_err()
        {
            POSTED.store(false, Ordering::Release);
        }
    }
}

/// 启动/重新启用时一次性找已显示的宿主；不是定时清扫。
pub fn shell_candidates() -> Vec<isize> {
    unsafe extern "system" fn collect(window: HWND, param: LPARAM) -> BOOL {
        let items = &mut *(param.0 as *mut Vec<isize>);
        if items.len() < 32
            && IsWindowVisible(window).as_bool()
            && ["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"]
                .contains(&class(window).as_str())
        {
            items.push(window.0 as isize);
        }
        TRUE
    }
    let mut items = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut items as *mut _ as isize));
    }
    items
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
/// HWND 坐标始终是锚点基准；DWM 仅诊断，避免动画中切换坐标源。
#[derive(Debug, Clone)]
pub struct IslandAnchor {
    pub hwnd: isize,
    pub pid: u32,
    pub actual: Option<Rect>,
    pub dwm: Option<Rect>,
    pub region: Option<Rect>,
    pub dpi: u32,
    pub monitor: isize,
    pub work: Rect,
    pub hidden: Option<&'static str>,
    pub ws_visible: bool,
    pub iconic: bool,
    pub cloak: Option<u32>,
    pub alpha: Option<u8>,
    pub region_kind: i32,
    pub region_clipped: bool,
    pub display: Option<DisplayPeer>,
    pub topmost: bool,
    pub body: Option<Rect>,
}
impl IslandAnchor {
    pub fn diagnostic(&self) -> String {
        format!(
            "hwnd={:x} pid={} layer={:?} visible={} iconic={} cloak={:?} alpha={:?} hard_hidden={:?} actual={:?} dwm={:?} region_kind={} clipped={} region={:?} body={:?} work={:?} monitor={:x} dpi={}",
            self.hwnd,
            self.pid,
            self.display,
            self.ws_visible,
            self.iconic,
            self.cloak,
            self.alpha,
            self.hidden,
            self.actual,
            self.dwm,
            self.region_kind,
            self.region_clipped,
            self.region,
            self.body,
            self.work,
            self.monitor,
            self.dpi
        )
    }
}
pub fn island_anchor(window: HWND) -> IslandAnchor {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(window).max(96);
        let mut raw = RECT::default();
        let actual = GetWindowRect(window, &mut raw).ok().map(|_| rect(raw));
        let mut frame = RECT::default();
        let dwm = DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut frame as *mut _ as _,
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()
        .map(|_| rect(frame));
        let handle = CreateRectRgn(0, 0, 0, 0);
        let kind = GetWindowRgn(window, handle);
        let mut box_rect = RECT::default();
        let bounded = GetRgnBox(handle, &mut box_rect);
        let _ = DeleteObject(handle.into());
        let region_clipped = actual.is_some_and(|r| {
            box_rect.left < 0 || box_rect.top < 0 || box_rect.right > r.w || box_rect.bottom > r.h
        });
        let region = actual.and_then(|r| {
            // 裁剪交接的本地区域可能越过客户框；只保留与当前 HWND 的交集，绝不跳到预留画布。
            box_rect.left = box_rect.left.max(0);
            box_rect.top = box_rect.top.max(0);
            box_rect.right = box_rect.right.min(r.w);
            box_rect.bottom = box_rect.bottom.min(r.h);
            if kind.0 != ERROR
                && kind != NULLREGION
                && bounded.0 != ERROR
                && bounded != NULLREGION
                && box_rect.right > box_rect.left
                && box_rect.bottom > box_rect.top
            {
                Some(Rect {
                    x: r.x + box_rect.left,
                    y: r.y + box_rect.top,
                    w: box_rect.right - box_rect.left,
                    h: box_rect.bottom - box_rect.top,
                })
            } else {
                None
            }
        });
        let work = work_area(Some(window));
        let mut cloak = 0u32;
        let cloak = DwmGetWindowAttribute(window, DWMWA_CLOAKED, &mut cloak as *mut _ as _, 4)
            .ok()
            .map(|()| cloak);
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        let alpha = (style & WS_EX_LAYERED.0 != 0)
            .then(|| {
                let mut a = 255;
                let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
                (GetLayeredWindowAttributes(window, None, Some(&mut a), Some(&mut flags)).is_ok()
                    && flags.0 & LWA_ALPHA.0 != 0)
                    .then_some(a)
            })
            .flatten();
        let display = display_peer(window, actual);
        let ws_visible = IsWindowVisible(window).as_bool();
        let iconic = IsIconic(window).as_bool();
        let hidden = if pid == 0 || !IsWindow(Some(window)).as_bool() {
            Some("gone")
        } else if !ws_visible {
            Some("WS_VISIBLE=0")
        } else if iconic {
            Some("minimized")
        } else if cloak.is_some_and(|v| v != 0) {
            Some("cloaked")
        }
        // 极小退场帧的位置不足以确定整窗出屏。多屏以实际相交的显示器为准；
        // rcWork 仅用于摆放，不因可见岛位于工作区外的保留带而判隐藏。
        else if actual.is_some_and(|r| {
            daozai_cc_core::island::usable_size(r, dpi)
                && MonitorFromRect(&raw, MONITOR_DEFAULTTONULL).is_invalid()
        }) {
            Some("off-screen")
        } else {
            daozai_cc_core::island::render_hidden(
                kind == NULLREGION,
                actual.is_some_and(|r| r.w == 0 || r.h == 0),
                alpha,
                display.map(|d| d.visible),
            )
        };
        IslandAnchor {
            hwnd: window.0 as isize,
            pid,
            actual,
            dwm,
            region,
            dpi,
            monitor: work.1.0 as isize,
            work: work.0,
            hidden,
            display,
            ws_visible,
            iconic,
            cloak,
            alpha,
            region_kind: kind.0,
            region_clipped,
            topmost: style & WS_EX_TOPMOST.0 != 0,
            body: None,
        }
    }
}
/// 岛窗口树及已知同进程渲染层的事件才触发高优先级跟随；底板显隐仅作唤醒。
pub fn is_island_event(window: HWND) -> bool {
    let root = ISLAND.load(Ordering::Acquire);
    if root == 0 {
        return false;
    }
    unsafe {
        let (mut a, mut b) = (0, 0);
        GetWindowThreadProcessId(window, Some(&mut a));
        GetWindowThreadProcessId(hwnd(root), Some(&mut b));
        if a == 0 || a != b {
            return false;
        }
        if window == hwnd(root) || IsChild(hwnd(root), window).as_bool() {
            return true;
        }
        match class(window).as_str() {
            "DaozaiLayeredDisplay" => {
                remember_layer(window);
                true
            }
            "DaozaiGlassBackdrop" => true,
            _ => false,
        }
    }
}
pub struct IslandMatch {
    pub candidates: Vec<isize>,
    pub selected: Option<isize>,
    pub anchor: Option<IslandAnchor>,
    pub error: Option<String>,
}
pub fn find_island(config: &Island, previous: Option<isize>) -> IslandMatch {
    struct Search<'a> {
        config: &'a Island,
        found: Vec<isize>,
    }
    unsafe extern "system" fn enumerate(window: HWND, param: LPARAM) -> BOOL {
        let search = &mut *(param.0 as *mut Search<'_>);
        let mut owner = 0;
        GetWindowThreadProcessId(window, Some(&mut owner));
        if owner != GetCurrentProcessId() && title(window) == search.config.window_title {
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            let path = process_path(pid).unwrap_or_default();
            if (search.config.process_hint.is_empty()
                || path
                    .to_lowercase()
                    .ends_with(&search.config.process_hint.to_lowercase()))
                && search.found.len() < 32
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
    if let Some(raw) = selected {
        discover_layers(hwnd(raw));
    }
    let mut anchor = selected.map(|h| island_anchor(hwnd(h)));
    // 部分应用交替显示同名顶层窗。仅接续已确认进程中唯一可见、同名且通过进程提示的替身。
    // 多个可见候选仍保留原选择，不按 Z 序猜测。
    if let Some(old) = anchor.as_ref().filter(|a| a.hidden.is_some() && a.pid != 0) {
        let mut visible = search
            .found
            .iter()
            .filter(|raw| **raw != old.hwnd)
            .map(|raw| island_anchor(hwnd(*raw)))
            .filter(|a| {
                a.pid == old.pid
                    && a.hidden.is_none()
                    && a.actual
                        .is_some_and(|r| daozai_cc_core::island::usable_size(r, a.dpi))
            });
        if let Some(next) = visible.next()
            && visible.next().is_none()
        {
            anchor = Some(next);
        }
    }
    let selected = anchor.as_ref().map(|a| a.hwnd);
    IslandMatch {
        candidates: search.found,
        selected,
        anchor,
        error,
    }
}

/// 用于标题变更事件的廉价初筛，不在回调中打开进程或读取 Shell 图标。
pub fn may_be_app_window(window: HWND) -> bool {
    unsafe {
        let ex = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        IsWindowVisible(window).as_bool()
            && (ex & WS_EX_APPWINDOW.0 != 0
                || ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) == 0
                    && !GetWindow(window, GW_OWNER).is_ok_and(|owner| !owner.is_invalid()))
    }
}

pub fn enumerate_apps(island: Option<isize>) -> Vec<App> {
    struct Context {
        own: u32,
        island: Option<isize>,
        apps: HashMap<String, App>,
        count: usize,
    }
    unsafe extern "system" fn enumerate(window: HWND, param: LPARAM) -> BOOL {
        let ctx = &mut *(param.0 as *mut Context);
        if ctx.count >= 1024 {
            return FALSE;
        }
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
        // Electron/未打包Win32往往仅在窗口属性存储设置AUMID，进程API可能返回空。
        let aumid = window_app_id(window)
            .or_else(|| app_id(app_pid))
            .unwrap_or_default();
        if exe.is_empty() && aumid.is_empty() {
            return TRUE;
        }
        let key = if !aumid.is_empty() {
            format!("aumid:{}", aumid.to_lowercase())
        } else {
            format!("exe:{}", exe.to_lowercase())
        };
        if ctx.apps.len() >= 256 && !ctx.apps.contains_key(&key) {
            return TRUE;
        }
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
        if app.windows.len() >= 64 {
            return TRUE;
        }
        ctx.count += 1;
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
        count: 0,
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
fn window_app_id(window: HWND) -> Option<String> {
    use windows::Win32::{
        System::Com::{CoTaskMemFree, StructuredStorage::PropVariantToStringAlloc},
        UI::Shell::PropertiesSystem::*,
    };
    unsafe {
        let props: IPropertyStore = SHGetPropertyStoreForWindow(window).ok()?;
        let mut key = PROPERTYKEY::default();
        PSGetPropertyKeyFromName(w!("System.AppUserModel.ID"), &mut key).ok()?;
        let text = PropVariantToStringAlloc(&props.GetValue(&key).ok()?).ok()?;
        let value = text.to_string().ok();
        CoTaskMemFree(Some(text.0 as _));
        value.filter(|v| !v.is_empty())
    }
}
/// 从已知应用组取点击时仍属相同 PID 的窗口；MRU 顺序不变，最小化标志不取缓存。
pub fn live_group(group: &[AppWindow]) -> (Vec<AppWindow>, isize) {
    unsafe {
        let fg = GetForegroundWindow();
        let live = group
            .iter()
            .filter_map(|w| {
                let h = hwnd(w.handle);
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid == 0 || pid != w.pid || !IsWindowVisible(h).as_bool() {
                    return None;
                }
                let mut w = w.clone();
                w.minimized = IsIconic(h).as_bool();
                Some(w)
            })
            .collect();
        (live, fg.0 as isize)
    }
}
pub fn minimize_foreground(w: &AppWindow) -> bool {
    unsafe {
        let h = hwnd(w.handle);
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        pid != 0
            && pid == w.pid
            && GetForegroundWindow() == h
            && !IsIconic(h).as_bool()
            && ShowWindowAsync(h, SW_MINIMIZE).as_bool()
    }
}
pub fn activate(window: &AppWindow) -> bool {
    activate_detailed(window, |_| {})
}
pub fn activate_detailed(window: &AppWindow, mut log: impl FnMut(&str)) -> bool {
    unsafe {
        let target = hwnd(window.handle);
        let mut pid = 0;
        let target_thread = GetWindowThreadProcessId(target, Some(&mut pid));
        log(&format!(
            "window hwnd={:x} expected_pid={} actual_pid={} class={:?} exe={:?}",
            window.handle,
            window.pid,
            pid,
            class(target),
            process_path(pid)
                .unwrap_or_default()
                .rsplit('\\')
                .next()
                .unwrap_or("")
        ));
        if !IsWindow(Some(target)).as_bool() || pid != window.pid {
            log("window rejected: destroyed or PID changed");
            return false;
        }
        if IsIconic(target).as_bool() {
            let restore = ShowWindowAsync(target, SW_RESTORE);
            log(&format!(
                "ShowWindowAsync restore={} win32={:?}",
                restore.as_bool(),
                GetLastError()
            ));
        }
        let allowed = AllowSetForegroundWindow(pid);
        log(&format!("AllowSetForegroundWindow={allowed:?}"));
        let current = GetCurrentThreadId();
        let foreground_thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        struct Attached(u32, u32);
        impl Drop for Attached {
            fn drop(&mut self) {
                unsafe {
                    let _ = AttachThreadInput(self.0, self.1, false);
                }
            }
        }
        let mut attach = |thread| {
            if thread != 0 && thread != current {
                let ok = AttachThreadInput(current, thread, true).as_bool();
                log(&format!(
                    "AttachThreadInput current={current} target={thread} ok={ok} win32={:?}",
                    GetLastError()
                ));
                if ok {
                    return Some(Attached(current, thread));
                }
            }
            None
        };
        let _front = attach(foreground_thread);
        let _target = if target_thread != foreground_thread {
            attach(target_thread)
        } else {
            None
        };
        let top = BringWindowToTop(target);
        let ok = SetForegroundWindow(target).as_bool();
        let last_error = GetLastError();
        let actual = GetForegroundWindow() == target;
        log(&format!(
            "BringWindowToTop={top:?} SetForegroundWindow={ok} foreground_matches={actual} win32={last_error:?}"
        ));
        actual
    }
}

// 编号：1：新增
// 主要修改内容：实现岛仔发现/隐藏跟随、窗口事件、应用聚合及受限前台切换。
// 修改目的：只读取第三方窗口，所有位置操作只作用于本程序；输入队列附加自动解绑。

// 编号：2：修改
// 主要修改内容：窗口事件合并到 128 项，位置钩子仅订阅岛进程；应用/窗口/候选列表增加硬上限。
// 修改目的：避免全局位置事件洪泛、OS 消息堆积和无界元数据列表。
// 完成后简述：事件溢出标记触发低频完整重扫，正常跟随只读取缓存的岛 HWND。

// 编号：2：修改
// 主要修改内容：岛状态事件与实际 HWND 矩形/区域/微小尺寸检查；排除自身候选，Shell 位置钩子按 PID/类过滤。
// 修改目的：设置打开后不因 DWM 缓存重新显示已隐藏尾巴，捕捉 toast 入场位置变化。
// 完成后简述：不做全局高频位置扫描，未知纯自绘透明仍需实机诊断。

// 编号：4：修改
// 主要修改内容：1A 统一 HWND/区域锚点快照，DWM 只诊断；同 PID 窗口树位置事件直达。
// 修改目的：消除动画期间矩形来源切换及子窗尺寸事件遗漏。
// 完成后简述：可见边距 DIP 校准，不注入/修改岛仔，无位置动画。

// 编号：4：修改
// 主要修改内容：岛真实隐藏与暂态几何分离；前台激活增加恢复/授权/附加/置顶顺序和诊断回调。
// 修改目的：避免展开过渡帧销毁画布，兼容通知点击的前台限制。
// 完成后简述：线程附加RAII解绑，只激活经PID核对的应用窗口；不触及任务栏。

// 编号：5：修改；主要修改内容：单次采集窗口可见证据和几何、过滤自身 PID；修改目的：把合成信号与真正隐藏分开；完成后简述：DWM 边框和分层 alpha 只供诊断，不作为隐藏依据。

// 编号：6：修改；主要修改内容：关联同线程分层显示窗、识别空区域、按相对层级摆位，点击时核验前台 PID；修改目的：区分隐藏与合成交接；完成后简述：只移动自家浮层，最小化仅作用于用户点击的应用。

// 编号：7：修改；主要修改内容：合并窗口事件时保留首个系统时间戳；修改目的：可诊断投递延迟，不增加钩子。

// 编号：8：修改；主要修改内容：WinEvent 回调仅按来源入有界队列，保留最早时间和合并数；修改目的：先交付岛事件，跨进程过滤与读取留给 UI。
