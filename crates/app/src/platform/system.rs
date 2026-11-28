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
use windows::{
    Devices::Radios::*,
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
    pub brightness_name: String,
    pub brightness_detail: String,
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
    brightness_options: Arc<Mutex<daozai_cc_core::config::Brightness>>,
    reprobe: Arc<AtomicBool>,
    probe_once: Arc<AtomicBool>,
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
        let brightness_options =
            Arc::new(Mutex::new(daozai_cc_core::config::Brightness::default()));
        let options = brightness_options.clone();
        let reprobe = Arc::new(AtomicBool::new(false));
        let invalidate = reprobe.clone();
        let probe_once = Arc::new(AtomicBool::new(false));
        let probe = probe_once.clone();
        let started = Instant::now();
        let worker = thread::spawn(move || {
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                let _ = events.send(Event::Error("系统控制线程初始化失败".into()));
                return;
            }
            let mut counters = Counters::default();
            let mut snapshot = Snapshot::default();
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
                if invalidate.swap(false, Ordering::AcqRel) {
                    brightness_control = BrightnessControl::default();
                    last_hardware = Instant::now() - Duration::from_secs(60);
                }
                brightness_control.options =
                    options.lock().unwrap_or_else(|e| e.into_inner()).clone();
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
                        let options_now = options.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        if brightness_control.options != options_now {
                            brightness_control = BrightnessControl {
                                options: options_now,
                                ..Default::default()
                            };
                        }
                        match brightness_control.write(HMONITOR(monitor as *mut _), level, || {
                            target.load(Ordering::Acquire) == monitor
                                && mail.lock().unwrap_or_else(|e| e.into_inner()).revision
                                    == revision
                        }) {
                            Ok(()) => {
                                snapshot.brightness = Some(level);
                                snapshot.brightness_monitor = monitor;
                                snapshot.brightness_revision = revision;
                            }
                            Err(error) if error.code() == E_ABORT => {}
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
                let probe_now = probe.swap(false, Ordering::AcqRel);
                if !visible.load(Ordering::Acquire) {
                    if probe_now {
                        let monitor = target.load(Ordering::Acquire);
                        snapshot.brightness =
                            brightness_control.read(HMONITOR(monitor as *mut _)).ok();
                        snapshot.brightness_monitor = monitor;
                        snapshot.brightness_name = brightness_control.name.clone();
                        snapshot.brightness_detail = brightness_control.detail.clone();
                        let _ = events.send(Event::Snapshot(Box::new(snapshot.clone())));
                    }
                    snapshot = Snapshot::default();
                    counters = Counters::default();
                    last_hardware = Instant::now() - Duration::from_secs(60);
                    if !pending {
                        brightness_control.target = None;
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
            brightness_options,
            reprobe,
            probe_once,
            started,
        }
    }
    pub fn configure_brightness(&self, options: daozai_cc_core::config::Brightness) {
        let mut old = self
            .brightness_options
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *old != options {
            *old = options;
            drop(old);
            self.invalidate_brightness(false);
        }
    }
    pub fn reprobe(&self) {
        self.invalidate_brightness(true);
    }
    pub fn topology_changed(&self) {
        self.invalidate_brightness(false);
    }
    fn invalidate_brightness(&self, once: bool) {
        let mut mail = self
            .brightness_mail
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        mail.values.clear();
        mail.revision = mail.revision.wrapping_add(1);
        mail.settle_until = 0;
        drop(mail);
        self.reprobe.store(true, Ordering::Release);
        if once {
            self.probe_once.store(true, Ordering::Release);
        }
        let _ = self.tx.try_send(Command::Wake);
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
        _ => Ok(()),
    }
}

fn query(
    monitor: isize,
    counters: &mut Counters,
    hardware: bool,
    brightness: bool,
    previous: &Snapshot,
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
        brightness_name: previous.brightness_name.clone(),
        brightness_detail: previous.brightness_detail.clone(),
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
    s.brightness_name = brightness_control.name.clone();
    s.brightness_detail = brightness_control.detail.clone();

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
            for monitor in &self.0 {
                let handle = monitor.hPhysicalMonitor;
                if !handle.is_invalid() {
                    let _ = DestroyPhysicalMonitor(handle);
                }
            }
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
        let mut monitors = Physical(vec![PHYSICAL_MONITOR::default(); count as usize]);
        GetPhysicalMonitorsFromHMONITOR(monitor, &mut monitors.0)?;
        Ok(monitors)
    }
}
#[derive(Default)]
struct BrightnessControl {
    monitor: isize,
    target: Option<BrightnessTarget>,
    options: daozai_cc_core::config::Brightness,
    failed_at: Option<Instant>,
    name: String,
    detail: String,
}
enum BrightnessTarget {
    Wmi {
        service: IWbemServices,
        reading_path: BSTR,
        path: BSTR,
        input: IWbemClassObject,
        last: u8,
    },
    Ddc {
        monitors: Physical,
        ranges: Vec<(usize, u32, u32, u32)>,
        vcp: bool,
    },
}
impl BrightnessControl {
    fn prepare(&mut self, monitor: HMONITOR) -> Result<()> {
        if self.monitor != monitor.0 as isize {
            self.monitor = monitor.0 as isize;
            self.target = None;
            self.failed_at = None;
        }
        if self.target.is_some() {
            return Ok(());
        }
        if self
            .failed_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
        {
            return Err(failed(&self.detail));
        }
        self.name.clear();
        let opened = super::display::select(monitor, self.options.target).and_then(|target| {
            self.name = target.name.clone();
            BrightnessTarget::open(&target, self.options.physical_index)
        });
        match opened {
            Ok(target) => {
                self.detail = match &target {
                    BrightnessTarget::Wmi { .. } => "WMI 内屏背光",
                    BrightnessTarget::Ddc { vcp: true, .. } => "DDC/CI VCP 0x10",
                    _ => "DDC/CI 硬件亮度",
                }
                .into();
                self.target = Some(target);
                self.failed_at = None;
                Ok(())
            }
            Err(e) => {
                self.detail = e.message();
                self.failed_at = Some(Instant::now());
                Err(e)
            }
        }
    }
    fn read(&mut self, monitor: HMONITOR) -> Result<f32> {
        let cached = self.target.is_some() && self.monitor == monitor.0 as isize;
        self.prepare(monitor)?;
        if !cached {
            return self.target.as_ref().unwrap().cached();
        }
        let result = self.target.as_mut().unwrap().read();
        if let Err(e) = &result {
            self.detail = e.message();
            self.target = None;
            self.failed_at = Some(Instant::now());
        }
        result
    }
    fn write(&mut self, monitor: HMONITOR, level: f32, valid: impl Fn() -> bool) -> Result<()> {
        if !valid() {
            return Err(Error::from_hresult(E_ABORT));
        }
        self.prepare(monitor)?;
        if !valid() {
            return Err(Error::from_hresult(E_ABORT));
        }
        let result = self.target.as_mut().unwrap().write(level);
        if let Err(e) = &result {
            self.detail = e.message();
            self.target = None;
            self.failed_at = Some(Instant::now());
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
    fn open(target: &super::display::Target, physical_index: Option<usize>) -> Result<Self> {
        let wmi_error = if target.internal {
            match Self::open_wmi(target) {
                Ok(wmi) => return Ok(wmi),
                Err(e) => Some(e.message()),
            }
        } else {
            None
        };
        let monitors = physical(HMONITOR(target.monitor as *mut _)).map_err(|e| {
            failed(&format!(
                "{}；DDC 枚举失败：{}",
                wmi_error.as_deref().unwrap_or("外接屏"),
                e.code()
            ))
        })?;
        let index = match physical_index {
            Some(i) if i < monitors.0.len() => i,
            None if monitors.0.len() == 1 => 0,
            _ => return Err(failed("多个物理目标或编号失效，请在设置明确选择物理目标")),
        };
        let handle = monitors.0[index].hPhysicalMonitor;
        let (mut low, mut current, mut high) = (0, 0, 0);
        if unsafe { GetMonitorBrightness(handle, &mut low, &mut current, &mut high) } != 0
            && high > low
            && current >= low
            && current <= high
        {
            return Ok(Self::Ddc {
                monitors,
                ranges: vec![(index, low, high, current)],
                vcp: false,
            });
        }
        if unsafe {
            GetVCPFeatureAndVCPFeatureReply(handle, 0x10, None, &mut current, Some(&mut high))
        } != 0
            && high > 0
            && current <= high
        {
            return Ok(Self::Ddc {
                monitors,
                ranges: vec![(index, 0, high, current)],
                vcp: true,
            });
        }
        Err(failed(&format!(
            "{}；DDC/CI 无响应或范围无效，请检查显示器菜单/连接线",
            wmi_error.as_deref().unwrap_or("外接屏不提供 WMI 背光")
        )))
    }
    fn open_wmi(target: &super::display::Target) -> Result<Self> {
        unsafe {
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
            let readings = wmi_objects(&service, "WmiMonitorBrightness")?;
            let methods = wmi_objects(&service, "WmiMonitorBrightnessMethods")?;
            let paired: Vec<_> = readings
                .into_iter()
                .filter(|(name, _)| methods.iter().any(|(m, _)| m == name))
                .collect();
            let names: Vec<_> = paired.iter().map(|(name, _)| name.clone()).collect();
            let selected = &paired[daozai_cc_core::brightness::select(
                &names,
                &target.instance,
                target.internal,
            )
            .ok_or_else(|| failed("WMI 实例未匹配或存在多个活动实例；请重新检测"))?];
            let instance = selected.0.clone();
            let reading_path = BSTR::try_from(&property(&selected.1, w!("__PATH"))?)?;
            let object = &methods
                .iter()
                .find(|(name, _)| name == &instance)
                .unwrap()
                .1;
            let path = BSTR::try_from(&property(object, w!("__PATH"))?)?;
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
                reading_path,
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
                reading_path,
                last,
                ..
            } => unsafe {
                let mut object = None;
                service.GetObject(
                    reading_path,
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    Some(&mut object),
                    None,
                )?;
                let object = object.ok_or_else(|| failed("WMI 背光实例已断开"))?;
                let value = u32::try_from(&property(&object, w!("CurrentBrightness"))?)?;
                if value > 100 {
                    return Err(failed("背光返回无效范围"));
                }
                *last = value as u8;
                Ok(value as f32 / 100.)
            },
            Self::Ddc {
                monitors,
                ranges,
                vcp,
            } => {
                let mut result = None;
                for (index, low, high, last) in ranges {
                    let mut current = 0;
                    if unsafe {
                        if *vcp {
                            GetVCPFeatureAndVCPFeatureReply(
                                monitors.0[*index].hPhysicalMonitor,
                                0x10,
                                None,
                                &mut current,
                                Some(high),
                            )
                        } else {
                            GetMonitorBrightness(
                                monitors.0[*index].hPhysicalMonitor,
                                low,
                                &mut current,
                                high,
                            )
                        }
                    } != 0
                        && *high > *low
                        && current >= *low
                        && current <= *high
                    {
                        *last = current;
                        result.get_or_insert(
                            current.saturating_sub(*low) as f32 / (*high - *low) as f32,
                        );
                    }
                }
                result.ok_or_else(|| failed("DDC/CI 无响应或返回无效亮度范围"))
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
            Self::Ddc {
                monitors,
                ranges,
                vcp,
            } => {
                for (index, low, high, last) in ranges {
                    let native =
                        *low + ((*high - *low) as f32 * level.clamp(0., 1.)).round() as u32;
                    if native == *last {
                        continue;
                    }
                    // 使用探测时缓存的范围，只 Set，不在每次拖动写之前/之后 Get。
                    if unsafe {
                        if *vcp {
                            SetVCPFeature(monitors.0[*index].hPhysicalMonitor, 0x10, native)
                        } else {
                            SetMonitorBrightness(monitors.0[*index].hPhysicalMonitor, native)
                        }
                    } == 0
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
fn wmi_objects(service: &IWbemServices, class: &str) -> Result<Vec<(String, IWbemClassObject)>> {
    unsafe {
        let query = service.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(format!("SELECT * FROM {class}")),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        let mut result = Vec::new();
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
            if property(&object, w!("Active"))
                .and_then(|v| bool::try_from(&v))
                .ok()
                != Some(true)
            {
                continue;
            }
            let name = BSTR::try_from(&property(&object, w!("InstanceName"))?)?
                .to_string()
                .to_lowercase();
            let normalized = daozai_cc_core::brightness::wmi_name(&name);
            result.push((normalized, object));
        }
        Ok(result)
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

// 编号：4：修改
// 主要修改内容：媒体移至独立事件服务；亮度拓扑/内屏唯一实例回退、明确物理目标、VCP及60秒失败缓存。
// 修改目的：修复内屏匹配失败，显示真实原因，外屏绝不暗调内屏。
// 完成后简述：保留250/350/700ms与拖动暂停，重探取消旧待写，隐藏释放句柄。
