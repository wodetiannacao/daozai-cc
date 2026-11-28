use super::{app_launch, device_lists, media};
use super::{
    desktop::{self, Hooks},
    glass::Style,
    graphics::*,
    icons::{Bitmap, IconWorker},
    mouse::{self, MouseHook},
    notification::{self, Feed, Suppressor},
    settings::{self, Settings},
    store::Store,
    system::{self, Backend, Command},
    util::*,
    wake::{self, Wake},
};
use daozai_cc_core::devices::{Kind, Selection, VISIBLE_ROWS};
use daozai_cc_core::{
    cache::Cache,
    config::{Config, Hotkey},
    layout::{self, Rect, TailLayout},
    model::{App, AppWindow, RecentApps},
    notifications::NotificationQueue,
};
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::*, RemoteDesktop::*, Threading::*, WinRT::*},
        UI::{
            Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*,
        },
    },
    core::*,
};

const OPEN_SETTINGS: u32 = WM_APP + 11;
const SEND_TEST: u32 = WM_APP + 12;
// 原生子控件用 SendMessage 同步发送 WM_COMMAND/WM_CLOSE 等，必须转为排队事件。
// 不在 WndProc 借用 Controller，避免 SetWindowPos/MessageBox 造成 &mut 重入。
const RELAY_BASE: u32 = WM_APP + 0x1000;
const HOTKEY_BASE: i32 = 700;
const MAINTENANCE: usize = 1;
const WORK: usize = 2;
const NOTICE: usize = 3;
const CORNER: usize = 4;
const TOAST: usize = 5;
const FEEDBACK: usize = 6;
const MUSIC_HOVER: usize = 7;
const MUSIC_DISMISS: usize = 8;
const MUSIC_PROGRESS: usize = 9;
const FOLLOW_RECHECK: usize = 10;
const SHELL_RECHECK: usize = 11;
const MUSIC: isize = 4;
const MUSIC_POPUP: isize = 5;
const TAIL: isize = 1;
const PANEL: isize = 2;
const OVERFLOW: isize = 3;
const BANNER: isize = 10;
#[derive(Clone)]
enum Action {
    Toggle,
    Settings,
    Uri(&'static str),
    Wifi,
    Bluetooth,
    Media(u8),
    MusicPlayer,
    MusicVolume,
    MusicMute,
    PinToggle(String),
    Volume,
    Mute,
    Brightness,
    App(String),
    Window(AppWindow),
    More,
    CloseNotice(usize),
    OpenNotice(usize),
    OpenDevices(Kind),
    DeviceBack,
    DeviceRefresh,
    DeviceRow(device_lists::Operation),
}
#[derive(Clone)]
struct Hit {
    rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    action: Action,
    label: String,
}
/// 同一消息内提交左右两个窗口；失败时逐项回退，不丢弃位置。
#[derive(Clone, Copy)]
struct Placement {
    content: Rect,
    dpi: u32,
    topmost: bool,
    window: HWND,
    after: HWND,
    rect: Rect,
    flags: SET_WINDOW_POS_FLAGS,
}
fn side_change(old: Option<Rect>, new: Option<Rect>) -> &'static str {
    match (old, new) {
        (None, Some(_)) => "show",
        (Some(_), None) => "hide",
        (x, y) if x != y => "move/resize",
        _ => "unchanged",
    }
}
fn apply_batch(items: &[Placement]) -> Result<()> {
    unsafe {
        let mut batch = BeginDeferWindowPos(items.len() as i32)?;
        for i in items {
            batch = DeferWindowPos(
                batch,
                i.window,
                Some(i.after),
                i.rect.x,
                i.rect.y,
                i.rect.w,
                i.rect.h,
                i.flags,
            )?;
        }
        EndDeferWindowPos(batch)
    }
}
struct Surface {
    window: HWND,
    canvas: Option<Canvas>,
    device: Rc<DevicePool>,
    rect: Rect,
    dpi: u32,
    shown: bool,
    topmost: bool,
    style: Style,
    side: bool,
    keyboard_focus: bool,
    hover_hit: Option<usize>,
    hits: Vec<Hit>,
    focus: usize,
}
impl Surface {
    fn new(instance: HINSTANCE, device: Rc<DevicePool>, kind: isize, title: &str) -> Result<Self> {
        unsafe {
            let passive = [TAIL, MUSIC, MUSIC_POPUP].contains(&kind) || kind >= BANNER;
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_TOPMOST
                    | if passive {
                        WS_EX_NOACTIVATE
                    } else {
                        WINDOW_EX_STYLE(0)
                    },
                w!("DaozaiCC.Surface"),
                PCWSTR(wide(title).as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )?;
            SetWindowLongPtrW(window, GWLP_USERDATA, kind);
            let style = match kind {
                TAIL => Style::TAIL,
                PANEL => Style::PANEL,
                OVERFLOW => Style::POPUP,
                MUSIC => Style::MUSIC,
                MUSIC_POPUP => Style::MUSIC_POPUP,
                _ => Style::NOTICE,
            };

            Ok(Self {
                window,
                canvas: None,
                device,
                rect: Rect::default(),
                dpi: 96,
                shown: false,
                topmost: true,
                style,
                side: [TAIL, MUSIC].contains(&kind),
                keyboard_focus: false,
                hover_hit: None,
                hits: Vec::new(),
                focus: 0,
            })
        }
    }
    fn plan(&self, rect: Rect, dpi: u32, topmost: bool) -> Option<Placement> {
        if self.shown && (self.rect, self.dpi, self.topmost) == (rect, dpi, topmost) {
            return None;
        }
        let pad = layout::px(self.style.pad, dpi);
        let mut flags = SWP_NOACTIVATE;
        if !self.shown {
            flags |= SWP_SHOWWINDOW;
        }
        if self.topmost == topmost {
            flags |= SWP_NOZORDER;
        }
        if self.side
            && self.shown
            && (self.rect.w, self.rect.h, self.dpi, self.topmost) == (rect.w, rect.h, dpi, topmost)
        {
            flags |= SWP_NOSIZE | SWP_NOREDRAW;
        }
        Some(Placement {
            window: self.window,
            after: if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            rect: Rect {
                x: rect.x - pad,
                y: rect.y - pad,
                w: rect.w + pad * 2,
                h: rect.h + pad * 2,
            },
            flags,
            content: rect,
            dpi,
            topmost,
        })
    }
    fn side_plan(
        &self,
        rect: Rect,
        dpi: u32,
        topmost: bool,
        anchor: Option<&desktop::IslandAnchor>,
    ) -> Option<Placement> {
        let planned = self.plan(rect, dpi, topmost);
        let Some(a) = anchor.filter(|a| {
            a.hidden.is_none()
                && (a.actual.is_some_and(|r| r.intersects(rect))
                    || a.display
                        .is_some_and(|d| d.visible && d.rect.intersects(rect)))
        }) else {
            return planned;
        };
        let front = a.display.filter(|d| d.visible).map_or(a.hwnd, |d| d.hwnd);
        let Some(after) = desktop::above_island(self.window, hwnd(front), topmost) else {
            return planned;
        };
        let mut item = planned.unwrap_or(Placement {
            content: rect,
            dpi,
            topmost,
            window: self.window,
            after,
            rect,
            flags: SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        });
        item.after = after;
        item.flags &= !SWP_NOZORDER;
        Some(item)
    }
    fn place(&mut self, rect: Rect, dpi: u32, topmost: bool) -> Result<()> {
        if let Some(item) = self.plan(rect, dpi, topmost) {
            self.place_one(item)?;
        }
        Ok(())
    }
    fn place_one(&mut self, i: Placement) -> Result<()> {
        unsafe {
            SetWindowPos(
                i.window,
                Some(i.after),
                i.rect.x,
                i.rect.y,
                i.rect.w,
                i.rect.h,
                i.flags,
            )?;
        }
        self.placed(i);
        Ok(())
    }
    fn placed(&mut self, item: Placement) {
        let rect = item.content;
        let dpi = item.dpi;
        let resized = (self.rect.w, self.rect.h, self.dpi) != (rect.w, rect.h, dpi);
        let show = !self.shown;
        self.rect = rect;
        self.dpi = dpi;
        self.topmost = item.topmost;
        self.shown = true;
        if resized {
            unsafe {
                // 只有黑色尾巴需要非矩形命中区。玻璃窗使用合成器圆角，阴影外围保持透明。
                if self.style.sigma == 0. {
                    let dot = CreateEllipticRgn(
                        0,
                        layout::px(5., dpi),
                        layout::px(30., dpi),
                        layout::px(35., dpi),
                    );
                    if rect.w > layout::px(36., dpi) {
                        let tail = CreateRoundRectRgn(
                            layout::px(36., dpi),
                            0,
                            rect.w + 1,
                            rect.h + 1,
                            layout::px(40., dpi),
                            layout::px(40., dpi),
                        );
                        CombineRgn(Some(dot), Some(dot), Some(tail), RGN_OR);
                        let _ = DeleteObject(tail.into());
                    }
                    if SetWindowRgn(self.window, Some(dot), false) == 0 {
                        let _ = DeleteObject(dot.into());
                    }
                }
            }
        }
        if resized || show {
            self.invalidate();
        }
    }
    fn ensure_canvas(&mut self) -> Result<()> {
        if self.canvas.is_none() {
            self.canvas = Some(Canvas::new(
                self.device.get()?,
                self.window,
                self.dpi,
                self.style,
            )?);
        }
        Ok(())
    }
    fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.window, SW_HIDE);
            }
            self.shown = false;
        }
        self.canvas = None;
        self.hits.clear();
        self.keyboard_focus = false;
        self.hover_hit = None;
    }
    fn invalidate(&self) {
        if self.shown {
            unsafe {
                let _ = InvalidateRect(Some(self.window), None, false);
            }
        }
    }
    fn hit(&self, x: f32, y: f32) -> Option<(Action, f32)> {
        self.hits
            .iter()
            .rev()
            .find(|h| {
                x >= h.rect.left && x <= h.rect.right && y >= h.rect.top && y <= h.rect.bottom
            })
            .map(|h| (h.action.clone(), x))
    }
    fn add(
        &mut self,
        r: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
        action: Action,
        label: &str,
    ) {
        self.hits.push(Hit {
            rect: r,
            action,
            label: label.into(),
        });
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        self.canvas = None;
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // 回调只处理无需业务状态的消息；所有 App 可变借用仅在外层消息循环中。
    match message {
        WM_NCCALCSIZE if GetWindowLongPtrW(window, GWLP_USERDATA) != 0 => LRESULT(0),
        WM_NCHITTEST if GetWindowLongPtrW(window, GWLP_USERDATA) != 0 => {
            let kind = GetWindowLongPtrW(window, GWLP_USERDATA);
            let pad = layout::px(
                if kind == PANEL || kind == MUSIC_POPUP {
                    14.
                } else if kind == TAIL || kind == MUSIC {
                    0.
                } else {
                    12.
                },
                GetDpiForWindow(window),
            );
            let mut r = RECT::default();
            let _ = GetWindowRect(window, &mut r);
            let x = l.0 as u16 as i16 as i32 - r.left - pad;
            let y = (l.0 >> 16) as u16 as i16 as i32 - r.top - pad;
            let radius = layout::px(
                if kind == PANEL {
                    26.
                } else if kind == TAIL {
                    0.
                } else if kind == MUSIC {
                    15.
                } else if kind == MUSIC_POPUP {
                    22.
                } else {
                    20.
                },
                GetDpiForWindow(window),
            );
            if layout::rounded_contains(
                x as f32,
                y as f32,
                (r.right - r.left - 2 * pad) as f32,
                (r.bottom - r.top - 2 * pad) as f32,
                radius as f32,
            ) {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_COMMAND | WM_CLOSE | WM_SIZE | WM_VSCROLL | WM_CAPTURECHANGED | WM_WTSSESSION_CHANGE
        | WM_DISPLAYCHANGE => {
            let _ = PostMessageW(Some(window), RELAY_BASE + message, w, l);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // 锚点拥有左右窗口的位置与 DPI；拒绝系统第二次用建议矩形覆盖同批移动。
            let kind = GetWindowLongPtrW(window, GWLP_USERDATA);
            if ![TAIL, MUSIC, MUSIC_POPUP].contains(&kind) && l.0 != 0 {
                let r = *(l.0 as *const RECT);
                let _ = SetWindowPos(
                    window,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let _ = PostMessageW(Some(window), RELAY_BASE + message, w, LPARAM(0));
            LRESULT(0)
        }
        WM_MOUSEACTIVATE
            if {
                let kind = GetWindowLongPtrW(window, GWLP_USERDATA);
                [TAIL, MUSIC, MUSIC_POPUP].contains(&kind) || kind >= BANNER
            } =>
        {
            LRESULT(MA_NOACTIVATE as isize)
        }
        WM_ERASEBKGND if GetWindowLongPtrW(window, GWLP_USERDATA) != 0 => LRESULT(1),
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION if w.0 != 0 => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, w, l),
    }
}
enum Popup {
    Apps,
    Windows(String),
}
struct Controller {
    host: HWND,
    store: Store,
    config: Config,
    settings: Settings,
    tail: Surface,
    music: Surface,
    music_popup: Surface,
    media: media::Service,
    media_snapshot: media::Snapshot,
    music_hover: Option<Instant>,
    music_leave: Option<Instant>,
    progress_at: Option<Instant>,
    panel: Surface,
    overflow: Surface,
    banners: Vec<Surface>,
    hooks: Option<Hooks>,
    backend: Backend,
    feed: Feed,
    suppress: Suppressor,
    snapshot: system::Snapshot,
    device_worker: device_lists::Worker,
    device_selection: Selection,
    device_page: Option<device_lists::Page>,
    device_scroll: usize,
    apps: Vec<App>,
    recent: RecentApps,
    icons: IconWorker,
    icon_images: Cache<String, Bitmap>,
    logos: HashMap<String, Bitmap>,
    island: Option<isize>,
    island_pid: u32,
    island_rect: Option<Rect>,
    island_anchor: Option<desktop::IslandAnchor>,
    // 与缓存几何一起保留其目标和显示器，避免在复核/重现时把副屏坐标套到主屏。
    last_good_anchor: Option<desktop::IslandAnchor>,
    follow_visibility: daozai_cc_core::island::FollowVisibility,
    shape: daozai_cc_core::island::ShapeSettle,
    shell_recheck: Option<Instant>,
    late_region_ms: Option<u64>,
    region_bounds: daozai_cc_core::island::RegionBounds,
    follow_clock: Instant,
    follow_log: super::follow_log::FollowLog,
    follow_at: Option<Instant>,
    island_status: String,
    tail_layout: Option<TailLayout>,
    work: Rect,
    monitor: isize,
    control_monitor: isize,
    dpi: u32,
    apps_dirty: bool,
    last_apps: Instant,
    queue: NotificationQueue,
    notification_healthy: bool,
    notification_status: String,
    popup: Option<Popup>,
    popup_scroll: usize,
    panel_open: bool,
    panel_from_dot: bool,
    opened_at: Instant,
    hotkey_id: Option<i32>,
    hotkey_serial: i32,
    corner_since: Option<Instant>,
    corner_fired: bool,
    feedback: String,
    feedback_until: Instant,
    locked: bool,
    drag: Option<Action>,
    last_drag: Instant,
    last_tick: Instant,
    suppression_armed: bool,
    wake: Wake,
    mouse: MouseHook,
    mouse_key: Option<(bool, Option<isize>, u32)>,
    discover_island: bool,
    last_discovery: Instant,
    hovered: Option<usize>,
    timers: HashMap<usize, Instant>,
    notification_unready_since: Option<Instant>,
}

pub fn run() -> std::result::Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        RoInitialize(RO_INIT_SINGLETHREADED).map_err(|e| e.to_string())?;
    }
    let result = (|| {
        let _dispatcher = if windows::System::DispatcherQueue::GetForCurrentThread().is_err() {
            Some(
                unsafe {
                    CreateDispatcherQueueController(DispatcherQueueOptions {
                        dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                        threadType: DQTYPE_THREAD_CURRENT,
                        apartmentType: DQTAT_COM_NONE,
                    })
                }
                .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        run_inner()
    })();
    unsafe {
        RoUninitialize();
    }
    result
}
fn run_inner() -> std::result::Result<(), String> {
    let mut explicit = None;
    let mut show_settings = false;
    let mut send_test = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--settings" => show_settings = true,
            "--test-notification" => send_test = true,
            "--config" => {
                explicit = Some(PathBuf::from(args.next().ok_or("--config 后需要配置路径")?))
            }
            "--help" | "-h" => {
                info(
                    HWND::default(),
                    "岛仔控制中心\n--settings 打开设置\n--config 路径 指定 TOML（相对 EXE）\n--test-notification 发送真实 Windows 测试通知\nWin+Alt+C 打开控制中心",
                );
                return Ok(());
            }
            _ => return Err(format!("未知参数：{arg}")),
        }
    }
    let store = Store::new(explicit.as_deref())?;
    let mut config = match store.load() {
        Ok(c) => c,
        Err(e) => {
            fatal(&format!(
                "{e}\n原配置已保留，请修正后重启。\n{}",
                store.path.display()
            ));
            let _ = open_file(&store.path);
            return Ok(());
        }
    };
    let mut hasher = DefaultHasher::new();
    store
        .path
        .to_string_lossy()
        .to_lowercase()
        .hash(&mut hasher);
    let identity = format!("DaozaiCC.{:016x}", hasher.finish());
    let mutex = unsafe {
        Handle(
            CreateMutexW(
                None,
                false,
                PCWSTR(wide(&format!("Local\\{identity}")).as_ptr()),
            )
            .map_err(|e| e.to_string())?,
        )
    };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        for _ in 0..20 {
            if let Ok(window) =
                unsafe { FindWindowW(w!("DaozaiCC.Controller"), PCWSTR(wide(&identity).as_ptr())) }
            {
                unsafe {
                    let _ = PostMessageW(
                        Some(window),
                        if send_test { SEND_TEST } else { OPEN_SETTINGS },
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        return Err("程序正在启动或同配置实例尚未退出，请稍后重试".into());
    }
    let recovered = match store.recover_suppression(&mut config) {
        Ok(recovered) => recovered,
        Err(e) => {
            config.notifications.hide_native_toasts = false;
            config.notifications.validated_environment = None;
            store.log(&format!("恢复标记无法清理，已在本次会话禁用兼容抑制：{e}"));
            true
        }
    };
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None).map_err(|e| e.to_string())?.into() };
    unsafe {
        for (name, background) in [
            (w!("DaozaiCC.Controller"), HBRUSH::default()),
            (w!("DaozaiCC.Surface"), HBRUSH::default()),
            (w!("DaozaiCC.Settings"), GetSysColorBrush(COLOR_WINDOW)),
        ] {
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: name,
                lpfnWndProc: Some(window_proc),
                hCursor: LoadCursorW(None, IDC_ARROW).map_err(|e| e.to_string())?,
                hbrBackground: background,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread().to_string());
            }
        }
    }
    let host = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("DaozaiCC.Controller"),
            PCWSTR(wide(&identity).as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
        .map_err(|e| e.to_string())?
    };
    let result = Controller::new(host, instance, store, config);
    let mut app = match result {
        Ok(app) => app,
        Err(e) => {
            unsafe {
                let _ = DestroyWindow(host);
            }
            return Err(e.to_string());
        }
    };
    if recovered {
        app.feedback("上次兼容抑制异常结束，已关闭并清除资格。请先检查原生横幅，再重新验收。");
        show_settings = true;
    }
    if let Err(e) = app.bind_hotkey(&app.config.hotkey.clone()) {
        app.feedback(&e);
        show_settings = true;
    }
    app.follow().map_err(|e| e.to_string())?;
    app.refresh_apps().map_err(|e| e.to_string())?;
    app.after_message();
    if show_settings || app.island.is_none() {
        app.show_settings();
    }
    if send_test && let Err(e) = notification::test_toast() {
        app.feedback(&e.to_string());
    }
    unsafe {
        if SetTimer(Some(host), MAINTENANCE, 5000, None) == 0 {
            return Err("无法创建界面定时器".into());
        }
        if WTSRegisterSessionNotification(host, NOTIFY_FOR_THIS_SESSION).is_err() {
            app.store.log("锁屏事件注册失败，切换桌面时请检查通知隐私");
        }
        let mut message = MSG::default();
        loop {
            let result = GetMessageW(&mut message, None, 0, 0).0;
            if result <= 0 {
                if result == -1 {
                    app.store.log("Windows 消息循环错误");
                }
                break;
            }
            let handled = app.handle(&message);
            app.after_message();
            if handled {
                continue;
            }
            if IsWindowVisible(app.settings.hwnd).as_bool()
                && IsDialogMessageW(app.settings.hwnd, &message).as_bool()
            {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        for id in [
            MAINTENANCE,
            WORK,
            NOTICE,
            CORNER,
            TOAST,
            FEEDBACK,
            MUSIC_HOVER,
            MUSIC_DISMISS,
            MUSIC_PROGRESS,
            FOLLOW_RECHECK,
            SHELL_RECHECK,
        ] {
            let _ = KillTimer(Some(host), id);
        }
        let _ = WTSUnRegisterSessionNotification(host);
    }
    drop(app);
    unsafe {
        let _ = DestroyWindow(host);
    }
    drop(mutex);
    Ok(())
}

impl Controller {
    fn new(host: HWND, instance: HINSTANCE, store: Store, config: Config) -> Result<Self> {
        let device = Rc::new(DevicePool::default());
        let settings = Settings::new(instance, &config)?;
        let tail = Surface::new(instance, device.clone(), TAIL, "岛仔控制中心入口与最近应用")?;
        let music = Surface::new(instance, device.clone(), MUSIC, "音乐与同步歌词")?;
        let music_popup = Surface::new(instance, device.clone(), MUSIC_POPUP, "音乐控台")?;
        let panel = Surface::new(instance, device.clone(), PANEL, "岛仔控制中心")?;
        let overflow = Surface::new(instance, device.clone(), OVERFLOW, "最近运行的应用")?;
        let mut banners = Vec::new();
        for i in 0..5 {
            banners.push(Surface::new(
                instance,
                device.clone(),
                BANNER + i,
                "系统通知",
            )?);
        }
        let (work, monitor) = desktop::work_area(None);
        let now = Instant::now();
        let follow_log = super::follow_log::FollowLog::new(store.data.join("logs/follow.log"));
        let suppress = Suppressor::new(store.data.join("logs").join("toast-hide.log"));
        suppress.record("0.1.3 自动兼容隐藏；无需旧测试资格；候选标题/用户目录脱敏");
        settings.populate(&config, suppress.qualified(&config.notifications));
        let wake = Wake::new(host);
        let feed = Feed::start(wake.clone(), !config.notifications.enabled);
        let media = media::Service::start(wake.clone(), config.music.clone());
        let backend = Backend::start(wake.clone());
        backend.configure_brightness(config.brightness.clone());
        Ok(Self {
            host,
            store,
            config,
            settings,
            tail,
            music,
            music_popup,
            media,
            media_snapshot: Default::default(),
            music_hover: None,
            music_leave: None,
            progress_at: None,
            panel,
            overflow,
            banners,
            hooks: Some(Hooks::new(host)),
            backend,
            device_worker: device_lists::Worker::start(wake.clone()),
            device_selection: Selection::default(),
            device_page: None,
            device_scroll: 0,
            feed,
            suppress,
            snapshot: Default::default(),
            apps: Vec::new(),
            recent: Default::default(),
            icons: IconWorker::new(wake.clone()),
            icon_images: Cache::new(64, 2 * 1024 * 1024),
            logos: HashMap::new(),
            island: None,
            island_pid: 0,
            island_rect: None,
            island_anchor: None,
            last_good_anchor: None,
            follow_visibility: Default::default(),
            shape: Default::default(),
            shell_recheck: None,
            late_region_ms: None,
            region_bounds: Default::default(),
            follow_clock: Instant::now(),
            follow_log,
            follow_at: None,
            island_status: String::new(),
            tail_layout: None,
            work,
            monitor: monitor.0 as isize,
            control_monitor: monitor.0 as isize,
            dpi: 96,
            apps_dirty: true,
            last_apps: now - Duration::from_secs(10),
            queue: Default::default(),
            notification_healthy: false,
            notification_status: "通知尚未授权".into(),
            popup: None,
            popup_scroll: 0,
            panel_open: false,
            panel_from_dot: false,
            opened_at: now,
            hotkey_id: None,
            hotkey_serial: HOTKEY_BASE,
            corner_since: None,
            corner_fired: false,
            feedback: String::new(),
            feedback_until: now,
            locked: false,
            drag: None,
            last_drag: now,
            last_tick: now,
            suppression_armed: false,
            wake,
            mouse: MouseHook::new(host),
            mouse_key: None,
            discover_island: true,
            last_discovery: now - Duration::from_secs(60),
            hovered: None,
            timers: HashMap::new(),
            notification_unready_since: Some(now),
        })
    }
    fn feedback(&mut self, text: &str) {
        self.feedback = text.chars().take(220).collect();
        self.feedback_until = Instant::now() + Duration::from_secs(12);
        self.store.log(text);
        self.panel.invalidate();
        self.update_status();
    }
    fn update_status(&self) {
        let suppression =
            if let Some(reason) = &self.config.notifications.suppression_disabled_reason {
                format!("已自动停用：{reason}")
            } else if !self.config.notifications.enabled
                || !self.config.notifications.hide_native_toasts
            {
                "未启用原生横幅隐藏".into()
            } else {
                "已启用自动兼容隐藏（失败会停用，无需测试资格）".into()
            };
        self.settings.status(&format!(
            "{}\r\n{}；{}\r\n隐藏日志：{}\r\n点击日志：{}\r\n跟随日志：{}\r\n亮度：{} · {}\r\n{}",
            self.island_status,
            self.notification_status,
            suppression,
            self.suppress.log_path().display(),
            self.store
                .data
                .join("logs")
                .join("notice-activate.log")
                .display(),
            self.store.data.join("logs/follow.log").display(),
            self.snapshot.brightness_name,
            self.snapshot.brightness_detail,
            if self.feedback_until > Instant::now() {
                &self.feedback
            } else {
                "日志不含通知正文；自定义通知库快照读后清理。"
            }
        ));
    }
    fn show_settings(&mut self) {
        if let Err(e) = self.follow() {
            self.store.log(&format!("打开设置前跟随检查失败：{e}"));
        }
        self.settings.populate(
            &self.config,
            self.suppress.qualified(&self.config.notifications),
        );
        self.update_status();
        self.settings.running_apps(&self.apps);
        if let Some(anchor) = &self.island_anchor {
            self.store.log(&anchor.diagnostic());
        }
        self.settings.show();
        if let Err(e) = self.follow() {
            self.store.log(&format!("打开设置后跟随检查失败：{e}"));
        }
    }
    fn bind_hotkey(&mut self, text: &str) -> std::result::Result<(), String> {
        let hotkey = Hotkey::parse(text)?;
        self.hotkey_serial = if self.hotkey_serial == HOTKEY_BASE {
            HOTKEY_BASE + 1
        } else {
            HOTKEY_BASE
        };
        unsafe {
            RegisterHotKey(
                Some(self.host),
                self.hotkey_serial,
                HOT_KEY_MODIFIERS(hotkey.modifiers) | MOD_NOREPEAT,
                hotkey.key,
            )
            .map_err(|e| format!("无法注册热键 {text}，可能已被占用：{e}"))?;
            if let Some(old) = self.hotkey_id.replace(self.hotkey_serial) {
                let _ = UnregisterHotKey(Some(self.host), old);
            }
        }
        Ok(())
    }
    fn apply(&mut self, mut config: Config) -> std::result::Result<(), String> {
        config.validate()?;
        if !config.notifications.hide_native_toasts && self.config.notifications.hide_native_toasts
        {
            config.notifications.suppression_disabled_reason = None;
        }
        if config.notifications.hide_native_toasts && !self.config.notifications.hide_native_toasts
        {
            config.notifications.suppression_disabled_reason = None;
            self.suppress.reset();
            self.notification_unready_since = (!self.notification_healthy).then(Instant::now);
        }
        let old = self.config.hotkey.clone();
        let change = old != config.hotkey || self.hotkey_id.is_none();
        if change {
            self.bind_hotkey(&config.hotkey)?;
        }
        if let Err(e) = self.store.save(&config) {
            if change {
                let _ = self.bind_hotkey(&old);
            }
            return Err(e);
        }
        if !config.notifications.hide_native_toasts || !config.notifications.enabled {
            self.suppress.restore_recent();
            if self.suppression_armed {
                self.store.disarm_suppression();
                self.suppression_armed = false;
            }
        }
        if self.config.notifications.enabled != config.notifications.enabled {
            self.queue.reset();
            self.notification_healthy = false;
            self.notification_unready_since = config.notifications.enabled.then(Instant::now);
        }
        self.feed
            .pause(!config.notifications.enabled || self.locked);
        if self.config.brightness != config.brightness {
            self.snapshot.brightness = None;
            self.snapshot.brightness_detail = "正在检测选择屏幕…".into();
        }
        self.backend.configure_brightness(config.brightness.clone());
        self.config = config;
        self.discover_island = true;
        self.mouse_key = None;
        self.apps_dirty = true;
        self.corner_since = None;
        self.corner_fired = false;
        self.settings.populate(
            &self.config,
            self.suppress.qualified(&self.config.notifications),
        );
        self.follow().map_err(|e| e.to_string())?;
        self.panel.invalidate();
        self.feedback("配置已保存并应用");
        Ok(())
    }
    fn follow(&mut self) -> Result<()> {
        self.follow_impl(None)
    }
    // Some(event, HWND) 是岛事件或一次性隐藏复核；不在该路径上发现应用。
    fn follow_impl(&mut self, event: Option<(u32, isize)>) -> Result<()> {
        let position_only = event.is_some();
        if self.locked {
            self.follow_visibility = Default::default();
            self.shape = Default::default();
            self.late_region_ms = None;
            self.island_rect = None;
            self.follow_at = None;
            self.shell_recheck = None;
            self.tail.hide();
            self.hide_music();
            self.configure_media();
            return Ok(());
        }
        if let Some(raw) = self.island {
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd(raw), Some(&mut pid));
                if pid != self.island_pid {
                    self.island = None;
                    self.discover_island = true;
                }
            }
        }
        let verify_replacement = event.is_some_and(|(kind, _)| kind == WM_TIMER)
            && self.follow_visibility.hide_at_ms().is_some()
            && self.settings.candidates.len() > 1;
        let discover = verify_replacement
            || !position_only
                && (self.discover_island
                    || self.last_discovery.elapsed() >= Duration::from_secs(30));
        let mut found = if discover {
            self.discover_island = false;
            self.last_discovery = Instant::now();
            desktop::find_island(&self.config.island, self.island)
        } else {
            let anchor = self.island.map(|raw| desktop::island_anchor(hwnd(raw)));
            desktop::IslandMatch {
                candidates: Vec::new(),
                selected: self.island,
                anchor,
                error: None,
            }
        };
        if discover {
            self.settings.candidates(&found.candidates);
        }
        // 不能把上一目标的历史几何用于新 HWND（包括同数值句柄、不同 PID）。
        if let Some(a) = &found.anchor
            && self
                .last_good_anchor
                .as_ref()
                .is_some_and(|old| (old.hwnd, old.pid) != (a.hwnd, a.pid))
        {
            self.region_bounds = Default::default();
            self.follow_visibility = Default::default();
            self.shape = Default::default();
            self.late_region_ms = None;
            self.last_good_anchor = None;
        }
        let was_hiding = self.follow_visibility.hide_at_ms().is_some();
        let was_settling = self.shape.deadline().is_some();
        let previous_body = self.island_rect;
        let old_sides = (
            self.tail.shown.then_some(self.tail.rect),
            self.music.shown.then_some(self.music.rect),
        );
        let now_ms = self.follow_clock.elapsed().as_millis() as u64;
        if let Some(a) = &mut found.anchor {
            self.island_pid = a.pid;
            // 分层桥仍有画面而主窗 region 已清空时，不能把整块透明预留画布当成新岛体。
            if a.hidden.is_none()
                && (a.region_kind != NULLREGION.0 || self.last_good_anchor.is_none())
            {
                a.body = self.region_bounds.anchor(
                    a.actual,
                    a.region,
                    a.dpi,
                    self.config.island.insets,
                    a.work,
                );
            }
        }
        let sample = found.anchor.as_ref().and_then(|a| a.body);
        let hidden = found.anchor.as_ref().is_none_or(|a| a.hidden.is_some());
        let change_screen = found
            .anchor
            .as_ref()
            .zip(self.last_good_anchor.as_ref())
            .is_some_and(|(a, b)| (a.monitor, a.dpi) != (b.monitor, b.dpi));
        let translation = self
            .last_good_anchor
            .as_ref()
            .and_then(|a| a.actual)
            .zip(found.anchor.as_ref().and_then(|a| a.actual))
            .zip(self.island_rect.zip(sample))
            .is_some_and(|((of, nf), (ob, nb))| {
                daozai_cc_core::island::translated_together(of, nf, ob, nb)
            });
        let placement_sample = self.shape.observe(
            now_ms,
            self.island_rect,
            sample,
            change_screen || translation && self.shape.deadline().is_none(),
        );
        if sample.is_some() && self.shape.deadline().is_none() {
            self.last_good_anchor.clone_from(&found.anchor);
        }
        self.island_rect = self
            .follow_visibility
            .resolve(now_ms, hidden, placement_sample);
        // 原生 WINDOWPOS 可能先到，随后 SetWindowRgn 仅改剪区而无第二条位置消息。
        // 仅这种“事件到达但还没有候选变化”补一次尾读，计时器本身不重新预约。
        if hidden
            || self.shape.deadline().is_some()
            || self.late_region_ms.is_some_and(|t| now_ms >= t)
        {
            self.late_region_ms = None;
        }
        if !hidden
            && (!translation || previous_body == sample)
            && self.shape.deadline().is_none()
            && event.is_some_and(|(k, _)| {
                matches!(
                    k,
                    EVENT_OBJECT_LOCATIONCHANGE
                        | EVENT_OBJECT_SHOW
                        | EVENT_OBJECT_UNCLOAKED
                        | EVENT_OBJECT_STATECHANGE
                        | EVENT_OBJECT_REORDER
                )
            })
        {
            self.late_region_ms =
                Some(now_ms.saturating_add(daozai_cc_core::island::ShapeSettle::QUIET_MS));
        }
        self.follow_at = self
            .follow_visibility
            .hide_at_ms()
            .into_iter()
            .chain(self.shape.deadline())
            .chain(self.late_region_ms)
            .min()
            .map(|ms| self.follow_clock + Duration::from_millis(ms));
        self.island = found.selected;
        self.island_anchor = found.anchor;
        self.island_status = found.error.unwrap_or_else(|| {
            if self.island.is_none() {
                "未找到岛仔；热键/热区仍可使用".into()
            } else if self.island_rect.is_none() {
                if self
                    .island_anchor
                    .as_ref()
                    .is_some_and(|a| a.hidden.is_some())
                {
                    "岛仔已隐藏，附属入口同步隐藏"
                } else {
                    "已找到岛仔，等待可用的位置"
                }
                .into()
            } else {
                "已贴靠岛仔窗口".into()
            }
        });
        let previous_monitor = self.monitor;
        let (work, monitor, dpi) =
            if let Some(a) = self.island_anchor.as_ref().filter(|a| a.body.is_some()) {
                (a.work, a.monitor, a.dpi)
            } else if self.island_rect.is_some() {
                self.last_good_anchor
                    .as_ref()
                    .map_or((self.work, self.monitor, self.dpi), |a| {
                        (a.work, a.monitor, a.dpi)
                    })
            } else {
                let (w, m) = desktop::work_area(self.panel_open.then_some(self.panel.window));
                (w, m.0 as isize, monitor_dpi(m))
            };
        self.work = work;
        self.monitor = monitor;
        if dpi != self.dpi {
            self.dpi = dpi;
            self.icons.invalidate();
            self.icon_images.clear();
        }
        if previous_monitor != self.monitor && self.panel_open && self.panel_from_dot {
            self.drag = None;
            self.backend.set_drag(false);
            unsafe {
                let _ = ReleaseCapture();
            }
            self.backend.send(Command::Refresh {
                monitor: self.monitor,
                panel: true,
            });
        }
        self.tail_layout = self.island_rect.and_then(|r| {
            layout::tail(
                r,
                work,
                dpi,
                self.config.apps.visible_count,
                self.apps.len(),
                (self.config.island.offset_x, self.config.island.offset_y),
            )
        });
        let topmost = self
            .last_good_anchor
            .as_ref()
            .map_or(self.tail.topmost, |a| a.topmost);
        let tail = self.tail_layout.and_then(|t| {
            self.tail
                .side_plan(t.rect, dpi, topmost, self.island_anchor.as_ref())
        });
        let music_rect = self.music_rect();
        let music = music_rect.and_then(|r| {
            self.music
                .side_plan(r, dpi, topmost, self.island_anchor.as_ref())
        });
        let z_repair = [tail, music]
            .iter()
            .flatten()
            .any(|p| !p.flags.contains(SWP_NOZORDER));
        let result = match (tail, music) {
            (Some(t), Some(m)) if apply_batch(&[t, m]).is_ok() => {
                self.tail.placed(t);
                self.music.placed(m);
                Ok(())
            }
            (t, m) => {
                // 即使逐项回退部分失败，也要提交另一侧已经成功的状态，避免缓存与真实 HWND 脱节。
                let left = m.map_or(Ok(()), |p| self.music.place_one(p));
                let right = t.map_or(Ok(()), |p| self.tail.place_one(p));
                left.and(right)
            }
        };
        if let Err(e) = result {
            self.follow_log.record(true,||format!("source={event:?} own=false hwnd={:?} pid={} decision=placement-failed HRESULT={:x} old={old_sides:?} requested={:?}/{music_rect:?}",self.island,self.island_pid,e.code().0,self.tail_layout.map(|t|t.rect)));
            return Err(e);
        }
        if self.tail_layout.is_none() {
            self.tail.hide();
            self.overflow.hide();
            self.popup = None;
            if self.panel_from_dot {
                self.close_panel();
            }
        }
        self.finish_music(music_rect.is_some())?;
        let new_sides = (
            self.tail.shown.then_some(self.tail.rect),
            self.music.shown.then_some(self.music.rect),
        );
        if !position_only
            || previous_body.is_some() != self.island_rect.is_some()
            || old_sides.1.is_some() != new_sides.1.is_some()
        {
            self.configure_media();
        }
        let transition = was_hiding != self.follow_visibility.hide_at_ms().is_some()
            || was_settling != self.shape.deadline().is_some()
            || old_sides.0.is_some() != new_sides.0.is_some()
            || old_sides.1.is_some() != new_sides.1.is_some();
        let state = if self.follow_visibility.hide_at_ms().is_some() {
            "pending-hide"
        } else if self.shape.deadline().is_some() {
            "pending-shape"
        } else if self.island_rect.is_none() {
            "hidden"
        } else if sample.is_none() {
            "keep-last"
        } else {
            "visible"
        };
        if transition || event.is_some() || discover || old_sides != new_sides {
            self.follow_log.record(transition, || {
                let committed=self.island_rect;
                let source = match event {
                    None => "maintenance/discovery/layout".into(),
                    Some((WM_TIMER,0)) => "shape/hide-recheck".into(),
                    Some((WM_TIMER,_)) => "foreground-recheck".into(),
                    Some((desktop::FULLSCREEN_EDGE,_)) => "foreground-size-edge".into(),
                    Some((kind,raw)) => format!("WinEvent:0x{kind:x} source_hwnd={raw:x}"),
                };
                let anchor=self.island_anchor.as_ref().map_or_else(||"hwnd=none pid=0".into(),|a|a.diagnostic());
                let (t0,m0)=old_sides; let (t1,m1)=new_sides;
                let tail=side_change(t0,t1); let music=side_change(m0,m1);
                format!("source={source} own=false {anchor} decision={state} placed_body={committed:?} z_repair={} tail={tail} {t0:?}->{t1:?} music={music} {m0:?}->{m1:?}",z_repair)
            });
        }
        if self.panel_open && self.panel_from_dot {
            let r = self.panel_rect();
            self.panel.place(r, self.dpi, true)?;
            let monitor = unsafe { MonitorFromWindow(self.panel.window, MONITOR_DEFAULTTONEAREST) }
                .0 as isize;
            if monitor != self.control_monitor {
                self.control_monitor = monitor;
                self.backend.send(Command::Refresh {
                    monitor,
                    panel: true,
                });
            }
        }
        if self.popup.is_some() {
            self.position_popup()?;
        }
        if !position_only || self.banners.iter().any(|s| s.shown) || !self.queue.visible.is_empty()
        {
            self.position_banners()?;
        }
        if (!position_only || discover || self.discover_island)
            && let Some(hooks) = &mut self.hooks
        {
            hooks.watch_foreground(self.island.is_some() && !self.locked);
            let live = hooks.watch_island(
                self.island,
                if self.island.is_some() {
                    self.island_pid
                } else {
                    0
                },
            );
            if !live {
                self.island_status
                    .push_str("；位置事件订阅失败，正在使用5秒安全兜底");
            }
        }
        self.configure_mouse();
        if !position_only {
            self.update_status();
        }
        Ok(())
    }
    fn configure_media(&self) {
        let fits = self
            .island_rect
            .and_then(|r| {
                layout::music(
                    r,
                    self.work,
                    self.dpi,
                    (self.config.island.offset_x, self.config.island.offset_y),
                    self.tail_layout.map(|t| t.rect),
                )
            })
            .is_some();
        let mut effective = self.config.music.clone();
        effective.lyrics_enabled &= !self.locked
            && (self.panel_open
                || self.config.music.enabled
                    && fits
                    && (!self.config.music.playing_only || self.media_snapshot.playing));
        self.media.configure(
            &effective,
            !self.locked
                && (self.panel_open || self.config.music.enabled && self.island_rect.is_some()),
            self.music_popup.shown,
        );
    }
    fn hide_music(&mut self) {
        if matches!(self.drag, Some(Action::MusicVolume)) {
            self.drag = None;
            self.backend.set_drag(false);
            unsafe {
                if GetCapture() == self.music_popup.window {
                    let _ = ReleaseCapture();
                }
            }
        }
        self.music.hide();
        self.music_popup.hide();
        self.music_hover = None;
        self.music_leave = None;
        self.progress_at = None;
    }
    fn music_rect(&self) -> Option<Rect> {
        self.island_rect
            .filter(|_| {
                self.config.music.enabled
                    && !self.locked
                    && self.media_snapshot.available
                    && (!self.config.music.playing_only || self.media_snapshot.playing)
            })
            .and_then(|r| {
                layout::music(
                    r,
                    self.work,
                    self.dpi,
                    (self.config.island.offset_x, self.config.island.offset_y),
                    self.tail_layout.map(|t| t.rect),
                )
            })
    }
    fn position_music(&mut self) -> Result<()> {
        let old = self.music.shown.then_some(self.music.rect);
        let music = self.music_rect();
        if let Some(r) = music
            && let Some(p) =
                self.music
                    .side_plan(r, self.dpi, self.tail.topmost, self.island_anchor.as_ref())
        {
            self.music.place_one(p)?;
        }
        self.finish_music(music.is_some())?;
        if old != music {
            self.follow_log.record(true,||format!("source=media own=false hwnd={:?} pid={} enabled={} session={} playing={} music={} {old:?}->{music:?}",self.island,self.island_pid,self.config.music.enabled,self.media_snapshot.available,self.media_snapshot.playing,side_change(old,music)));
        }
        self.configure_media();
        Ok(())
    }
    fn finish_music(&mut self, visible: bool) -> Result<()> {
        if !visible {
            self.hide_music();
        } else if self.music_popup.shown {
            self.place_music_popup()?;
            if self.media_snapshot.playing && self.progress_at.is_none() {
                self.progress_at = Some(Instant::now() + Duration::from_secs(1));
            } else if !self.media_snapshot.playing {
                self.progress_at = None;
            }
        }
        Ok(())
    }
    fn place_music_popup(&mut self) -> Result<()> {
        let a = self.music.rect;
        let w = layout::px(328., self.music.dpi);
        let h = layout::px(188., self.music.dpi);
        let mut y = a.y - h - layout::px(10., self.music.dpi);
        if y < self.work.y + layout::px(32., self.music.dpi) {
            y = a.bottom() + layout::px(10., self.music.dpi);
        }
        self.music_popup.place(
            layout::clamp_to_work(
                Rect {
                    x: a.x + a.w / 2 - w / 2,
                    y,
                    w,
                    h,
                },
                self.work,
            ),
            self.music.dpi,
            true,
        )
    }
    fn show_music_popup(&mut self) -> Result<()> {
        if !self.music.shown {
            return Ok(());
        }
        self.popup = None;
        self.overflow.hide();
        if self.panel_open {
            self.close_panel();
        }
        self.place_music_popup()?;
        self.configure_media();
        if self.media_snapshot.playing {
            self.progress_at = Some(Instant::now() + Duration::from_secs(1));
        }
        Ok(())
    }
    fn draw_music(&mut self) {
        let s = &mut self.music;
        let c = s.canvas.as_ref().unwrap();
        let v = &self.media_snapshot;
        let w = s.rect.w as f32 * 96. / s.dpi as f32;
        c.begin();
        c.music_pill(bounds(1., 1., w - 2., 46.), 15.);
        if let Some(art) = &v.art {
            c.image_rounded(art, bounds(5., 5., 38., 38.), 8.);
        } else {
            c.album_placeholder(bounds(5., 5., 38., 38.), 8.);
        }
        if w > 90. {
            let width = (w - 149.).max(1.);
            c.media_text(
                &v.title,
                bounds(51., 4., width, 20.96),
                11.5,
                true,
                false,
                WHITE,
            );
            let second = if self.config.music.lyrics_enabled && !v.current.is_empty() {
                format!("♪ {}", v.current)
            } else {
                v.artist.clone()
            };
            c.media_text(
                &second,
                bounds(51., 23.04, width, 20.96),
                10.2,
                false,
                false,
                if v.synced {
                    [1., 0.48, 0.62, 0.98]
                } else {
                    MUTED
                },
            );
        }
        // 播放器打开区不覆盖控制区；按钮始终显示，28×32DIP命中区。
        for (i, (x, y, width, height)) in layout::music_controls(w).into_iter().enumerate() {
            let glyph = match i {
                0 => Glyph::Previous,
                1 => {
                    if v.playing {
                        Glyph::Pause
                    } else {
                        Glyph::Play
                    }
                }
                _ => Glyph::Next,
            };
            c.round(
                bounds(x, y, width, height),
                12.,
                if i == 1 {
                    [0.98, 0.24, 0.42, 0.96]
                } else if s.hover_hit == Some(i + 1) {
                    [1., 1., 1., 0.22]
                } else {
                    [1., 1., 1., 0.10]
                },
            );
            c.glyph(
                glyph,
                x + width / 2.,
                y + height / 2.,
                if i == 1 { 14. } else { 12. },
                if v.controls[i] { WHITE } else { MUTED },
            );
        }
        s.add(
            bounds(0., 0., (w - 96.).max(43.), 48.),
            Action::MusicPlayer,
            "打开当前媒体应用；悬停打开控台",
        );
        for (i, (x, y, width, height)) in layout::music_controls(w).into_iter().enumerate() {
            s.add(
                bounds(x, y, width, height),
                Action::Media(i as u8),
                ["上一首", "播放/暂停", "下一首"][i],
            );
        }
    }
    fn draw_music_popup(&mut self) {
        let s = &mut self.music_popup;
        let c = s.canvas.as_ref().unwrap();
        let v = &self.media_snapshot;
        let pink = [0.98, 0.24, 0.42, 0.95];
        let lyric = [1., 0.48, 0.62, 0.98];
        c.begin();
        c.shell(bounds(0., 0., 328., 188.), 22.);
        if s.hover_hit == Some(0) {
            c.round(bounds(10., 10., 308., 66.), 12., [1., 1., 1., 0.10]);
        }
        if let Some(art) = &v.art {
            c.image_rounded(art, bounds(14., 14., 56., 56.), 12.);
        } else {
            c.album_placeholder(bounds(14., 14., 56., 56.), 12.);
        }
        c.media_text(
            &v.title,
            bounds(82., 16., 230., 20.),
            13.5,
            true,
            false,
            WHITE,
        );
        let artist = if v.artist.is_empty() {
            v.source_name.clone()
        } else {
            format!("{} · {}", v.artist, v.source_name)
        };
        c.media_text(
            &artist,
            bounds(82., 36., 230., 17.),
            11.4,
            false,
            false,
            MUTED,
        );
        let progress = if v.duration_ms > 0 {
            v.position() as f32 / v.duration_ms as f32
        } else {
            0.
        };
        c.round(bounds(82., 61., 230., 3.5), 1.75, [1., 1., 1., 0.18]);
        if progress > 0. {
            c.round(
                bounds(82., 61., 230. * progress.clamp(0., 1.), 3.5),
                1.75,
                pink,
            );
        }
        let time = |ms: u64| format!("{}:{:02}", ms / 60000, ms / 1000 % 60);
        c.media_text(
            &format!("{} / {}", time(v.position()), time(v.duration_ms)),
            bounds(82., 66., 230., 13.),
            10.,
            false,
            false,
            MUTED,
        );
        c.round(bounds(14., 82., 300., 39.), 10., [1., 1., 1., 0.10]);
        let current = if self.config.music.lyrics_enabled && !v.current.is_empty() {
            format!("♪ {}", v.current)
        } else if !self.config.music.lyrics_enabled {
            "联网歌词已关闭".into()
        } else if v.loading {
            "♪ 正在同步匹配双引擎歌词…".into()
        } else {
            "♪ 纯音乐或暂无时间轴歌词".into()
        };
        c.media_text(
            &current,
            bounds(20., 85., 288., if v.next.is_empty() { 33. } else { 18. }),
            12.,
            true,
            true,
            if v.synced { lyric } else { WHITE },
        );
        if self.config.music.lyrics_enabled && !v.next.is_empty() {
            c.media_text(
                &v.next,
                bounds(20., 102., 288., 16.),
                10.5,
                false,
                true,
                MUTED,
            );
        }
        for (i, x, y, w, h, glyph) in [
            (0, 16., 130., 34., 30., Glyph::Previous),
            (
                1,
                56.,
                128.,
                38.,
                34.,
                if v.playing { Glyph::Pause } else { Glyph::Play },
            ),
            (2, 100., 130., 34., 30., Glyph::Next),
        ] {
            c.round(
                bounds(x, y, w, h),
                h / 2.,
                if i == 1 {
                    pink
                } else if s.hover_hit == Some(i + 1) {
                    [1., 1., 1., 0.22]
                } else {
                    [1., 1., 1., 0.10]
                },
            );
            c.glyph(
                glyph,
                x + w / 2.,
                y + h / 2.,
                if i == 1 { 15. } else { 14. },
                if v.controls[i] { WHITE } else { MUTED },
            );
        }
        c.glyph(
            Glyph::Speaker,
            164.,
            145.,
            16.,
            if v.muted { MUTED } else { WHITE },
        );
        let volume = if v.muted { 0. } else { v.volume.unwrap_or(0.) };
        let knob = 180. + 132. * volume;
        c.round(bounds(180., 142.75, 132., 4.5), 2.25, [1., 1., 1., 0.18]);
        if volume > 0. {
            c.round(bounds(180., 142.75, 132. * volume, 4.5), 2.25, BLUE);
        }
        c.dot(knob, 145., 6.2, WHITE);
        s.add(
            bounds(12., 12., 304., 64.),
            Action::MusicPlayer,
            "打开当前媒体应用",
        );
        for (i, r) in [
            (0, bounds(16., 130., 34., 30.)),
            (1, bounds(56., 128., 38., 34.)),
            (2, bounds(100., 130., 34., 30.)),
        ] {
            s.add(
                r,
                Action::Media(i as u8),
                ["上一首", "播放或暂停", "下一首"][i],
            );
        }
        s.add(bounds(152., 133., 24., 24.), Action::MusicMute, "静音");
        s.add(bounds(180., 133., 132., 24.), Action::MusicVolume, "音量");
    }
    fn panel_rect(&self) -> Rect {
        let w = layout::px(348., self.dpi);
        let h = layout::px(474., self.dpi);
        let (x, y) = self
            .tail_layout
            .map(|t| {
                (
                    t.rect.x + layout::px(30., self.dpi) - w,
                    t.rect.bottom() + layout::px(14., self.dpi),
                )
            })
            .unwrap_or((
                self.work.right() - w - layout::px(16., self.dpi),
                self.work.y + layout::px(16., self.dpi),
            ));
        layout::clamp_to_work(Rect { x, y, w, h }, self.work)
    }
    fn toggle_panel(&mut self, from_dot: bool) -> Result<()> {
        if self.panel_open {
            self.close_panel();
            return Ok(());
        }
        if self.island.is_none() {
            unsafe {
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);
                let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(monitor, &mut info).as_bool() {
                    self.work = rect(info.rcWork);
                    self.monitor = monitor.0 as isize;
                    self.dpi = monitor_dpi(monitor);
                }
            }
        }
        self.panel_open = true;
        self.panel_from_dot = from_dot;
        self.opened_at = Instant::now();
        self.popup = None;
        self.overflow.hide();
        self.panel.place(self.panel_rect(), self.dpi, true)?;
        unsafe {
            let _ = SetForegroundWindow(self.panel.window);
        }
        self.control_monitor =
            unsafe { MonitorFromWindow(self.panel.window, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        self.backend.send(Command::Refresh {
            monitor: self.control_monitor,
            panel: true,
        });
        self.configure_media();
        self.position_banners()
    }
    fn close_panel(&mut self) {
        self.select_device_page(None);
        self.panel_open = false;
        self.panel_from_dot = false;
        self.panel.hide();
        self.drag = None;
        self.backend.set_drag(false);
        unsafe {
            if GetCapture() == self.panel.window {
                let _ = ReleaseCapture();
            }
        }
        self.configure_media();
        self.backend.send(Command::Refresh {
            monitor: self.control_monitor,
            panel: false,
        });
    }
    fn select_device_page(&mut self, kind: Option<Kind>) {
        let epoch = self.device_worker.select(kind);
        self.device_selection = Selection { kind, epoch };
        self.device_page = None;
        self.device_scroll = 0;
        self.panel.keyboard_focus = false;
        self.panel.focus = 0;
        self.panel.hover_hit = None;
        self.panel.invalidate();
    }
    fn refresh_apps(&mut self) -> Result<()> {
        let foreground = unsafe { GetForegroundWindow() }.0 as isize;
        let recent = self
            .recent
            .update(desktop::enumerate_apps(self.island), foreground);
        let next = daozai_cc_core::model::merge_pinned(
            &app_launch::runtime_pins(&self.config.apps.pinned),
            recent,
        );
        let changed = self.apps != next;
        self.apps = next;
        if unsafe { IsWindowVisible(self.settings.hwnd) }.as_bool() {
            self.settings.running_apps(&self.apps);
        }
        self.icons.retain(&self.apps);
        self.icon_images
            .retain(|key| self.apps.iter().any(|app| &app.key == key));
        self.last_apps = Instant::now();
        self.apps_dirty = false;
        self.follow()?;
        self.request_icons();
        if changed {
            self.tail.invalidate();
            self.overflow.invalidate();
        }
        Ok(())
    }
    fn request_icons(&mut self) {
        let visible = self.tail_layout.map(|layout| layout.visible).unwrap_or(0);
        let mut wanted: Vec<_> = self
            .apps
            .iter()
            .take(visible)
            .map(|app| app.key.clone())
            .collect();
        match &self.popup {
            Some(Popup::Apps) => wanted.extend(
                self.apps
                    .iter()
                    .skip(visible + self.popup_scroll)
                    .take(9)
                    .map(|app| app.key.clone()),
            ),
            Some(Popup::Windows(key)) => wanted.push(key.clone()),
            None => {}
        }
        wanted.extend(self.queue.visible.iter().filter_map(|banner| {
            self.apps
                .iter()
                .find(|app| app.aumid.eq_ignore_ascii_case(&banner.notice.app_id))
                .map(|app| app.key.clone())
        }));
        for key in wanted {
            if self.icon_images.get(&key).is_none()
                && let Some(app) = self.apps.iter().find(|app| app.key == key)
            {
                self.icons
                    .request(app, layout::px(32., self.dpi).min(128) as u32);
            }
        }
    }
    fn position_popup(&mut self) -> Result<()> {
        let count = match &self.popup {
            Some(Popup::Apps) => self
                .apps
                .len()
                .saturating_sub(self.tail_layout.map(|t| t.visible).unwrap_or(0)),
            Some(Popup::Windows(key)) => self
                .apps
                .iter()
                .find(|a| &a.key == key)
                .map(|a| a.windows.len() + 1)
                .unwrap_or(0),
            None => 0,
        };
        let rows = count.min(9);
        let height = layout::px(rows as f32 * 48. + 16., self.dpi).min(self.work.h);
        let width = layout::px(320., self.dpi);
        let anchor = self.tail_layout.map(|t| t.rect).unwrap_or(self.work);
        self.popup_scroll = self.popup_scroll.min(count.saturating_sub(rows.max(1)));
        self.overflow.place(
            layout::clamp_to_work(
                Rect {
                    x: anchor.right() - width,
                    y: anchor.bottom() + layout::px(8., self.dpi),
                    w: width,
                    h: height,
                },
                self.work,
            ),
            self.dpi,
            true,
        )
    }
    fn position_banners(&mut self) -> Result<()> {
        let cards = if self.locked || !self.config.notifications.enabled {
            Vec::new()
        } else {
            layout::notifications(
                self.work,
                self.island_rect,
                self.panel_open.then_some(self.panel.rect),
                self.dpi,
                self.config.notifications.position,
                self.queue.visible.len(),
            )
        };
        let changed = self.banners.iter().enumerate().any(|(index, banner)| {
            cards
                .get(index)
                .is_some_and(|rect| !banner.shown || banner.rect != *rect)
                || banner.shown && cards.get(index).is_none()
        });
        for (index, banner) in self.banners.iter_mut().enumerate() {
            if let Some(rect) = cards.get(index) {
                banner.place(*rect, self.dpi, true)?;
            } else {
                banner.hide();
            }
        }
        if changed {
            self.hovered = self
                .banners
                .iter()
                .position(|banner| banner.shown && mouse_inside(banner));
            if let Some(index) = self.hovered {
                let mut tracking = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.banners[index].window,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tracking);
                }
            }
        }
        self.feed.request_logos(
            self.queue
                .visible
                .iter()
                .map(|banner| banner.notice.app_id.clone())
                .collect(),
        );
        Ok(())
    }
    fn arm(&mut self, id: usize, deadline: Option<Instant>) {
        match deadline {
            None => {
                if self.timers.remove(&id).is_some() {
                    unsafe {
                        let _ = KillTimer(Some(self.host), id);
                    }
                }
            }
            Some(deadline) => {
                if self.timers.get(&id).is_some_and(|old| *old <= deadline) {
                    return;
                }
                let delay = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(10, u32::MAX as u128) as u32;
                if unsafe { SetTimer(Some(self.host), id, delay, None) } != 0 {
                    self.timers.insert(id, deadline);
                } else {
                    self.store
                        .log("一次性工作计时器不可用，使用 5 秒维护事件兜底");
                }
            }
        }
    }
    fn after_message(&mut self) {
        if !self.feedback.is_empty() && self.feedback_until <= Instant::now() {
            self.feedback.clear();
            self.panel.invalidate();
            self.update_status();
        }
        self.arm(
            FEEDBACK,
            (!self.feedback.is_empty()).then_some(self.feedback_until),
        );
        self.arm(
            WORK,
            (self.apps_dirty && !self.locked)
                .then(|| (self.last_apps + Duration::from_millis(100)).max(Instant::now())),
        );
        let notice = self
            .queue
            .next_deadline_ms(self.hovered)
            .map(|ms| self.last_tick + Duration::from_millis(ms));
        self.arm(NOTICE, notice);
        self.arm(MUSIC_HOVER, self.music_hover);
        self.arm(MUSIC_DISMISS, self.music_leave);
        self.arm(MUSIC_PROGRESS, self.progress_at);
        self.arm(FOLLOW_RECHECK, self.follow_at);
        self.arm(SHELL_RECHECK, self.shell_recheck);
        self.arm(
            TOAST,
            self.suppress
                .next_check()
                .map(|delay| Instant::now() + delay),
        );
        if !self.tail.shown
            && !self.music.shown
            && !self.music_popup.shown
            && !self.panel.shown
            && !self.overflow.shown
            && self.banners.iter().all(|surface| !surface.shown)
        {
            self.tail.device.release();
        }
    }
    fn configure_mouse(&mut self) {
        let enabled = self.config.hot_corner.enabled && !self.locked;
        let target = self.island.map(|_| self.monitor);
        let key = (enabled, target, self.dpi);
        if self.mouse_key == Some(key) {
            return;
        }
        self.mouse_key = Some(key);
        if !self.mouse.configure(
            enabled,
            target.map(|raw| HMONITOR(raw as *mut _)),
            layout::px(5., self.dpi),
        ) {
            self.store
                .log("鼠标事件钩子不可用，热区降级为 5 秒位置校验；热键和小点正常");
        }
    }
    fn corner_changed(&mut self) {
        if mouse::inside() && self.config.hot_corner.enabled && !self.locked {
            if !self.corner_fired && self.corner_since.is_none() {
                let now = Instant::now();
                self.corner_since = Some(now);
                self.arm(
                    CORNER,
                    Some(now + Duration::from_millis(self.config.hot_corner.dwell_ms)),
                );
            }
        } else {
            self.corner_since = None;
            self.corner_fired = false;
            self.arm(CORNER, None);
        }
    }
    fn hot_corner(&mut self) -> Result<()> {
        self.mouse.sample();
        if !mouse::inside() || !self.config.hot_corner.enabled || self.locked {
            self.corner_changed();
            return Ok(());
        }
        if self.corner_since.is_some_and(|at| {
            at.elapsed() >= Duration::from_millis(self.config.hot_corner.dwell_ms)
        }) && !self.corner_fired
        {
            self.corner_fired = true;
            if !self.panel_open {
                self.toggle_panel(false)?;
            }
        }
        Ok(())
    }
    fn dismiss_deactivated(&mut self) {
        let foreground = unsafe { GetForegroundWindow() };
        if self.popup.is_some()
            && foreground != self.overflow.window
            && foreground != self.settings.hwnd
        {
            self.popup = None;
            self.overflow.hide();
        }
        if self.panel_open
            && self.drag.is_none()
            && foreground != self.panel.window
            && foreground != self.settings.hwnd
            && foreground != self.overflow.window
        {
            self.close_panel();
            let _ = self.position_banners();
        }
    }
    fn tick(&mut self) -> Result<()> {
        let (media, error) = self.media.take();
        if let Some(error) = error {
            self.feedback(error);
        }
        if let Some(snapshot) = media {
            self.media_snapshot = snapshot;
            self.snapshot.media_art = self.media_snapshot.art.clone();
            self.snapshot.media_title = self.media_snapshot.title.clone();
            self.snapshot.media_source = self.media_snapshot.artist.clone();
            self.snapshot.media_playing = self.media_snapshot.playing;
            self.snapshot.media_available = self.media_snapshot.available;
            self.snapshot.media_position = self.media_snapshot.position() as f32 / 1000.;
            self.snapshot.media_duration = self.media_snapshot.duration_ms as f32 / 1000.;
            self.panel.invalidate();
            self.music.invalidate();
            self.music_popup.invalidate();
            self.position_music()?;
        }
        // 在处理系统快照前保存绘制状态，才能发现正文更新和源通知移除。
        let before: Vec<_> = self
            .queue
            .visible
            .iter()
            .map(|b| b.notice.clone())
            .collect();
        let now = Instant::now();
        let elapsed = now
            .duration_since(self.last_tick)
            .as_millis()
            .min(u64::MAX as u128) as u64;
        self.last_tick = now;
        let mut received_logos = None;
        for _ in 0..8 {
            let Ok(event) = self.backend.rx.try_recv() else {
                break;
            };
            match event {
                system::Event::Snapshot(mut s) => {
                    s.media_art = self.media_snapshot.art.clone();
                    s.media_title = self.media_snapshot.title.clone();
                    s.media_source = self.media_snapshot.artist.clone();
                    s.media_playing = self.media_snapshot.playing;
                    s.media_available = self.media_snapshot.available;
                    s.media_position = self.media_snapshot.position() as f32 / 1000.;
                    s.media_duration = self.media_snapshot.duration_ms as f32 / 1000.;
                    if matches!(self.drag, Some(Action::Volume)) {
                        s.volume = self.snapshot.volume;
                        s.muted = self.snapshot.muted;
                    }
                    if (self.backend.brightness_editing()
                        || s.brightness_revision < self.backend.brightness_revision())
                        && self.snapshot.brightness_monitor == s.brightness_monitor
                    {
                        s.brightness = self.snapshot.brightness;
                    }
                    if self.panel_open && self.snapshot != *s {
                        self.snapshot = *s;
                        self.panel.invalidate();
                        self.update_status();
                    } else if !self.panel_open && s.brightness_monitor == self.control_monitor {
                        self.snapshot.brightness = s.brightness;
                        self.snapshot.brightness_name = s.brightness_name;
                        self.snapshot.brightness_detail = s.brightness_detail;
                        self.update_status();
                    }
                }
                system::Event::Error(e) => self.feedback(&e),
                system::Event::BrightnessFailure(monitor, error) => {
                    if monitor == self.control_monitor {
                        self.snapshot.brightness = None;
                        self.panel.invalidate();
                    }
                    self.feedback(&error);
                }
            }
        }
        for _ in 0..4 {
            let Ok(event) = self.device_worker.rx.try_recv() else {
                break;
            };
            if !self.panel_open || !self.device_selection.accepts(event.kind, event.epoch) {
                continue;
            }
            let fallback = event.fallback;
            let kind = event.kind;
            self.device_scroll = self
                .device_scroll
                .min(event.page.rows.len().saturating_sub(VISIBLE_ROWS));
            self.device_page = Some(event.page);
            self.panel.invalidate();
            if fallback {
                self.feedback("设备操作未成功，尝试打开 Windows 设置；请核对系统实际状态");
                self.close_panel();
                if let Err(error) = open_uri(kind.settings()) {
                    self.feedback(&format!("系统设置也无法打开：{error}"));
                }
            }
        }
        for _ in 0..16 {
            let Ok((key, size, image)) = self.icons.rx.try_recv() else {
                break;
            };
            self.icons.complete(&key, size);
            if size != layout::px(32., self.dpi).min(128) as u32 {
                continue;
            }
            if !self.apps.iter().any(|app| app.key == key) {
                continue;
            }
            let cost = image.bgra.len();
            self.icon_images.insert(key, image, cost);
            for banner in &self.banners {
                banner.invalidate();
            }
            self.tail.invalidate();
            self.overflow.invalidate();
        }
        self.request_icons();
        for _ in 0..8 {
            let Ok(event) = self.feed.rx.try_recv() else {
                break;
            };
            if self.locked || !self.config.notifications.enabled {
                continue;
            }
            match event {
                notification::Event::State {
                    epoch,
                    healthy,
                    message,
                } => {
                    if epoch != self.feed.epoch() {
                        continue;
                    }
                    self.notification_healthy = healthy;
                    if healthy {
                        self.notification_unready_since = None;
                    } else if self.notification_unready_since.is_none() {
                        self.notification_unready_since = Some(Instant::now());
                    }
                    self.notification_status = message;
                    if !healthy {
                        self.suppress.restore_recent();
                        self.queue.reset();
                    }
                    self.update_status();
                }
                notification::Event::Access(text) => self.feedback(&text),
                notification::Event::Snapshot {
                    reset,
                    epoch,
                    notices,
                    logos,
                } => {
                    if epoch != self.feed.epoch() {
                        continue;
                    }
                    if let Some(probe) = &mut self.suppress.probe
                        && notices.iter().any(|n| n.title == probe.test_title)
                        && probe.started.elapsed() < Duration::from_secs(20)
                    {
                        probe.read = true;
                    }
                    if reset {
                        self.queue.reset();
                    }
                    self.queue.snapshot(notices);
                    for notice in &self.queue.pending {
                        self.suppress.expect_new_card(notice);
                    }
                    received_logos = Some(logos);
                }
            }
        }
        if self
            .hovered
            .is_some_and(|index| !self.banners.get(index).is_some_and(|banner| banner.shown))
        {
            self.hovered = None;
        }
        let hovered = self.hovered;
        let capacity = layout::notifications(
            self.work,
            self.island_rect,
            self.panel_open.then_some(self.panel.rect),
            self.dpi,
            self.config.notifications.position,
            self.config.notifications.max_visible,
        )
        .len();
        self.queue.tick(
            elapsed,
            hovered,
            self.config
                .notifications
                .duration_seconds
                .saturating_mul(1000),
            capacity,
        );
        if before
            != self
                .queue
                .visible
                .iter()
                .map(|b| b.notice.clone())
                .collect::<Vec<_>>()
        {
            self.position_banners()?;
            for b in &self.banners {
                b.invalidate();
            }
        }
        // 只保留可见与下一批（最多 5 个）来源，晋升等待横幅时复用已预取的真实图标。
        let logo_ids: Vec<_> = self
            .queue
            .visible
            .iter()
            .map(|banner| banner.notice.app_id.as_str())
            .chain(
                self.queue
                    .pending
                    .iter()
                    .take(5)
                    .map(|notice| notice.app_id.as_str()),
            )
            .collect();
        self.logos.retain(|id, _| logo_ids.contains(&id.as_str()));
        let mut logos_changed = false;
        if let Some(logos) = received_logos {
            for (id, image) in logos
                .into_iter()
                .filter(|(id, _)| logo_ids.contains(&id.as_str()))
                .take(10)
            {
                if self.logos.len() >= 10 && !self.logos.contains_key(&id) {
                    continue;
                }
                if self
                    .queue
                    .visible
                    .iter()
                    .any(|banner| banner.notice.app_id == id)
                {
                    logos_changed |= self.logos.get(&id) != Some(&image);
                }
                self.logos.insert(id, image);
            }
        }
        if logos_changed {
            for banner in &self.banners {
                banner.invalidate();
            }
        }
        self.suppress.retain_cards(
            self.queue
                .pending
                .iter()
                .chain(self.queue.visible.iter().map(|banner| &banner.notice)),
        );
        self.process_suppression();
        Ok(())
    }
    fn disable_suppression(&mut self, reason: &str) {
        self.suppress.disable(reason);
        self.config.notifications.hide_native_toasts = false;
        self.config.notifications.suppression_disabled_reason = Some(reason.into());
        self.config.notifications.validated_environment = None;
        let _ = self.store.save(&self.config);
        self.settings.populate(&self.config, true);
        self.update_status();
    }
    fn process_suppression(&mut self) {
        if self.config.notifications.enabled
            && !self.locked
            && !self.notification_healthy
            && self
                .notification_unready_since
                .is_some_and(|at| at.elapsed() > Duration::from_secs(10))
            && self.config.notifications.hide_native_toasts
        {
            self.disable_suppression(
                "通知读取连续 10 秒未就绪，已放行原生横幅；检查日志后可重新启用",
            );
        }
        let may_suppress = !self.locked
            && self.config.notifications.enabled
            && self.config.notifications.hide_native_toasts
            && self.suppress.disabled_reason.is_none();
        self.suppress.record_state_health(self.notification_healthy);
        if may_suppress && !self.suppression_armed {
            match self.store.arm_suppression() {
                Ok(()) => {
                    self.suppression_armed = true;
                    for raw in desktop::shell_candidates() {
                        if let Some(hooks) = &mut self.hooks {
                            hooks.watch_shell(hwnd(raw));
                        }
                        if self.suppress.candidate(hwnd(raw)) {
                            self.feed.request_refresh();
                        }
                    }
                }
                Err(e) => self.disable_suppression(&format!("无法写入恢复标记：{e}")),
            }
        }
        self.suppress.tick(
            &self.config.notifications,
            self.suppression_armed && !self.locked,
        );
        if self.config.notifications.hide_native_toasts
            && let Some(reason) = self.suppress.disabled_reason.clone()
        {
            self.disable_suppression(&reason);
        }
        if !self.config.notifications.hide_native_toasts && self.suppression_armed {
            self.store.disarm_suppression();
            self.suppression_armed = false;
        }
    }
    fn handle(&mut self, message: &MSG) -> bool {
        let mut relayed;
        let message = if (RELAY_BASE..RELAY_BASE + 0x1000).contains(&message.message) {
            relayed = *message;
            relayed.message -= RELAY_BASE;
            &relayed
        } else {
            message
        };
        let window = message.hwnd;
        let id = message.message;
        if window == self.host {
            match id {
                WM_TIMER => {
                    let timer = message.wParam.0;
                    if timer != MAINTENANCE {
                        unsafe {
                            let _ = KillTimer(Some(self.host), timer);
                        }
                        self.timers.remove(&timer);
                    }
                    let result = (|| -> Result<()> {
                        match timer {
                            MAINTENANCE => {
                                if !self.locked {
                                    if self.last_apps.elapsed() >= Duration::from_secs(30) {
                                        self.apps_dirty = true;
                                    }
                                    if self.last_discovery.elapsed() >= Duration::from_secs(30) {
                                        self.discover_island = true;
                                    }
                                    self.follow()?;
                                    self.mouse.sample();
                                    self.corner_changed();
                                    if self.hovered.is_some_and(|index| {
                                        !self.banners.get(index).is_some_and(mouse_inside)
                                    }) {
                                        self.hovered = None;
                                    }
                                }
                                self.tick()?;
                                self.dismiss_deactivated();
                            }
                            WORK => {
                                if !self.locked && self.apps_dirty {
                                    self.refresh_apps()?;
                                }
                                self.tick()?;
                            }
                            NOTICE => self.tick()?,
                            TOAST => self.process_suppression(),
                            SHELL_RECHECK => {
                                if self.shell_recheck.is_some_and(|t| Instant::now() >= t) {
                                    self.shell_recheck = None;
                                    self.follow_impl(Some((WM_TIMER, 1)))?;
                                }
                            }
                            FOLLOW_RECHECK => {
                                if self.follow_at.is_some() {
                                    self.follow_impl(Some((WM_TIMER, 0)))?;
                                }
                            }
                            MUSIC_HOVER => {
                                let due = self.music_hover.is_some_and(|at| at <= Instant::now());
                                self.music_hover = None;
                                let on_control = self
                                    .music
                                    .hover_hit
                                    .and_then(|i| self.music.hits.get(i))
                                    .is_some_and(|hit| matches!(hit.action, Action::Media(_)));
                                // KillTimer不移除已入队WM_TIMER；过期悬停不能在按钮点击后打开控台。
                                if due
                                    && !on_control
                                    && self.music.shown
                                    && mouse_inside(&self.music)
                                {
                                    self.show_music_popup()?;
                                }
                            }
                            MUSIC_DISMISS => {
                                self.music_leave = None;
                                if self.drag.is_none()
                                    && !mouse_inside(&self.music)
                                    && !mouse_inside(&self.music_popup)
                                {
                                    self.music_popup.hide();
                                    self.progress_at = None;
                                    self.configure_media();
                                }
                            }
                            MUSIC_PROGRESS => {
                                self.progress_at = None;
                                if self.music_popup.shown && self.media_snapshot.playing {
                                    self.music_popup.invalidate();
                                    self.progress_at =
                                        Some(Instant::now() + Duration::from_secs(1));
                                }
                            }
                            CORNER => self.hot_corner()?,
                            FEEDBACK => {} // after_message 只在到期时撤销提示并重绘一次。
                            _ => {}
                        }
                        Ok(())
                    })();
                    if let Err(error) = result {
                        self.feedback(&format!("更新失败：{error}"));
                    }
                    return true;
                }
                wake::DATA_READY => {
                    self.wake.acknowledge();
                    if let Err(error) = self.tick() {
                        self.feedback(&format!("结果处理失败：{error}"));
                    }
                    return true;
                }
                mouse::CORNER_CHANGED => {
                    self.corner_changed();
                    return true;
                }
                desktop::FULLSCREEN_EDGE => {
                    if !self.locked && self.island.is_some() {
                        if let Err(e) = self.follow_impl(Some((desktop::FULLSCREEN_EDGE, 0))) {
                            self.feedback(&e.to_string());
                        }
                        self.shell_recheck = Some(Instant::now() + Duration::from_millis(680));
                    }
                    return true;
                }
                desktop::DIRTY_MESSAGE => {
                    let (events, overflowed) = desktop::take_events();
                    if overflowed {
                        self.apps_dirty = true;
                        self.discover_island = true;
                    }
                    let known = self.island;
                    let island_event = events.iter().copied().find(|(_, raw)| {
                        Some(*raw) == known || desktop::is_island_event(hwnd(*raw))
                    });
                    if let Some(source) = island_event
                        && let Err(e) = self.follow_impl(Some(source))
                    {
                        self.feedback(&e.to_string());
                    }
                    // 单纯的岛几何变化已经处理完，不检查 Shell、标题、通知或 MRU。
                    if island_event.is_some()
                        && !overflowed
                        && !self.discover_island
                        && events.iter().all(|(kind, raw)| {
                            [EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_STATECHANGE].contains(kind)
                                && (Some(*raw) == known || desktop::is_island_event(hwnd(*raw)))
                        })
                    {
                        return true;
                    }
                    let mut follow = false;
                    let mut foreground = false;
                    for (kind, raw) in events {
                        if let Some(hooks) = &mut self.hooks {
                            hooks.watch_shell(hwnd(raw));
                        }
                        if self.config.notifications.enabled
                            && !self.locked
                            && Some(raw) != known
                            && !desktop::is_island_event(hwnd(raw))
                            && [
                                EVENT_OBJECT_CREATE,
                                EVENT_OBJECT_SHOW,
                                EVENT_OBJECT_NAMECHANGE,
                                EVENT_OBJECT_UNCLOAKED,
                                EVENT_OBJECT_LOCATIONCHANGE,
                            ]
                            .contains(&kind)
                            && self.suppress.candidate(hwnd(raw))
                        {
                            self.feed.request_refresh();
                            self.process_suppression();
                        }
                        foreground |= kind == EVENT_SYSTEM_FOREGROUND;
                        if Some(raw) == self.island || desktop::is_island_event(hwnd(raw)) {
                            follow = true;
                            if kind == EVENT_OBJECT_DESTROY {
                                if Some(raw) == known {
                                    self.region_bounds = Default::default();
                                }
                                self.discover_island = true;
                            }
                        } else if [
                            EVENT_OBJECT_CREATE,
                            EVENT_OBJECT_SHOW,
                            EVENT_OBJECT_NAMECHANGE,
                            EVENT_OBJECT_UNCLOAKED,
                        ]
                        .contains(&kind)
                            && title(hwnd(raw)) == self.config.island.window_title
                        {
                            self.discover_island = true;
                            follow = true;
                        }
                        if kind == EVENT_OBJECT_NAMECHANGE {
                            let name = title(hwnd(raw));
                            let mut known = false;
                            for app in &mut self.apps {
                                for window in &mut app.windows {
                                    if window.handle == raw {
                                        window.title = name.clone();
                                        known = true;
                                    }
                                }
                            }
                            if known {
                                self.overflow.invalidate();
                            } else if !name.is_empty() && desktop::may_be_app_window(hwnd(raw)) {
                                self.apps_dirty = true;
                            }
                        } else if ![EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_STATECHANGE]
                            .contains(&kind)
                            && !desktop::is_island_event(hwnd(raw))
                        {
                            self.apps_dirty = true;
                        }
                    }
                    if (self.discover_island || (follow && island_event.is_none()))
                        && let Err(error) = self.follow()
                    {
                        self.feedback(&error.to_string());
                    }
                    if foreground {
                        if let Some(hooks) = &mut self.hooks {
                            hooks.watch_foreground(self.island.is_some() && !self.locked);
                        }
                        // 岛仔自己的全屏状态采样为 500ms。无独立显示窗时 SetWindowRgn 未必有 SHOW/HIDE。
                        if !self.locked && self.island.is_some() {
                            self.shell_recheck = Some(Instant::now() + Duration::from_millis(680));
                        }
                        self.dismiss_deactivated();
                    }
                    self.process_suppression();
                    return true;
                }
                OPEN_SETTINGS => {
                    self.show_settings();
                    return true;
                }
                SEND_TEST => {
                    if let Err(e) = notification::test_toast() {
                        self.feedback(&e.to_string());
                    }
                    return true;
                }
                WM_HOTKEY => {
                    if self.hotkey_id == Some(message.wParam.0 as i32)
                        && !self.locked
                        && let Err(e) = self.toggle_panel(false)
                    {
                        self.feedback(&e.to_string());
                    }
                    return true;
                }
                WM_WTSSESSION_CHANGE => {
                    if message.wParam.0 as u32 == WTS_SESSION_LOCK {
                        self.locked = true;
                        if let Some(h) = &mut self.hooks {
                            h.watch_foreground(false);
                        }
                        self.suppress.record("暂停：会话锁定");
                        self.configure_mouse();
                        self.corner_changed();
                        self.feed.pause(true);
                        self.notification_healthy = false;
                        self.queue.reset();
                        self.close_panel();
                        self.follow_visibility = Default::default();
                        self.shape = Default::default();
                        self.late_region_ms = None;
                        self.follow_at = None;
                        self.shell_recheck = None;
                        self.island_rect = None;
                        self.follow_log.record(true, || {
                            "source=session-lock decision=hide (privacy)".into()
                        });
                        self.tail.hide();
                        self.hide_music();
                        self.configure_media();
                        self.overflow.hide();
                        self.popup = None;
                        self.suppress.restore_recent();
                        for b in &mut self.banners {
                            b.hide();
                        }
                        unsafe {
                            let _ = ShowWindow(self.settings.hwnd, SW_HIDE);
                        }
                    } else if message.wParam.0 as u32 == WTS_SESSION_UNLOCK {
                        self.locked = false;
                        self.notification_unready_since = Some(Instant::now());
                        self.feed.pause(!self.config.notifications.enabled);
                        self.apps_dirty = true;
                        self.discover_island = true;
                        if let Err(e) = self.follow() {
                            self.feedback(&e.to_string());
                        }
                        self.configure_mouse();
                    }
                    return true;
                }
                _ => {}
            }
        }
        if window == self.settings.hwnd {
            match id {
                WM_DISPLAYCHANGE => {
                    self.backend.topology_changed();
                    self.mouse_key = None;
                    self.discover_island = true;
                    if let Err(error) = self.follow() {
                        self.feedback(&error.to_string());
                    }
                    return true;
                }
                WM_CLOSE => {
                    unsafe {
                        let _ = ShowWindow(window, SW_HIDE);
                    }
                    return true;
                }
                WM_COMMAND => {
                    self.settings_command(
                        (message.wParam.0 & 0xffff) as u16,
                        (message.wParam.0 >> 16) as u16,
                    );
                    return true;
                }
                WM_DPICHANGED => {
                    let dpi = message.wParam.0 as u16 as u32;
                    if message.lParam.0 != 0 {
                        unsafe {
                            let r = *(message.lParam.0 as *const RECT);
                            let _ = SetWindowPos(
                                window,
                                None,
                                r.left,
                                r.top,
                                r.right - r.left,
                                r.bottom - r.top,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                    let _ = self.settings.layout(dpi);
                    return true;
                }
                WM_SIZE => {
                    let _ = self.settings.layout(unsafe { GetDpiForWindow(window) });
                }
                WM_VSCROLL => {
                    let _ = self.settings.scroll(
                        (message.wParam.0 & 0xffff) as u16,
                        (message.wParam.0 >> 16) as i32,
                    );
                    return true;
                }
                WM_MOUSEWHEEL => {
                    let delta = ((message.wParam.0 >> 16) as u16) as i16;
                    let _ = self.settings.scroll(
                        if delta > 0 {
                            SB_LINEUP.0 as u16
                        } else {
                            SB_LINEDOWN.0 as u16
                        },
                        0,
                    );
                    return true;
                }
                _ => {}
            }
        }
        let surface = if window == self.tail.window {
            Some(0)
        } else if window == self.panel.window {
            Some(1)
        } else if window == self.overflow.window {
            Some(2)
        } else if window == self.music.window {
            Some(8)
        } else if window == self.music_popup.window {
            Some(9)
        } else {
            self.banners
                .iter()
                .position(|s| s.window == window)
                .map(|i| i + 3)
        };
        if let Some(index) = surface {
            match id {
                WM_PAINT => {
                    unsafe {
                        let mut paint = PAINTSTRUCT::default();
                        BeginPaint(window, &mut paint);
                        let _ = EndPaint(window, &paint);
                    }
                    if let Err(e) = self.paint(index) {
                        self.surface_mut(index).canvas = None;
                        self.store.log(&format!("绘制失败，将重建表面：{e}"));
                        self.suppress.restore_recent();
                        // 任何图形错误都会撤销抑制资格；不能让原生横幅隐藏而卡片无法绘制。
                        self.suppress.probe = None;
                        self.config.notifications.hide_native_toasts = false;
                        self.config.notifications.suppression_disabled_reason =
                            Some("通知绘制失败；检查日志后可重新启用".into());
                        self.suppress.record("已自动停用：自定义通知绘制失败");
                        self.config.notifications.validated_environment = None;
                        let _ = self.store.save(&self.config);
                        for surface in [
                            &mut self.tail,
                            &mut self.panel,
                            &mut self.overflow,
                            &mut self.music,
                            &mut self.music_popup,
                        ]
                        .into_iter()
                        .chain(self.banners.iter_mut())
                        {
                            surface.canvas = None;
                        }
                        self.tail.device.release();
                        // 下一次用户操作/状态改变才重试，不在设备持续失败时形成自激重绘循环。
                    }
                    return true;
                }
                WM_MOUSELEAVE => {
                    if index == 8 || index == 9 {
                        self.music_hover = None;
                        self.music_leave = Some(Instant::now() + Duration::from_millis(240));
                    }
                    let surface = self.surface_mut(index);
                    if surface.hover_hit.take().is_some() {
                        surface.invalidate();
                    }
                    if (3..8).contains(&index) && self.hovered == Some(index - 3) {
                        let _ = self.tick();
                        self.hovered = None;
                    }
                    return true;
                }
                WM_CLOSE => {
                    if index == 1 {
                        self.close_panel();
                    } else if index == 2 {
                        self.overflow.hide();
                        self.popup = None;
                    }
                    return true;
                }
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_RBUTTONUP => {
                    if id == WM_MOUSEMOVE
                        && (3..8).contains(&index)
                        && self.hovered != Some(index - 3)
                    {
                        let _ = self.tick();
                        self.hovered = Some(index - 3);
                        let mut tracking = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: window,
                            dwHoverTime: 0,
                        };
                        unsafe {
                            let _ = TrackMouseEvent(&mut tracking);
                        }
                    }
                    let scale = self.surface(index).dpi as f32 / 96.;
                    let x = (message.lParam.0 as u16 as i16) as f32 / scale
                        - self.surface(index).style.pad;
                    let y = ((message.lParam.0 >> 16) as u16 as i16) as f32 / scale
                        - self.surface(index).style.pad;
                    let hit = self.surface(index).hit(x, y);
                    if id == WM_MOUSEMOVE {
                        if index == 8 || index == 9 {
                            self.music_leave = None;
                            if index == 8 && matches!(hit, Some((Action::Media(_), _))) {
                                self.music_hover = None;
                            } else if index == 8
                                && !self.music_popup.shown
                                && self.music_hover.is_none()
                            {
                                self.music_hover =
                                    Some(Instant::now() + Duration::from_millis(160));
                            }
                        }
                        let surface = self.surface_mut(index);
                        let hovered = surface.hits.iter().rposition(|h| {
                            x >= h.rect.left
                                && x <= h.rect.right
                                && y >= h.rect.top
                                && y <= h.rect.bottom
                        });
                        if hovered != surface.hover_hit {
                            surface.hover_hit = hovered;
                            surface.invalidate();
                        }
                        let mut tracking = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: window,
                            dwHoverTime: 0,
                        };
                        unsafe {
                            let _ = TrackMouseEvent(&mut tracking);
                        }
                    }
                    if id == WM_LBUTTONDOWN {
                        if index == 8 && matches!(hit, Some((Action::Media(_), _))) {
                            self.music_hover = None;
                        }
                        if let Some((action, _)) = &hit
                            && match action {
                                Action::MusicVolume => self.media_snapshot.volume.is_some(),
                                Action::Volume => self.snapshot.volume.is_some(),
                                Action::Brightness => {
                                    self.snapshot.brightness.is_some()
                                        && self.snapshot.brightness_monitor == self.control_monitor
                                }
                                _ => false,
                            }
                        {
                            self.drag = Some(action.clone());
                            self.backend.set_drag(true);
                            self.surface_mut(index).keyboard_focus = false;
                            unsafe {
                                SetCapture(window);
                            }
                            self.dispatch(action.clone(), Some(x));
                            self.last_drag = Instant::now();
                        }
                    } else if id == WM_MOUSEMOVE && self.drag.is_some() {
                        self.dispatch(self.drag.clone().unwrap(), Some(x));
                    } else if id == WM_LBUTTONUP {
                        if let Some(action) = self.drag.take() {
                            unsafe {
                                let _ = ReleaseCapture();
                            }
                            self.dispatch(action, Some(x));
                            self.backend.set_drag(false);
                            if index == 9
                                && !mouse_inside(&self.music_popup)
                                && !mouse_inside(&self.music)
                            {
                                self.music_leave =
                                    Some(Instant::now() + Duration::from_millis(240));
                            }
                        } else if let Some((action, _)) = hit {
                            self.dispatch(action, Some(x));
                        }
                    } else if id == WM_RBUTTONUP {
                        if let Some((Action::App(key), _)) = hit {
                            self.popup = Some(Popup::Windows(key));
                            self.opened_at = Instant::now();
                            self.popup_scroll = 0;
                            let _ = self.position_popup();
                            self.overflow.invalidate();
                            unsafe {
                                let _ = SetForegroundWindow(self.overflow.window);
                            }
                        } else if index == 0 {
                            self.show_settings();
                        }
                    }
                    return true;
                }
                WM_CAPTURECHANGED => {
                    self.drag = None;
                    self.backend.set_drag(false);
                    return true;
                }
                WM_MOUSEWHEEL if index == 1 && self.device_selection.kind.is_some() => {
                    let delta = ((message.wParam.0 >> 16) as u16) as i16;
                    let max = self
                        .device_page
                        .as_ref()
                        .map(|p| p.rows.len().saturating_sub(VISIBLE_ROWS))
                        .unwrap_or(0);
                    self.device_scroll = if delta < 0 {
                        (self.device_scroll + 1).min(max)
                    } else {
                        self.device_scroll.saturating_sub(1)
                    };
                    self.panel.invalidate();
                    return true;
                }
                WM_MOUSEWHEEL if index == 2 => {
                    let delta = ((message.wParam.0 >> 16) as u16) as i16;
                    if delta < 0 {
                        self.popup_scroll += 1;
                    } else {
                        self.popup_scroll = self.popup_scroll.saturating_sub(1);
                    }
                    let _ = self.position_popup();
                    self.overflow.invalidate();
                    return true;
                }
                WM_KEYDOWN => {
                    self.key(index, message.wParam.0 as u32);
                    return true;
                }
                WM_DPICHANGED => {
                    self.follow_log.record(false,||format!("source=WM_DPICHANGED own=true hwnd={:x} pid={} decision=ignore-as-island-event",window.0 as isize,std::process::id()));
                    if ![0, 8, 9].contains(&index) {
                        self.surface_mut(index).invalidate();
                    }
                    return true;
                }
                _ => {}
            }
        }
        false
    }
    fn settings_command(&mut self, id: u16, notification: u16) {
        let result: std::result::Result<(), String> = (|| match id {
            settings::SAVE => self.apply(self.settings.read(&self.config)?),
            settings::BRIGHTNESS_REPROBE => {
                let c = self.settings.read(&self.config)?;
                self.apply(c)?;
                if !self.panel_open {
                    self.control_monitor = unsafe {
                        MonitorFromWindow(self.settings.hwnd, MONITOR_DEFAULTTONEAREST)
                    }
                    .0 as isize;
                    self.backend.send(Command::Refresh {
                        monitor: self.control_monitor,
                        panel: false,
                    });
                }
                self.backend.reprobe();
                self.feedback("已请求重新检测亮度，结果和原因显示在状态区");
                Ok(())
            }
            settings::PIN_ADD_RUNNING | settings::PIN_ADD_FILE => {
                let mut c = self.settings.read(&self.config)?;
                let pin = if id == settings::PIN_ADD_RUNNING {
                    Some(
                        app_launch::from_app(
                            self.settings.selected_running().ok_or("请先选择运行应用")?,
                        )
                        .map_err(|e| e.to_string())?,
                    )
                } else {
                    app_launch::choose(self.settings.hwnd).map_err(|e| e.to_string())?
                };
                if let Some(pin) = pin {
                    if c.apps.pinned.iter().any(|p| p.id == pin.id) {
                        return Err("应用已固定".into());
                    }
                    c.apps.pinned.push(pin);
                    self.apply(c)?;
                }
                Ok(())
            }
            settings::PIN_REMOVE | settings::PIN_UP | settings::PIN_DOWN => {
                let mut c = self.settings.read(&self.config)?;
                let mut i = self
                    .settings
                    .selected_pin()
                    .filter(|i| *i < c.apps.pinned.len())
                    .ok_or("请先选择固定项")?;
                if id == settings::PIN_REMOVE {
                    c.apps.pinned.remove(i);
                } else if id == settings::PIN_UP && i > 0 {
                    c.apps.pinned.swap(i, i - 1);
                    i -= 1;
                } else if id == settings::PIN_DOWN && i + 1 < c.apps.pinned.len() {
                    c.apps.pinned.swap(i, i + 1);
                    i += 1;
                }
                self.apply(c)?;
                self.settings
                    .select_pin(i.min(self.config.apps.pinned.len().saturating_sub(1)));
                Ok(())
            }
            settings::RELOAD => {
                let config = self.store.load()?;
                self.apply(config)
            }
            settings::NOTIFICATION_ACCESS => self.feed.request_access().map_err(|e| e.to_string()),
            settings::RADIO_ACCESS => {
                let tx = self.feed.events.clone();
                system::request_radio_access()
                    .and_then(|op| {
                        op.when(move |result| {
                            let text = match result {
                                Ok(s)
                                    if s
                                        == windows::Devices::Radios::RadioAccessStatus::Allowed =>
                                {
                                    "无线电控制已授权".into()
                                }
                                Ok(_) => "无线电控制未获授权，可使用 Windows 设置".into(),
                                Err(e) => format!("无线电授权失败：{e}"),
                            };
                            let _ = tx.try_send(notification::Event::Access(text));
                        })
                    })
                    .map_err(|e| e.to_string())
            }
            settings::OPEN_TOAST_LOG => {
                self.suppress.record("用户打开隐藏日志");
                open_file(self.suppress.log_path()).map_err(|e| e.to_string())
            }
            settings::OPEN_CONFIG => open_file(&self.store.path).map_err(|e| e.to_string()),
            settings::TEST => notification::test_toast().map_err(|e| e.to_string()),
            settings::PROBE => {
                if !self.notification_healthy || !self.config.notifications.enabled {
                    return Err(
                        "请先启用通知并保存配置，等待状态显示通知读取正常（WinRT 或通知库快照）"
                            .into(),
                    );
                }
                let mut enabled = self.config.clone();
                enabled.notifications.hide_native_toasts = true;
                enabled.notifications.suppression_disabled_reason = None;
                self.apply(enabled)?;
                self.suppress.start_probe().map_err(|e| e.to_string())?;
                self.feedback("20 秒内观察自定义卡片和原生横幅，再检查开始菜单/通知中心；正常后点“确认测试通过”");
                Ok(())
            }
            settings::QUALIFY => {
                let passed = self.suppress.probe.as_ref().is_some_and(|p| {
                    p.started.elapsed() < Duration::from_secs(90)
                        && p.read
                        && p.custom_shown
                        && p.hidden > 0
                });
                if !passed {
                    self.suppress.probe = None;
                    return Err("辅助测试尚未满足读取/绘制/实际隐藏条件；自动隐藏由开关独立控制，请查看隐藏日志".into());
                }
                let confirm = unsafe {
                    MessageBoxW(
                        Some(self.settings.hwnd),
                        w!(
                            "请确认：测试卡片正常、原生横幅被隐藏，开始菜单和通知中心正常。\n此为兼容机制，仍可能闪现或因更新失效；请按文档继续验证正常退出和强制结束。\n是否记录本次辅助测试结果？"
                        ),
                        w!("本机通知兼容验证"),
                        MB_YESNO | MB_ICONQUESTION,
                    )
                };
                if confirm == IDYES {
                    let mut config = self.config.clone();
                    config.notifications.validated_environment = self.suppress.fingerprint.clone();
                    config.notifications.suppression_disabled_reason = None;
                    config.notifications.hide_native_toasts = true;
                    self.apply(config)?;
                }
                self.suppress.probe = None;
                Ok(())
            }
            settings::QUIT => {
                unsafe {
                    PostQuitMessage(0);
                }
                Ok(())
            }
            settings::CANDIDATE if notification as u32 == CBN_SELCHANGE => {
                if let Some(window) = self.settings.selected_candidate() {
                    self.island = Some(window);
                    unsafe {
                        GetWindowThreadProcessId(hwnd(window), Some(&mut self.island_pid));
                    }
                    self.follow().map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            _ => Ok(()),
        })();
        if let Err(e) = result {
            self.feedback(&e);
            info(self.settings.hwnd, &e);
        }
    }
    fn dispatch(&mut self, action: Action, x: Option<f32>) {
        let result: Result<()> = (|| {
            match action {
                Action::OpenDevices(kind) => self.select_device_page(Some(kind)),
                Action::DeviceBack => self.select_device_page(None),
                Action::DeviceRefresh => self.select_device_page(self.device_selection.kind),
                Action::DeviceRow(operation) => {
                    if let device_lists::Operation::Settings(kind) = operation {
                        self.close_panel();
                        open_uri(kind.settings())?;
                    } else if self
                        .device_worker
                        .run(self.device_selection.epoch, operation)
                    {
                        if let Some(page) = &mut self.device_page {
                            page.status = "已提交请求，等待系统报告结果…".into();
                        }
                        self.panel.invalidate();
                    } else {
                        self.feedback("设备控制繁忙，请稍后重试或打开系统设置");
                    }
                }
                Action::Toggle => self.toggle_panel(true)?,
                Action::Settings => self.show_settings(),
                Action::Uri(uri) => {
                    self.close_panel();
                    if uri == "ms-settings:batterysaver" {
                        open_uri(uri).or_else(|_| open_uri("ms-settings:powersleep"))?;
                    } else {
                        open_uri(uri)?;
                    }
                }
                Action::Wifi => {
                    if let Some(on) = self.snapshot.wifi {
                        if !self.backend.send(Command::Wifi(!on)) {
                            self.feedback("系统控制繁忙，请稍后重试");
                        }
                    } else {
                        self.feedback("未检测到 Wi-Fi 适配器或控制权限不可用");
                    }
                }
                Action::Bluetooth => {
                    if let Some(on) = self.snapshot.bluetooth {
                        self.backend.send(Command::Bluetooth(!on));
                    } else {
                        self.feedback("未检测到蓝牙适配器或控制权限不可用");
                    }
                }
                Action::Media(command) => {
                    if self.media_snapshot.available
                        && self
                            .media_snapshot
                            .controls
                            .get(command as usize)
                            .copied()
                            .unwrap_or(false)
                    {
                        if !self
                            .media
                            .send(self.media_snapshot.epoch, media::Command::Media(command))
                        {
                            self.feedback("媒体控制繁忙，请稍后重试");
                        }
                    } else if self.media_snapshot.available {
                        self.feedback("当前媒体会话不支持此播放控制");
                    } else {
                        self.feedback("当前没有可控制的系统媒体会话");
                    }
                }
                Action::Volume => {
                    if self.snapshot.volume.is_some() {
                        let value = x
                            .map(|x| (x - 26.) / 296.)
                            .unwrap_or(self.snapshot.volume.unwrap())
                            .clamp(0., 1.);
                        if self.snapshot.volume != Some(value) {
                            self.snapshot.volume = Some(value);
                            self.panel.invalidate();
                        }
                        if self.drag.is_none()
                            || self.last_drag.elapsed() >= Duration::from_millis(60)
                        {
                            self.backend.send(Command::Volume(value));
                            self.last_drag = Instant::now();
                        }
                    }
                }
                Action::Mute => {
                    self.backend.send(Command::Mute(!self.snapshot.muted));
                }
                Action::Brightness => {
                    if self.snapshot.brightness_monitor == self.control_monitor {
                        if let Some(old) = self.snapshot.brightness {
                            let value = (x.map(|x| (x - 26.) / 296.).unwrap_or(old).clamp(0., 1.)
                                * 100.)
                                .round()
                                / 100.;
                            if self.snapshot.brightness != Some(value) {
                                self.snapshot.brightness = Some(value);
                                self.panel.invalidate();
                                self.backend
                                    .send(Command::Brightness(self.control_monitor, value));
                            }
                        } else {
                            self.feedback(&format!(
                                "{}：{}",
                                self.snapshot.brightness_name, self.snapshot.brightness_detail
                            ));
                        }
                    }
                }
                Action::App(key) => {
                    use daozai_cc_core::model::{IconClick, icon_click};
                    let app = self.apps.iter().find(|a| a.key == key);
                    let (group, fg) = app
                        .map(|a| desktop::live_group(&a.windows))
                        .unwrap_or_default();
                    if let Some(click) = icon_click(&group, fg) {
                        match click {
                            IconClick::Activate(i) => {
                                self.switch(&group[i]);
                            }
                            IconClick::Minimize(i) => {
                                if desktop::minimize_foreground(&group[i]) {
                                    self.overflow.hide();
                                    self.popup = None;
                                } else {
                                    self.feedback("窗口或前台状态已变化，未最小化。请再点一次。");
                                    unsafe {
                                        let _ = ShowWindow(self.settings.hwnd, SW_SHOWNOACTIVATE);
                                    }
                                }
                                self.apps_dirty = true;
                            }
                        }
                    } else if let Some(pin) = self
                        .config
                        .apps
                        .pinned
                        .iter()
                        .find(|p| key == format!("pin:{}", p.id))
                    {
                        app_launch::launch(pin)?;
                    } else {
                        self.feedback("目标窗口已关闭");
                    }
                }
                Action::Window(window) => {
                    self.switch(&window);
                }
                Action::More => {
                    if self.popup.is_some() {
                        self.popup = None;
                        self.overflow.hide();
                    } else {
                        self.popup = Some(Popup::Apps);
                        self.opened_at = Instant::now();
                        self.popup_scroll = 0;
                        self.position_popup()?;
                        self.overflow.invalidate();
                        unsafe {
                            let _ = SetForegroundWindow(self.overflow.window);
                        }
                    }
                }
                Action::CloseNotice(index) => {
                    self.queue.dismiss(index);
                    self.position_banners()?;
                    for banner in &self.banners {
                        banner.invalidate();
                    }
                }
                Action::OpenNotice(index) => {
                    if let Some(notice) = self.queue.visible.get(index).map(|b| b.notice.clone()) {
                        self.overflow.hide();
                        self.popup = None;
                        self.close_panel();
                        let activated = app_launch::activate_notice(
                            &notice.app_id,
                            &notice.app_name,
                            &app_launch::runtime_pins(&self.config.apps.pinned),
                            self.island,
                        );
                        if activated {
                            self.queue.dismiss(index);
                            self.position_banners()?;
                        } else {
                            self.feedback(
                                "无法激活通知来源应用；诊断见用户目录 logs/notice-activate.log",
                            );
                        }
                    }
                }
                Action::PinToggle(key) => {
                    let mut config = self
                        .settings
                        .read(&self.config)
                        .unwrap_or_else(|_| self.config.clone());
                    if let Some(index) = config
                        .apps
                        .pinned
                        .iter()
                        .position(|p| key == format!("pin:{}", p.id))
                    {
                        config.apps.pinned.remove(index);
                    } else if let Some(app) = self.apps.iter().find(|a| a.key == key) {
                        let pin = app_launch::from_app(app)?;
                        if !config.apps.pinned.iter().any(|p| p.id == pin.id) {
                            config.apps.pinned.push(pin);
                        }
                    }
                    self.apply(config)
                        .map_err(|_| Error::new(E_FAIL, "无法保存固定项，请检查设置"))?;
                    self.popup = None;
                    self.overflow.hide();
                }
                Action::MusicPlayer => {
                    let source = self.media_snapshot.source.clone();
                    if let Some(window) = app_launch::media_window(&source, &self.apps) {
                        self.switch(&window);
                    } else {
                        app_launch::activate_aumid(&source)
                            .or_else(|_| app_launch::shell_identity(&source))?;
                    }
                    self.music_popup.hide();
                    self.progress_at = None;
                    self.configure_media();
                }
                Action::MusicVolume => {
                    if let Some(old) = self.media_snapshot.volume {
                        let value = x.map(|x| (x - 180.) / 132.).unwrap_or(old).clamp(0., 1.);
                        self.media_snapshot.volume = Some(value);
                        self.music_popup.invalidate();
                        if self.drag.is_none()
                            || self.last_drag.elapsed() >= Duration::from_millis(60)
                        {
                            let _ = self
                                .media
                                .send(self.media_snapshot.epoch, media::Command::Volume(value));
                            self.last_drag = Instant::now();
                        }
                    }
                }
                Action::MusicMute => {
                    let _ = self.media.send(
                        self.media_snapshot.epoch,
                        media::Command::Mute(!self.media_snapshot.muted),
                    );
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.feedback(&e.to_string());
        }
    }
    fn switch(&mut self, window: &AppWindow) -> bool {
        self.overflow.hide();
        self.popup = None;
        self.close_panel();
        let activated = desktop::activate(window);
        if !activated {
            self.feedback(
                "Windows 阻止了前台切换，或目标已关闭。请通过系统界面切换；程序不会强抢焦点。",
            );
            // 展示可阅读提示，但不激活设置窗口，不再尝试抢占前台。
            unsafe {
                let _ = ShowWindow(self.settings.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        self.apps_dirty = true;
        activated
    }
    fn key(&mut self, index: usize, key: u32) {
        if key == VK_ESCAPE.0 as u32 {
            if index == 1 {
                if self.device_selection.kind.is_some() {
                    self.select_device_page(None);
                } else {
                    self.close_panel();
                }
            } else if index == 2 {
                self.popup = None;
                self.overflow.hide();
            }
            return;
        }
        let s = self.surface_mut(index);
        if s.hits.is_empty() {
            return;
        }
        if [VK_TAB.0 as u32, VK_DOWN.0 as u32, VK_UP.0 as u32].contains(&key) {
            s.keyboard_focus = true;
            let backwards = key == VK_UP.0 as u32
                || key == VK_TAB.0 as u32 && unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
            s.focus = if backwards {
                (s.focus + s.hits.len() - 1) % s.hits.len()
            } else {
                (s.focus + 1) % s.hits.len()
            };
            unsafe {
                let _ = SetWindowTextW(s.window, PCWSTR(wide(&s.hits[s.focus].label).as_ptr()));
            }
            s.invalidate();
            return;
        }
        let hit = s.hits[s.focus.min(s.hits.len() - 1)].clone();
        if [VK_RETURN.0 as u32, VK_SPACE.0 as u32].contains(&key) {
            self.dispatch(hit.action, None);
        } else if [VK_LEFT.0 as u32, VK_RIGHT.0 as u32].contains(&key) {
            let value = match hit.action {
                Action::Volume => self.snapshot.volume,
                Action::Brightness => self.snapshot.brightness,
                _ => None,
            };
            if let Some(value) = value {
                let next =
                    (value + if key == VK_LEFT.0 as u32 { -0.05 } else { 0.05 }).clamp(0., 1.);
                self.dispatch(hit.action, Some(26. + next * 296.));
            }
        }
    }
    fn surface(&self, index: usize) -> &Surface {
        match index {
            0 => &self.tail,
            1 => &self.panel,
            2 => &self.overflow,
            8 => &self.music,
            9 => &self.music_popup,
            _ => &self.banners[index - 3],
        }
    }
    fn surface_mut(&mut self, index: usize) -> &mut Surface {
        match index {
            0 => &mut self.tail,
            1 => &mut self.panel,
            2 => &mut self.overflow,
            8 => &mut self.music,
            9 => &mut self.music_popup,
            _ => &mut self.banners[index - 3],
        }
    }
    fn paint(&mut self, index: usize) -> Result<()> {
        if !self.surface(index).shown {
            return Ok(());
        }
        if index <= 2 {
            self.request_icons();
        }
        let first = self.surface(index).canvas.is_none();
        self.surface_mut(index).ensure_canvas()?;
        let (w, h, dpi) = {
            let s = self.surface(index);
            (s.rect.w.max(1) as u32, s.rect.h.max(1) as u32, s.dpi)
        };
        self.surface_mut(index)
            .canvas
            .as_mut()
            .unwrap()
            .resize(w, h, dpi)?;
        if first
            && self.surface(index).style.sigma > 0.
            && !self.surface(index).canvas.as_ref().unwrap().frosted()
        {
            self.store.log("此会话无法使用背景毛玻璃（系统透明效果关闭或合成能力不可用），已使用中性深色圆角回退");
        }
        self.surface_mut(index).hits.clear();
        match index {
            0 => self.draw_tail(),
            1 => self.draw_panel(),
            2 => self.draw_overflow(),
            8 => self.draw_music(),
            9 => self.draw_music_popup(),
            _ => self.draw_notice(index - 3),
        }
        let s = self.surface(index);
        let c = s.canvas.as_ref().unwrap();
        if s.keyboard_focus
            && unsafe { GetForegroundWindow() } == s.window
            && let Some(hit) = s.hits.get(s.focus.min(s.hits.len().saturating_sub(1)))
        {
            c.outline(hit.rect, 8., [1., 1., 1., 0.6]);
        }
        c.finish()?;
        if (3..8).contains(&index)
            && self.banners[index - 3].shown
            && let Some(probe) = &mut self.suppress.probe
            && self
                .queue
                .visible
                .get(index - 3)
                .is_some_and(|b| b.notice.title == probe.test_title)
        {
            probe.custom_shown = true;
        }
        if (3..8).contains(&index) {
            if let Some(banner) = self.queue.visible.get(index - 3) {
                self.suppress.rendered(&banner.notice);
            }
            self.process_suppression();
        }
        Ok(())
    }
    fn draw_tail(&mut self) {
        let s = &mut self.tail;
        let c = s.canvas.as_ref().unwrap();
        c.begin();
        c.round(bounds(0., 5., 30., 30.), 15., [0., 0., 0., 1.]);
        c.outline(bounds(1., 6., 28., 28.), 14., [1., 1., 1., 0.30]);
        c.glyph(Glyph::Settings, 15., 20., 18., WHITE);
        if let Some(layout) = self.tail_layout {
            let width = s.rect.w as f32 * 96. / s.dpi as f32;
            if layout.visible + layout.overflow > 0 {
                c.round(bounds(36., 0., width - 36., 40.), 20., [0., 0., 0., 1.]);
            }
            for (i, app) in self.apps.iter().take(layout.visible).enumerate() {
                let x = 42. + i as f32 * 36.;
                if let Some(bitmap) = self.icon_images.peek(&app.key).filter(|b| b.width > 0) {
                    c.faded_image(
                        bitmap,
                        bounds(x, 5., 30., 30.),
                        if app.windows.is_empty() { 0.42 } else { 1. },
                    );
                } else {
                    c.round(bounds(x, 5., 30., 30.), 8., [1., 1., 1., 0.12]);
                    c.text(
                        &app.name.chars().take(1).collect::<String>(),
                        bounds(x + 5., 8., 25., 25.),
                        16.,
                        true,
                        WHITE,
                    );
                }
                if app.windows.is_empty() {
                    c.text("未运行", bounds(x - 2., 30., 34., 10.), 7., false, MUTED);
                }
                if app.active {
                    c.round(bounds(x + 9., 36., 12., 3.), 1.5, [0.5, 0.72, 1., 1.]);
                }
            }
            if layout.overflow > 0 {
                let x = 42. + layout.visible as f32 * 36.;
                c.round(bounds(x, 5., 30., 30.), 8., [0.2, 0.2, 0.2, 1.]);
                c.text(
                    &format!("+{}", layout.overflow),
                    bounds(x + 2., 11., 28., 20.),
                    12.,
                    true,
                    WHITE,
                );
            }
        }
        s.add(
            bounds(0., 5., 30., 30.),
            Action::Toggle,
            "打开或收起控制中心",
        );
        if let Some(layout) = self.tail_layout {
            for (i, app) in self.apps.iter().take(layout.visible).enumerate() {
                s.add(
                    bounds(42. + i as f32 * 36., 5., 30., 30.),
                    Action::App(app.key.clone()),
                    &app.name,
                );
            }
            if layout.overflow > 0 {
                s.add(
                    bounds(42. + layout.visible as f32 * 36., 5., 30., 30.),
                    Action::More,
                    "其他运行中的应用",
                );
            }
        }
    }
    fn draw_panel(&mut self) {
        if let Some(kind) = self.device_selection.kind {
            self.draw_device_page(kind);
            return;
        }
        let s = &mut self.panel;
        let c = s.canvas.as_ref().unwrap();
        let v = &self.snapshot;
        c.begin();
        c.shell(bounds(0., 0., 348., 474.), 26.);
        for (index, y, glyph, title, on, detail) in [
            (0, 14., Glyph::Wifi, "Wi-Fi", v.wifi, v.wifi_detail.as_str()),
            (
                1,
                64.,
                Glyph::Bluetooth,
                "蓝牙",
                v.bluetooth,
                v.bluetooth_detail.as_str(),
            ),
            (
                5,
                114.,
                Glyph::Bolt,
                "省电",
                v.energy_saver,
                match v.energy_saver {
                    Some(true) => "已开启 · 系统设置",
                    Some(false) => "未开启 · 系统设置",
                    None => "状态未知 · 系统设置",
                },
            ),
        ] {
            c.capsule(bounds(14., y, 158., 44.), 22., s.hover_hit == Some(index));
            let active = on == Some(true);
            c.dot(
                36.,
                y + 22.,
                15.,
                if active { WHITE } else { [1., 1., 1., 0.16] },
            );
            c.glyph(glyph, 36., y + 22., 15., if active { BLUE } else { WHITE });
            c.text(
                title,
                bounds(56., y + 5., if index == 5 { 100. } else { 80. }, 18.),
                12.,
                true,
                WHITE,
            );
            c.text(
                detail,
                bounds(56., y + 22., if index == 5 { 100. } else { 80. }, 17.),
                10.2,
                false,
                MUTED,
            );
        }
        c.capsule(bounds(180., 14., 154., 144.), 24., false);
        if let Some(art) = &v.media_art {
            c.image_rounded(art, bounds(194., 26., 38., 38.), 9.);
        } else {
            c.round(bounds(194., 26., 38., 38.), 9., [0.98, 0.26, 0.44, 0.95]);
            c.glyph(Glyph::Speaker, 213., 45., 16., WHITE);
        }
        c.text(
            if v.media_title.is_empty() {
                if v.media_available {
                    "标题未知"
                } else {
                    "暂无播放"
                }
            } else {
                &v.media_title
            },
            bounds(194., 70., 128., 20.),
            12.,
            true,
            WHITE,
        );
        c.text(
            &v.media_source,
            bounds(194., 90., 128., 18.),
            10.2,
            false,
            MUTED,
        );
        for (index, x, glyph) in [
            (2, 212., Glyph::Previous),
            (
                3,
                257.,
                if v.media_playing {
                    Glyph::Pause
                } else {
                    Glyph::Play
                },
            ),
            (4, 302., Glyph::Next),
        ] {
            if s.hover_hit == Some(index) {
                c.dot(x, 133., 14., [1., 1., 1., 0.22]);
            }
            c.glyph(
                glyph,
                x,
                133.,
                if index == 3 { 15. } else { 13.5 },
                if v.media_available { WHITE } else { MUTED },
            );
        }
        c.capsule(bounds(14., 168., 158., 52.), 26., s.hover_hit == Some(6));
        c.glyph(Glyph::Screenshot, 38., 194., 18., WHITE);
        c.text("截图", bounds(62., 183., 94., 23.), 12., true, WHITE);
        c.capsule(bounds(180., 168., 154., 52.), 24., s.hover_hit == Some(10));
        c.outline(bounds(193., 188., 25., 13.), 3., [1., 1., 1., 0.8]);
        c.round(bounds(219., 192., 2., 5.), 1., [1., 1., 1., 0.8]);
        if let Some(percent) = v.battery_percent {
            c.round(
                bounds(195., 190., 21. * percent as f32 / 100., 9.),
                1.5,
                [48. / 255., 209. / 255., 88. / 255., 0.96],
            );
        }
        c.text(&v.battery, bounds(228., 176., 94., 21.), 11., true, WHITE);
        c.text(
            &v.battery_detail,
            bounds(228., 197., 94., 17.),
            10.2,
            false,
            MUTED,
        );
        c.slider(
            230.,
            if v.audio_device.is_empty() {
                if v.muted {
                    "声音 · 已静音"
                } else {
                    "声音"
                }
            } else {
                &v.audio_device
            },
            v.volume,
            false,
            v.muted,
        );
        c.slider(
            300.,
            &format!(
                "{} · {}",
                if v.brightness_name.is_empty() {
                    "显示器"
                } else {
                    &v.brightness_name
                },
                if v.brightness.is_some() {
                    "亮度"
                } else {
                    &v.brightness_detail
                }
            ),
            if v.brightness_monitor == self.control_monitor {
                v.brightness
            } else {
                None
            },
            true,
            false,
        );
        c.capsule(bounds(14., 372., 320., 50.), 22., s.hover_hit == Some(11));
        c.glyph(Glyph::Network, 38., 397., 17., WHITE);
        c.text(&v.network, bounds(62., 378., 260., 20.), 12., true, WHITE);
        let detail = if self.feedback_until > Instant::now() {
            self.feedback.clone()
        } else {
            format!("↓ {}   ↑ {}", rate(v.download), rate(v.upload))
        };
        c.text(&detail, bounds(62., 398., 260., 18.), 10.2, false, MUTED);
        c.capsule(bounds(14., 432., 148., 28.), 14., s.hover_hit == Some(12));
        c.capsule(bounds(172., 432., 162., 28.), 14., s.hover_hit == Some(13));
        c.text("编辑控制…", bounds(54., 432., 100., 28.), 10.8, true, WHITE);
        c.text("系统设置", bounds(215., 432., 90., 28.), 10.8, true, WHITE);
        c.glyph(Glyph::Chevron, 316., 446., 10., MUTED);
        for (x, y) in [(154., 36.), (154., 86.), (316., 245.)] {
            c.glyph(Glyph::Chevron, x, y, 10.5, MUTED);
        }
        for (r, action, label) in [
            (bounds(14., 14., 158., 44.), Action::Wifi, "Wi-Fi 开关"),
            (bounds(14., 64., 158., 44.), Action::Bluetooth, "蓝牙开关"),
            (bounds(194., 116., 36., 34.), Action::Media(0), "上一首"),
            (bounds(239., 116., 36., 34.), Action::Media(1), "播放或暂停"),
            (bounds(284., 116., 36., 34.), Action::Media(2), "下一首"),
            (
                bounds(14., 114., 158., 44.),
                Action::Uri("ms-settings:batterysaver"),
                "系统省电设置",
            ),
            (
                bounds(14., 168., 158., 52.),
                Action::Uri("ms-screenclip:"),
                "系统截图",
            ),
            (
                bounds(54., 260., 268., 22.),
                Action::Volume,
                "声音；左右方向键调整",
            ),
            (bounds(26., 260., 26., 22.), Action::Mute, "静音开关"),
            (
                bounds(26., 330., 296., 22.),
                Action::Brightness,
                "硬件亮度；左右方向键调整",
            ),
            (
                bounds(180., 168., 154., 52.),
                Action::Uri("ms-settings:batterysaver"),
                "电池设置",
            ),
            (
                bounds(14., 372., 320., 50.),
                Action::Uri("ms-settings:network-status"),
                "网络设置",
            ),
            (
                bounds(14., 432., 148., 28.),
                Action::Settings,
                "控制中心设置",
            ),
            (
                bounds(172., 432., 162., 28.),
                Action::Uri("ms-settings:"),
                "Windows 设置",
            ),
        ] {
            s.add(r, action, label);
        }
        for (x, y, kind, label) in [
            (154., 36., Kind::Wifi, "打开 Wi-Fi 网络列表"),
            (154., 86., Kind::Bluetooth, "打开蓝牙设备列表"),
            (316., 245., Kind::Audio, "打开声音输出列表"),
        ] {
            s.add(
                bounds(
                    x - 18.,
                    y - if kind == Kind::Audio { 13. } else { 20. },
                    36.,
                    if kind == Kind::Audio { 26. } else { 40. },
                ),
                Action::OpenDevices(kind),
                label,
            );
        }
    }
    fn draw_device_page(&mut self, kind: Kind) {
        let s = &mut self.panel;
        let c = s.canvas.as_ref().unwrap();
        let mut hits = Vec::new();
        c.begin();
        c.shell(bounds(0., 0., 348., 474.), 26.);
        c.line(28., 19., 21., 26., 1.8, WHITE);
        c.line(21., 26., 28., 33., 1.8, WHITE);
        c.text(kind.title(), bounds(42., 12., 210., 28.), 15., true, WHITE);
        c.capsule(bounds(268., 12., 64., 28.), 14., s.hover_hit == Some(1));
        c.text("刷新", bounds(282., 12., 48., 28.), 11., true, WHITE);
        hits.push((
            bounds(12., 10., 244., 32.),
            Action::DeviceBack,
            ("返回控制中心").to_owned(),
        ));
        hits.push((
            bounds(268., 12., 64., 28.),
            Action::DeviceRefresh,
            ("刷新当前列表").to_owned(),
        ));
        let status = self
            .device_page
            .as_ref()
            .map(|p| p.status.as_str())
            .unwrap_or("正在读取…关闭此页后停止列表采样");
        c.paragraph(status, bounds(16., 50., 316., 38.), 10.2, false, MUTED);
        if let Some(page) = &self.device_page {
            if page.rows.is_empty() {
                c.text(
                    "没有可显示设备，请打开系统设置检查",
                    bounds(24., 100., 300., 30.),
                    12.,
                    false,
                    MUTED,
                );
            }
            for (index, row) in page
                .rows
                .iter()
                .skip(self.device_scroll)
                .take(VISIBLE_ROWS)
                .enumerate()
            {
                let y = 94. + index as f32 * 46.;
                c.capsule(
                    bounds(14., y, 320., 44.),
                    15.,
                    s.hover_hit == Some(index + 2),
                );
                c.dot(
                    35.,
                    y + 22.,
                    13.,
                    if row.active {
                        WHITE
                    } else {
                        [1., 1., 1., 0.14]
                    },
                );
                c.glyph(
                    match kind {
                        Kind::Wifi => Glyph::Wifi,
                        Kind::Bluetooth => Glyph::Bluetooth,
                        Kind::Audio => Glyph::Speaker,
                    },
                    35.,
                    y + 22.,
                    14.,
                    if row.active { BLUE } else { WHITE },
                );
                c.text(&row.title, bounds(56., y + 3., 260., 20.), 12., true, WHITE);
                c.text(
                    &row.detail,
                    bounds(56., y + 23., 260., 18.),
                    10.2,
                    false,
                    MUTED,
                );
                hits.push((
                    bounds(14., y, 320., 44.),
                    Action::DeviceRow(row.operation.clone()),
                    row.title.clone(),
                ));
            }
        }
        if let Some(page) = &self.device_page
            && page.rows.len() > VISIBLE_ROWS
        {
            c.text(
                &format!(
                    "滚轮查看更多（{}–{} / {}）",
                    self.device_scroll + 1,
                    (self.device_scroll + VISIBLE_ROWS).min(page.rows.len()),
                    page.rows.len()
                ),
                bounds(20., 414., 310., 16.),
                9.8,
                false,
                MUTED,
            );
        }
        c.capsule(bounds(14., 432., 320., 28.), 14., false);
        c.text(
            "打开 Windows 系统设置",
            bounds(62., 432., 240., 28.),
            11.,
            true,
            WHITE,
        );
        c.glyph(Glyph::Chevron, 316., 446., 10., MUTED);
        hits.push((
            bounds(14., 432., 320., 28.),
            Action::Uri(kind.settings()),
            ("打开系统设置").to_owned(),
        ));
        for (r, action, label) in hits {
            s.add(r, action, &label);
        }
    }
    fn draw_overflow(&mut self) {
        let s = &mut self.overflow;
        let c = s.canvas.as_ref().unwrap();
        c.begin();
        let height = s.rect.h as f32 * 96. / s.dpi as f32;
        c.shell(bounds(0., 0., 320., height), 20.);
        let mut entries = Vec::new();
        match &self.popup {
            Some(Popup::Apps) => {
                for app in self
                    .apps
                    .iter()
                    .skip(self.tail_layout.map(|l| l.visible).unwrap_or(0) + self.popup_scroll)
                    .take(9)
                {
                    entries.push((
                        app.name.clone(),
                        if app.windows.is_empty() {
                            "未运行，点击启动".into()
                        } else {
                            format!("{} 个窗口", app.windows.len())
                        },
                        Action::App(app.key.clone()),
                        self.icon_images.peek(&app.key),
                    ));
                }
            }
            Some(Popup::Windows(key)) => {
                if let Some(app) = self.apps.iter().find(|a| &a.key == key) {
                    if self.popup_scroll == 0 {
                        entries.push((
                            if key.starts_with("pin:") {
                                "取消固定"
                            } else {
                                "固定此应用"
                            }
                            .into(),
                            "固定项按保存顺序显示".into(),
                            Action::PinToggle(key.clone()),
                            self.icon_images.peek(key),
                        ));
                    }
                    for window in app
                        .windows
                        .iter()
                        .skip(self.popup_scroll.saturating_sub(1))
                        .take(if self.popup_scroll == 0 { 8 } else { 9 })
                    {
                        entries.push((
                            window.title.clone(),
                            if window.minimized {
                                "已最小化"
                            } else {
                                "切换窗口"
                            }
                            .into(),
                            Action::Window(window.clone()),
                            self.icon_images.peek(key),
                        ));
                    }
                }
            }
            None => {}
        }
        for (i, (name, detail, _, image)) in entries.iter().enumerate() {
            let y = 8. + i as f32 * 48.;
            if s.hover_hit == Some(i) {
                c.round(bounds(8., y, 304., 46.), 8., [1., 1., 1., 0.14]);
            }
            if let Some(image) = image.filter(|image| image.width > 0) {
                c.image(image, bounds(14., y + 7., 30., 30.));
            }
            c.text(name, bounds(56., y + 3., 246., 22.), 11.5, true, WHITE);
            c.text(detail, bounds(56., y + 25., 246., 19.), 10.2, false, MUTED);
        }
        for (i, (name, _, action, _)) in entries.into_iter().enumerate() {
            s.add(bounds(8., 8. + i as f32 * 48., 304., 48.), action, &name);
        }
    }
    fn draw_notice(&mut self, index: usize) {
        let s = &mut self.banners[index];
        let c = s.canvas.as_ref().unwrap();
        c.begin();
        let Some(banner) = self.queue.visible.get(index) else {
            return;
        };
        let n = &banner.notice;
        c.shell(bounds(0., 0., 334., 86.), 20.);
        let image = self
            .logos
            .get(&n.app_id)
            .filter(|image| image.width > 0)
            .or_else(|| {
                self.apps
                    .iter()
                    .find(|app| app.aumid.eq_ignore_ascii_case(&n.app_id))
                    .and_then(|app| self.icon_images.peek(&app.key))
                    .filter(|image| image.width > 0)
            });
        if let Some(image) = image {
            c.image_rounded(image, bounds(14., 21., 40., 40.), 11.);
        } else {
            // 仅在来源不提供图标且 Shell 提取也失败时显示明确中性的系统通知符号。
            c.round(bounds(14., 21., 40., 40.), 11., [1., 1., 1., 0.12]);
            c.glyph(Glyph::Bell, 34., 41., 21., MUTED);
        }
        c.text(&n.app_name, bounds(64., 12., 186., 17.), 11.4, false, MUTED);
        c.text("刚刚", bounds(263., 12., 34., 17.), 10.5, false, MUTED);
        c.text(
            if n.title.is_empty() {
                "新消息"
            } else {
                &n.title
            },
            bounds(64., 30., 248., 20.),
            12.6,
            true,
            WHITE,
        );
        c.paragraph(&n.body, bounds(64., 50., 252., 24.), 11.4, false, MUTED);
        if s.hover_hit == Some(1) {
            c.dot(316., 18., 9., [1., 1., 1., 0.22]);
        }
        c.glyph(Glyph::Close, 316., 18., 15., MUTED);
        s.add(
            bounds(0., 0., 334., 86.),
            Action::OpenNotice(index),
            &format!("{}：{}", n.app_name, n.title),
        );
        s.add(
            bounds(304., 6., 24., 24.),
            Action::CloseNotice(index),
            "关闭此卡片，保留系统通知",
        );
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.wake.close();
        self.suppress.restore_recent();
        if self.suppression_armed {
            self.store.disarm_suppression();
        }
        self.hooks = None;
        unsafe {
            if let Some(id) = self.hotkey_id {
                let _ = UnregisterHotKey(Some(self.host), id);
            }
        }
        self.store
            .log("程序正常退出；已释放窗口事件和热键，未修改系统任务栏");
    }
}
fn mouse_inside(surface: &Surface) -> bool {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.is_ok()
        && layout::rounded_contains(
            (point.x - surface.rect.x) as f32,
            (point.y - surface.rect.y) as f32,
            surface.rect.w as f32,
            surface.rect.h as f32,
            layout::px(surface.style.radius, surface.dpi) as f32,
        )
}
fn rate(bytes: f64) -> String {
    if bytes >= 1024. * 1024. {
        format!("{:.1}M/s", bytes / (1024. * 1024.))
    } else {
        format!("{:.0}K/s", bytes / 1024.)
    }
}
fn monitor_dpi(monitor: HMONITOR) -> u32 {
    let (mut x, mut y) = (96, 96);
    unsafe {
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x.max(96)
}

// 编号：1：新增
// 主要修改内容：实现完整桌面入口、面板、最近应用/多窗口下拉、通知卡片、设置协调、键盘操作及锁屏隐私。
// 修改目的：将独立 Windows 后端连接为可运行产品；所有移动/置顶只针对本程序窗口，兼容失败明确降级。

// 编号：2：修改
// 主要修改内容：取消 100ms 常驻轮询；结果/窗口/鼠标事件驱动，5 秒维护、30 秒完整重扫及按需一次性期限。
// 修改目的：静态尾巴不重绘，关闭窗口释放交换链，所有浮层隐藏时释放共享 GPU；只缓存/提取可见图标。
// 完成后简述：面板关闭即停后台采样和媒体图片持有；热区仅进入后驻留计时，通知仅内容/悬停/到期变化处理。

// 编号：3：修改
// 主要修改内容：适配 MacDock 的 348 DIP 控制中心、真实图标通知和玻璃应用浮层；展开隐藏与拖动保护。
// 修改目的：修复矩形底、默认蓝框、半行文字、展开偏位和高频亮度反馈。
// 完成后简述：阴影只透明命中穿透，样式/滑块按事件更新，隐藏取消稳定期限，保留资源释放和 5/30 秒兜底。

// 编号：4：修改
// 主要修改内容：通知来源切换先清旧基线，兼容测试接受 WinRT 或数据库健康状态。
// 修改目的：无身份兜底不重放历史或误把来源切换当成新通知。
// 完成后简述：保持玻璃、岛隐藏、亮度及渲染资源生命周期。

// 编号：5：修改
// 主要修改内容：自动隐藏事件直达、250ms 读取触发、200ms 核实与用户目录日志；展开照常跟随，设置前后重查可见性；三类设备箭头二级页。
// 修改目的：修复五项本机反馈中的门控、延迟和尾巴残留。
// 完成后简述：隐藏失败/健康超时持久化原因，旧测试仅辅助，保留资源释放。

// 编号：6：修改
// 主要修改内容：1A顶部贴边、2B音乐胶囊/控台/事件媒体、3B固定管理、4B亮度状态、通知安全激活与永久时长。
// 修改目的：按已确认0.1.4范围适配MacDock观感，保持5A三秒恢复。
// 完成后简述：音乐隐藏释放，进度仅弹层可见按秒重绘，无位置动画；身份不按名称猜测。

// 编号：6：修改
// 主要修改内容：通知激活全链/日志、当前状态显隐保护、短时16ms跟随、左右DeferWindowPos同批和胶囊常显三按钮。
// 修改目的：修复Grok类桌面通知无法打开、展开闪烁延迟及基础控制需开控台。
// 完成后简述：运动结束停帧计时，隐藏仍释放画布；位置不扫描应用/硬件，歌词/省电/三秒横幅兜底不变。

// 编号：7：修改；主要修改内容：岛事件直接摆位、隐藏单次复核、异步诊断、自身 DPI 不反馈；修改目的：去除误隐藏与反复首显的卡顿；完成后简述：左右同批只移动、成功后更新命中区和缓存，通知激活不变。

// 编号：8：修改；主要修改内容：独立几何/隐藏截止，双侧避让和相对层级修复，右侧图标切换最小化；修改目的：高展开完整显示且收回不二跳；完成后简述：通知点击仍仅走原激活链路。
