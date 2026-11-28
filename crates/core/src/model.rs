use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppWindow {
    pub handle: isize,
    pub pid: u32,
    pub title: String,
    pub minimized: bool,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct App {
    pub key: String,
    pub name: String,
    pub exe: String,
    pub aumid: String,
    pub windows: Vec<AppWindow>,
    pub active: bool,
}

#[derive(Default)]
pub struct RecentApps {
    order: HashMap<String, u64>,
    windows: HashMap<(isize, u32), u64>,
    sequence: u64,
    initialized: bool,
    last_foreground: isize,
}
impl RecentApps {
    /// 启动快照不能恢复过去的激活历史；新窗口与前台激活使用单调序号。
    pub fn update(&mut self, mut apps: Vec<App>, foreground: isize) -> Vec<App> {
        apps.sort_by(|a, b| a.name.cmp(&b.name).then(a.key.cmp(&b.key)));
        for app in &mut apps {
            let new_window = app
                .windows
                .iter()
                .any(|w| !self.windows.contains_key(&(w.handle, w.pid)));
            if !self.order.contains_key(&app.key) {
                self.order.insert(app.key.clone(), 0);
            }
            app.active = app.windows.iter().any(|w| w.handle == foreground);
            if (self.initialized && new_window)
                || app.active && (!self.initialized || self.last_foreground != foreground)
            {
                self.sequence += 1;
                self.order.insert(app.key.clone(), self.sequence);
            }
            if let Some(w) = app.windows.iter().find(|w| w.handle == foreground) {
                self.windows.insert((w.handle, w.pid), self.sequence);
            }
            for window in &app.windows {
                self.windows.entry((window.handle, window.pid)).or_insert(0);
            }
            app.windows.sort_by_key(|w| {
                std::cmp::Reverse(self.windows.get(&(w.handle, w.pid)).copied().unwrap_or(0))
            });
        }
        self.order
            .retain(|key, _| apps.iter().any(|a| &a.key == key));
        self.windows.retain(|(handle, pid), _| {
            apps.iter().any(|a| {
                a.windows
                    .iter()
                    .any(|w| w.handle == *handle && w.pid == *pid)
            })
        });
        self.initialized = true;
        self.last_foreground = foreground;
        apps.sort_by_key(|a| std::cmp::Reverse(self.order.get(&a.key).copied().unwrap_or(0)));
        apps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app(name: &str, h: isize) -> App {
        App {
            key: name.into(),
            name: name.into(),
            windows: vec![AppWindow {
                handle: h,
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    #[test]
    fn activation_close_and_new_window_change_order() {
        let mut mru = RecentApps::default();
        assert_eq!(mru.update(vec![app("a", 1), app("b", 2)], 2)[0].key, "b");
        assert_eq!(mru.update(vec![app("a", 1), app("b", 2)], 1)[0].key, "a");
        assert_eq!(
            mru.update(vec![app("a", 1), app("b", 2), app("c", 3)], 0)[0].key,
            "c"
        );
        assert_eq!(mru.update(vec![app("b", 2)], 0).len(), 1);
        assert_eq!(mru.windows.len(), 1);
    }
    #[test]
    fn steady_foreground_and_multiwindow_switch_do_not_shuffle_other_apps() {
        let mut mru = RecentApps::default();
        let mut a = app("a", 1);
        a.windows.push(AppWindow {
            handle: 4,
            pid: 5,
            ..Default::default()
        });
        let input = vec![a, app("b", 2)];
        mru.update(input.clone(), 2);
        let first = mru.update(input.clone(), 4);
        assert_eq!(first[0].key, "a");
        assert_eq!(first[0].windows[0].handle, 4);
        assert_eq!(mru.update(input, 4), first);
    }
}

// 编号：1：新增
// 主要修改内容：建立应用聚合模型及最近激活排序。
// 修改目的：显示实际运行应用，避免固定钉选及失效窗口残留。

/// 固定项先占位，最近应用只填未认领身份；离线固定项不占用伪造窗口。
pub fn merge_pinned(pins: &[crate::config::PinnedApp], recent: Vec<App>) -> Vec<App> {
    let mut claimed = std::collections::HashSet::new();
    let mut result = Vec::new();
    for pin in pins.iter().take(16) {
        let matching: Vec<_> = recent
            .iter()
            .enumerate()
            .filter(|(_, app)| pin_matches(pin, app))
            .collect();
        let mut app = App {
            key: format!("pin:{}", pin.id),
            name: pin.name.clone(),
            exe: pin.exe.clone(),
            aumid: pin.aumid.clone(),
            ..Default::default()
        };
        for (index, running) in matching {
            if claimed.insert(index) {
                app.windows
                    .extend(running.windows.iter().take(64 - app.windows.len()).cloned());
                app.active |= running.active;
                if app.exe.is_empty() {
                    app.exe = running.exe.clone();
                }
            }
        }
        result.push(app);
    }
    result.extend(
        recent
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !claimed.contains(i))
            .map(|(_, a)| a),
    );
    result
}
pub fn pin_matches(pin: &crate::config::PinnedApp, app: &App) -> bool {
    if !pin.aumid.is_empty() && !app.aumid.is_empty() {
        pin.aumid.eq_ignore_ascii_case(&app.aumid)
    } else {
        !pin.exe.is_empty()
            && !app.exe.is_empty()
            && normalize_exe(&pin.exe) == normalize_exe(&app.exe)
    }
}
pub fn normalize_exe(path: &str) -> String {
    path.replace('/', "\\")
        .trim_start_matches("\\\\?\\")
        .to_lowercase()
}
#[cfg(test)]
mod pin_tests {
    use super::*;
    use crate::config::{LaunchKind, PinnedApp};
    #[test]
    fn fixed_order_dedup_and_offline_items_survive_mru() {
        let p = |id: &str, exe: &str| PinnedApp {
            id: id.into(),
            name: id.into(),
            exe: exe.into(),
            aumid: String::new(),
            launch_kind: LaunchKind::Exe,
            launch_target: exe.into(),
            arguments: String::new(),
        };
        let pins = vec![p("a", r"C:\Apps\A.exe"), p("b", r"D:\B.exe")];
        let a = App {
            key: "run-a".into(),
            exe: r"c:\apps\a.EXE".into(),
            windows: vec![AppWindow {
                handle: 1,
                ..Default::default()
            }],
            ..Default::default()
        };
        let other = App {
            key: "other".into(),
            exe: r"D:\Other\A.exe".into(),
            ..Default::default()
        };
        let merged = merge_pinned(&pins, vec![other.clone(), a]);
        assert_eq!(
            merged.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(),
            ["pin:a", "pin:b", "other"]
        );
        assert_eq!(merged[0].windows.len(), 1);
        assert!(merged[1].windows.is_empty());
        assert_eq!(merge_pinned(&pins, vec![]).len(), 2);
        let mut p = pins[0].clone();
        p.aumid = "Package!One".into();
        assert!(!pin_matches(
            &p,
            &App {
                aumid: "Package!Two".into(),
                exe: p.exe.clone(),
                ..other
            }
        ));
    }
}
// 编号：2：修改
// 主要修改内容：固定顺序/离线占位、完整身份去重与 MRU 合并。
// 修改目的：实现 3B，固定项不随激活重排，不按同名 EXE 错配。
// 完成后简述：16 项固定与原运行上限共用图标模型，Linux 覆盖排序/去重。

#[derive(Debug, PartialEq, Eq)]
pub enum IconClick {
    Minimize(usize),
    Activate(usize),
}
/// 输入按 MRU 排序；优先使用点击时的真实前台窗口，而非上次刷新时的 active 标记。
pub fn icon_click(group: &[AppWindow], foreground: isize) -> Option<IconClick> {
    if let Some(index) = group
        .iter()
        .position(|w| w.handle == foreground && !w.minimized)
    {
        Some(IconClick::Minimize(index))
    } else if group.is_empty() {
        None
    } else {
        Some(IconClick::Activate(0))
    }
}
#[cfg(test)]
mod click_tests {
    use super::*;
    #[test]
    fn toggle_actual_foreground_member_or_restore_mru() {
        let mut group = vec![
            AppWindow {
                handle: 1,
                ..Default::default()
            },
            AppWindow {
                handle: 2,
                ..Default::default()
            },
        ];
        assert_eq!(icon_click(&group, 1), Some(IconClick::Minimize(0)));
        assert_eq!(icon_click(&group, 2), Some(IconClick::Minimize(1)));
        assert_eq!(icon_click(&group, 3), Some(IconClick::Activate(0)));
        group[0].minimized = true;
        assert_eq!(icon_click(&group, 1), Some(IconClick::Activate(0)));
        assert_eq!(icon_click(&[], 3), None);
    }
}
// 编号：3：修改；主要修改内容：应用图标按实时前台成员决定最小化或还原 MRU；修改目的：支持二次点击；完成后简述：不改变通知激活顺序。
