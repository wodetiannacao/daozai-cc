//! 二级列表只在选择页可见时查询；操作/结果都有容量和代次上限。
use super::{
    util::*,
    wake::{Sender, Wake},
};
use daozai_cc_core::devices::{Kind, MAX_ROWS, Selection};
use std::{
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Devices::{Bluetooth::BluetoothLEDevice, Enumeration::DeviceInformation},
    Foundation::IPropertyValue,
    Win32::{
        Devices::{Bluetooth::*, FunctionDiscovery::PKEY_Device_FriendlyName},
        Foundation::*,
        Media::Audio::*,
        NetworkManagement::WiFi::*,
        System::{Com::*, WinRT::*},
    },
    core::*,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Operation {
    Wifi {
        interface: GUID,
        profile: String,
        ssid: Vec<u8>,
        bss: i32,
        connected: bool,
        secured: bool,
    },
    Output(String),
    Settings(Kind),
}
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub title: String,
    pub detail: String,
    pub active: bool,
    pub operation: Operation,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub kind: Kind,
    pub rows: Vec<Row>,
    pub status: String,
}
pub struct Event {
    pub kind: Kind,
    pub epoch: u64,
    pub page: Page,
    pub fallback: bool,
}
enum Request {
    Wake,
    Run(u64, Operation),
    Stop,
}
pub struct Worker {
    tx: SyncSender<Request>,
    pub rx: Receiver<Event>,
    selection: Arc<Mutex<Selection>>,
}
impl Worker {
    pub fn start(wake: Wake) -> Self {
        let (tx, commands) = mpsc::sync_channel(8);
        let (events, rx) = Sender::channel(4, wake);
        let selection = Arc::new(Mutex::new(Selection::default()));
        let state = selection.clone();
        thread::spawn(move || {
            let init_failed = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err();
            let mut next = Instant::now();
            let mut old = None;
            let mut last: Option<(u64, Page)> = None;
            loop {
                let active = *state.lock().unwrap_or_else(|e| e.into_inner());
                let request = if active.kind.is_some() {
                    commands.recv_timeout(next.saturating_duration_since(Instant::now()))
                } else {
                    commands
                        .recv()
                        .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                };
                let mut refresh = false;
                let mut operation_epoch = None;
                let mut failure = None;
                let mut fallback = false;
                match request {
                    Ok(Request::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Ok(Request::Run(epoch, operation)) => {
                        let selected = *state.lock().unwrap_or_else(|e| e.into_inner());
                        if selected.epoch == epoch && selected.kind.is_some() {
                            operation_epoch = Some(epoch);
                            let result = if init_failed {
                                Err(failed("系统列表线程初始化失败"))
                            } else {
                                execute(&operation)
                            };
                            if let Err(e) = result {
                                failure = Some(format!("操作失败：{e}；请使用系统设置"));
                                fallback = true;
                            }
                            refresh = true;
                        }
                    }
                    Ok(Request::Wake) => refresh = true,
                    Err(mpsc::RecvTimeoutError::Timeout) => refresh = true,
                }
                let selected = *state.lock().unwrap_or_else(|e| e.into_inner());
                if operation_epoch.is_some_and(|epoch| epoch != selected.epoch) {
                    failure = None;
                    fallback = false;
                }
                let Some(kind) = selected.kind else {
                    last = None;
                    old = None;
                    continue;
                };
                let newly_opened = old != Some(selected.epoch);
                old = Some(selected.epoch);
                if !refresh && !newly_opened && Instant::now() < next {
                    continue;
                }
                let response = if init_failed {
                    Err(failed("系统列表线程初始化失败"))
                } else {
                    query(kind, newly_opened)
                };
                let mut page = match response {
                    Ok(page) => page,
                    Err(e) => Page {
                        kind,
                        rows: Vec::new(),
                        status: format!("列表不可用：{e}；可打开系统设置"),
                    },
                };
                if let Some(error) = failure {
                    page.status = error;
                } else if operation_epoch.is_some() {
                    page.status = "请求已提交；连接/默认输出以系统报告的实际状态为准".into();
                }
                next = Instant::now() + Duration::from_secs(5);
                if !state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .accepts(kind, selected.epoch)
                {
                    continue;
                }
                if fallback
                    || last
                        .as_ref()
                        .is_none_or(|(epoch, old)| *epoch != selected.epoch || old != &page)
                {
                    last = Some((selected.epoch, page.clone()));
                    if events
                        .send(Event {
                            kind,
                            epoch: selected.epoch,
                            page,
                            fallback,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
            if !init_failed {
                unsafe {
                    RoUninitialize();
                }
            }
        });
        Self { tx, rx, selection }
    }
    pub fn select(&self, kind: Option<Kind>) -> u64 {
        let epoch = self
            .selection
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .select(kind);
        let _ = self.tx.try_send(Request::Wake);
        epoch
    }
    pub fn run(&self, epoch: u64, operation: Operation) -> bool {
        self.tx.try_send(Request::Run(epoch, operation)).is_ok()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.select(None);
        let _ = self.tx.try_send(Request::Stop);
    }
}
fn failed(text: &str) -> Error {
    Error::new(E_FAIL, text)
}
fn text(units: &[u16]) -> String {
    String::from_utf16_lossy(&units[..units.iter().position(|c| *c == 0).unwrap_or(units.len())])
        .chars()
        .take(200)
        .collect()
}
struct Wlan(HANDLE);
impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.0, None);
        }
    }
}
fn wlan() -> Result<Wlan> {
    unsafe {
        let (mut version, mut handle) = (0, HANDLE::default());
        let code = WlanOpenHandle(2, None, &mut version, &mut handle);
        if code != 0 {
            return Err(failed("无法访问 WLAN 服务/权限"));
        }
        Ok(Wlan(handle))
    }
}
struct Memory(*mut std::ffi::c_void);
impl Drop for Memory {
    fn drop(&mut self) {
        unsafe {
            WlanFreeMemory(self.0);
        }
    }
}
fn interfaces(handle: HANDLE) -> Result<Vec<GUID>> {
    unsafe {
        let mut list = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, None, &mut list) != 0 || list.is_null() {
            return Err(failed("无法枚举 Wi-Fi 适配器"));
        }
        let _guard = Memory(list as _);
        Ok(std::slice::from_raw_parts(
            (*list).InterfaceInfo.as_ptr(),
            (*list).dwNumberOfItems as usize,
        )
        .iter()
        .take(8)
        .map(|i| i.InterfaceGuid)
        .collect())
    }
}
fn wifi(scan: bool) -> Result<Page> {
    let service = wlan()?;
    let mut rows = Vec::new();
    let mut denied = false;
    for interface in interfaces(service.0)? {
        if scan {
            unsafe {
                WlanScan(service.0, &interface, None, None, None);
            }
        }
        let mut list = std::ptr::null_mut();
        if unsafe { WlanGetAvailableNetworkList(service.0, &interface, 0, None, &mut list) } != 0
            || list.is_null()
        {
            denied = true;
            continue;
        }
        let _guard = Memory(list as _);
        for network in unsafe {
            std::slice::from_raw_parts((*list).Network.as_ptr(), (*list).dwNumberOfItems as usize)
        }
        .iter()
        .take(256)
        {
            let ssid = network.dot11Ssid.ucSSID[..(network.dot11Ssid.uSSIDLength as usize).min(32)]
                .to_vec();
            if ssid.is_empty() {
                continue;
            }
            let title = String::from_utf8_lossy(&ssid).into_owned();
            let connected = network.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0;
            let profile = String::from_utf16_lossy(
                &network.strProfileName[..network
                    .strProfileName
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(network.strProfileName.len())],
            );
            let secured = network.bSecurityEnabled.as_bool();
            let detail = format!(
                "{} · 信号 {}% · {}",
                if connected {
                    "已连接，点击断开"
                } else if !profile.is_empty() {
                    "已保存，点击连接"
                } else if secured {
                    "需要密码，打开系统设置"
                } else {
                    "开放网络，点击连接"
                },
                network.wlanSignalQuality.min(100),
                if secured { "安全网络" } else { "无加密" }
            );
            let operation = if !connected && secured && profile.is_empty() {
                Operation::Settings(Kind::Wifi)
            } else {
                Operation::Wifi {
                    interface,
                    profile,
                    ssid,
                    bss: network.dot11BssType.0,
                    connected,
                    secured,
                }
            };
            if rows
                .iter()
                .any(|r: &Row| r.title == title && r.operation == operation)
            {
                continue;
            }
            rows.push(Row {
                title,
                detail,
                active: connected,
                operation,
            });
            if rows.len() >= MAX_ROWS {
                break;
            }
        }
        if rows.len() >= MAX_ROWS {
            break;
        }
    }
    rows.sort_by(|a, b| b.active.cmp(&a.active).then(a.title.cmp(&b.title)));
    Ok(Page {
        kind: Kind::Wifi,
        status: if denied {
            "部分适配器读取失败；可能需要 Windows 位置权限".into()
        } else if rows.is_empty() {
            "没有可用网络；请检查适配器/无线开关或系统位置权限".into()
        } else {
            "保存的网络可直接连接；密码在系统设置输入".into()
        },
        rows,
    })
}
fn bluetooth() -> Result<Page> {
    let mut rows = Vec::new();
    unsafe {
        let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnConnected: TRUE,
            fReturnAuthenticated: TRUE,
            fReturnRemembered: TRUE,
            fIssueInquiry: FALSE,
            ..Default::default()
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if let Ok(search) = BluetoothFindFirstDevice(&params, &mut info) {
            loop {
                rows.push(Row {
                    title: text(&info.szName),
                    detail: if info.fConnected.as_bool() {
                        "已连接 · 点击到系统设置断开"
                    } else {
                        "已配对 · 点击到系统设置连接"
                    }
                    .into(),
                    active: info.fConnected.as_bool(),
                    operation: Operation::Settings(Kind::Bluetooth),
                });
                if rows.len() >= MAX_ROWS || BluetoothFindNextDevice(search, &mut info).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(search);
        }
    }
    let list = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
        .and_then(|query| DeviceInformation::FindAllAsyncAqsFilter(&query))
        .and_then(|op| op.join());
    if let Ok(list) = list {
        for device in list.into_iter().take(MAX_ROWS) {
            if rows.len() >= MAX_ROWS {
                break;
            }
            let Ok(name) = device.Name() else {
                continue;
            };
            let name = name.to_string().chars().take(200).collect::<String>();
            if rows.iter().any(|r| r.title == name) {
                continue;
            }
            let connected = device
                .Properties()
                .and_then(|p| p.Lookup(&HSTRING::from("System.Devices.Aep.IsConnected")))
                .and_then(|v| v.cast::<IPropertyValue>())
                .and_then(|v| v.GetBoolean())
                .ok();
            rows.push(Row {
                title: name,
                detail: match connected {
                    Some(true) => "已连接 · 在系统设置断开",
                    Some(false) => "已配对 · 在系统设置连接",
                    None => "已配对 · 连接状态未知，打开设置",
                }
                .into(),
                active: connected == Some(true),
                operation: Operation::Settings(Kind::Bluetooth),
            });
        }
    }
    rows.sort_by(|a, b| b.active.cmp(&a.active).then(a.title.cmp(&b.title)));
    let status = if rows.is_empty() {
        "未读取到已配对设备；请检查适配器/权限并打开系统设置"
    } else {
        "连接/断开由 Windows 按设备类型处理；点击设备打开设置"
    }
    .into();
    Ok(Page {
        kind: Kind::Bluetooth,
        rows,
        status,
    })
}
unsafe fn endpoint_id(device: &IMMDevice) -> Result<String> {
    let value = device.GetId()?;
    let result = value.to_string();
    CoTaskMemFree(Some(value.0 as _));
    Ok(result?)
}
fn audio() -> Result<Page> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let default = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .and_then(|d| endpoint_id(&d))
            .unwrap_or_default();
        let list = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let mut rows = Vec::new();
        for index in 0..list.GetCount()?.min(MAX_ROWS as u32) {
            let device = list.Item(index)?;
            let id = endpoint_id(&device)?;
            let name = device
                .OpenPropertyStore(STGM_READ)?
                .GetValue(&PKEY_Device_FriendlyName)?
                .to_string();
            let active = id == default;
            rows.push(Row {
                title: name.chars().take(200).collect(),
                detail: if active {
                    "当前默认输出"
                } else {
                    "点击设为默认输出"
                }
                .into(),
                active,
                operation: Operation::Output(id),
            });
        }
        rows.sort_by(|a, b| b.active.cmp(&a.active).then(a.title.cmp(&b.title)));
        Ok(Page {
            kind: Kind::Audio,
            rows,
            status: "切换默认播放输出；应用独占/单独指定的输出可能保持原设备".into(),
        })
    }
}
fn query(kind: Kind, scan: bool) -> Result<Page> {
    match kind {
        Kind::Wifi => wifi(scan),
        Kind::Bluetooth => bluetooth(),
        Kind::Audio => audio(),
    }
}
fn execute(operation: &Operation) -> Result<()> {
    match operation {
        Operation::Settings(_) => Err(failed("请在系统设置处理")),
        Operation::Output(id) => set_output(id),
        Operation::Wifi {
            interface,
            profile,
            ssid,
            bss,
            connected,
            secured,
        } => {
            let service = wlan()?;
            if !interfaces(service.0)?.contains(interface) {
                return Err(failed("Wi-Fi 适配器已移除"));
            }
            let code = if *connected {
                unsafe {
                    let mut bytes = 0;
                    let mut raw = std::ptr::null_mut();
                    if WlanQueryInterface(
                        service.0,
                        interface,
                        wlan_intf_opcode_current_connection,
                        None,
                        &mut bytes,
                        &mut raw,
                        None,
                    ) != 0
                        || raw.is_null()
                    {
                        return Err(failed("网络状态已变化，请刷新列表"));
                    }
                    let _guard = Memory(raw);
                    if (bytes as usize) < std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
                        return Err(failed("网络状态不可用"));
                    }
                    let active = &(*(raw as *const WLAN_CONNECTION_ATTRIBUTES))
                        .wlanAssociationAttributes
                        .dot11Ssid;
                    if &active.ucSSID[..(active.uSSIDLength as usize).min(32)] != ssid.as_slice() {
                        return Err(failed("连接网络已变化，请刷新后再断开"));
                    }
                    WlanDisconnect(service.0, interface, None)
                }
            } else {
                if *secured && profile.is_empty() {
                    return Err(failed("此网络需要在系统设置输入密码"));
                }
                let wide = wide(profile);
                let mut network = DOT11_SSID {
                    uSSIDLength: ssid.len() as u32,
                    ..Default::default()
                };
                network.ucSSID[..ssid.len()].copy_from_slice(ssid);
                let saved = !profile.is_empty();
                let params = WLAN_CONNECTION_PARAMETERS {
                    wlanConnectionMode: if saved {
                        wlan_connection_mode_profile
                    } else {
                        wlan_connection_mode_discovery_unsecure
                    },
                    strProfile: if saved {
                        PCWSTR(wide.as_ptr())
                    } else {
                        PCWSTR::null()
                    },
                    pDot11Ssid: if saved {
                        std::ptr::null_mut()
                    } else {
                        &mut network
                    },
                    dot11BssType: DOT11_BSS_TYPE(*bss),
                    ..Default::default()
                };
                unsafe { WlanConnect(service.0, interface, &params, None) }
            };
            if code != 0 {
                Err(failed("系统拒绝 Wi-Fi 请求；检查配置、权限或适配器"))
            } else {
                Ok(())
            }
        }
    }
}
// Windows 没有公开的设置默认端点 API；仅对本机选中的有效输出使用常见 IPolicyConfig。
// vtable 的十个前置方法不调用，SetDefaultEndpoint 位于 IUnknown 之后第 11 个槽位。
windows_core::imp::define_interface!(
    PolicyConfig,
    PolicyConfig_Vtbl,
    0xf8679f50_850a_41cf_9c72_430f290290c8
);
#[repr(C)]
pub struct PolicyConfig_Vtbl {
    base: windows_core::IUnknown_Vtbl,
    reserved: [usize; 10],
    set_default: unsafe extern "system" fn(*mut std::ffi::c_void, PCWSTR, ERole) -> HRESULT,
    visibility: usize,
}
fn set_output(id: &str) -> Result<()> {
    unsafe {
        let name = wide(id);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)?;
        let endpoint = enumerator.GetDevice(PCWSTR(name.as_ptr()))?;
        if endpoint.GetState()? != DEVICE_STATE_ACTIVE {
            return Err(failed("输出设备已断开"));
        }
        let policy: PolicyConfig = CoCreateInstance(
            &GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9),
            None,
            CLSCTX_INPROC_SERVER,
        )?;
        for role in [eConsole, eMultimedia, eCommunications] {
            (Interface::vtable(&policy).set_default)(
                Interface::as_raw(&policy),
                PCWSTR(name.as_ptr()),
                role,
            )
            .ok()?;
        }
        Ok(())
    }
}

// 编号：1：新增
// 主要修改内容：有界、按页代次的 Wi-Fi/已配对蓝牙/音频输出列表；WLAN 连接/断开和默认输出切换。
// 修改目的：箭头二级面板可操作，权限/驱动失败回系统设置，不常驻扫描。
// 完成后简述：仅可见页立即和 5 秒查询，关闭 recv 阻塞；蓝牙通用连接不伪造成功，委托 Windows 设置。
