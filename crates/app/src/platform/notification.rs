use super::{
    desktop,
    icons::{Bitmap, stream_image},
    util::*,
    wake::{Sender, Wake},
};
use daozai_cc_core::{cache::Cache, config::Notifications, notifications::Notice, runtime::Signal};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::Receiver,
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
        epoch: u64,
        healthy: bool,
        message: String,
    },
    Snapshot {
        reset: bool,
        epoch: u64,
        notices: Vec<Notice>,
        logos: HashMap<String, Bitmap>,
    },
    Access(String),
}
pub struct Feed {
    pub rx: Receiver<Event>,
    pub events: Sender<Event>,
    signal: Arc<Signal>,
    generation: Arc<AtomicU64>,
    paused: Arc<AtomicBool>,
    wanted_logos: Arc<Mutex<Vec<String>>>,
    watcher: Option<Arc<super::notification_db::Watcher>>,
}
impl Feed {
    pub fn start(wake: Wake, initially_paused: bool) -> Self {
        let (events, rx) = Sender::channel(4, wake);
        let signal = Arc::new(Signal::default());
        let tx = events.clone();
        let changed = signal.clone();
        let paused = Arc::new(AtomicBool::new(initially_paused));
        let pausing = paused.clone();
        let generation = Arc::new(AtomicU64::new(0));
        let worker_generation = generation.clone();
        let wanted_logos = Arc::new(Mutex::new(Vec::new()));
        let worker_wanted = wanted_logos.clone();
        let watcher = super::notification_db::Watcher::start(signal.clone())
            .ok()
            .map(Arc::new);
        let worker_watcher = watcher.clone();
        thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                let _ = tx.send(Event::State {
                    epoch: worker_generation.load(Ordering::Acquire),
                    healthy: false,
                    message: "通知线程初始化失败".into(),
                });
                return;
            }
            // 无身份通常在此或 GetAccessStatus 失败；不能因此结束后台线程。
            let listener = UserNotificationListener::Current().ok();
            let event_signal = changed.clone();
            let event_paused = pausing.clone();
            let token = listener.as_ref().and_then(|listener| {
                listener
                    .NotificationChanged(&TypedEventHandler::new(move |_, _| {
                        if !event_paused.load(Ordering::Acquire) {
                            event_signal.notify();
                        }
                        Ok(())
                    }))
                    .ok()
            });
            let mut database = super::notification_db::Reader::default();
            let mut fallback = Duration::from_secs(30);
            let mut previous_source = "";
            let mut last_attempt = Instant::now() - Duration::from_secs(2);
            let mut previous = String::new();
            let mut last_snapshot = None;
            let mut logo_cache = Cache::new(32, 512 * 1024);
            let mut previous_wanted = Vec::new();
            let mut epoch = worker_generation.load(Ordering::Acquire);
            let mut first = true;
            loop {
                if !first
                    && !changed.wait(if pausing.load(Ordering::Acquire) {
                        None
                    } else {
                        Some(fallback)
                    })
                {
                    break;
                }
                first = false;
                let current = worker_generation.load(Ordering::Acquire);
                if current != epoch {
                    epoch = current;
                    previous.clear();
                    last_snapshot = None;
                }
                if pausing.load(Ordering::Acquire) {
                    previous.clear();
                    last_snapshot = None;
                    logo_cache.clear();
                    database.clear();
                    if let Some(watcher) = &worker_watcher {
                        watcher.enable(false);
                    }
                    continue;
                }
                let wanted = worker_wanted
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let wanted_changed = wanted != previous_wanted;
                previous_wanted.clone_from(&wanted);
                let mut logos_changed = false;
                // 所有来源的真实事件合并成至多一秒一次查询；等待可被暂停/停止打断。
                let mut stopping = false;
                while last_attempt.elapsed() < Duration::from_secs(1)
                    && !pausing.load(Ordering::Acquire)
                {
                    if !changed.wait(Some(
                        Duration::from_secs(1).saturating_sub(last_attempt.elapsed()),
                    )) {
                        stopping = true;
                        break;
                    }
                }
                if stopping {
                    break;
                }
                if pausing.load(Ordering::Acquire) {
                    database.clear();
                    logo_cache.clear();
                    last_snapshot = None;
                    previous.clear();
                    if let Some(watcher) = &worker_watcher {
                        watcher.enable(false);
                    }
                    continue;
                }
                last_attempt = Instant::now();
                let winrt = listener.as_ref().filter(|listener| {
                    listener.GetAccessStatus().ok()
                        == Some(UserNotificationListenerAccessStatus::Allowed)
                });
                let fresh_winrt = winrt.map(|listener| {
                    read(
                        listener,
                        &mut logo_cache,
                        &wanted,
                        &mut logos_changed,
                        last_snapshot.as_deref(),
                    )
                });
                let (source, fresh) = match fresh_winrt {
                    Some(Ok(notices)) => {
                        database.clear();
                        if let Some(watcher) = &worker_watcher {
                            watcher.enable(false);
                        }
                        fallback = Duration::from_secs(if token.is_some() { 30 } else { 5 });
                        ("WinRT", Ok(notices))
                    }
                    _ => {
                        if let Some(watcher) = &worker_watcher {
                            watcher.enable(true);
                        }
                        fallback = Duration::from_secs(
                            if worker_watcher.as_ref().is_some_and(|w| w.healthy()) {
                                30
                            } else {
                                5
                            },
                        );
                        (
                            "通知库快照",
                            database.read(
                                &mut logo_cache,
                                &wanted,
                                &mut logos_changed,
                                last_snapshot.as_deref(),
                            ),
                        )
                    }
                };
                let reset = source != previous_source;
                if reset {
                    last_snapshot = None;
                }
                if epoch != worker_generation.load(Ordering::Acquire)
                    || pausing.load(Ordering::Acquire)
                {
                    if let Some(watcher) = &worker_watcher {
                        watcher.enable(false);
                    }
                    database.clear();
                    logo_cache.clear();
                    last_snapshot = None;
                    previous.clear();
                    continue;
                }
                match fresh {
                    Ok(notices) => {
                        let state = format!("通知读取正常：{source}");
                        if previous != state {
                            previous = state;
                            if tx
                                .send(Event::State {
                                    epoch,
                                    healthy: true,
                                    message: previous.clone(),
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                        if wanted_changed
                            || logos_changed
                            || last_snapshot.as_ref() != Some(&notices)
                        {
                            previous_source = source;
                            last_snapshot = Some(notices.clone());
                            let logos = logo_cache
                                .entries()
                                .map(|(key, image)| (key.clone(), image.clone()))
                                .collect();
                            if tx
                                .send(Event::Snapshot {
                                    reset,
                                    epoch,
                                    notices,
                                    logos,
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        last_snapshot = None;
                        let message =
                            format!("WinRT 不可用且通知库兜底失败（其它功能继续工作）：{error}");
                        if previous != message {
                            previous = message.clone();
                            if tx
                                .send(Event::State {
                                    epoch,
                                    healthy: false,
                                    message,
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
            if let (Some(listener), Some(token)) = (&listener, token) {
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
            signal,
            generation,
            paused,
            wanted_logos,
            watcher,
        }
    }
    /// 必须从当前前台 UI/STA 调用；完成回调只传普通字符串，不阻塞消息循环。
    pub fn request_access(&self) -> Result<()> {
        if Package::Current().is_err() {
            let _ = self.events.try_send(Event::Access(
                "当前为普通 EXE；通知自动使用只读通知库快照，无需 MSIX 授权".into(),
            ));
            self.signal.notify();
            return Ok(());
        }
        let tx = self.events.clone();
        let signal = self.signal.clone();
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
                signal.notify();
            })
    }
    pub fn request_logos(&self, mut ids: Vec<String>) {
        ids.truncate(5);
        ids.sort();
        ids.dedup();
        let mut wanted = self.wanted_logos.lock().unwrap_or_else(|e| e.into_inner());
        if *wanted != ids {
            let fetch = !ids.is_empty();
            *wanted = ids;
            if fetch {
                self.signal.notify();
            }
        }
    }
    pub fn epoch(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub fn pause(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::AcqRel) == paused {
            return;
        }
        if paused {
            if let Some(watcher) = &self.watcher {
                watcher.enable(false);
            }
            self.wanted_logos
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.signal.notify();
    }
}
impl Drop for Feed {
    fn drop(&mut self) {
        self.signal.stop();
    }
}

fn read(
    listener: &UserNotificationListener,
    logos: &mut Cache<String, Bitmap>,
    wanted: &[String],
    changed: &mut bool,
    previous: Option<&[Notice]>,
) -> Result<Vec<Notice>> {
    if listener.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Err(Error::new(E_ACCESSDENIED, "请在设置中点击“通知授权”"));
    }
    let list = listener
        .GetNotificationsAsync(NotificationKinds::Toast)?
        .join()?;
    let mut result = Vec::new();
    // 系统快照顺序未约定；有界最小堆挑出最新 256 条，不能只看前 N 条而遗漏新消息。
    // OS 返回的 IVectorView 由 Windows 管理，本地不复制完整历史或预读全部正文/图标。
    let mut selected = std::collections::BinaryHeap::with_capacity(256);
    for index in 0..list.Size()? {
        let Ok(notification) = list.GetAt(index) else {
            continue;
        };
        let entry = std::cmp::Reverse((
            notification
                .CreationTime()
                .map(|t| t.UniversalTime)
                .unwrap_or(0),
            index,
        ));
        if selected.len() < 256 {
            selected.push(entry);
        } else if selected.peek().is_some_and(|oldest| entry.0 > oldest.0) {
            selected.pop();
            selected.push(entry);
        }
    }
    let known: HashSet<_> = previous
        .into_iter()
        .flatten()
        .map(|notice| (notice.app_id.as_str(), notice.id, notice.created))
        .collect();
    let mut attempted = Vec::with_capacity(5);
    // Reverse 堆的排序数组按创建时间降序，优先给新到横幅取真实图标；首次只建立基线。
    for std::cmp::Reverse((_, index)) in selected.into_sorted_vec() {
        if let Ok(notification) = list.GetAt(index)
            && let Ok(notice) = read_notice(&notification)
        {
            let new = previous.is_some()
                && !known.contains(&(notice.app_id.as_str(), notice.id, notice.created));
            if attempted.len() < 5
                && !attempted.contains(&notice.app_id)
                && (new || wanted.contains(&notice.app_id))
                && logos.get(&notice.app_id).is_none()
            {
                attempted.push(notice.app_id.clone());
                let image = notification
                    .AppInfo()
                    .and_then(|info| info.DisplayInfo())
                    .and_then(|display| {
                        display.GetLogo(Size {
                            Width: 128.,
                            Height: 128.,
                        })
                    })
                    .and_then(stream_image)
                    .map(|image| image.fit(128))
                    .ok()
                    .filter(Bitmap::visible)
                    .or_else(|| super::icons::application_icon(&notice.app_id, 128));
                if let Some(image) = image {
                    let cost = image.bgra.len();
                    logos.insert(notice.app_id.clone(), image, cost);
                    *changed = true;
                }
            }
            result.push(notice);
        }
    }
    result.sort_by_key(|n| std::cmp::Reverse(n.created));
    result.truncate(256);
    Ok(result)
}

fn read_notice(notification: &UserNotification) -> Result<Notice> {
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
        .take(8)
        .filter_map(|t| t.Text().ok())
        .map(|t| t.to_string().chars().take(1000).collect::<String>())
        .filter(|s| !s.is_empty())
        .collect();
    if texts.is_empty() {
        return Err(Error::new(E_FAIL, "此通知没有可显示文本"));
    }
    Ok(Notice {
        id: notification.Id()? as u64,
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
    let app_id = if let Ok(package) = Package::Current() {
        format!("{}!App", package.Id()?.FamilyName()?)
    } else {
        super::toast_identity::prepare()?;
        "DaozaiCC".into()
    };
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(format!("<toast duration=\"short\"><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>请观察：自定义卡片出现，原生横幅被隐藏，系统开始菜单和通知中心保持正常。</text></binding></visual></toast>")))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))?.Show(&toast)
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
            "{build}.{ubr}:{language:04x}:{}:toast-v4-unpackaged",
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
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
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
                    if self.hidden.len() < 32 {
                        self.hidden.entry(*window).or_insert((pid, Instant::now()));
                    }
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

// 编号：2：修改
// 主要修改内容：通知变更由条件变量直接唤醒，暂停无限阻塞；30 秒健康校验/5 秒事件不可用兜底，快照仅变化时发布。
// 修改目的：移除 100ms 空转和每秒全量复制，限制通知/图标/抑制记录内存。
// 完成后简述：暂停代次过滤旧结果；只处理最多 256 条正文，32 项/512KiB 共享像素缓存，抑制仍保留资格门控。

// 编号：3：修改
// 主要修改内容：新消息发布前限量获取真实 AppInfo logo，失败回退 Shell AUMID；不缓存空图；更新渲染验证指纹。
// 修改目的：避免卡片整个停留期只显示空方块，且新渲染路径须重新通过 toast 兼容验收。
// 完成后简述：每快照至多提取 5 个新/可见来源图标，沿用 32 项/512KiB 缓存和暂停阻塞。

// 编号：4：修改
// 主要修改内容：优先 WinRT、失败自动使用通知库快照；来源切换重建基线，无身份授权不退出。
// 修改目的：普通 EXE 无需证书或包身份即可提供通知路径，仍按本机资格抑制 toast。
// 完成后简述：事件读取限每秒一次、30 秒健康/5 秒缺失兜底，暂停停读取和目录监视，保留有界缓存。
