//! toast HWND 的纯识别规则；先排除 Shell 功能窗，再验证宿主和标题/几何。
use crate::layout::Rect;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    Title,
    Geometry,
}
pub fn classify(
    class: &str,
    title: &str,
    process: &str,
    rect: Option<Rect>,
    monitor: Rect,
    dpi: u32,
) -> Result<Match, &'static str> {
    if !["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"].contains(&class) {
        return Err("窗口类不是 toast 宿主");
    }
    let lower = title.to_lowercase();
    if [
        "控制中心",
        "quick settings",
        "开始",
        "start",
        "搜索",
        "search",
        "操作中心",
        "action center",
        "通知中心",
        "notification center",
    ]
    .iter()
    .any(|name| lower.contains(name))
    {
        return Err("排除开始/设置/搜索/通知中心窗口");
    }
    let process = process
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if !["shellexperiencehost.exe", "shellhost.exe"].contains(&process.as_str()) {
        return Err("进程不是 Shell 通知宿主");
    }
    if title.contains("新通知")
        || lower == "new notification"
        || lower.contains("notification") && title.encode_utf16().count() < 28
    {
        return Ok(Match::Title);
    }
    let Some(r) = rect else {
        return Err("无法获取窗口位置");
    };
    let scale = dpi.max(96) as f32 / 96.;
    if (220. ..=640.).contains(&(r.w as f32 / scale))
        && (52. ..=420.).contains(&(r.h as f32 / scale))
        && r.x >= monitor.x + monitor.w / 2
        && r.y >= monitor.y + monitor.h / 2
        && r.x <= monitor.right() + (120. * scale) as i32
    {
        Ok(Match::Geometry)
    } else {
        Err("标题未命中且尺寸/象限/入场位置不符")
    }
}
/// 日志不记录任意 Shell 窗口标题（可能包含消息/账号）；保留识别关键词和长度。
pub fn safe_title(title: &str) -> String {
    let lower = title.to_lowercase();
    let known = [
        "新通知",
        "new notification",
        "quick settings",
        "start",
        "search",
        "action center",
        "notification center",
        "控制中心",
        "开始",
        "搜索",
        "操作中心",
        "通知中心",
        "notification",
    ];
    let token = known
        .iter()
        .find(|token| lower.contains(**token))
        .copied()
        .unwrap_or("未识别标题");
    format!("{token} [长度={},其余脱敏]", title.encode_utf16().count())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn monitor() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        }
    }
    #[test]
    fn macdock_title_match_and_strict_exclusions() {
        for name in ["新通知 Grok", "New notification", "App Notification"] {
            assert_eq!(
                classify(
                    "Windows.UI.Core.CoreWindow",
                    name,
                    "D:\\WindowsApps\\ShellHost.exe",
                    None,
                    monitor(),
                    96
                ),
                Ok(Match::Title)
            );
        }
        for name in [
            "Notification Center",
            "通知中心",
            "Quick settings",
            "开始 新通知",
            "Start",
            "Search",
            "操作中心",
            "Action center",
            "控制中心",
        ] {
            assert!(
                classify(
                    "Windows.UI.Core.CoreWindow",
                    name,
                    "C:\\ShellHost.exe",
                    None,
                    monitor(),
                    96
                )
                .is_err()
            );
        }
        assert!(
            classify(
                "Shell_TrayWnd",
                "新通知",
                "ShellHost.exe",
                None,
                monitor(),
                96
            )
            .is_err()
        );
        assert!(
            classify(
                "Windows.UI.Core.CoreWindow",
                "新通知",
                "FakeShellHost.exe",
                None,
                monitor(),
                96
            )
            .is_err()
        );
        assert!(!safe_title("新通知 account@example.com private body").contains("account"));
    }
    #[test]
    fn geometry_accepts_entering_toast_without_requiring_notification_read() {
        let r = Rect {
            x: 2000,
            y: 800,
            w: 360,
            h: 100,
        };
        assert_eq!(
            classify(
                "XamlExplorerHostIslandWindow",
                "",
                "ShellExperienceHost.exe",
                Some(r),
                monitor(),
                96
            ),
            Ok(Match::Geometry)
        );
        assert!(
            classify(
                "XamlExplorerHostIslandWindow",
                "",
                "ShellExperienceHost.exe",
                Some(Rect { x: 2100, ..r }),
                monitor(),
                96
            )
            .is_err()
        );
    }
}
// 编号：1：新增
// 主要修改内容：MacDock 风格标题/几何分支和 Shell 功能窗排除、日志标题脱敏。
// 修改目的：识别不依赖通知读取时序，同时防止误伤任务栏/开始菜单和泄露消息。
// 完成后简述：宿主以真实 EXE 文件名核对，不限制安装目录；规则可在 Linux 回归。
