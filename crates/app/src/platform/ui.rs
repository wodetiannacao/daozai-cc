use super::{
    desktop::{self, Hooks},
    graphics::*,
    icons::{Bitmap, IconWorker},
    notification::{self, Feed, Suppressor},
    settings::{self, Settings},
    store::Store,
    system::{self, Backend, Command},
    util::*,
};
use daozai_cc_core::{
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
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

const OPEN_SETTINGS: u32 = WM_APP + 11;
const SEND_TEST: u32 = WM_APP + 12;
// 原生子控件用 SendMessage 同步发送 WM_COMMAND/WM_CLOSE 等，必须转为排队事件。
// 不在 WndProc 借用 Controller，避免 SetWindowPos/MessageBox 造成 &mut 重入。
const RELAY_BASE: u32 = WM_APP + 0x1000;
const HOTKEY_BASE: i32 = 700;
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
    Volume,
    Mute,
    Brightness,
    App(String),
    Window(AppWindow),
    More,
    CloseNotice(usize),
    OpenNotice(usize),
}
#[derive(Clone)]
struct Hit {
    rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F,
    action: Action,
    label: String,
}
struct Surface {
    window: HWND,
    canvas: Option<Canvas>,
    device: Rc<Device>,
    rect: Rect,
    dpi: u32,
    shown: bool,
    topmost: bool,
    glass: bool,
    hits: Vec<Hit>,
    focus: usize,
}
impl Surface {
    fn new(instance: HINSTANCE, device: Rc<Device>, kind: isize, title: &str) -> Result<Self> {
        unsafe {
            let passive = kind == TAIL || kind >= BANNER;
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
            let glass = if kind == TAIL {
                false
            } else {
                backdrop(window)
            };
            let canvas = Canvas::new(device.clone(), window, 96)?;
            Ok(Self {
                window,
                canvas: Some(canvas),
                device,
                rect: Rect::default(),
                dpi: 96,
                shown: false,
                topmost: true,
                glass,
                hits: Vec::new(),
                focus: 0,
            })
        }
    }
    fn place(&mut self, rect: Rect, dpi: u32, topmost: bool) -> Result<()> {
        unsafe {
            if self.rect != rect || self.dpi != dpi || self.topmost != topmost {
                self.dpi = dpi;
                self.rect = rect;
                SetWindowPos(
                    self.window,
                    Some(if topmost {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    }),
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )?;
                self.topmost = topmost;
                self.ensure_canvas()?;
                self.canvas
                    .as_mut()
                    .unwrap()
                    .resize(rect.w as u32, rect.h as u32, dpi)?;
                let kind = GetWindowLongPtrW(self.window, GWLP_USERDATA);
                let radius = layout::px(if kind == TAIL { 20. } else { 24. }, dpi);
                let region = if kind == TAIL {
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
                            radius * 2,
                            radius * 2,
                        );
                        CombineRgn(Some(dot), Some(dot), Some(tail), RGN_OR);
                        let _ = DeleteObject(tail.into());
                    }
                    dot
                } else {
                    CreateRoundRectRgn(0, 0, rect.w + 1, rect.h + 1, radius * 2, radius * 2)
                };
                if SetWindowRgn(self.window, Some(region), true) == 0 {
                    let _ = DeleteObject(region.into());
                }
                self.invalidate();
            }
            if !self.shown {
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
                self.shown = true;
                self.invalidate();
            }
            Ok(())
        }
    }
    fn ensure_canvas(&mut self) -> Result<()> {
        if self.canvas.is_none() {
            self.canvas = Some(Canvas::new(self.device.clone(), self.window, self.dpi)?);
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
        WM_COMMAND | WM_CLOSE | WM_SIZE | WM_VSCROLL | WM_CAPTURECHANGED | WM_WTSSESSION_CHANGE => {
            let _ = PostMessageW(Some(window), RELAY_BASE + message, w, l);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if l.0 != 0 {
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
                kind == TAIL || kind >= BANNER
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
    panel: Surface,
    overflow: Surface,
    banners: Vec<Surface>,
    hooks: Option<Hooks>,
    backend: Backend,
    feed: Feed,
    suppress: Suppressor,
    snapshot: system::Snapshot,
    apps: Vec<App>,
    recent: RecentApps,
    icons: IconWorker,
    icon_images: HashMap<String, Bitmap>,
    logos: HashMap<String, Bitmap>,
    island: Option<isize>,
    island_pid: u32,
    island_rect: Option<Rect>,
    island_status: String,
    tail_layout: Option<TailLayout>,
    work: Rect,
    monitor: isize,
    dpi: u32,
    apps_dirty: bool,
    last_apps: Instant,
    last_follow: Instant,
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
}

pub fn run() -> std::result::Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        RoInitialize(RO_INIT_SINGLETHREADED).map_err(|e| e.to_string())?;
    }
    let result = run_inner();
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
    if show_settings || app.island.is_none() {
        app.show_settings();
    }
    if send_test && let Err(e) = notification::test_toast() {
        app.feedback(&e.to_string());
    }
    unsafe {
        if SetTimer(Some(host), 1, 100, None) == 0 {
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
            if app.handle(&message) {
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
        let _ = KillTimer(Some(host), 1);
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
        let device = Device::new()?;
        let settings = Settings::new(instance, &config)?;
        let tail = Surface::new(instance, device.clone(), TAIL, "岛仔控制中心入口与最近应用")?;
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
        let suppress = Suppressor::new();
        settings.populate(&config, suppress.qualified(&config.notifications));
        let feed = Feed::start();
        feed.pause(!config.notifications.enabled);
        Ok(Self {
            host,
            store,
            config,
            settings,
            tail,
            panel,
            overflow,
            banners,
            hooks: Some(Hooks::new(host)),
            backend: Backend::start(),
            feed,
            suppress,
            snapshot: Default::default(),
            apps: Vec::new(),
            recent: Default::default(),
            icons: IconWorker::new(),
            icon_images: HashMap::new(),
            logos: HashMap::new(),
            island: None,
            island_pid: 0,
            island_rect: None,
            island_status: String::new(),
            tail_layout: None,
            work,
            monitor: monitor.0 as isize,
            dpi: 96,
            apps_dirty: true,
            last_apps: now - Duration::from_secs(10),
            last_follow: now - Duration::from_secs(10),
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
        let suppression = if !self.notification_healthy {
            "抑制已禁用：通知监听未就绪"
        } else if !self.suppress.qualified(&self.config.notifications) {
            "抑制未获本机验证（系统/程序升级需重测）"
        } else if self.config.notifications.hide_native_toasts {
            "自动抑制已启用（兼容模式）"
        } else {
            "原生 toast 保持显示"
        };
        self.settings.status(&format!(
            "{}\r\n{}；{}\r\n{}",
            self.island_status,
            self.notification_status,
            suppression,
            if self.feedback_until > Instant::now() {
                &self.feedback
            } else {
                "配置和诊断日志位于用户应用数据目录；通知正文不落盘。"
            }
        ));
    }
    fn show_settings(&mut self) {
        self.settings.populate(
            &self.config,
            self.suppress.qualified(&self.config.notifications),
        );
        self.update_status();
        self.settings.show();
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
    fn apply(&mut self, config: Config) -> std::result::Result<(), String> {
        config.validate()?;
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
        }
        self.feed
            .pause(!config.notifications.enabled || self.locked);
        self.config = config;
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
        if self.locked {
            self.tail.hide();
            return Ok(());
        }
        if let Some(raw) = self.island {
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd(raw), Some(&mut pid));
                if pid != self.island_pid {
                    self.island = None;
                }
            }
        }
        let found = desktop::find_island(&self.config.island, self.island);
        self.settings.candidates(&found.candidates);
        self.island = found.selected;
        self.island_rect = found.rect;
        if let Some(raw) = self.island {
            unsafe {
                GetWindowThreadProcessId(hwnd(raw), Some(&mut self.island_pid));
            }
        }
        self.island_status = found.error.unwrap_or_else(|| {
            if self.island.is_none() {
                "未找到岛仔；热键/热区仍可使用".into()
            } else if self.island_rect.is_none() {
                "岛仔已隐藏，附属入口同步隐藏".into()
            } else {
                "已贴靠岛仔窗口".into()
            }
        });
        let previous_monitor = self.monitor;
        let anchor = self
            .island
            .map(hwnd)
            .or_else(|| self.panel_open.then_some(self.panel.window));
        let (work, monitor) = desktop::work_area(anchor);
        self.work = work;
        self.monitor = monitor.0 as isize;
        let dpi = self
            .island
            .map(|h| unsafe { GetDpiForWindow(hwnd(h)) })
            .unwrap_or_else(|| monitor_dpi(monitor))
            .max(96);
        if dpi != self.dpi {
            self.dpi = dpi;
            self.icons.invalidate();
            self.icon_images.clear();
        }
        if previous_monitor != self.monitor && self.panel_open {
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
        if let Some(tail) = self.tail_layout {
            let topmost = self.island.is_some_and(|h| unsafe {
                GetWindowLongPtrW(hwnd(h), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0
            });
            self.tail.place(tail.rect, dpi, topmost)?;
        } else {
            self.tail.hide();
            self.overflow.hide();
            self.popup = None;
            if self.panel_from_dot {
                self.close_panel();
            }
        }
        if self.panel_open {
            let r = self.panel_rect();
            self.panel.place(r, self.dpi, true)?;
        }
        if self.popup.is_some() {
            self.position_popup()?;
        }
        self.position_banners()?;
        self.last_follow = Instant::now();
        self.update_status();
        Ok(())
    }
    fn panel_rect(&self) -> Rect {
        let w = layout::px(372., self.dpi);
        let h = layout::px(492., self.dpi);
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
        self.backend.send(Command::Refresh {
            monitor: self.monitor,
            panel: true,
        });
        self.position_banners()
    }
    fn close_panel(&mut self) {
        self.panel_open = false;
        self.panel_from_dot = false;
        self.panel.hide();
        self.drag = None;
        self.backend.send(Command::Refresh {
            monitor: self.monitor,
            panel: false,
        });
    }
    fn refresh_apps(&mut self) -> Result<()> {
        let foreground = unsafe { GetForegroundWindow() }.0 as isize;
        self.apps = self
            .recent
            .update(desktop::enumerate_apps(self.island), foreground);
        self.icons.retain(&self.apps);
        self.icon_images
            .retain(|k, _| self.apps.iter().any(|a| &a.key == k));
        for app in &self.apps {
            self.icons.request(app, layout::px(32., self.dpi) as u32);
        }
        self.last_apps = Instant::now();
        self.apps_dirty = false;
        self.follow()?;
        self.tail.invalidate();
        self.overflow.invalidate();
        Ok(())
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
                .map(|a| a.windows.len())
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
        for (index, banner) in self.banners.iter_mut().enumerate() {
            if let Some(rect) = cards.get(index) {
                banner.place(*rect, self.dpi, true)?;
            } else {
                banner.hide();
            }
        }
        Ok(())
    }
    fn hot_corner(&mut self) -> Result<()> {
        if !self.config.hot_corner.enabled || self.locked {
            self.corner_since = None;
            return Ok(());
        }
        unsafe {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor)?;
            let monitor = if self.island.is_some() {
                HMONITOR(self.monitor as *mut _)
            } else {
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
            };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Ok(());
            }
            let hit = cursor.x >= info.rcMonitor.right - layout::px(5., self.dpi)
                && cursor.x < info.rcMonitor.right
                && cursor.y >= info.rcMonitor.top
                && cursor.y < info.rcMonitor.top + layout::px(5., self.dpi);
            if !hit {
                self.corner_since = None;
                self.corner_fired = false;
            } else if !self.corner_fired {
                let since = self.corner_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(self.config.hot_corner.dwell_ms) {
                    self.corner_fired = true;
                    if !self.panel_open {
                        if self.island.is_none() {
                            self.work = rect(info.rcWork);
                            self.monitor = monitor.0 as isize;
                        }
                        self.toggle_panel(false)?;
                    }
                }
            }
        }
        Ok(())
    }
    fn tick(&mut self) -> Result<()> {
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
        if !self.locked
            && (self.apps_dirty && self.last_apps.elapsed() > Duration::from_millis(80)
                || self.last_apps.elapsed() >= Duration::from_secs(2))
        {
            self.refresh_apps()?;
        } else if self.last_follow.elapsed() >= Duration::from_millis(250) {
            self.follow()?;
        }
        while let Ok(event) = self.backend.rx.try_recv() {
            match event {
                system::Event::Snapshot(s) => {
                    if self.snapshot != *s {
                        self.snapshot = *s;
                        self.panel.invalidate();
                    }
                }
                system::Event::Error(e) => self.feedback(&e),
            }
        }
        while let Ok((key, image)) = self.icons.rx.try_recv() {
            self.icon_images.insert(key, image);
            self.tail.invalidate();
            self.overflow.invalidate();
        }
        while let Ok(event) = self.feed.rx.try_recv() {
            if self.locked || !self.config.notifications.enabled {
                continue;
            }
            match event {
                notification::Event::State { healthy, message } => {
                    self.notification_healthy = healthy;
                    self.notification_status = message;
                    if !healthy {
                        self.suppress.restore_recent();
                        self.queue.reset();
                    }
                    self.update_status();
                }
                notification::Event::Access(text) => self.feedback(&text),
                notification::Event::Snapshot { notices, logos } => {
                    if let Some(probe) = &mut self.suppress.probe
                        && notices.iter().any(|n| n.title == probe.test_title)
                        && probe.started.elapsed() < Duration::from_secs(20)
                    {
                        probe.read = true;
                    }
                    let before = self.queue.pending.len();
                    self.queue.snapshot(notices);
                    if self.queue.pending.len() > before {
                        self.suppress.last_new = Some(Instant::now());
                    }
                    self.logos = logos;
                }
            }
        }
        let hovered = self
            .banners
            .iter()
            .position(|b| b.shown && mouse_inside(b.window));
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
            self.config.notifications.duration_seconds * 1000,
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
        let may_suppress = self.notification_healthy
            && !self.locked
            && self.banners.iter().any(|b| b.shown && b.canvas.is_some())
            && self.config.notifications.enabled
            && (self.config.notifications.hide_native_toasts
                && self.suppress.qualified(&self.config.notifications)
                || self
                    .suppress
                    .probe
                    .as_ref()
                    .is_some_and(|p| p.read && p.started.elapsed() < Duration::from_secs(20)));
        if may_suppress && !self.suppression_armed {
            match self.store.arm_suppression() {
                Ok(()) => self.suppression_armed = true,
                Err(e) => {
                    self.config.notifications.hide_native_toasts = false;
                    self.config.notifications.validated_environment = None;
                    self.suppress.probe = None;
                    self.suppress.restore_recent();
                    let _ = self.store.save(&self.config);
                    self.feedback(&format!("无法写入恢复标记，自动抑制已禁用：{e}"));
                }
            }
        }
        self.suppress.tick(
            &self.config.notifications,
            self.suppression_armed
                && self.notification_healthy
                && !self.locked
                && self.banners.iter().any(|b| b.shown && b.canvas.is_some()),
        );
        self.hot_corner()?;
        if self.popup.is_some() && self.opened_at.elapsed() > Duration::from_millis(300) {
            let foreground = unsafe { GetForegroundWindow() };
            if foreground != self.overflow.window && foreground != self.settings.hwnd {
                self.popup = None;
                self.overflow.hide();
            }
        }
        if self.panel_open
            && self.opened_at.elapsed() > Duration::from_millis(300)
            && self.drag.is_none()
        {
            let foreground = unsafe { GetForegroundWindow() };
            if foreground != self.panel.window
                && foreground != self.settings.hwnd
                && foreground != self.overflow.window
            {
                self.close_panel();
                self.position_banners()?;
            }
        }
        Ok(())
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
                    if let Err(e) = self.tick() {
                        self.feedback(&format!("更新失败：{e}"));
                    }
                    return true;
                }
                desktop::DIRTY_MESSAGE => {
                    let kind = message.wParam.0 as u32;
                    let raw = message.lParam.0;
                    if self.suppress.probe.is_some()
                        || self.config.notifications.hide_native_toasts
                            && self.suppress.qualified(&self.config.notifications)
                    {
                        self.suppress.candidate(hwnd(raw));
                    }
                    if kind == EVENT_SYSTEM_FOREGROUND
                        || [
                            EVENT_OBJECT_CREATE,
                            EVENT_OBJECT_DESTROY,
                            EVENT_OBJECT_SHOW,
                            EVENT_OBJECT_HIDE,
                            EVENT_OBJECT_NAMECHANGE,
                        ]
                        .contains(&kind)
                    {
                        self.apps_dirty = true;
                    }
                    if Some(raw) == self.island
                        && let Err(e) = self.follow()
                    {
                        self.feedback(&e.to_string());
                    }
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
                        self.feed.pause(true);
                        self.notification_healthy = false;
                        self.queue.reset();
                        self.close_panel();
                        self.tail.hide();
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
                        self.feed.pause(!self.config.notifications.enabled);
                        self.apps_dirty = true;
                    }
                    return true;
                }
                _ => {}
            }
        }
        if window == self.settings.hwnd {
            match id {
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
                        self.config.notifications.validated_environment = None;
                        let _ = self.store.save(&self.config);
                        if let Ok(device) = Device::new() {
                            for surface in [&mut self.tail, &mut self.panel, &mut self.overflow]
                                .into_iter()
                                .chain(self.banners.iter_mut())
                            {
                                surface.canvas = None;
                                surface.device = device.clone();
                                surface.invalidate();
                            }
                        }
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
                    let scale = self.surface(index).dpi as f32 / 96.;
                    let x = (message.lParam.0 as u16 as i16) as f32 / scale;
                    let y = ((message.lParam.0 >> 16) as u16 as i16) as f32 / scale;
                    let hit = self.surface(index).hit(x, y);
                    if id == WM_LBUTTONDOWN {
                        if let Some((action, _)) = &hit
                            && matches!(action, Action::Volume | Action::Brightness)
                        {
                            self.drag = Some(action.clone());
                            unsafe {
                                SetCapture(window);
                            }
                            self.dispatch(action.clone(), Some(x));
                            self.last_drag = Instant::now();
                        }
                    } else if id == WM_MOUSEMOVE
                        && self.drag.is_some()
                        && self.last_drag.elapsed() >= Duration::from_millis(60)
                    {
                        self.dispatch(self.drag.clone().unwrap(), Some(x));
                        self.last_drag = Instant::now();
                    } else if id == WM_LBUTTONUP {
                        if let Some(action) = self.drag.take() {
                            unsafe {
                                let _ = ReleaseCapture();
                            }
                            self.dispatch(action, Some(x));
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
                    self.last_follow = Instant::now() - Duration::from_secs(2);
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
            settings::OPEN_CONFIG => open_file(&self.store.path).map_err(|e| e.to_string()),
            settings::TEST => notification::test_toast().map_err(|e| e.to_string()),
            settings::PROBE => {
                if !self.notification_healthy || !self.config.notifications.enabled {
                    return Err("请先启用通知、保存配置并完成通知授权，等待状态显示监听正常".into());
                }
                let mut disabled = self.config.clone();
                disabled.notifications.hide_native_toasts = false;
                disabled.notifications.validated_environment = None;
                self.apply(disabled)?;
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
                    return Err("测试未满足：监听读到测试通知、自定义卡片出现、识别并隐藏原生横幅。此环境保持禁用".into());
                }
                let confirm = unsafe {
                    MessageBoxW(
                        Some(self.settings.hwnd),
                        w!(
                            "请确认：测试卡片正常、原生横幅被隐藏，开始菜单和通知中心正常。\n此为兼容机制，仍可能闪现或因更新失效；请按文档继续验证正常退出和强制结束。\n是否为当前系统保存测试资格？"
                        ),
                        w!("本机通知兼容验证"),
                        MB_YESNO | MB_ICONQUESTION,
                    )
                };
                if confirm == IDYES {
                    let mut config = self.config.clone();
                    config.notifications.validated_environment = self.suppress.fingerprint.clone();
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
                    if self.snapshot.media_available {
                        self.backend.send(Command::Media(command));
                    } else {
                        self.feedback("当前没有可控制的系统媒体会话");
                    }
                }
                Action::Volume => {
                    if self.snapshot.volume.is_some() {
                        let value = x
                            .map(|x| (x - 28.) / 312.)
                            .unwrap_or(self.snapshot.volume.unwrap())
                            .clamp(0., 1.);
                        if self.backend.send(Command::Volume(value)) {
                            self.snapshot.volume = Some(value);
                            self.panel.invalidate();
                        }
                    }
                }
                Action::Mute => {
                    self.backend.send(Command::Mute(!self.snapshot.muted));
                }
                Action::Brightness => {
                    if self.snapshot.brightness_monitor == self.monitor {
                        if let Some(old) = self.snapshot.brightness {
                            let value = x.map(|x| (x - 28.) / 312.).unwrap_or(old).clamp(0., 1.);
                            if self.backend.send(Command::Brightness(self.monitor, value)) {
                                self.snapshot.brightness = Some(value);
                                self.panel.invalidate();
                            }
                        } else {
                            self.feedback("当前显示器不支持硬件亮度或 DDC/CI 已关闭");
                        }
                    }
                }
                Action::App(key) => {
                    let target = self
                        .apps
                        .iter()
                        .find(|a| a.key == key)
                        .and_then(|a| a.windows.first())
                        .cloned();
                    if let Some(window) = target {
                        self.switch(&window);
                    } else {
                        self.feedback("目标窗口已关闭");
                    }
                }
                Action::Window(window) => self.switch(&window),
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
                        if let Some(window) = self
                            .apps
                            .iter()
                            .find(|a| a.aumid.eq_ignore_ascii_case(&notice.app_id))
                            .and_then(|a| a.windows.first())
                            .cloned()
                        {
                            self.switch(&window);
                        } else {
                            open_uri(&format!("shell:AppsFolder\\{}", notice.app_id))?;
                        }
                        self.queue.dismiss(index);
                        self.position_banners()?;
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.feedback(&e.to_string());
        }
    }
    fn switch(&mut self, window: &AppWindow) {
        self.overflow.hide();
        self.popup = None;
        self.close_panel();
        if !desktop::activate(window) {
            self.feedback(
                "Windows 阻止了前台切换，或目标已关闭。请通过系统界面切换；程序不会强抢焦点。",
            );
            // 展示可阅读提示，但不激活设置窗口，不再尝试抢占前台。
            unsafe {
                let _ = ShowWindow(self.settings.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        self.apps_dirty = true;
    }
    fn key(&mut self, index: usize, key: u32) {
        if key == VK_ESCAPE.0 as u32 {
            if index == 1 {
                self.close_panel();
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
                self.dispatch(hit.action, Some(28. + next * 312.));
            }
        }
    }
    fn surface(&self, index: usize) -> &Surface {
        match index {
            0 => &self.tail,
            1 => &self.panel,
            2 => &self.overflow,
            _ => &self.banners[index - 3],
        }
    }
    fn surface_mut(&mut self, index: usize) -> &mut Surface {
        match index {
            0 => &mut self.tail,
            1 => &mut self.panel,
            2 => &mut self.overflow,
            _ => &mut self.banners[index - 3],
        }
    }
    fn paint(&mut self, index: usize) -> Result<()> {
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
        self.surface_mut(index).hits.clear();
        match index {
            0 => self.draw_tail(),
            1 => self.draw_panel(),
            2 => self.draw_overflow(),
            _ => self.draw_notice(index - 3),
        }
        let s = self.surface(index);
        let c = s.canvas.as_ref().unwrap();
        if unsafe { GetForegroundWindow() } == s.window
            && let Some(hit) = s.hits.get(s.focus.min(s.hits.len().saturating_sub(1)))
        {
            c.outline(hit.rect, 8., [0.5, 0.8, 1., 0.9]);
        }
        c.finish()?;
        if index >= 3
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
        Ok(())
    }
    fn draw_tail(&mut self) {
        let s = &mut self.tail;
        let c = s.canvas.as_ref().unwrap();
        c.begin();
        c.round(bounds(0., 5., 30., 30.), 15., [0., 0., 0., 1.]);
        c.outline(bounds(1., 6., 28., 28.), 14., [0.45, 0.72, 1., 0.9]);
        c.round(bounds(7., 14., 16., 1.8), 0.9, WHITE);
        c.round(bounds(7., 24., 16., 1.8), 0.9, WHITE);
        c.round(bounds(16., 11., 6., 7.), 3., WHITE);
        c.round(bounds(10., 21., 6., 7.), 3., WHITE);
        if let Some(layout) = self.tail_layout {
            let width = s.rect.w as f32 * 96. / s.dpi as f32;
            if layout.visible + layout.overflow > 0 {
                c.round(bounds(36., 0., width - 36., 40.), 20., [0., 0., 0., 1.]);
            }
            for (i, app) in self.apps.iter().take(layout.visible).enumerate() {
                let x = 42. + i as f32 * 36.;
                if let Some(bitmap) = self.icon_images.get(&app.key).filter(|b| b.width > 0) {
                    c.image(bitmap, bounds(x, 5., 30., 30.));
                } else {
                    c.round(bounds(x, 5., 30., 30.), 8., BLUE);
                    c.text(
                        &app.name.chars().take(1).collect::<String>(),
                        bounds(x + 5., 8., 25., 25.),
                        16.,
                        true,
                        WHITE,
                    );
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
        let s = &mut self.panel;
        let c = s.canvas.as_ref().unwrap();
        let v = &self.snapshot;
        c.begin();
        c.round(
            bounds(0., 0., 372., 492.),
            26.,
            [0.11, 0.18, 0.38, if s.glass { 0.66 } else { 1. }],
        );
        c.outline(bounds(0.5, 0.5, 371., 491.), 26., [0.8, 0.87, 1., 0.5]);
        c.tile(14., 14., 168., 114.);
        c.tile(192., 14., 166., 114.);
        for (y, icon, title, on, detail) in [
            (28., "⌁", "Wi-Fi", v.wifi, v.wifi_detail.as_str()),
            (80., "ᛒ", "蓝牙", v.bluetooth, v.bluetooth_detail.as_str()),
        ] {
            c.round(
                bounds(27., y, 30., 30.),
                15.,
                if on == Some(true) {
                    BLUE
                } else {
                    [0.5, 0.55, 0.65, 0.5]
                },
            );
            c.text(icon, bounds(35., y + 3., 22., 24.), 18., true, WHITE);
            c.text(title, bounds(67., y - 1., 105., 20.), 14., true, WHITE);
            c.text(detail, bounds(67., y + 20., 105., 27.), 10., false, MUTED);
        }
        if let Some(art) = &v.media_art {
            c.image(art, bounds(205., 26., 40., 40.));
        } else {
            c.round(bounds(205., 26., 40., 40.), 10., [0.8, 0.25, 0.75, 1.]);
            c.text("♪", bounds(217., 30., 28., 32.), 24., true, WHITE);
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
            bounds(254., 26., 92., 25.),
            13.,
            true,
            WHITE,
        );
        c.text(
            &v.media_source,
            bounds(254., 50., 92., 18.),
            10.,
            false,
            MUTED,
        );
        c.round(bounds(205., 75., 140., 4.), 2., [1., 1., 1., 0.2]);
        if v.media_duration > 0. {
            c.round(
                bounds(
                    205.,
                    75.,
                    140. * (v.media_position / v.media_duration).clamp(0., 1.),
                    4.,
                ),
                2.,
                WHITE,
            );
        }
        for (x, text) in [
            (211., "⏮"),
            (259., if v.media_playing { "⏸" } else { "▶" }),
            (309., "⏭"),
        ] {
            c.text(text, bounds(x, 90., 32., 27.), 19., false, WHITE);
        }
        c.tile(14., 138., 168., 52.);
        c.tile(192., 138., 166., 52.);
        c.text("⚡", bounds(28., 150., 32., 28.), 20., false, WHITE);
        c.text(
            match v.energy_saver {
                Some(true) => "省电 · 已开启",
                Some(false) => "省电 · 未开启",
                None => "省电 · 状态未知",
            },
            bounds(66., 150., 110., 24.),
            13.,
            true,
            WHITE,
        );
        c.text("✂", bounds(207., 150., 32., 28.), 20., false, WHITE);
        c.text("截图", bounds(245., 150., 90., 24.), 14., true, WHITE);
        c.slider(
            200.,
            "亮度",
            if v.brightness_monitor == self.monitor {
                v.brightness
            } else {
                None
            },
            [0.55, 0.8, 1., 1.],
        );
        c.slider(
            280.,
            &format!(
                "{} · {}",
                if v.muted { "已静音" } else { "音量" },
                if v.audio_device.is_empty() {
                    "默认输出设备"
                } else {
                    &v.audio_device
                }
            ),
            v.volume,
            [0.45, 0.9, 0.7, 1.],
        );
        c.tile(14., 360., 168., 70.);
        c.tile(192., 360., 166., 70.);
        c.round(bounds(27., 384., 28., 14.), 3., [1., 1., 1., 0.8]);
        if let Some(percent) = v.battery_percent {
            c.round(
                bounds(29., 386., 24. * percent as f32 / 100., 10.),
                2.,
                [0.2, 0.8, 0.5, 1.],
            );
        }
        c.text(&v.battery, bounds(65., 375., 108., 23.), 12., true, WHITE);
        c.text(
            &v.battery_detail,
            bounds(65., 399., 108., 25.),
            10.,
            false,
            MUTED,
        );
        c.text("⇅", bounds(205., 380., 28., 30.), 22., false, WHITE);
        c.text(&v.network, bounds(232., 374., 120., 22.), 12., true, WHITE);
        c.text(
            &format!("↓ {}  ↑ {}", rate(v.download), rate(v.upload)),
            bounds(232., 399., 120., 24.),
            10.,
            false,
            MUTED,
        );
        c.text("设置…", bounds(21., 444., 140., 24.), 12., false, MUTED);
        c.text(
            "系统设置 ›",
            bounds(278., 444., 80., 24.),
            12.,
            false,
            MUTED,
        );
        if self.feedback_until > Instant::now() {
            c.text(
                &self.feedback,
                bounds(20., 468., 332., 20.),
                10.,
                false,
                MUTED,
            );
        }
        for (r, action, label) in [
            (bounds(14., 14., 168., 56.), Action::Wifi, "Wi-Fi 开关"),
            (bounds(14., 70., 168., 58.), Action::Bluetooth, "蓝牙开关"),
            (bounds(202., 84., 44., 38.), Action::Media(0), "上一首"),
            (bounds(250., 84., 44., 38.), Action::Media(1), "播放或暂停"),
            (bounds(300., 84., 44., 38.), Action::Media(2), "下一首"),
            (
                bounds(14., 138., 168., 52.),
                Action::Uri("ms-settings:batterysaver"),
                "系统省电设置",
            ),
            (
                bounds(192., 138., 166., 52.),
                Action::Uri("ms-screenclip:"),
                "系统截图",
            ),
            (
                bounds(20., 230., 326., 34.),
                Action::Brightness,
                "亮度；左右方向键调整",
            ),
            (
                bounds(20., 310., 326., 34.),
                Action::Volume,
                "音量；左右方向键调整",
            ),
            (bounds(14., 280., 140., 28.), Action::Mute, "静音开关"),
            (
                bounds(14., 360., 168., 70.),
                Action::Uri("ms-settings:batterysaver"),
                "电池设置",
            ),
            (
                bounds(192., 360., 166., 70.),
                Action::Uri("ms-settings:network-status"),
                "网络设置",
            ),
            (
                bounds(14., 438., 150., 28.),
                Action::Settings,
                "控制中心设置",
            ),
            (
                bounds(270., 438., 88., 28.),
                Action::Uri("ms-settings:"),
                "Windows 设置",
            ),
        ] {
            s.add(r, action, label);
        }
    }
    fn draw_overflow(&mut self) {
        let s = &mut self.overflow;
        let c = s.canvas.as_ref().unwrap();
        c.begin();
        let height = s.rect.h as f32 * 96. / s.dpi as f32;
        c.round(
            bounds(0., 0., 320., height),
            20.,
            [0.08, 0.13, 0.27, if s.glass { 0.8 } else { 1. }],
        );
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
                        format!("{} 个窗口", app.windows.len()),
                        Action::App(app.key.clone()),
                        self.icon_images.get(&app.key),
                    ));
                }
            }
            Some(Popup::Windows(key)) => {
                if let Some(app) = self.apps.iter().find(|a| &a.key == key) {
                    for window in app.windows.iter().skip(self.popup_scroll).take(9) {
                        entries.push((
                            window.title.clone(),
                            if window.minimized {
                                "已最小化"
                            } else {
                                "切换窗口"
                            }
                            .into(),
                            Action::Window(window.clone()),
                            self.icon_images.get(key),
                        ));
                    }
                }
            }
            None => {}
        }
        for (i, (name, detail, _, image)) in entries.iter().enumerate() {
            let y = 8. + i as f32 * 48.;
            if let Some(image) = image {
                c.image(image, bounds(14., y + 7., 30., 30.));
            }
            c.text(name, bounds(56., y + 3., 250., 23.), 13., true, WHITE);
            c.text(detail, bounds(56., y + 26., 250., 20.), 10., false, MUTED);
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
        c.round(
            bounds(0., 0., 334., 100.),
            20.,
            [0.14, 0.25, 0.52, if s.glass { 0.7 } else { 1. }],
        );
        c.outline(bounds(0.5, 0.5, 333., 99.), 20., [0.8, 0.87, 1., 0.6]);
        c.round(bounds(12., 25., 40., 40.), 11., BLUE);
        if let Some(image) = self.logos.get(&n.app_id) {
            c.image(image, bounds(12., 25., 40., 40.));
        } else {
            c.text(
                &n.app_name.chars().take(1).collect::<String>(),
                bounds(24., 30., 28., 30.),
                20.,
                true,
                WHITE,
            );
        }
        c.text(&n.app_name, bounds(63., 11., 200., 20.), 11., true, MUTED);
        c.text("刚刚", bounds(276., 11., 34., 18.), 10., false, MUTED);
        c.text(&n.title, bounds(63., 32., 246., 23.), 13., true, WHITE);
        c.text(&n.body, bounds(63., 58., 246., 34.), 11., false, MUTED);
        c.text("×", bounds(312., 7., 20., 24.), 16., false, MUTED);
        s.add(
            bounds(0., 0., 310., 100.),
            Action::OpenNotice(index),
            &format!("{}：{}", n.app_name, n.title),
        );
        s.add(
            bounds(308., 3., 25., 28.),
            Action::CloseNotice(index),
            "关闭此卡片，保留系统通知",
        );
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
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
fn mouse_inside(window: HWND) -> bool {
    unsafe {
        let mut p = POINT::default();
        let mut r = RECT::default();
        GetCursorPos(&mut p).is_ok()
            && GetWindowRect(window, &mut r).is_ok()
            && p.x >= r.left
            && p.x < r.right
            && p.y >= r.top
            && p.y < r.bottom
    }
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
