use super::wake::{Sender, Wake};
use std::{
    collections::HashMap,
    sync::{
        Arc,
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
    Stop,
}
pub enum Event {
    Snapshot(Box<Snapshot>),
    Error(String),
}
pub struct Backend {
    pub tx: SyncSender<Command>,
    pub rx: Receiver<Event>,
    worker: Option<thread::JoinHandle<()>>,
    active: Arc<AtomicBool>,
    monitor: Arc<AtomicIsize>,
}
impl Backend {
    pub fn start(wake: Wake) -> Self {
        let (tx, commands) = mpsc::sync_channel(16);
        let (events, rx) = Sender::channel(4, wake);
        let active = Arc::new(AtomicBool::new(false));
        let monitor = Arc::new(AtomicIsize::new(0));
        let visible = active.clone();
        let target = monitor.clone();
        let worker = thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                let _ = events.send(Event::Error("系统控制线程初始化失败".into()));
                return;
            }
            let mut counters = Counters::default();
            let mut snapshot = Snapshot::default();
            let mut artwork = MediaCache::default();
            let mut last_hardware = Instant::now() - Duration::from_secs(60);
            loop {
                // 隐藏时没有超时，直接阻塞；2 秒仅用于可见面板的网速/媒体/音量采样。
                let received = if visible.load(Ordering::Acquire) {
                    commands.recv_timeout(Duration::from_secs(2))
                } else {
                    commands
                        .recv()
                        .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                };
                let mut hardware = false;
                let mut brightness = false;
                let mut work = Vec::with_capacity(17);
                match received {
                    Ok(command) => work.push(command),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                // 固定批大小，生产者持续写入也不能形成无界 deferred Vec 或饿死查询。
                for _ in 0..16 {
                    if let Ok(next) = commands.try_recv() {
                        if let Some(existing) = work.iter_mut().rev().find(|old| {
                            matches!(
                                (&**old, &next),
                                (Command::Volume(_), Command::Volume(_))
                                    | (Command::Brightness(_, _), Command::Brightness(_, _))
                            )
                        }) {
                            *existing = next;
                        } else {
                            work.push(next);
                        }
                    } else {
                        break;
                    }
                }
                let mut stopping = false;
                for command in work {
                    match command {
                        Command::Stop => {
                            stopping = true;
                            break;
                        }
                        Command::Refresh { .. } => {}
                        command => {
                            hardware |= matches!(command, Command::Wifi(_) | Command::Bluetooth(_));
                            brightness |= matches!(command, Command::Brightness(_, _));
                            if matches!(command, Command::Media(_)) {
                                artwork = MediaCache::default();
                            }
                            if let Err(error) = execute(command) {
                                let _ = events.send(Event::Error(error.to_string()));
                            }
                        }
                    }
                }
                if stopping {
                    break;
                }
                if !visible.load(Ordering::Acquire) {
                    snapshot = Snapshot::default();
                    artwork = MediaCache::default();
                    counters = Counters::default();
                    last_hardware = Instant::now() - Duration::from_secs(60);
                    continue;
                }
                let current = target.load(Ordering::Acquire);
                hardware |= last_hardware.elapsed() >= Duration::from_secs(10)
                    || snapshot.brightness_monitor != current;
                let next = query(
                    current,
                    true,
                    &mut counters,
                    hardware,
                    brightness || hardware,
                    &snapshot,
                    &mut artwork,
                );
                if hardware {
                    last_hardware = Instant::now();
                }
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
        }
    }
    pub fn send(&self, command: Command) -> bool {
        if let Command::Refresh { monitor, panel } = &command {
            // 控制状态独立于有界队列：队列满时也不能丢失“关闭面板”。
            self.monitor.store(*monitor, Ordering::Release);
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
        Command::Brightness(monitor, value) => set_brightness(HMONITOR(monitor as *mut _), value),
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
    panel: bool,
    counters: &mut Counters,
    hardware: bool,
    brightness: bool,
    previous: &Snapshot,
    artwork: &mut MediaCache,
) -> Snapshot {
    // 只沿用低频硬件字段；快速 API 失败时必须回到未知，不能把旧音量/电量冒充当前值。
    let mut s = Snapshot {
        wifi: previous.wifi,
        wifi_detail: previous.wifi_detail.clone(),
        bluetooth: previous.bluetooth,
        bluetooth_detail: previous.bluetooth_detail.clone(),
        brightness: previous.brightness,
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
    if panel {
        s.brightness_monitor = monitor;
        if brightness {
            s.brightness = query_brightness(HMONITOR(monitor as *mut _));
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
                s.media_position = (timeline.Position().map(|t| t.Duration).unwrap_or(start)
                    - start) as f32
                    / 10_000_000.;
                s.media_duration = (timeline.EndTime().map(|t| t.Duration).unwrap_or(start) - start)
                    as f32
                    / 10_000_000.;
            }
        }
        if !s.media_available {
            *artwork = MediaCache::default();
        }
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
fn query_brightness(monitor: HMONITOR) -> Option<f32> {
    if let Ok(value) = wmi_brightness(monitor, None) {
        return Some(value);
    }
    let monitors = physical(monitor).ok()?;
    for m in &monitors.0 {
        unsafe {
            let (mut low, mut current, mut high) = (0, 0, 0);
            if GetMonitorBrightness(m.hPhysicalMonitor, &mut low, &mut current, &mut high) != 0
                && high > low
            {
                return Some((current.saturating_sub(low)) as f32 / (high - low) as f32);
            }
        }
    }
    None
}
fn set_brightness(monitor: HMONITOR, value: f32) -> Result<()> {
    if wmi_brightness(monitor, Some(value)).is_ok() {
        return Ok(());
    }
    let monitors = physical(monitor)?;
    let mut changed = false;
    for m in &monitors.0 {
        unsafe {
            let (mut low, mut current, mut high) = (0, 0, 0);
            if GetMonitorBrightness(m.hPhysicalMonitor, &mut low, &mut current, &mut high) != 0
                && high > low
            {
                changed |= SetMonitorBrightness(
                    m.hPhysicalMonitor,
                    low + ((high - low) as f32 * value.clamp(0., 1.)).round() as u32,
                ) != 0;
            }
        }
    }
    if changed {
        Ok(())
    } else {
        Err(failed("此显示器不支持硬件亮度，或 DDC/CI 已关闭"))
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
fn wmi_brightness(monitor: HMONITOR, set: Option<f32>) -> Result<f32> {
    unsafe {
        let instance = monitor_instance(monitor)?;
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let svc = locator.ConnectServer(
            &BSTR::from("ROOT\\WMI"),
            &BSTR::new(),
            &BSTR::new(),
            &BSTR::new(),
            0,
            &BSTR::new(),
            None,
        )?;
        CoSetProxyBlanket(
            &svc,
            10,
            0,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        let class_name = if set.is_some() {
            "WmiMonitorBrightnessMethods"
        } else {
            "WmiMonitorBrightness"
        };
        let query = svc.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(format!("SELECT * FROM {class_name}")),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        // 最多查询 16 个实例，单次 Next 500ms；避免错误匹配时误调另一个显示器。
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
            if normalized != instance {
                continue;
            }
            if let Some(level) = set {
                let path = BSTR::try_from(&property(&object, w!("__PATH"))?)?;
                let mut class = None;
                svc.GetObject(
                    &BSTR::from(class_name),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    Some(&mut class),
                    None,
                )?;
                let mut input = None;
                let mut output = None;
                class.ok_or_else(|| failed("缺少亮度 WMI 类"))?.GetMethod(
                    w!("WmiSetBrightness"),
                    0,
                    &mut input,
                    &mut output,
                )?;
                let input = input
                    .ok_or_else(|| failed("缺少亮度方法"))?
                    .SpawnInstance(0)?;
                input.Put(w!("Timeout"), 0, &VARIANT::from(0u32), 0)?;
                input.Put(
                    w!("Brightness"),
                    0,
                    &VARIANT::from((level.clamp(0., 1.) * 100.).round() as u8),
                    0,
                )?;
                let mut out = None;
                svc.ExecMethod(
                    &path,
                    &BSTR::from("WmiSetBrightness"),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    &input,
                    Some(&mut out),
                    None,
                )?;
                if let Some(out) = out
                    && u32::try_from(&property(&out, w!("ReturnValue"))?).unwrap_or(1) != 0
                {
                    return Err(failed("硬件拒绝亮度设置"));
                }
                return Ok(level);
            }
            return Ok(u32::try_from(&property(&object, w!("CurrentBrightness"))?)? as f32 / 100.);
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
