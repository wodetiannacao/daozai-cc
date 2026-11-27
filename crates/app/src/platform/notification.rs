use super::{
    desktop,
    icons::{Bitmap, stream_image},
    util::*,
};
use daozai_cc_core::{config::Notifications, notifications::Notice};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    ApplicationModel::Package,
    Data::Xml::Dom::XmlDocument,
    Foundation::{Size, TypedEventHandler},
    UI::Notifications::{Management::*, *},
    Win32::{
        Foundation::*,
        Globalization::*,
        Graphics::Gdi::*,
        System::{Registry::*, SystemInformation::*, WinRT::*},
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

pub const TEST_TITLE: &str = "岛仔通知兼容测试";
pub enum Event {
    State {
        healthy: bool,
        message: String,
    },
    Snapshot {
        notices: Vec<Notice>,
        logos: HashMap<String, Bitmap>,
    },
    Access(String),
}
pub struct Feed {
    pub rx: Receiver<Event>,
    pub events: SyncSender<Event>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
}
impl Feed {
    pub fn start() -> Self {
        let (events, rx) = mpsc::sync_channel(8);
        let stop = Arc::new(AtomicBool::new(false));
        let tx = events.clone();
        let stopping = stop.clone();
        let paused = Arc::new(AtomicBool::new(false));
        let pausing = paused.clone();
        thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                let _ = tx.try_send(Event::State {
                    healthy: false,
                    message: "通知线程初始化失败".into(),
                });
                return;
            }
            let listener = match UserNotificationListener::Current() {
                Ok(l) => l,
                Err(e) => {
                    let _ = tx.try_send(Event::State {
                        healthy: false,
                        message: format!("通知监听不可用，请通过 MSIX 安装并授权：{e}"),
                    });
                    unsafe {
                        RoUninitialize();
                    }
                    return;
                }
            };
            let dirty = Arc::new(AtomicBool::new(true));
            let event_dirty = dirty.clone();
            let token = listener
                .NotificationChanged(&TypedEventHandler::new(move |_, _| {
                    event_dirty.store(true, Ordering::Relaxed);
                    Ok(())
                }))
                .ok();
            let mut last = Instant::now() - Duration::from_secs(5);
            let mut previous = String::new();
            let mut logo_cache = HashMap::new();
            while !stopping.load(Ordering::Relaxed) {
                if pausing.load(Ordering::Relaxed) {
                    previous.clear();
                    dirty.store(true, Ordering::Relaxed);
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                if dirty.swap(false, Ordering::Relaxed) || last.elapsed() >= Duration::from_secs(1)
                {
                    last = Instant::now();
                    match read(&listener, &mut logo_cache) {
                        Ok(notices) => {
                            if previous != "已授权，通知监听正常" {
                                previous = "已授权，通知监听正常".into();
                                let _ = tx.try_send(Event::State {
                                    healthy: true,
                                    message: previous.clone(),
                                });
                            }
                            let _ = tx.try_send(Event::Snapshot {
                                notices,
                                logos: logo_cache.clone(),
                            });
                        }
                        Err(e) => {
                            let message = format!("通知未授权或读取失败：{e}");
                            if previous != message {
                                previous = message.clone();
                                let _ = tx.try_send(Event::State {
                                    healthy: false,
                                    message,
                                });
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_millis(100));
            }
            if let Some(token) = token {
                let _ = listener.RemoveNotificationChanged(token);
            }
            drop(listener);
            unsafe {
                RoUninitialize();
            }
        });
        Self {
            rx,
            events,
            stop,
            paused,
        }
    }
    /// 必须从当前前台 UI/STA 调用；完成回调只传普通字符串，不阻塞消息循环。
    pub fn request_access(&self) -> Result<()> {
        Package::Current()?;
        let tx = self.events.clone();
        UserNotificationListener::Current()?
            .RequestAccessAsync()?
            .when(move |result| {
                let text = match result {
                    Ok(status) if status == UserNotificationListenerAccessStatus::Allowed => {
                        "通知读取已授权".into()
                    }
                    Ok(_) => "通知读取未获授权，可在 Windows 隐私设置中更改".into(),
                    Err(e) => format!("通知授权失败：{e}"),
                };
                let _ = tx.try_send(Event::Access(text));
            })
    }
    pub fn pause(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }
}
impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn read(
    listener: &UserNotificationListener,
    logos: &mut HashMap<String, Bitmap>,
) -> Result<Vec<Notice>> {
    if listener.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Err(Error::new(E_ACCESSDENIED, "请在设置中点击“通知授权”"));
    }
    let list = listener
        .GetNotificationsAsync(NotificationKinds::Toast)?
        .join()?;
    let mut result = Vec::new();
    for notification in list {
        // 单条不完整或已被系统移除的通知不能拖垮整个监听服务。
        if let Ok(notice) = read_notice(notification, logos) {
            result.push(notice);
        }
    }
    result.sort_by_key(|n| std::cmp::Reverse(n.created));
    result.truncate(256);
    Ok(result)
}

fn read_notice(
    notification: UserNotification,
    logos: &mut HashMap<String, Bitmap>,
) -> Result<Notice> {
    let info = notification.AppInfo()?;
    let id = info.AppUserModelId()?.to_string();
    let display = info.DisplayInfo()?;
    let visual = notification.Notification()?.Visual()?;
    let binding = visual
        .GetBinding(&KnownNotificationBindings::ToastGeneric()?)
        .or_else(|_| visual.Bindings()?.GetAt(0))?;
    let texts: Vec<_> = binding
        .GetTextElements()?
        .into_iter()
        .filter_map(|t| t.Text().ok())
        .map(|t| t.to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if texts.is_empty() {
        return Err(Error::new(E_FAIL, "此通知没有可显示文本"));
    }
    if !logos.contains_key(&id)
        && logos.len() < 128
        && let Ok(bitmap) = display
            .GetLogo(Size {
                Width: 48.,
                Height: 48.,
            })
            .and_then(stream_image)
    {
        logos.insert(id.clone(), bitmap);
    }
    Ok(Notice {
        id: notification.Id()?,
        app_id: id,
        app_name: display.DisplayName()?.to_string(),
        created: notification.CreationTime()?.UniversalTime,
        title: texts[0].chars().take(200).collect(),
        body: texts
            .iter()
            .skip(1)
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ")
            .chars()
            .take(1000)
            .collect(),
    })
}

pub fn test_toast() -> Result<()> {
    send_test_toast(TEST_TITLE)
}
fn send_test_toast(title: &str) -> Result<()> {
    let family = Package::Current()?.Id()?.FamilyName()?;
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(format!("<toast duration=\"short\"><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>请观察：自定义卡片出现，原生横幅被隐藏，系统开始菜单和通知中心保持正常。</text></binding></visual></toast>")))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(format!("{family}!App")))?
        .Show(&toast)
}

/// 资格绑定当前 OS build+UBR+UI 语言+程序版本；升级系统或程序后必须重新验证。
pub fn environment() -> Option<String> {
    unsafe {
        let mut build = [0u16; 64];
        let mut bytes = std::mem::size_of_val(&build) as u32;
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(build.as_mut_ptr() as _),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
        let mut ubr = 0u32;
        let mut bytes = 4;
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("UBR"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut ubr as *mut _ as _),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
        let build = String::from_utf16_lossy(
            &build[..build.iter().position(|c| *c == 0).unwrap_or(build.len())],
        );
        if build.parse::<u32>().ok()? < 22000 {
            return None;
        }
        let language = GetUserDefaultUILanguage();
        if ![0x0804, 0x0409].contains(&language) {
            return None;
        }
        Some(format!(
            "{build}.{ubr}:{language:04x}:{}:toast-v1",
            env!("CARGO_PKG_VERSION")
        ))
    }
}

pub struct Probe {
    pub started: Instant,
    pub test_title: String,
    pub read: bool,
    pub custom_shown: bool,
    pub hidden: usize,
}
pub struct Suppressor {
    pub fingerprint: Option<String>,
    pub probe: Option<Probe>,
    pending: HashMap<isize, Instant>,
    hidden: HashMap<isize, (u32, Instant)>,
    pub last_new: Option<Instant>,
}
impl Suppressor {
    pub fn new() -> Self {
        Self {
            fingerprint: environment(),
            probe: None,
            pending: HashMap::new(),
            hidden: HashMap::new(),
            last_new: None,
        }
    }
    pub fn qualified(&self, config: &Notifications) -> bool {
        self.fingerprint.is_some() && config.validated_environment == self.fingerprint
    }
    pub fn start_probe(&mut self) -> Result<()> {
        if self.fingerprint.is_none() {
            return Err(Error::new(
                E_FAIL,
                "此系统版本或界面语言不在兼容识别范围（仅 Windows 11 简体中文/英语）",
            ));
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let title = format!("{TEST_TITLE} #{nonce}");
        self.probe = Some(Probe {
            started: Instant::now(),
            test_title: title.clone(),
            read: false,
            custom_shown: false,
            hidden: 0,
        });
        if let Err(e) = send_test_toast(&title) {
            self.probe = None;
            return Err(e);
        }
        Ok(())
    }
    pub fn candidate(&mut self, window: HWND) {
        if self.pending.len() < 32 && is_toast(window) {
            self.pending.insert(window.0 as isize, Instant::now());
        }
    }
    pub fn tick(&mut self, config: &Notifications, healthy: bool) -> usize {
        let probing = self
            .probe
            .as_ref()
            .is_some_and(|p| p.started.elapsed() < Duration::from_secs(20) && p.read);
        let active = healthy
            && config.enabled
            && (probing || config.hide_native_toasts && self.qualified(config));
        let new = self
            .last_new
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
        self.pending
            .retain(|_, at| at.elapsed() < Duration::from_secs(2));
        self.hidden
            .retain(|_, (_, at)| at.elapsed() < Duration::from_secs(8));
        if !active || !new {
            return 0;
        }
        let mut count = 0;
        self.pending.retain(|window, _| {
            let handle = hwnd(*window);
            if !is_toast(handle) {
                return false;
            }
            unsafe {
                if !IsWindowVisible(handle).as_bool() {
                    if self.hidden.contains_key(window) {
                        count += 1;
                        return false;
                    }
                    return true;
                }
                let mut pid = 0;
                GetWindowThreadProcessId(handle, Some(&mut pid));
                if ShowWindowAsync(handle, SW_HIDE).as_bool() {
                    // ShowWindowAsync 返回仅表示请求已排队；下次 tick 验证真正隐藏后再计为通过。
                    self.hidden.entry(*window).or_insert((pid, Instant::now()));
                    return true;
                }
            }
            true
        });
        if let Some(probe) = &mut self.probe {
            probe.hidden += count;
        }
        count
    }
    pub fn restore_recent(&mut self) {
        for (window, (pid, at)) in self.hidden.drain() {
            unsafe {
                let handle = hwnd(window);
                let mut actual = 0;
                GetWindowThreadProcessId(handle, Some(&mut actual));
                // 只恢复最近仍有效的横幅，避免重放已过期或已被复用的 Shell 窗口。
                if at.elapsed() < Duration::from_secs(2) && actual == pid && is_toast(handle) {
                    let _ = ShowWindowAsync(handle, SW_SHOWNOACTIVATE);
                }
            }
        }
        self.pending.clear();
    }
}
impl Drop for Suppressor {
    fn drop(&mut self) {
        self.restore_recent();
    }
}

fn is_toast(window: HWND) -> bool {
    let cls = class(window);
    if !["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"].contains(&cls.as_str()) {
        return false;
    }
    // 绝不按 Notification 模糊匹配，不使用位置/尺寸作为识别的唯一条件。
    if !["新通知", "New notification"].contains(&title(window).as_str()) {
        return false;
    }
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let Some(path) = process_path(pid).map(|p| p.to_ascii_lowercase()) else {
            return false;
        };
        let mut buffer = [0u16; 32768];
        let len = GetWindowsDirectoryW(Some(&mut buffer));
        if len == 0 || len as usize >= buffer.len() {
            return false;
        }
        let root = String::from_utf16_lossy(&buffer[..len as usize]).to_ascii_lowercase();
        let trusted = (path.starts_with(&format!("{root}\\systemapps\\"))
            || path.starts_with(&format!("{root}\\system32\\")))
            && ["\\shellexperiencehost.exe", "\\shellhost.exe"]
                .iter()
                .any(|name| path.ends_with(name));
        if !trusted {
            return false;
        }
        let Some(r) = desktop::window_rect(window) else {
            return false;
        };
        let (work, monitor) = desktop::work_area(Some(window));
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(window).max(96) as f32 / 96.;
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut mi).as_bool() {
            return false;
        }
        let width = r.w as f32 / dpi;
        let height = r.h as f32 / dpi;
        (220. ..=640.).contains(&width)
            && (52. ..=420.).contains(&height)
            && r.x >= work.x + work.w / 2
            && r.y >= work.y + work.h / 2
    }
}

// 编号：1：新增
// 主要修改内容：实现 UserNotificationListener、前台异步授权、测试 toast、系统指纹资格及保守横幅抑制。
// 修改目的：默认不修改 Shell；只在监听健康、显式开关及本机验证通过后尝试隐藏，失败自动降级。
