//! 只接受通知来源身份；绝不把 toast 的 launch 文本当成命令行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    Aumid(String),
    Exe(String),
}
pub fn identity(source: &str) -> Option<Identity> {
    if source.is_empty() || source.len() > 4096 || source.chars().any(char::is_control) {
        return None;
    }
    let absolute = source.as_bytes().get(1) == Some(&b':')
        && source.as_bytes().get(2).is_some_and(|b| b"\\/".contains(b));
    if absolute && source.to_ascii_lowercase().ends_with(".exe") && !source.contains('"') {
        return Some(Identity::Exe(crate::model::normalize_exe(source)));
    }
    if source.len() <= 128
        && ![".", ".."].contains(&source)
        && source
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._!-".contains(c))
        && source.matches('!').count() <= 1
        && !source.starts_with('!')
        && !source.ends_with('!')
    {
        Some(Identity::Aumid(source.into()))
    } else {
        None
    }
}
/// 有身份时只精确匹配该身份；不从标题/应用名猜测，不把两种不同 AUMID 合并。
pub fn matches(source: &str, app: &crate::model::App) -> bool {
    match identity(source) {
        Some(Identity::Aumid(id)) => id.eq_ignore_ascii_case(&app.aumid),
        Some(Identity::Exe(path)) => path == crate::model::normalize_exe(&app.exe),
        None => false,
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Aumid(String),
    Window(crate::model::AppWindow),
    Pinned(crate::config::PinnedApp),
    Executable(String),
    Shell(String),
}
pub fn plan(
    source: &str,
    apps: &[crate::model::App],
    pins: &[crate::config::PinnedApp],
) -> Vec<Step> {
    let Some(identity) = identity(source) else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    if let Identity::Aumid(id) = &identity {
        steps.push(Step::Aumid(id.clone()));
    }
    if let Some(window) = apps
        .iter()
        .find(|a| matches(source, a))
        .and_then(|a| a.windows.first())
    {
        steps.push(Step::Window(window.clone()));
    }
    if let Some(pin) = pins.iter().find(|p| {
        matches(
            source,
            &crate::model::App {
                aumid: p.aumid.clone(),
                exe: p.exe.clone(),
                ..Default::default()
            },
        )
    }) {
        steps.push(Step::Pinned(pin.clone()));
    }
    steps.push(match identity {
        Identity::Aumid(id) => Step::Shell(id),
        Identity::Exe(path) => Step::Executable(path),
    });
    steps
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activation_priority_uses_source_then_exact_running_identity_then_safe_fallback() {
        let app = crate::model::App {
            aumid: "Package!One".into(),
            exe: r"C:\One.exe".into(),
            windows: vec![crate::model::AppWindow {
                handle: 42,
                ..Default::default()
            }],
            ..Default::default()
        };
        let steps = plan("Package!One", std::slice::from_ref(&app), &[]);
        assert!(
            matches!(&steps[..],[Step::Aumid(_),Step::Window(w),Step::Shell(_)] if w.handle==42)
        );
        assert_eq!(
            plan(r"D:\One.exe", &[app], &[]),
            vec![Step::Executable(r"d:\one.exe".into())]
        );
        assert!(plan("cmd /c calc", &[], &[]).is_empty());
    }
    #[test]
    fn source_identity_precedes_exe_and_never_executes_launch_payload() {
        let a = crate::model::App {
            aumid: "Package!One".into(),
            exe: r"C:\Apps\same.exe".into(),
            ..Default::default()
        };
        assert!(matches("Package!One", &a));
        assert!(!matches("Package!Two", &a));
        assert!(matches(r"c:\apps\SAME.EXE", &a));
        for text in [
            "",
            ".",
            "..",
            "App!",
            "!App",
            "A!B!C",
            "cmd.exe /c calc",
            "https://evil.example",
            "shell:AppsFolder\\Other",
            "App\nOther",
            r#"C:\a.exe" --arg"#,
        ] {
            assert!(identity(text).is_none(), "{text}");
        }
        assert_eq!(
            identity("electron.app.Example"),
            Some(Identity::Aumid("electron.app.Example".into()))
        );
    }
}
// 编号：1：新增
// 主要修改内容：通知来源身份分类/精确匹配与命令载荷拒绝。
// 修改目的：点击激活不靠应用名误匹配，不执行任意 launch 字符串。
// 完成后简述：来源 AUMID/PrimaryId 优先；Linux 覆盖安全边界。
