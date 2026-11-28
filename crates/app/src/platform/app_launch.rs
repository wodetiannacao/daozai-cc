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
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_INPROC_SERVER)?;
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
