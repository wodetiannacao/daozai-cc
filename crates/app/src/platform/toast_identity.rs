//! 普通 Win32 AUMID；仅发送测试 toast 时注册，不是 MSIX 包身份。
use super::util::*;
use windows::{
    Win32::{
        Foundation::*,
        System::{
            Com::{StructuredStorage::PROPVARIANT, *},
            Registry::*,
        },
        UI::Shell::{PropertiesSystem::IPropertyStore, *},
    },
    core::*,
};

pub fn prepare() -> Result<()> {
    let exe = std::env::current_exe().map_err(|_| Error::new(E_FAIL, "无法定位 EXE"))?;
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(w!("DaozaiCC"))?;
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Classes\\AppUserModelId\\DaozaiCC"),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let result: Result<()> = (|| {
            for (name, value) in [
                ("DisplayName", "岛仔控制中心".to_owned()),
                ("IconUri", exe.to_string_lossy().into_owned()),
            ] {
                let data = wide(&value);
                RegSetValueExW(
                    key,
                    PCWSTR(wide(name).as_ptr()),
                    None,
                    REG_SZ,
                    Some(std::slice::from_raw_parts(
                        data.as_ptr() as *const u8,
                        data.len() * 2,
                    )),
                )
                .ok()?;
            }
            Ok(())
        })();
        let _ = RegCloseKey(key);
        result?;
        let directory = known_folder(&FOLDERID_Programs)?.join("DaozaiCC");
        std::fs::create_dir_all(&directory)
            .map_err(|_| Error::new(E_FAIL, "无法创建用户测试通知快捷方式"))?;
        let shortcut = directory.join("岛仔控制中心.lnk");
        {
            // 本程序自有快捷方式随当前 EXE 更新，便携文件移动后再次测试也可修复目标。
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(wide(&exe.to_string_lossy()).as_ptr()))?;
            link.SetDescription(w!("岛仔控制中心"))?;
            let property = PROPERTYKEY {
                fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
                pid: 5,
            };
            let store: IPropertyStore = link.cast()?;
            store.SetValue(&property, &PROPVARIANT::from("DaozaiCC"))?;
            store.Commit()?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(wide(&shortcut.to_string_lossy()).as_ptr()), true)?;
        }
    }
    Ok(())
}

// 编号：1：新增
// 主要修改内容：为普通 EXE 测试 toast 注册 HKCU AUMID 与用户开始菜单快捷方式。
// 修改目的：兼容测试不再被 Package.Current 阻断，无需证书、管理员或包身份。
// 完成后简述：仅用户主动测试时建立，安装器使用同一标识并负责卸载清理；不注册 COM 激活回调。
