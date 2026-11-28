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
        System::{Registry::*, WinRT::*},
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
    force_snapshot: Arc<AtomicBool>,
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
        let force_snapshot = Arc::new(AtomicBool::new(false));
        let worker_force = force_snapshot.clone();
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
                // 所有来源的真实事件合并成至多 250ms 一次查询；等待可被暂停/停止打断。
                let mut stopping = false;
                while last_attempt.elapsed() < Duration::from_millis(250)
                    && !pausing.load(Ordering::Acquire)
                {
                    if !changed.wait(Some(
                        Duration::from_millis(250).saturating_sub(last_attempt.elapsed()),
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
                        if worker_force.swap(false, Ordering::AcqRel) {
                            database.invalidate_snapshot();
                        }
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
            force_snapshot,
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
    pub fn request_refresh(&self) {
        if !self.paused.load(Ordering::Acquire) {
            self.force_snapshot.store(true, Ordering::Release);
            self.signal.notify();
        }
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
            self.force_snapshot.store(false, Ordering::Release);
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
            "{build}.{ubr}:{language:04x}:{}:toast-v5-auto",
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
#[derive(Clone)]
struct HiddenToast {
    pid: u32,
    class: String,
    original: daozai_cc_core::layout::Rect,
    dpi: u32,
    revivals: u8,
    at: Instant,
    checked: Instant,
    attempts: u8,
    verified: bool,
    delivered: bool,
}
pub struct Suppressor {
    pub fingerprint: Option<String>,
    pub probe: Option<Probe>,
    pending: HashMap<isize, Instant>,
    hidden: HashMap<isize, HiddenToast>,
    pub disabled_reason: Option<String>,
    failures: u8,
    log: super::toast_log::ToastLog,
    logged: daozai_cc_core::cache::Cache<isize, (String, Instant)>,
    last_state: String,
    last_health: Option<bool>,
    last_render: Option<Instant>,
    new_cards: HashSet<(String, u64, i64)>,
}
impl Suppressor {
    pub fn new(path: std::path::PathBuf) -> Self {
        Self {
            fingerprint: environment(),
            probe: None,
            pending: HashMap::new(),
            hidden: HashMap::new(),
            disabled_reason: None,
            failures: 0,
            log: super::toast_log::ToastLog { path },
            logged: daozai_cc_core::cache::Cache::new(64, 128 * 1024),
            last_state: String::new(),
            last_health: None,
            last_render: None,
            new_cards: HashSet::new(),
        }
    }
    pub fn log_path(&self) -> &std::path::Path {
        &self.log.path
    }
    pub fn record_state_health(&mut self, healthy: bool) {
        if self.last_health != Some(healthy) {
            self.log.write(&format!("listener_healthy={healthy}"));
            self.last_health = Some(healthy);
        }
    }
    pub fn record(&self, text: &str) {
        self.log.write(text);
    }
    /// 保留给辅助测试界面；旧指纹不再挡住自动隐藏。
    pub fn qualified(&self, _: &Notifications) -> bool {
        true
    }
    pub fn reset(&mut self) {
        self.disabled_reason = None;
        self.failures = 0;
        self.new_cards.clear();
        self.last_render = None;
        self.last_state.clear();
    }
    pub fn disable(&mut self, reason: &str) {
        if self.disabled_reason.is_none() {
            self.log.write(&format!("已自动停用 reason={reason}"));
            self.disabled_reason = Some(reason.into());
            self.restore_recent();
        }
    }
    pub fn start_probe(&mut self) -> Result<()> {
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
    pub fn retain_cards<'a>(&mut self, notices: impl Iterator<Item = &'a Notice>) {
        let active: HashSet<_> = notices.map(Notice::key).collect();
        self.new_cards.retain(|key| active.contains(key));
    }
    pub fn expect_new_card(&mut self, notice: &Notice) {
        if self.new_cards.len() < 64 {
            self.new_cards.insert(notice.key());
        }
    }
    pub fn rendered(&mut self, notice: &Notice) {
        if self.new_cards.remove(&notice.key()) {
            self.last_render = Some(Instant::now());
        }
    }
    pub fn next_check(&self) -> Option<Duration> {
        self.pending
            .values()
            .map(|_| Duration::from_millis(10))
            .chain(self.hidden.values().filter_map(|h| {
                if !h.verified {
                    Some(Duration::from_millis(200).saturating_sub(h.checked.elapsed()))
                } else if !h.delivered {
                    Some(Duration::from_secs(3).saturating_sub(h.at.elapsed()))
                } else {
                    None
                }
            }))
            .min()
    }
    fn inspect(
        &mut self,
        window: HWND,
        original: Option<(daozai_cc_core::layout::Rect, u32)>,
    ) -> bool {
        let cls = class(window);
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(window, Some(&mut pid));
        }
        let process = process_path(pid).unwrap_or_default();
        let executable = process
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"].contains(&cls.as_str())
            && !["shellexperiencehost.exe", "shellhost.exe"].contains(&executable.as_str())
        {
            return false;
        }
        let mut raw = RECT::default();
        let current = unsafe { GetWindowRect(window, &mut raw) }
            .ok()
            .map(|_| rect(raw));
        let mon = original
            .map(|(r, _)| unsafe {
                MonitorFromRect(
                    &RECT {
                        left: r.x,
                        top: r.y,
                        right: r.right(),
                        bottom: r.bottom(),
                    },
                    MONITOR_DEFAULTTONEAREST,
                )
            })
            .unwrap_or_else(|| desktop::work_area(Some(window)).1);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = if unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
            rect(mi.rcMonitor)
        } else {
            desktop::work_area(Some(window)).0
        };
        let mut caption = [0u16; 1024];
        let length = unsafe { InternalGetWindowText(window, &mut caption) }.max(0) as usize;
        let title = String::from_utf16_lossy(&caption[..length]);
        let decision = daozai_cc_core::toast::classify(
            &cls,
            &title,
            &process,
            original.map(|(r, _)| r).or(current),
            monitor,
            original
                .map(|(_, dpi)| dpi)
                .unwrap_or_else(|| unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(window) }),
        );
        let mut safe_process = process.clone();
        if let Ok(profile) = super::util::known_folder(&windows::Win32::UI::Shell::FOLDERID_Profile)
        {
            let profile = profile.to_string_lossy();
            if safe_process
                .to_lowercase()
                .starts_with(&profile.to_lowercase())
            {
                safe_process = safe_process
                    .get(profile.len()..)
                    .map(|rest| format!("%USERPROFILE%{rest}"))
                    .unwrap_or_else(|| "[用户路径已脱敏]".into());
            }
        }
        let row = format!(
            "candidate hwnd={:x} pid={pid} class={cls} title={} process={} rect={current:?} result={decision:?}",
            window.0 as usize,
            daozai_cc_core::toast::safe_title(&title),
            safe_process
        );
        let key = window.0 as isize;
        if !self
            .logged
            .get(&key)
            .is_some_and(|(old, at)| old == &row && at.elapsed() < Duration::from_secs(1))
        {
            self.log.write(&row);
            let cost = row.len();
            self.logged.insert(key, (row, Instant::now()), cost);
        }
        decision.is_ok()
    }
    pub fn candidate(&mut self, window: HWND) -> bool {
        let matched = self.inspect(window, None);
        let mut current = RECT::default();
        let incoming = matched
            && unsafe { IsWindowVisible(window) }.as_bool()
            && unsafe { GetWindowRect(window, &mut current) }.is_ok()
            && current.left.unsigned_abs() < 30000
            && current.top.unsigned_abs() < 30000;
        if incoming && self.pending.len() < 32 {
            self.pending
                .entry(window.0 as isize)
                .or_insert(Instant::now());
        }
        incoming
    }
    fn attempt(&mut self, raw: isize, record: &mut HiddenToast) {
        let window = hwnd(raw);
        unsafe {
            let hidden = ShowWindowAsync(window, SW_HIDE).as_bool();
            let moved = SetWindowPos(
                window,
                None,
                -32000,
                -32000,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW | SWP_ASYNCWINDOWPOS,
            );
            record.attempts += 1;
            record.checked = Instant::now();
            self.log.write(&format!("hide hwnd={raw:x} pid={} attempt={} ShowWindowAsync={hidden} SetWindowPos={moved:?} (排队结果，稍后核实)",record.pid,record.attempts));
        }
    }
    fn rollback_owned(&self, raw: isize, record: &HiddenToast) {
        unsafe {
            let window = hwnd(raw);
            let mut pid = 0;
            let mut current = RECT::default();
            GetWindowThreadProcessId(window, Some(&mut pid));
            // 只撤销本程序留下的确切坐标/隐藏状态；Shell 已重用并自行定位的窗口绝不移动。
            if pid == record.pid
                && class(window) == record.class
                && GetWindowRect(window, &mut current).is_ok()
                && current.left == -32000
                && current.top == -32000
                && !IsWindowVisible(window).as_bool()
            {
                let moved = SetWindowPos(
                    window,
                    None,
                    record.original.x,
                    record.original.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
                let shown = record.at.elapsed() < Duration::from_secs(2)
                    && ShowWindowAsync(window, SW_SHOWNOACTIVATE).as_bool();
                self.log.write(&format!("rollback_owned hwnd={raw:x} reason=分类改变，仅撤销本程序状态 SetWindowPos={moved:?} ShowWindowAsync={shown}"));
            }
        }
    }
    fn restore(&mut self, raw: isize, record: HiddenToast, show: bool) {
        unsafe {
            let window = hwnd(raw);
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            if pid != record.pid
                || !IsWindow(Some(window)).as_bool()
                || class(window) != record.class
                || !self.inspect(window, Some((record.original, record.dpi)))
            {
                self.rollback_owned(raw, &record);
                self.log.write(&format!(
                    "restore skipped hwnd={raw:x} reason=句柄失效/复用/已不是同一 toast"
                ));
                return;
            }
            let mut current = RECT::default();
            if GetWindowRect(window, &mut current).is_err() {
                return;
            }
            let parked = current.left == -32000 && current.top == -32000;
            let original = rect(current) == record.original;
            let positioned = if parked {
                SetWindowPos(
                    window,
                    None,
                    record.original.x,
                    record.original.y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                )
            } else {
                Ok(())
            };
            let shown = show
                && !IsWindowVisible(window).as_bool()
                && (parked || original)
                && ShowWindowAsync(window, SW_SHOWNOACTIVATE).as_bool();
            self.log.write(&format!("restore hwnd={raw:x} pid={pid} SetWindowPos={positioned:?} show_requested={show} ShowWindowAsync={shown}"));
        }
    }
    pub fn tick(&mut self, config: &Notifications, ready: bool) -> usize {
        let state = format!(
            "switch={} notifications={} runtime_ready={} disabled={:?} old_fingerprint_gate=ignored legacy_test_record={}",
            config.hide_native_toasts,
            config.enabled,
            ready,
            self.disabled_reason
                .as_ref()
                .or(config.suppression_disabled_reason.as_ref()),
            config.validated_environment.is_some()
        );
        if self.last_state != state {
            self.log.write(&state);
            self.last_state = state;
        }
        if !ready || !config.enabled || !config.hide_native_toasts || self.disabled_reason.is_some()
        {
            self.restore_recent();
            return 0;
        }
        self.pending
            .retain(|_, at| at.elapsed() < Duration::from_secs(3));
        let candidates: Vec<_> = self.pending.drain().map(|(raw, _)| raw).collect();
        for raw in candidates {
            let window = hwnd(raw);
            if let Some(mut record) = self.hidden.remove(&raw) {
                if record.verified && unsafe { IsWindowVisible(window) }.as_bool() {
                    if record.at.elapsed() < Duration::from_secs(2) {
                        record.revivals = record.revivals.saturating_add(1);
                    } else {
                        record.revivals = 0;
                    }
                    if record.revivals >= 6 {
                        self.restore(raw, record, true);
                        self.disable("同一 toast 连续重新显示，兼容隐藏不可靠");
                        continue;
                    }
                    let mut pid = 0;
                    unsafe {
                        GetWindowThreadProcessId(window, Some(&mut pid));
                    }
                    if pid != record.pid
                        || !self.inspect(window, Some((record.original, record.dpi)))
                    {
                        self.rollback_owned(raw, &record);
                        self.disable("toast 句柄复用，已停止隐藏");
                        continue;
                    }
                    let mut r = RECT::default();
                    if unsafe { GetWindowRect(window, &mut r) }.is_ok()
                        && r.left > -30000
                        && r.top > -30000
                    {
                        record.original = rect(r);
                        record.dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(window) };
                    }
                    record.verified = false;
                    record.delivered = false;
                    record.at = Instant::now();
                    record.attempts = 0;
                    self.attempt(raw, &mut record);
                }
                self.hidden.insert(raw, record);
                continue;
            }
            if self.hidden.len() >= 32 {
                self.log
                    .write("hidden capacity reached; native toast left visible");
                continue;
            }
            if !self.inspect(window, None) {
                continue;
            }
            unsafe {
                let mut r = RECT::default();
                let mut pid = 0;
                GetWindowThreadProcessId(window, Some(&mut pid));
                if GetWindowRect(window, &mut r).is_err() || !IsWindowVisible(window).as_bool() {
                    continue;
                }
                if r.left.unsigned_abs() >= 30000 || r.top.unsigned_abs() >= 30000 {
                    self.log.write(&format!(
                        "defer hwnd={raw:x} reason=宿主仍停在预加载屏外，等入场事件"
                    ));
                    continue;
                }
                let mut record = HiddenToast {
                    pid,
                    class: class(window),
                    original: rect(r),
                    dpi: windows::Win32::UI::HiDpi::GetDpiForWindow(window),
                    revivals: 0,
                    at: Instant::now(),
                    checked: Instant::now(),
                    attempts: 0,
                    verified: false,
                    delivered: false,
                };
                self.attempt(raw, &mut record);
                self.hidden.insert(raw, record);
            }
        }
        let keys: Vec<_> = self.hidden.keys().copied().collect();
        let mut verified = 0;
        for raw in keys {
            let Some(mut record) = self.hidden.remove(&raw) else {
                continue;
            };
            let window = hwnd(raw);
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(window, Some(&mut pid));
            }
            if pid != record.pid || !unsafe { IsWindow(Some(window)) }.as_bool() {
                self.log
                    .write(&format!("expired hwnd={raw:x} reason=已销毁/复用"));
                continue;
            }
            if !self.inspect(window, Some((record.original, record.dpi))) {
                self.rollback_owned(raw, &record);
                self.disable("隐藏目标改变为其它 Shell 窗口，已停止以避免误伤");
                continue;
            }
            if self.last_render.is_some_and(|at| at >= record.at) {
                record.delivered = true;
            }
            if !record.delivered && record.at.elapsed() >= Duration::from_secs(3) {
                self.restore(raw, record, true);
                self.disable("隐藏后 3 秒内没有绘制自定义通知，已恢复原生横幅");
                continue;
            }
            if record.at.elapsed() >= Duration::from_secs(8) {
                self.restore(raw, record, false);
                continue;
            }
            if !record.verified && record.checked.elapsed() >= Duration::from_millis(200) {
                if !unsafe { IsWindowVisible(window) }.as_bool() {
                    record.verified = true;
                    self.failures = 0;
                    verified += 1;
                    self.log
                        .write(&format!("verified hwnd={raw:x} actual_visible=false"));
                } else if record.attempts < 3 {
                    self.attempt(raw, &mut record);
                } else {
                    self.failures = self.failures.saturating_add(1);
                    self.log.write(&format!(
                        "failed hwnd={raw:x} reason=三次请求后仍可见 failures={}",
                        self.failures
                    ));
                    self.restore(raw, record, true);
                    if self.failures >= 3 {
                        self.disable("连续三个 toast 隐藏失败，保留原生横幅");
                    }
                    continue;
                }
            }
            self.hidden.insert(raw, record);
        }
        if let Some(probe) = &mut self.probe {
            probe.hidden += verified;
        }
        verified
    }
    pub fn restore_recent(&mut self) {
        let records: Vec<_> = self.hidden.drain().collect();
        for (raw, record) in records {
            let show = record.at.elapsed() < Duration::from_secs(2);
            self.restore(raw, record, show);
        }
        self.pending.clear();
    }
}
impl Drop for Suppressor {
    fn drop(&mut self) {
        self.restore_recent();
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

// 编号：5：修改
// 主要修改内容：移除指纹/卡片/last_new 前置，HWND 立即隐藏并移出屏幕、200ms 核实与失败停用、有界脱敏日志；读取节流 250ms。
// 修改目的：修复原生横幅漏隐藏及自家通知延迟，严格排除其它 Shell 窗口。
// 完成后简述：恢复只针对同 PID/类/仍匹配目标；过期仅恢复坐标，日志固定用户数据目录。
