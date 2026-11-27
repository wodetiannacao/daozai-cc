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
