#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod platform;

fn main() {
    #[cfg(windows)]
    if let Err(error) = platform::run() {
        platform::fatal(&format!("岛仔控制中心无法启动：\n{error}"));
    }
    #[cfg(not(windows))]
    {
        eprintln!(
            "岛仔控制中心仅支持 Windows 11 x64。请使用 Windows target 检查后端；核心测试可在 Linux 运行。"
        );
        std::process::exit(1);
    }
}

// 编号：1：新增
// 主要修改内容：建立 Windows 入口及非 Windows 明确提示。
// 修改目的：避免将 Linux 空壳运行误判为 Windows 功能验证。
