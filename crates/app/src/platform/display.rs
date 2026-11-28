//! 按活动显示拓扑匹配 HMONITOR/GDI/PnP，禁止把外屏自动回退到内屏 WMI。
use daozai_cc_core::config::BrightnessScreen;
use windows::{
    Win32::{Devices::Display::*, Foundation::*, Graphics::Gdi::*},
    core::*,
};
#[derive(Clone, Debug)]
pub struct Target {
    pub monitor: isize,
    pub name: String,
    pub instance: String,
    pub internal: bool,
}
fn text(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}
fn monitors() -> Vec<(isize, String)> {
    unsafe extern "system" fn visit(m: HMONITOR, _: HDC, _: *mut RECT, p: LPARAM) -> BOOL {
        let list = &mut *(p.0 as *mut Vec<(isize, String)>);
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if list.len() < 32 && GetMonitorInfoW(m, &mut info as *mut _ as _).as_bool() {
            list.push((m.0 as isize, text(&info.szDevice)));
        }
        TRUE
    }
    let mut list = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(visit), LPARAM(&mut list as *mut _ as _));
    }
    list
}
pub fn targets() -> Result<Vec<Target>> {
    unsafe {
        let flags = QDC_ONLY_ACTIVE_PATHS;
        let (mut np, mut nm) = (0, 0);
        GetDisplayConfigBufferSizes(flags, &mut np, &mut nm).ok()?;
        if np > 64 || nm > 128 {
            return Err(Error::new(E_FAIL, "显示拓扑超出安全上限"));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        QueryDisplayConfig(
            flags,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
        .ok()?;
        let monitors = monitors();
        let mut result = Vec::new();
        for path in paths.iter().take(np as usize) {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: path.sourceInfo.adapterId,
                    id: path.sourceInfo.id,
                },
                ..Default::default()
            };
            let mut dst = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: path.targetInfo.adapterId,
                    id: path.targetInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0
                || DisplayConfigGetDeviceInfo(&mut dst.header) != 0
            {
                continue;
            }
            let Some((monitor, _)) = monitors
                .iter()
                .find(|(_, name)| name.eq_ignore_ascii_case(&text(&src.viewGdiDeviceName)))
            else {
                continue;
            };
            let technology = path.targetInfo.outputTechnology;
            let internal = [
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
                DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
            ]
            .contains(&technology);
            let name = text(&dst.monitorFriendlyDeviceName);
            result.push(Target {
                monitor: *monitor,
                name: if name.is_empty() {
                    text(&src.viewGdiDeviceName)
                } else {
                    name
                },
                instance: daozai_cc_core::brightness::normalize(&text(&dst.monitorDevicePath)),
                internal,
            });
        }
        Ok(result)
    }
}
pub fn select(monitor: HMONITOR, kind: BrightnessScreen) -> Result<Target> {
    let list = targets()?;
    let candidates: Vec<_> = list
        .into_iter()
        .filter(|t| {
            if kind == BrightnessScreen::Internal {
                t.internal
            } else {
                t.monitor == monitor.0 as isize
            }
        })
        .collect();
    if candidates.len() != 1 {
        return Err(Error::new(
            E_FAIL,
            if candidates.is_empty() {
                "目标屏已断开/拓扑不可用，或没有内置屏"
            } else {
                "复制显示或多内屏存在歧义，请切换独立显示/目标屏"
            },
        ));
    }
    Ok(candidates.into_iter().next().unwrap())
}
// 编号：1：新增
// 主要修改内容：QueryDisplayConfig/GetDeviceInfo 映射活动显示器与内外屏类型。
// 修改目的：亮度严格针对选择屏，唯一 WMI 回退仅限已确认内屏。
// 完成后简述：最多64路径/32屏，复制显示歧义报错，不盲取第一个对象。
