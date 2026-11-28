//! 通知 Handler 身份不是命令行；允许桌面注册 ID，拒绝协议、参数和歧义名称。
use crate::{
    config::PinnedApp,
    model::{App, AppWindow},
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    Aumid(String),
    Exe(String),
}
pub fn identity(source: &str) -> Option<Identity> {
    if source.is_empty()
        || source.len() > 4096
        || source.trim() != source
        || source.chars().any(char::is_control)
    {
        return None;
    }
    let absolute = source
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && source.as_bytes().get(1) == Some(&b':')
        && source.as_bytes().get(2).is_some_and(|b| b"\\/".contains(b));
    if absolute
        && source.to_ascii_lowercase().ends_with(".exe")
        && !source.to_ascii_lowercase().contains(".exe ")
        && !source[2..].contains([':', '"', '\'', '|', '<', '>', '*', '?', '\0'])
    {
        return Some(Identity::Exe(crate::model::normalize_exe(source)));
    }
    // Electron/Win32 的注册 AppUserModelID 可以含空格、括号和 Unicode，未必有 !。
    // 仅作为 AUMID/AppsFolder 对象传给 Shell；不作为参数、URL 或命令执行。
    if source.len() <= 128
        && ![".", ".."].contains(&source)
        && source
            .chars()
            .all(|c| c.is_alphanumeric() || " ._!-(){}".contains(c))
        && source.matches('!').count() <= 1
        && !source.starts_with('!')
        && !source.ends_with('!')
    {
        Some(Identity::Aumid(source.into()))
    } else {
        None
    }
}
pub fn matches(source: &str, app: &App) -> bool {
    match identity(source) {
        Some(Identity::Aumid(id)) => id.eq_ignore_ascii_case(&app.aumid),
        Some(Identity::Exe(path)) => path == crate::model::normalize_exe(&app.exe),
        None => false,
    }
}
/// 去除排版分隔符，兼容“Grok Bot”/“GrokBot.exe”等桌面通知身份差异；不针对某个产品写死。
pub fn name_key(name: &str) -> String {
    name.to_lowercase()
        .trim_end_matches(".exe")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}
pub fn distinctive(name: &str) -> bool {
    let key = name_key(name);
    key.chars().count() >= 5
        && ![
            "electron",
            "chrome",
            "browser",
            "application",
            "notification",
            "windows",
            "system",
            "setup",
            "explorer",
        ]
        .contains(&key.as_str())
}
/// 标题仅匹配开头完整名称＋分隔符，不能因正文中提到应用名就激活另一软件。
pub fn title_matches(title: &str, name: &str) -> bool {
    distinctive(name)
        && title
            .char_indices()
            .map(|(i, _)| i)
            .chain(Some(title.len()))
            .any(|i| {
                name_key(&title[..i]) == name_key(name)
                    && (i == title.len()
                        || title[i..].starts_with([' ', '-', '—', '–', '|', ':', '：']))
            })
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Window(AppWindow),
    Aumid(String),
    Shell(String),
    Explorer(String),
    Pinned(PinnedApp),
    Executable(String),
}
pub fn plan(source: &str, name: &str, apps: &[App], pins: &[PinnedApp]) -> Vec<Step> {
    let Some(id) = identity(source) else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    let exact: Vec<_> = apps
        .iter()
        .take(256)
        .filter(|a| matches(source, a))
        .collect();
    let candidates = if !exact.is_empty() {
        exact
    } else {
        // 仅选择唯一应用组；重复标题/同名进程不猜测。通用浏览器/宿主名不可作证据。
        let source_name = source.rsplit(['\\', '/']).next().unwrap_or(source);
        let short_source = source_name
            .trim_end_matches(".exe")
            .rsplit(['!', '.'])
            .next()
            .unwrap_or(source_name);
        let strong: Vec<_> = apps
            .iter()
            .take(256)
            .filter(|a| {
                [source_name, short_source, name].iter().any(|label| {
                    distinctive(label)
                        && (name_key(&a.name) == name_key(label)
                            || name_key(a.exe.rsplit(['\\', '/']).next().unwrap_or(""))
                                == name_key(label))
                })
            })
            .collect();
        if !strong.is_empty() {
            if strong.len() == 1 {
                strong
            } else {
                Vec::new()
            }
        } else {
            let titles: Vec<_> = apps
                .iter()
                .take(256)
                .filter(|a| {
                    let process = name_key(a.exe.rsplit(['\\', '/']).next().unwrap_or(""));
                    if [
                        "chrome",
                        "msedge",
                        "firefox",
                        "explorer",
                        "notepad",
                        "electron",
                        "applicationframehost",
                    ]
                    .contains(&process.as_str())
                    {
                        return false;
                    }
                    a.windows
                        .iter()
                        .take(64)
                        .any(|w| title_matches(&w.title, name))
                })
                .collect();
            if titles.len() == 1 {
                titles
            } else {
                Vec::new()
            }
        }
    };
    for app in &candidates {
        for w in app.windows.iter().take(8) {
            steps.push(Step::Window(w.clone()));
        }
    }
    if let Identity::Aumid(id) = &id {
        steps.extend([
            Step::Aumid(id.clone()),
            Step::Shell(id.clone()),
            Step::Explorer(id.clone()),
        ]);
    }
    if let Some(pin) = pins.iter().find(|p| {
        matches(
            source,
            &App {
                aumid: p.aumid.clone(),
                exe: p.exe.clone(),
                ..Default::default()
            },
        )
    }) {
        steps.push(Step::Pinned(pin.clone()));
    }
    match id {
        Identity::Exe(path) => steps.push(Step::Executable(path)),
        Identity::Aumid(_) => {
            // 从唯一运行应用得到的是操作系统查询的完整 EXE，绝非通知 payload。
            if candidates.len() == 1
                && matches!(identity(&candidates[0].exe), Some(Identity::Exe(_)))
            {
                steps.push(Step::Executable(candidates[0].exe.clone()));
            }
        }
    }
    steps
}
/// 失败继续下一步；窗口失败不能截断 Shell/EXE 兜底。
pub fn execute(steps: &[Step], mut attempt: impl FnMut(&Step) -> bool) -> bool {
    steps.iter().any(&mut attempt)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_ids_and_dangerous_payload_boundaries() {
        for id in [
            "Grok Bot (Desktop)",
            "electron.app.GrokBot",
            "应用 (测试)",
            "Package!One",
            "GrokBot",
        ] {
            assert!(identity(id).is_some(), "{id}");
        }
        assert!(matches!(
            identity(r"D:\Apps (x64)\Grok Bot.exe"),
            Some(Identity::Exe(_))
        ));
        for id in [
            "",
            ".",
            "..",
            "App!",
            "!App",
            "A!B!C",
            "cmd /c calc",
            "cmd.exe /c calc",
            "https://evil",
            "shell:AppsFolder\\Other",
            "App\nOther",
            "App & calc",
            "App;calc",
            "App`calc",
            "App$calc",
            r#"C:\a.exe" --arg"#,
            r"C:\a.exe --arg b.exe",
            "App ",
            r"C:\a.exe:stream.exe",
        ] {
            assert!(identity(id).is_none(), "{id}");
        }
    }
    fn app(exe: &str, title: &str, handle: isize) -> App {
        App {
            exe: exe.into(),
            name: "GrokBot".into(),
            windows: vec![AppWindow {
                handle,
                title: title.into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    #[test]
    fn running_first_and_window_failure_keeps_all_fallbacks() {
        let steps = plan(
            "Grok Bot (Desktop)",
            "Grok Bot",
            &[app(r"D:\GrokBot.exe", "Grok Bot", 42)],
            &[],
        );
        assert!(matches!(
            &steps[..],
            [
                Step::Window(_),
                Step::Aumid(_),
                Step::Shell(_),
                Step::Explorer(_),
                Step::Executable(_)
            ]
        ));
        let mut tried = Vec::new();
        assert!(execute(&steps, |step| {
            tried.push(step.clone());
            matches!(step, Step::Executable(_))
        }));
        assert_eq!(tried, steps);
    }
    #[test]
    fn handler_suffix_bridges_desktop_identity_without_display_name() {
        let steps = plan(
            "com.squirrel.GrokBot.GrokBot",
            "",
            &[app(r"D:\GrokBot.exe", "Grok Bot", 42)],
            &[],
        );
        assert!(matches!(steps.first(), Some(Step::Window(_))));
        assert_eq!(name_key("GROK BOT.EXE"), "grokbot");
        let browser = App {
            name: "Browser".into(),
            exe: r"C:\chrome.exe".into(),
            windows: vec![AppWindow {
                title: "Grok Bot — page".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(
            !plan("Some.Handler", "Grok Bot", &[browser], &[])
                .iter()
                .any(|s| matches!(s, Step::Window(_)))
        );
    }
    #[test]
    fn ambiguous_names_and_payloads_never_select_other_apps() {
        let apps = [
            app(r"C:\One.exe", "Grok Bot — main", 1),
            app(r"D:\Two.exe", "Grok Bot — main", 2),
        ];
        assert!(
            !plan("Some.Handler", "Grok Bot", &apps, &[])
                .iter()
                .any(|s| matches!(s, Step::Window(_)))
        );
        assert!(plan("https://evil", "Grok Bot", &apps, &[]).is_empty());
        assert!(title_matches("Grok Bot — main", "Grok Bot"));
        assert!(!title_matches("Chat about Grok Bot", "Grok Bot"));
        assert!(!title_matches("Grok Botanical", "Grok Bot"));
        assert!(!distinctive("electron"));
    }
}
// 编号：1：新增
// 主要修改内容：通知来源身份分类/精确匹配与命令载荷拒绝。
// 修改目的：点击激活不执行任意 launch 字符串。
// 编号：2：修改
// 主要修改内容：放宽注册桌面ID、唯一进程/标题候选、窗口优先与全链兜底和失败继续测试。
// 修改目的：兼容Electron通知Handler与窗口身份不同，避免窗口失败截断。
// 完成后简述：危险协议/命令拒绝；歧义候选不猜测，平台负责验证启动目标。
