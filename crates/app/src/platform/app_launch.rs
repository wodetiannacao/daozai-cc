//! 显式应用身份与用户选择的启动目标；不解释通知载荷中的命令行。
use super::util::*;
use daozai_cc_core::{
    activation::{self, Identity},
    config::{LaunchKind, PinnedApp},
    model::App,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            Com::{StructuredStorage::PropVariantToStringAlloc, *},
            Environment::ExpandEnvironmentStringsW,
        },
        UI::{
            Shell::{Common::COMDLG_FILTERSPEC, PropertiesSystem::*, *},
            WindowsAndMessaging::*,
        },
    },
    core::*,
};
fn error(text: &str) -> Error {
    Error::new(E_FAIL, text)
}
fn expanded(path: &str) -> Result<String> {
    if path.is_empty() {
        return Ok(String::new());
    }
    unsafe {
        let src = wide(path);
        let size = ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), None);
        if size == 0 || size > 32768 {
            return Err(error("启动路径无效"));
        }
        let mut out = vec![0u16; size as usize];
        if ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), Some(&mut out)) != size {
            return Err(error("无法展开启动路径"));
        }
        let path = std::path::PathBuf::from(String::from_utf16_lossy(&out[..size as usize - 1]));
        if path.is_absolute() {
            Ok(path.to_string_lossy().into_owned())
        } else {
            let exe = std::env::current_exe().map_err(|_| error("无法解析相对启动目标"))?;
            Ok(exe
                .parent()
                .ok_or_else(|| error("无法解析程序目录"))?
                .join(path)
                .to_string_lossy()
                .into_owned())
        }
    }
}
pub fn from_app(app: &App) -> Result<PinnedApp> {
    if app.aumid.is_empty() && app.exe.is_empty() {
        return Err(error("应用未提供可固定身份"));
    }
    let aumid = app.aumid.clone();
    let kind = if aumid.contains('!') {
        LaunchKind::Aumid
    } else {
        LaunchKind::Exe
    };
    let target = if kind == LaunchKind::Aumid {
        aumid.clone()
    } else {
        app.exe.clone()
    };
    if target.is_empty() {
        return Err(error("无法解析启动目标，请在设置选择 EXE/快捷方式"));
    }
    Ok(PinnedApp {
        id: app.key.strip_prefix("pin:").unwrap_or(&app.key).into(),
        name: app.name.clone(),
        aumid,
        exe: app.exe.clone(),
        launch_kind: kind,
        launch_target: target,
        arguments: String::new(),
    })
}
pub fn choose(parent: HWND) -> Result<Option<PinnedApp>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("选择要固定的 EXE 或快捷方式"))?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("应用或快捷方式"),
            pszSpec: w!("*.exe;*.lnk"),
        }])?;
        dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)?;
        if let Err(e) = dialog.Show(Some(parent)) {
            if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(None);
            }
            return Err(e);
        }
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0 as _));
        let path = path?;
        let mut exe = path.clone();
        let mut aumid = String::new();
        let shortcut = path.to_ascii_lowercase().ends_with(".lnk");
        if shortcut {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?
                .Load(PCWSTR(wide(&path).as_ptr()), STGM_READ)?;
            let mut buf = [0u16; 32768];
            let _ = link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
            exe = String::from_utf16_lossy(
                &buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())],
            );
            if let Ok(props) = link.cast::<IPropertyStore>() {
                let mut key = PROPERTYKEY::default();
                if PSGetPropertyKeyFromName(w!("System.AppUserModel.ID"), &mut key).is_ok()
                    && let Ok(value) = props
                        .GetValue(&key)
                        .and_then(|v| PropVariantToStringAlloc(&v))
                {
                    aumid = value.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(value.0 as _));
                }
            }
        }
        if !exe.is_empty() {
            exe = expanded(&exe)?;
        }
        let name = std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "固定应用".into());
        if exe.is_empty() && aumid.is_empty() {
            return Err(error("快捷方式未提供可匹配的 EXE/AUMID"));
        }
        let id = if !aumid.is_empty() {
            format!("aumid:{}", aumid.to_lowercase())
        } else {
            format!("exe:{}", daozai_cc_core::model::normalize_exe(&exe))
        };
        Ok(Some(PinnedApp {
            id,
            name,
            aumid,
            exe,
            launch_kind: if shortcut {
                LaunchKind::Shortcut
            } else {
                LaunchKind::Exe
            },
            launch_target: path,
            arguments: String::new(),
        }))
    }
}
pub fn runtime_pins(pins: &[PinnedApp]) -> Vec<PinnedApp> {
    pins.iter()
        .map(|p| {
            let mut p = p.clone();
            if let Ok(path) = expanded(&p.exe) {
                p.exe = path;
            }
            p
        })
        .collect()
}
pub fn media_window(source: &str, apps: &[App]) -> Option<daozai_cc_core::model::AppWindow> {
    if let Some(w) = apps
        .iter()
        .find(|a| activation::matches(source, a))
        .and_then(|a| a.windows.first())
    {
        return Some(w.clone());
    }
    if source.to_ascii_lowercase().ends_with(".exe") && !source.contains(['\\', '/', ':']) {
        let matching: Vec<_> = apps
            .iter()
            .filter(|a| {
                a.exe
                    .rsplit('\\')
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case(source))
            })
            .collect();
        if matching.len() == 1 {
            return matching[0].windows.first().cloned();
        }
    }
    None
}
pub fn activate_aumid(id: &str) -> Result<()> {
    if !matches!(activation::identity(id), Some(Identity::Aumid(_))) {
        return Err(error("通知来源身份无效"));
    }
    unsafe {
        let manager: IApplicationActivationManager =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
        manager.ActivateApplication(PCWSTR(wide(id).as_ptr()), PCWSTR::null(), AO_NONE)?;
        Ok(())
    }
}
pub fn shell_identity(id: &str) -> Result<()> {
    if !matches!(activation::identity(id), Some(Identity::Aumid(_))) {
        return Err(error("通知来源身份无效"));
    }
    let path = format!("shell:AppsFolder\\{id}");
    unsafe {
        let _: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide(&path).as_ptr()), None)?;
    }
    open_uri(&path)
}
pub fn launch(pin: &PinnedApp) -> Result<()> {
    if pin.launch_kind == LaunchKind::Aumid {
        return activate_aumid(&pin.launch_target).or_else(|_| shell_identity(&pin.launch_target));
    }
    let path = expanded(&pin.launch_target)?;
    let valid = match pin.launch_kind {
        LaunchKind::Exe => path.to_ascii_lowercase().ends_with(".exe"),
        LaunchKind::Shortcut => path.to_ascii_lowercase().ends_with(".lnk"),
        _ => false,
    };
    if !valid || !std::path::Path::new(&path).is_file() {
        return Err(error("固定目标已失效，请在设置重新选择"));
    }
    unsafe {
        let file = wide(&path);
        let args = wide(&pin.arguments);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("open"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info)
    }
}
// 编号：1：新增
// 主要修改内容：应用固定的文件选择/快捷方式身份解析、显式 EXE/快捷方式/AUMID 启动。
// 修改目的：离线固定项可启动，通知激活只使用已验证来源，不执行 toast launch 文本。
// 完成后简述：路径运行时展开，失败保留配置并提示，不操作任务栏。

/// 日志只在用户点击时写，单文件256KiB、上一份256KiB；不接收通知正文/歌词。
struct NoticeLog(Option<std::path::PathBuf>);
impl NoticeLog {
    fn new() -> Self {
        Self(
            known_folder(&FOLDERID_LocalAppData)
                .ok()
                .map(|p| p.join("DaozaiCC").join("logs").join("notice-activate.log")),
        )
    }
    fn write(&self, text: &str) {
        use std::{fs, io::Write};
        let Some(path) = &self.0 else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        let clean: String = text
            .chars()
            .take(4096)
            .flat_map(char::escape_debug)
            .collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let line = format!("{now} {clean}\n");
        if fs::metadata(path).is_ok_and(|m| m.len() + line.len() as u64 > 256 * 1024) {
            let previous = path.with_file_name("notice-activate.previous.log");
            if previous.exists() && fs::remove_file(&previous).is_err() {
                return;
            }
            if fs::rename(path, previous).is_err() {
                return;
            }
        }
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}
fn explorer_identity(id: &str) -> Result<()> {
    if !matches!(activation::identity(id), Some(Identity::Aumid(_))) {
        return Err(error("无效AppsFolder身份"));
    }
    let object = format!("shell:AppsFolder\\{id}");
    unsafe {
        let _: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide(&object).as_ptr()), None)?;
        // 固定系统目录，不从PATH/当前目录寻找exe；参数只有已验证的单个Shell对象。
        let explorer = known_folder(&FOLDERID_Windows)?.join("explorer.exe");
        let file = wide(&explorer.to_string_lossy());
        let args = wide(&format!("\"{object}\""));
        ShellExecuteExW(&mut SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        })
    }
}
struct Registered {
    id: String,
    exe: String,
}
/// 点击时有限枚举AppsFolder，桥接Handler/显示名/已安装启动对象；无常驻安装扫描。
fn registered(source: &str, name: &str) -> Result<Option<Registered>> {
    unsafe fn owned(value: Result<PWSTR>) -> String {
        let Ok(value) = value else {
            return String::new();
        };
        let text = unsafe { value.to_string() }.unwrap_or_default();
        unsafe {
            CoTaskMemFree(Some(value.0 as _));
        }
        text
    }
    unsafe fn property(item: &IShellItem2, name: PCWSTR) -> String {
        let mut key = PROPERTYKEY::default();
        if unsafe { PSGetPropertyKeyFromName(name, &mut key) }.is_err() {
            return String::new();
        }
        unsafe { owned(item.GetString(&key)) }
    }
    unsafe {
        let root: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)?;
        let items: IEnumShellItems = root.BindToHandler(None, &BHID_EnumItems)?;
        let start = std::time::Instant::now();
        let mut names = Vec::new();
        let mut complete = false;
        for _ in 0..512 {
            if start.elapsed() > std::time::Duration::from_millis(300) {
                break;
            }
            let mut next = [None];
            let mut fetched = 0;
            items.Next(&mut next, Some(&mut fetched))?;
            let Some(item) = next[0].take().filter(|_| fetched > 0) else {
                complete = true;
                break;
            };
            let item2: IShellItem2 = item.cast()?;
            let id = property(&item2, w!("System.AppUserModel.ID"));
            if !matches!(activation::identity(&id), Some(Identity::Aumid(_))) {
                continue;
            }
            let display = owned(item.GetDisplayName(SIGDN_NORMALDISPLAY));
            let exe = property(&item2, w!("System.Link.TargetParsingPath"));
            let entry = Registered {
                id: id.clone(),
                exe,
            };
            if id.eq_ignore_ascii_case(source) {
                return Ok(Some(entry));
            }
            if activation::distinctive(name)
                && activation::name_key(&display) == activation::name_key(name)
                && names.len() < 2
            {
                names.push(entry);
            }
        }
        // 不完整枚举不能证明名称唯一，精确ID仍可使用。
        if !complete {
            return Ok(None);
        }
        Ok(if names.len() == 1 { names.pop() } else { None })
    }
}
pub fn activate_notice(
    source: &str,
    name: &str,
    pins: &[PinnedApp],
    island: Option<isize>,
) -> bool {
    use daozai_cc_core::activation::Step;
    let log = NoticeLog::new();
    log.write(&format!(
        "click app_id={source:?} display={name:?} identity={:?}",
        activation::identity(source)
    ));
    if activation::identity(source).is_none() {
        log.write("reject: unsafe or empty Handler identity");
        return false;
    }
    let apps = super::desktop::enumerate_apps(island);
    let mut steps = activation::plan(source, name, &apps, pins);
    let attempt = |step: &Step| -> bool {
        if let Step::Window(window) = step {
            return super::desktop::activate_detailed(window, |line| log.write(line));
        }
        let (kind, result) = match step {
            Step::Aumid(id) => ("ActivateApplication", activate_aumid(id)),
            Step::Shell(id) => ("AppsFolder", shell_identity(id)),
            Step::Explorer(id) => ("Explorer AppsFolder", explorer_identity(id)),
            Step::Pinned(pin) => ("verified pinned target", launch(pin)),
            Step::Executable(path) => (
                "verified executable",
                launch(&PinnedApp {
                    id: "notice-source".into(),
                    name: String::new(),
                    aumid: String::new(),
                    exe: path.clone(),
                    launch_kind: LaunchKind::Exe,
                    launch_target: path.clone(),
                    arguments: String::new(),
                }),
            ),
            Step::Window(_) => unreachable!(),
        };
        // 不写快捷方式参数或任意命令行；EXE仅记文件名，注册ID明确对应每个步骤。
        let target = match step {
            Step::Aumid(id) | Step::Shell(id) | Step::Explorer(id) => id.as_str(),
            Step::Executable(path) => path.rsplit(['\\', '/']).next().unwrap_or(""),
            Step::Pinned(pin) => pin.launch_target.rsplit(['\\', '/']).next().unwrap_or(""),
            Step::Window(_) => "",
        };
        log.write(&format!(
            "attempt {kind} target={target:?} result={result:?}"
        ));
        result.is_ok()
    };
    let split = steps
        .iter()
        .take_while(|s| matches!(s, Step::Window(_)))
        .count();
    if activation::execute(&steps[..split], &attempt) {
        log.write("success: running window");
        return true;
    }
    match if matches!(activation::identity(source), Some(Identity::Aumid(_))) {
        registered(source, name)
    } else {
        Ok(None)
    } {
        Ok(Some(entry)) => {
            log.write(&format!(
                "registered identity={:?} exe_name={:?}",
                entry.id,
                entry.exe.rsplit('\\').next().unwrap_or("")
            ));
            let mut resolved = activation::plan(&entry.id, "", &apps, pins);
            // Link.TargetParsingPath来自系统注册项，只有绝对EXE才允许最后启动。
            if let Some(Identity::Exe(exe)) = activation::identity(&entry.exe) {
                for app in &apps {
                    if activation::matches(&exe, app) {
                        for w in app.windows.iter().take(8) {
                            resolved.insert(0, Step::Window(w.clone()));
                        }
                    }
                }
                resolved.push(Step::Executable(exe));
            }
            steps.splice(split..split, resolved);
        }
        Ok(None) => log.write("registered identity not resolved or ambiguous/bounded scan"),
        Err(e) => log.write(&format!("registered lookup error={e:?}")),
    }
    let ok = activation::execute(&steps[split..], attempt);
    log.write(if ok {
        "success: fallback accepted"
    } else {
        "failure: all safe fallbacks exhausted"
    });
    ok
}
// 编号：2：修改
// 主要修改内容：本地服务激活管理器、AppsFolder/Explorer/注册对象解析、运行窗口优先与有界点击日志。
// 修改目的：覆盖Electron Handler与实际窗口AUMID不一致，失败继续全部安全兜底。
// 完成后简述：仅点击时枚举；日志256KiB×2且不接收正文/歌词；不执行通知payload。
