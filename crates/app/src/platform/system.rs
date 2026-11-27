use super::wake::{Sender, Wake};
use daozai_cc_core::interaction::Debounced;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;
use windows::{
    Devices::Radios::*,
    Media::Control::*,
    Networking::Connectivity::*,
    System::Power::*,
    Win32::{
        Devices::{Bluetooth::*, Display::*},
        Foundation::*,
        Graphics::Gdi::*,
        Media::Audio::{Endpoints::*, *},
        NetworkManagement::{IpHelper::*, Ndis::*, WiFi::*},
        System::{Com::*, Power::*, Variant::*, WinRT::*, Wmi::*},
    },
    core::*,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub media_art: Option<super::icons::Bitmap>,
    pub wifi: Option<bool>,
    pub wifi_detail: String,
    pub bluetooth: Option<bool>,
    pub bluetooth_detail: String,
    pub volume: Option<f32>,
    pub muted: bool,
    pub audio_device: String,
    pub brightness: Option<f32>,
    pub brightness_monitor: isize,
    pub brightness_revision: u64,
    pub media_title: String,
    pub media_source: String,
    pub media_playing: bool,
    pub media_available: bool,
    pub media_position: f32,
    pub media_duration: f32,
    pub battery: String,
    pub battery_detail: String,
    pub battery_percent: Option<u8>,
    pub energy_saver: Option<bool>,
    pub network: String,
    pub download: f64,
    pub upload: f64,
}
#[derive(Debug, Clone)]
pub enum Command {
    Refresh { monitor: isize, panel: bool },
    Wifi(bool),
    Bluetooth(bool),
    Volume(f32),
    Mute(bool),
    Brightness(isize, f32),
    Media(u8),
    Wake,
    Stop,
}
pub enum Event {
    Snapshot(Box<Snapshot>),
    Error(String),
    BrightnessFailure(isize, String),
}
pub struct Backend {
    pub tx: SyncSender<Command>,
    pub rx: Receiver<Event>,
    worker: Option<thread::JoinHandle<()>>,
    active: Arc<AtomicBool>,
    monitor: Arc<AtomicIsize>,
    dragging: Arc<AtomicBool>,
    brightness_mail: Arc<Mutex<BrightnessMail>>,
    started: Instant,
}
struct BrightnessMail {
    values: Debounced<(isize, f32)>,
    revision: u64,
    in_flight: bool,
    settle_until: u64,
}
impl Default for BrightnessMail {
    fn default() -> Self {
        Self {
            values: Debounced::new(250, 350),
            revision: 0,
            in_flight: false,
            settle_until: 0,
        }
    }
}
impl Backend {
    pub fn start(wake: Wake) -> Self {
        let (tx, commands) = mpsc::sync_channel(16);
        let (events, rx) = Sender::channel(4, wake);
        let active = Arc::new(AtomicBool::new(false));
        let monitor = Arc::new(AtomicIsize::new(0));
        let visible = active.clone();
        let target = monitor.clone();
        let dragging = Arc::new(AtomicBool::new(false));
        let worker_dragging = dragging.clone();
        let brightness_mail = Arc::new(Mutex::new(BrightnessMail::default()));
        let mail = brightness_mail.clone();
        let started = Instant::now();
        let worker = thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                let _ = events.send(Event::Error("系统控制线程初始化失败".into()));
                return;
            }
            let mut counters = Counters::default();
            let mut snapshot = Snapshot::default();
            let mut artwork = MediaCache::default();
            let mut last_hardware = Instant::now() - Duration::from_secs(60);
            let mut next_sample = Instant::now();
            let mut brightness_control = BrightnessControl::default();
            'worker: loop {
                let write_deadline = mail
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values
                    .deadline();
                let sample_deadline = (visible.load(Ordering::Acquire)
                    && !worker_dragging.load(Ordering::Acquire))
                .then_some(next_sample);
                let deadline = write_deadline
                    .map(|ms| started + Duration::from_millis(ms))
                    .into_iter()
                    .chain(sample_deadline)
                    .min();
                let received = if let Some(deadline) = deadline {
                    commands.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                } else {
                    commands
                        .recv()
                        .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                };
                let mut refresh = false;
                let mut hardware = false;
                let mut work = Vec::with_capacity(17);
                match received {
                    Ok(command) => work.push(command),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                for _ in 0..16 {
                    let Ok(next) = commands.try_recv() else {
                        break;
                    };
                    if let Some(existing) = work.iter_mut().rev().find(|old| {
                        matches!((&**old, &next), (Command::Volume(_), Command::Volume(_)))
                    }) {
                        *existing = next;
                    } else {
                        work.push(next);
                    }
                }
                for command in work {
                    match command {
                        Command::Stop => break 'worker,
                        Command::Refresh { .. } => refresh = true,
                        Command::Wake | Command::Brightness(_, _) => {}
                        command => {
                            hardware |= matches!(command, Command::Wifi(_) | Command::Bluetooth(_));
                            if matches!(command, Command::Media(_)) {
                                artwork = MediaCache::default();
                            }
                            refresh = true;
                            if let Err(error) = execute(command) {
                                let _ = events.send(Event::Error(error.to_string()));
                            }
                        }
                    }
                }
                let due = {
                    let mut state = mail.lock().unwrap_or_else(|e| e.into_inner());
                    let revision = state.revision;
                    let due = state.values.take_due(started.elapsed().as_millis() as u64);
                    state.in_flight = due.is_some();
                    due.map(|value| (revision, value))
                };
                if let Some((revision, (monitor, level))) = due {
                    if monitor == target.load(Ordering::Acquire) {
                        match brightness_control.write(HMONITOR(monitor as *mut _), level) {
                            Ok(()) => {
                                snapshot.brightness = Some(level);
                                snapshot.brightness_monitor = monitor;
                                snapshot.brightness_revision = revision;
                            }
                            Err(error) => {
                                snapshot.brightness = None;
                                snapshot.brightness_revision = revision;
                                let _ = events.send(Event::BrightnessFailure(
                                    monitor,
                                    format!("硬件亮度设置失败：{error}"),
                                ));
                            }
                        }
                    }
                    let mut state = mail.lock().unwrap_or_else(|e| e.into_inner());
                    state.in_flight = false;
                    state.settle_until = if monitor == target.load(Ordering::Acquire) {
                        started.elapsed().as_millis() as u64 + 700
                    } else {
                        0
                    };
                }
                let pending = mail
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values
                    .deadline()
                    .is_some();
                if !visible.load(Ordering::Acquire) {
                    snapshot = Snapshot::default();
                    artwork = MediaCache::default();
                    counters = Counters::default();
                    last_hardware = Instant::now() - Duration::from_secs(60);
                    if !pending {
                        brightness_control = BrightnessControl::default();
                    }
                    continue;
                }
                // MacDock 的拖动保护：不回读硬件，不用周期快照覆盖乐观滑块值。
                if worker_dragging.load(Ordering::Acquire) {
                    continue;
                }
                if !refresh && Instant::now() < next_sample {
                    continue;
                }
                let current = target.load(Ordering::Acquire);
                hardware |= last_hardware.elapsed() >= Duration::from_secs(10)
                    || snapshot.brightness_monitor != current;
                let now_ms = started.elapsed().as_millis() as u64;
                let (read_brightness, revision) = {
                    let state = mail.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        !state.in_flight
                            && state.values.deadline().is_none()
                            && now_ms >= state.settle_until,
                        state.revision,
                    )
                };
                let mut next = query(
                    current,
                    &mut counters,
                    hardware,
                    hardware && read_brightness,
                    &snapshot,
                    &mut artwork,
                    &mut brightness_control,
                );
                if hardware && read_brightness {
                    next.brightness_revision = revision;
                }
                if hardware {
                    last_hardware = Instant::now();
                }
                next_sample = Instant::now() + Duration::from_secs(2);
                if visible.load(Ordering::Acquire)
                    && current == target.load(Ordering::Acquire)
                    && snapshot != next
                {
                    snapshot = next;
                    if events
                        .send(Event::Snapshot(Box::new(snapshot.clone())))
                        .is_err()
                    {
                        break;
                    }
                }
            }
            unsafe {
                RoUninitialize();
            }
        });
        Self {
            tx,
            rx,
            worker: Some(worker),
            active,
            monitor,
            dragging,
            brightness_mail,
            started,
        }
    }
    pub fn set_drag(&self, dragging: bool) {
        self.dragging.store(dragging, Ordering::Release);
        let _ = self.tx.try_send(Command::Wake);
    }
    pub fn brightness_revision(&self) -> u64 {
        self.brightness_mail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .revision
    }
    pub fn brightness_editing(&self) -> bool {
        let state = self
            .brightness_mail
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.dragging.load(Ordering::Acquire)
            || state.in_flight
            || state.values.deadline().is_some()
            || self.started.elapsed().as_millis() < state.settle_until as u128
    }
    pub fn send(&self, command: Command) -> bool {
        if let Command::Brightness(monitor, level) = command {
            let mut state = self
                .brightness_mail
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.revision = state.revision.wrapping_add(1);
            state
                .values
                .push((monitor, level), self.started.elapsed().as_millis() as u64);
            drop(state);
            // 队列满时仍保留邮箱最新目标；队列非空意味着后台已有唤醒来源。
            let _ = self.tx.try_send(Command::Wake);
            return true;
        }
        if let Command::Refresh { monitor, panel } = &command {
            // 控制状态独立于有界队列：队列满时也不能丢失“关闭面板”。
            if self.monitor.swap(*monitor, Ordering::AcqRel) != *monitor {
                let mut state = self
                    .brightness_mail
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                // 跨屏不能将旧屏的待写目标或稳定期限沿用到新屏。
                state.values.clear();
                state.settle_until = 0;
            }
            self.active.store(*panel, Ordering::Release);
        }
        self.tx.try_send(command).is_ok()
    }
}
#[derive(Default)]
struct MediaCache {
    key: String,
    image: Option<super::icons::Bitmap>,
}

impl Drop for Backend {
    fn drop(&mut self) {
        // 通道有界；正常退出停止新请求。硬件调用卡住时不能阻塞界面退出。
        let _ = self.tx.try_send(Command::Stop);
        if self.worker.as_ref().is_some_and(|w| w.is_finished())
            && let Some(w) = self.worker.take()
        {
            let _ = w.join();
        }
    }
}

fn failed(text: &str) -> Error {
    Error::new(E_FAIL, text)
}
fn radios(kind: RadioKind) -> Result<Vec<Radio>> {
    Ok(Radio::GetRadiosAsync()?
        .join()?
        .into_iter()
        .take(64)
        .filter(|r| r.Kind().ok() == Some(kind))
        .collect())
}
fn radio_state(kind: RadioKind) -> Option<bool> {
    let list = radios(kind).ok()?;
    if list.is_empty() {
        None
    } else {
        Some(list.iter().any(|r| r.State().ok() == Some(RadioState::On)))
    }
}
fn set_radio(kind: RadioKind, on: bool) -> Result<()> {
    let list = radios(kind)?;
    if list.is_empty() {
        return Err(failed("没有可用的无线适配器"));
    }
    for radio in list {
        let access = radio
            .SetStateAsync(if on { RadioState::On } else { RadioState::Off })?
            .join()?;
        if access != RadioAccessStatus::Allowed {
            return Err(failed(
                "无线电控制未获授权；请在设置点击“无线电授权”，或使用系统设置",
            ));
        }
    }
    Ok(())
}
pub fn request_radio_access() -> Result<windows_future::IAsyncOperation<RadioAccessStatus>> {
    Radio::RequestAccessAsync()
}
fn volume() -> Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)?
            .Activate(CLSCTX_INPROC_SERVER, None)
    }
}
fn execute(command: Command) -> Result<()> {
    match command {
        Command::Wifi(on) => set_radio(RadioKind::WiFi, on),
        Command::Bluetooth(on) => set_radio(RadioKind::Bluetooth, on),
        Command::Volume(value) => unsafe {
            let endpoint = volume()?;
            endpoint.SetMasterVolumeLevelScalar(value.clamp(0., 1.), std::ptr::null())
        },
        Command::Mute(muted) => unsafe { volume()?.SetMute(muted, std::ptr::null()) },
        Command::Brightness(_, _) | Command::Wake => Ok(()),
        Command::Media(action) => {
            let session = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?
                .join()?
                .GetCurrentSession()?;
            let result = match action {
                0 => session.TrySkipPreviousAsync()?.join()?,
                1 => session.TryTogglePlayPauseAsync()?.join()?,
                _ => session.TrySkipNextAsync()?.join()?,
            };
            if result {
                Ok(())
            } else {
                Err(failed("当前播放器不支持此操作"))
            }
        }
        _ => Ok(()),
    }
}

fn query(
    monitor: isize,
    counters: &mut Counters,
    hardware: bool,
    brightness: bool,
    previous: &Snapshot,
    artwork: &mut MediaCache,
    brightness_control: &mut BrightnessControl,
) -> Snapshot {
    // 只沿用低频硬件字段；快速 API 失败时必须回到未知，不能把旧音量/电量冒充当前值。
    let mut s = Snapshot {
        wifi: previous.wifi,
        wifi_detail: previous.wifi_detail.clone(),
        bluetooth: previous.bluetooth,
        bluetooth_detail: previous.bluetooth_detail.clone(),
        brightness: (previous.brightness_monitor == monitor)
            .then_some(previous.brightness)
            .flatten(),
        brightness_revision: previous.brightness_revision,
        ..Default::default()
    };
    if hardware {
        s.wifi = radio_state(RadioKind::WiFi);
        s.bluetooth = radio_state(RadioKind::Bluetooth);
        s.wifi_detail = wifi_connection().unwrap_or_else(|| {
            if s.wifi == Some(false) {
                "已关闭".into()
            } else {
                "未连接／SSID 信息不可用".into()
            }
        });
        s.bluetooth_detail = bluetooth_devices().unwrap_or_else(|| "设备状态不可用".into());
    }
    unsafe {
        if let Ok(endpoint) = volume() {
            s.volume = endpoint.GetMasterVolumeLevelScalar().ok();
            s.muted = endpoint.GetMute().is_ok_and(|v| v.as_bool());
        }
        if let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_INPROC_SERVER,
        ) && let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)
            && let Ok(properties) = device.OpenPropertyStore(STGM_READ)
        {
            use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
            s.audio_device = properties
                .GetValue(&PKEY_Device_FriendlyName)
                .map(|p| p.to_string())
                .unwrap_or_default();
        }
        let mut battery = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut battery).is_ok() {
            if battery.BatteryFlag != 128
                && battery.BatteryFlag != 255
                && battery.BatteryLifePercent != 255
            {
                s.battery_percent = Some(battery.BatteryLifePercent);
                s.battery = format!(
                    "{}% · {}",
                    battery.BatteryLifePercent,
                    if battery.BatteryFlag & 8 != 0 {
                        "充电中"
                    } else if battery.ACLineStatus == 1 {
                        "已接电源"
                    } else {
                        "电池供电"
                    }
                );
                if battery.ACLineStatus == 0 && battery.BatteryLifeTime != u32::MAX {
                    s.battery_detail = format!("预计剩余 {} 分钟", battery.BatteryLifeTime / 60);
                } else {
                    s.battery_detail = "剩余时间未知".into();
                }
            } else if battery.BatteryFlag == 128 {
                s.battery = "交流电源".into();
                s.battery_detail = "未检测到电池".into();
            } else {
                s.battery = "电池信息未知".into();
                s.battery_detail = "系统未报告有效电量".into();
            }
        } else {
            s.battery = "电池状态不可用".into();
        }
    }
    s.energy_saver = PowerManager::EnergySaverStatus()
        .ok()
        .map(|status| status == EnergySaverStatus::On);
    s.network = NetworkInformation::GetInternetConnectionProfile()
        .and_then(|p| p.GetNetworkConnectivityLevel())
        .map(|n| match n {
            NetworkConnectivityLevel::InternetAccess => "可访问互联网",
            NetworkConnectivityLevel::ConstrainedInternetAccess => "受限网络",
            NetworkConnectivityLevel::LocalAccess => "仅本地网络",
            _ => "未连接",
        })
        .unwrap_or("连接状态不可用")
        .into();
    (s.download, s.upload) = counters.sample();
    s.brightness_monitor = monitor;
    if brightness {
        s.brightness = brightness_control.read(HMONITOR(monitor as *mut _)).ok();
    }
    s.media_available = false;
    s.media_art = None;
    s.media_title.clear();
    s.media_source.clear();
    s.media_position = 0.;
    s.media_duration = 0.;
    s.media_playing = false;
    if let Ok(session) = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|o| o.join())
        .and_then(|m| m.GetCurrentSession())
    {
        s.media_available = true;
        s.media_source = session
            .SourceAppUserModelId()
            .map(|s| s.to_string())
            .unwrap_or_default();
        if let Ok(info) = session.GetPlaybackInfo() {
            s.media_playing = info.PlaybackStatus().ok()
                == Some(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing);
        }
        if let Ok(props) = session.TryGetMediaPropertiesAsync().and_then(|o| o.join()) {
            s.media_title = props.Title().map(|t| t.to_string()).unwrap_or_default();
            let key = format!(
                "{}\0{}\0{}\0{}",
                s.media_source,
                s.media_title,
                props.Artist().unwrap_or_default(),
                props.AlbumTitle().unwrap_or_default()
            );
            if artwork.key != key || artwork.image.is_none() && hardware {
                artwork.key = key;
                artwork.image = props.Thumbnail().and_then(super::icons::stream_image).ok();
            }
            s.media_art = artwork.image.clone();
        }
        if let Ok(timeline) = session.GetTimelineProperties() {
            let start = timeline.StartTime().map(|t| t.Duration).unwrap_or(0);
            s.media_position = (timeline.Position().map(|t| t.Duration).unwrap_or(start) - start)
                as f32
                / 10_000_000.;
            s.media_duration = (timeline.EndTime().map(|t| t.Duration).unwrap_or(start) - start)
                as f32
                / 10_000_000.;
        }
    }
    if !s.media_available {
        *artwork = MediaCache::default();
    }

    s
}

fn wifi_connection() -> Option<String> {
    unsafe {
        let mut handle = HANDLE::default();
        let mut version = 0;
        if WlanOpenHandle(2, None, &mut version, &mut handle) != 0 {
            return None;
        }
        struct Wlan(HANDLE);
        impl Drop for Wlan {
            fn drop(&mut self) {
                unsafe {
                    WlanCloseHandle(self.0, None);
                }
            }
        }
        let _guard = Wlan(handle);
        let mut list = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, None, &mut list) != 0 || list.is_null() {
            return None;
        }
        let mut result = None;
        for interface in std::slice::from_raw_parts(
            (*list).InterfaceInfo.as_ptr(),
            (*list).dwNumberOfItems as usize,
        ) {
            if interface.isState != wlan_interface_state_connected {
                continue;
            }
            let mut size = 0;
            let mut data = std::ptr::null_mut();
            if WlanQueryInterface(
                handle,
                &interface.InterfaceGuid,
                wlan_intf_opcode_current_connection,
                None,
                &mut size,
                &mut data,
                None,
            ) == 0
                && !data.is_null()
            {
                if size as usize >= std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
                    let connection = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                    let ssid = &connection.wlanAssociationAttributes.dot11Ssid;
                    let text = String::from_utf8_lossy(
                        &ssid.ucSSID[..(ssid.uSSIDLength as usize).min(32)],
                    );
                    result = Some(format!(
                        "{text} · 信号 {}%",
                        connection.wlanAssociationAttributes.wlanSignalQuality
                    ));
                }
                WlanFreeMemory(data);
            }
            if result.is_some() {
                break;
            }
        }
        WlanFreeMemory(list as *mut _);
        result
    }
}
fn bluetooth_devices() -> Option<String> {
    use windows::Devices::{
        Bluetooth::{BluetoothConnectionStatus, BluetoothLEDevice},
        Enumeration::DeviceInformation,
    };
    let mut names = Vec::new();
    let ble = BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(
        BluetoothConnectionStatus::Connected,
    )
    .and_then(|query| DeviceInformation::FindAllAsyncAqsFilter(&query))
    .and_then(|operation| operation.join());
    if let Ok(devices) = ble {
        for device in devices.into_iter().take(64) {
            if let Ok(name) = device.Name() {
                names.push(name.to_string());
            }
        }
    }
    unsafe {
        let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnConnected: TRUE,
            ..Default::default()
        };
        let mut device = BLUETOOTH_DEVICE_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if let Ok(search) = BluetoothFindFirstDevice(&params, &mut device) {
            loop {
                if device.fConnected.as_bool() && names.len() < 64 {
                    let len = device
                        .szName
                        .iter()
                        .position(|c| *c == 0)
                        .unwrap_or(device.szName.len());
                    names.push(String::from_utf16_lossy(&device.szName[..len]));
                }
                if names.len() >= 64 || BluetoothFindNextDevice(search, &mut device).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(search);
        }
    }
    names.sort();
    names.dedup();
    Some(if names.is_empty() {
        "未检测到已连接设备／设备信息不可用".into()
    } else {
        names.join("、")
    })
}

#[derive(Default)]
struct Counters {
    previous: HashMap<u32, (u64, u64)>,
    at: Option<Instant>,
}
impl Counters {
    fn sample(&mut self) -> (f64, f64) {
        unsafe {
            let mut table = std::ptr::null_mut();
            if GetIfTable2(&mut table) != ERROR_SUCCESS || table.is_null() {
                return (0., 0.);
            }
            let now = Instant::now();
            let elapsed = self
                .at
                .map(|t| now.duration_since(t).as_secs_f64())
                .unwrap_or(0.);
            let mut next = HashMap::new();
            let (mut down, mut up) = (0u64, 0u64);
            for row in
                std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize)
            {
                // HardwareInterface 为该 SDK 位域最低位；只统计物理 Ethernet/Wi-Fi，避免 VPN 重复计数。
                if row.OperStatus != IfOperStatusUp
                    || ![6, 71].contains(&row.Type)
                    || row.InterfaceAndOperStatusFlags._bitfield & 1 == 0
                {
                    continue;
                }
                if let Some((old_in, old_out)) = self.previous.get(&row.InterfaceIndex) {
                    down += row.InOctets.saturating_sub(*old_in);
                    up += row.OutOctets.saturating_sub(*old_out);
                }
                next.insert(row.InterfaceIndex, (row.InOctets, row.OutOctets));
                if next.len() >= 256 {
                    break;
                }
            }
            FreeMibTable(table as *const _);
            self.previous = next;
            self.at = Some(now);
            if elapsed < 0.05 {
                (0., 0.)
            } else {
                (down as f64 / elapsed, up as f64 / elapsed)
            }
        }
    }
}

struct Physical(Vec<PHYSICAL_MONITOR>);
impl Drop for Physical {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyPhysicalMonitors(&self.0);
        }
    }
}
fn physical(monitor: HMONITOR) -> Result<Physical> {
    unsafe {
        let mut count = 0;
        GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count)?;
        if count == 0 || count > 32 {
            return Err(failed("显示器不支持硬件亮度"));
        }
        let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
        GetPhysicalMonitorsFromHMONITOR(monitor, &mut monitors)?;
        Ok(Physical(monitors))
    }
}
#[derive(Default)]
struct BrightnessControl {
    monitor: isize,
    target: Option<BrightnessTarget>,
}
enum BrightnessTarget {
    Wmi {
        service: IWbemServices,
        instance: String,
        path: BSTR,
        input: IWbemClassObject,
        last: u8,
    },
    Ddc {
        monitors: Physical,
        ranges: Vec<(usize, u32, u32, u32)>,
    },
}
impl BrightnessControl {
    fn read(&mut self, monitor: HMONITOR) -> Result<f32> {
        if self.monitor != monitor.0 as isize {
            self.monitor = monitor.0 as isize;
            self.target = None;
        }
        if self.target.is_none() {
            self.target = Some(BrightnessTarget::open(monitor)?);
            return self.target.as_ref().unwrap().cached();
        }
        let result = self.target.as_mut().unwrap().read();
        if result.is_err() {
            self.target = None;
        }
        result
    }
    fn write(&mut self, monitor: HMONITOR, level: f32) -> Result<()> {
        if self.monitor != monitor.0 as isize {
            self.monitor = monitor.0 as isize;
            self.target = None;
        }
        if self.target.is_none() {
            self.target = Some(BrightnessTarget::open(monitor)?);
        }
        let result = self.target.as_mut().unwrap().write(level);
        if result.is_err() {
            self.target = None;
        }
        result
    }
}
impl BrightnessTarget {
    fn cached(&self) -> Result<f32> {
        match self {
            Self::Wmi { last, .. } => Ok(*last as f32 / 100.),
            Self::Ddc { ranges, .. } => ranges
                .first()
                .map(|(_, low, high, current)| {
                    current.saturating_sub(*low) as f32 / (*high - *low) as f32
                })
                .ok_or_else(|| failed("没有有效的亮度范围")),
        }
    }
    fn open(monitor: HMONITOR) -> Result<Self> {
        if let Ok(wmi) = Self::open_wmi(monitor) {
            return Ok(wmi);
        }
        let monitors = physical(monitor)?;
        let mut ranges = Vec::new();
        for (index, display) in monitors.0.iter().enumerate() {
            let (mut low, mut current, mut high) = (0, 0, 0);
            if unsafe {
                GetMonitorBrightness(display.hPhysicalMonitor, &mut low, &mut current, &mut high)
            } != 0
                && high > low
            {
                ranges.push((index, low, high, current));
            }
        }
        if ranges.is_empty() {
            return Err(failed("当前显示器不支持 WMI 背光或 DDC/CI"));
        }
        Ok(Self::Ddc { monitors, ranges })
    }
    fn open_wmi(monitor: HMONITOR) -> Result<Self> {
        unsafe {
            let instance = monitor_instance(monitor)?;
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let service = locator.ConnectServer(
                &BSTR::from("ROOT\\WMI"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )?;
            CoSetProxyBlanket(
                &service,
                10,
                0,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            let object = wmi_object(&service, "WmiMonitorBrightnessMethods", &instance)?;
            let path = BSTR::try_from(&property(&object, w!("__PATH"))?)?;
            let mut class = None;
            service.GetObject(
                &BSTR::from("WmiMonitorBrightnessMethods"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut class),
                None,
            )?;
            let (mut input, mut output) = (None, None);
            class.ok_or_else(|| failed("缺少亮度 WMI 类"))?.GetMethod(
                w!("WmiSetBrightness"),
                0,
                &mut input,
                &mut output,
            )?;
            let input = input
                .ok_or_else(|| failed("缺少背光参数"))?
                .SpawnInstance(0)?;
            input.Put(w!("Timeout"), 0, &VARIANT::from(0u32), 0)?;
            let mut target = Self::Wmi {
                service,
                instance,
                path,
                input,
                last: 255,
            };
            target.read()?;
            Ok(target)
        }
    }
    fn read(&mut self) -> Result<f32> {
        match self {
            Self::Wmi {
                service,
                instance,
                last,
                ..
            } => unsafe {
                let object = wmi_object(service, "WmiMonitorBrightness", instance)?;
                let value = u32::try_from(&property(&object, w!("CurrentBrightness"))?)?;
                if value > 100 {
                    return Err(failed("背光返回无效范围"));
                }
                *last = value as u8;
                Ok(value as f32 / 100.)
            },
            Self::Ddc { monitors, ranges } => {
                let mut result = None;
                for (index, low, high, last) in ranges {
                    let mut current = 0;
                    if unsafe {
                        GetMonitorBrightness(
                            monitors.0[*index].hPhysicalMonitor,
                            low,
                            &mut current,
                            high,
                        )
                    } != 0
                        && *high > *low
                    {
                        *last = current;
                        result.get_or_insert(
                            current.saturating_sub(*low) as f32 / (*high - *low) as f32,
                        );
                    }
                }
                result.ok_or_else(|| failed("DDC/CI 亮度读取失败"))
            }
        }
    }
    fn write(&mut self, level: f32) -> Result<()> {
        match self {
            Self::Wmi {
                service,
                path,
                input,
                last,
                ..
            } => unsafe {
                let percent = (level.clamp(0., 1.) * 100.).round() as u8;
                if *last == percent {
                    return Ok(());
                }
                input.Put(w!("Brightness"), 0, &VARIANT::from(percent), 0)?;
                let mut output = None;
                service.ExecMethod(
                    path,
                    &BSTR::from("WmiSetBrightness"),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    &*input,
                    Some(&mut output),
                    None,
                )?;
                if let Some(output) = output
                    && u32::try_from(&property(&output, w!("ReturnValue"))?).unwrap_or(1) != 0
                {
                    return Err(failed("硬件拒绝亮度写入"));
                }
                *last = percent;
                Ok(())
            },
            Self::Ddc { monitors, ranges } => {
                for (index, low, high, last) in ranges {
                    let native =
                        *low + ((*high - *low) as f32 * level.clamp(0., 1.)).round() as u32;
                    if native == *last {
                        continue;
                    }
                    // 使用探测时缓存的范围，只 Set，不在每次拖动写之前/之后 Get。
                    if unsafe { SetMonitorBrightness(monitors.0[*index].hPhysicalMonitor, native) }
                        == 0
                    {
                        return Err(failed("DDC/CI 拒绝亮度写入"));
                    }
                    *last = native;
                }
                Ok(())
            }
        }
    }
}

unsafe fn property(object: &IWbemClassObject, name: PCWSTR) -> Result<VARIANT> {
    let mut value = VARIANT::default();
    object.Get(name, 0, &mut value, None, None)?;
    Ok(value)
}
fn monitor_instance(monitor: HMONITOR) -> Result<String> {
    unsafe {
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info as *mut _ as *mut MONITORINFO).as_bool() {
            return Err(Error::from_thread());
        }
        let mut device = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !EnumDisplayDevicesW(
            PCWSTR(info.szDevice.as_ptr()),
            0,
            &mut device,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
        .as_bool()
        {
            return Err(Error::from_thread());
        }
        let id = String::from_utf16_lossy(
            &device.DeviceID[..device
                .DeviceID
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(device.DeviceID.len())],
        )
        .to_lowercase()
        .replace('#', "\\");
        let id = id
            .trim_start_matches("\\\\?\\")
            .split("\\{")
            .next()
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            return Err(failed("无法匹配内屏标识"));
        }
        Ok(id)
    }
}
fn wmi_object(service: &IWbemServices, class: &str, instance: &str) -> Result<IWbemClassObject> {
    unsafe {
        let query = service.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(format!("SELECT * FROM {class}")),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        for _ in 0..16 {
            let mut objects = [None];
            let mut count = 0;
            query.Next(500, &mut objects, &mut count).ok()?;
            if count == 0 {
                break;
            }
            let Some(object) = objects[0].take() else {
                break;
            };
            let name = BSTR::try_from(&property(&object, w!("InstanceName"))?)?
                .to_string()
                .to_lowercase();
            let normalized = name
                .rsplit_once('_')
                .filter(|(_, suffix)| suffix.chars().all(|c| c.is_ascii_digit()))
                .map(|(s, _)| s)
                .unwrap_or(&name);
            if normalized == instance {
                return Ok(object);
            }
        }
        Err(failed("没有与目标显示器匹配的 WMI 背光"))
    }
}

// 编号：1：新增
// 主要修改内容：实现异步系统控制、Wi-Fi/蓝牙、Core Audio、SMTC、WMI/DDC、真实电池/网络/省电状态。
// 修改目的：提供全部面板功能，不使用虚构数据或电源计划替代系统省电模式；硬件调用不阻塞 UI。

// 编号：2：修改
// 主要修改内容：隐藏时 recv 无限阻塞且关闭指令不丢失；仅可见面板 2 秒采样，重硬件查询 10 秒，封面按曲目缓存。
// 修改目的：移除关闭后的线程唤醒和查询，避免重复 WMI/DDC/蓝牙扫描及大图片解码。
// 完成后简述：工作/结果通道与单批命令均有上限，过期监视器结果不发布；产品控制行为保持不变。

// 编号：3：修改
// 主要修改内容：亮度容量一邮箱去抖/限速、700ms 稳定期、拖动暂停读取、快照修订号过滤与 WMI/DDC 对象缓存。
// 修改目的：避免每 60ms Get+Set、重复枚举及旧硬件结果导致频闪和滑块回跳。
// 完成后简述：250ms 静默后写、至少 350ms 间隔；跨屏取消旧目标，不沿用旧亮度；隐藏且无待写值时释放句柄并阻塞。
