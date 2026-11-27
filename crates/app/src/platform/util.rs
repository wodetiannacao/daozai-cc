use daozai_cc_core::layout::Rect;
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::*,
        System::Threading::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, Result},
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut _)
}
pub fn rect(r: RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    }
}
pub fn fatal(text: &str) {
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide(text).as_ptr()),
            windows::core::w!("岛仔控制中心"),
            MB_OK | MB_ICONERROR,
        );
    }
}
pub fn info(parent: HWND, text: &str) {
    unsafe {
        MessageBoxW(
            Some(parent),
            PCWSTR(wide(text).as_ptr()),
            windows::core::w!("岛仔控制中心"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}
pub fn title(window: HWND) -> String {
    let mut text = [0u16; 1024];
    let len = unsafe { GetWindowTextW(window, &mut text) } as usize;
    String::from_utf16_lossy(&text[..len])
}
pub fn class(window: HWND) -> String {
    let mut text = [0u16; 256];
    let len = unsafe { GetClassNameW(window, &mut text) } as usize;
    String::from_utf16_lossy(&text[..len])
}
pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let process = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}
pub struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_invalid() {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub fn open_uri(uri: &str) -> Result<()> {
    unsafe {
        let result = ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(wide(uri).as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
        if result.0 as isize <= 32 {
            return Err(windows::core::Error::new(E_FAIL, "无法打开系统入口"));
        }
    }
    Ok(())
}
pub fn open_file(path: &Path) -> Result<()> {
    open_uri(&path.to_string_lossy())
}

// 编号：1：新增
// 主要修改内容：封装字符串、进程查询、句柄释放和系统入口。
// 修改目的：统一 FFI 所有权与错误处理，不硬编码本机路径。

/// Known Folder 返回的内存无论字符串转换成败均释放。
pub fn known_folder(id: &windows::core::GUID) -> Result<PathBuf> {
    unsafe {
        let value = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let text = value.to_string();
        windows::Win32::System::Com::CoTaskMemFree(Some(value.0 as _));
        Ok(PathBuf::from(text?))
    }
}

// 编号：2：修改
// 主要修改内容：封装运行时 Known Folder 解析与 COM 字符串释放。
// 修改目的：普通 EXE 的配置、通知快照和用户快捷方式不依赖包身份或本机路径。
// 完成后简述：所有路径取自当前用户的系统 API。
