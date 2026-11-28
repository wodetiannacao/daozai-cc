use super::util::*;
use daozai_cc_core::config::{Config, NotificationPosition};
use std::{cell::RefCell, collections::HashMap};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{Controls::*, HiDpi::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const SAVE: u16 = 201;
pub const NOTIFICATION_ACCESS: u16 = 202;
pub const RADIO_ACCESS: u16 = 203;
pub const PROBE: u16 = 204;
pub const QUALIFY: u16 = 205;
pub const OPEN_CONFIG: u16 = 206;
pub const QUIT: u16 = 207;
pub const RELOAD: u16 = 208;
pub const TEST: u16 = 209;
pub const OPEN_TOAST_LOG: u16 = 210;
pub const PIN_ADD_RUNNING: u16 = 211;
pub const PIN_ADD_FILE: u16 = 212;
pub const PIN_REMOVE: u16 = 213;
pub const PIN_UP: u16 = 214;
pub const PIN_DOWN: u16 = 215;
pub const BRIGHTNESS_REPROBE: u16 = 216;
const MUSIC_ENABLED: u16 = 114;
const LYRICS: u16 = 115;
const PLAYING_ONLY: u16 = 116;
const BRIGHTNESS_TARGET: u16 = 117;
const PHYSICAL: u16 = 118;
const PINS: u16 = 119;
const RUNNING: u16 = 120;
const INSETS: u16 = 121;
pub const CANDIDATE: u16 = 112;
const COUNT: u16 = 100;
const ENABLED: u16 = 101;
const POSITION: u16 = 102;
const DURATION: u16 = 103;
const SUPPRESS: u16 = 104;
const HOTKEY: u16 = 105;
const CORNER: u16 = 106;
const DWELL: u16 = 107;
const TITLE: u16 = 108;
const PROCESS: u16 = 109;
const X: u16 = 110;
const Y: u16 = 111;
const MAX: u16 = 113;
const STATUS: u16 = 300;
unsafe fn send(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { SendMessageW(window, message, Some(w), Some(l)) }
}
struct Control {
    hwnd: HWND,
    rect: (i32, i32, i32, i32),
}
pub struct Settings {
    pub hwnd: HWND,
    controls: HashMap<u16, Control>,
    font: HFONT,
    dpi: u32,
    scroll: i32,
    pub candidates: Vec<isize>,
    pub running: Vec<daozai_cc_core::model::App>,
    status_text: RefCell<String>,
}
impl Settings {
    pub fn new(instance: HINSTANCE, config: &Config) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_CONTROLPARENT,
                w!("DaozaiCC.Settings"),
                w!("岛仔控制中心 · 设置"),
                WS_OVERLAPPEDWINDOW | WS_VSCROLL,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                680,
                760,
                None,
                None,
                Some(instance),
                None,
            )?;
            let dpi = GetDpiForWindow(hwnd).max(96);
            let mut result = Self {
                hwnd,
                controls: HashMap::new(),
                font: HFONT::default(),
                dpi,
                scroll: 0,
                candidates: Vec::new(),
                running: Vec::new(),
                status_text: RefCell::new(String::new()),
            };
            result.label(400, "并排应用图标总数（含固定项）", 20, 16, 280, 22)?;
            result.edit(COUNT, &config.apps.visible_count.to_string(), 20, 42, 120)?;
            result.label(401, "通知位置", 320, 16, 260, 22)?;
            result.combo(POSITION, 320, 42, 280)?;
            for item in ["右上角", "岛下居中", "右下角"] {
                send(
                    result.control(POSITION),
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(item).as_ptr() as isize),
                );
            }
            result.label(402, "通知显示时长（秒，0=不自动消失）", 20, 80, 280, 22)?;
            result.edit(
                DURATION,
                &config.notifications.duration_seconds.to_string(),
                20,
                106,
                120,
            )?;
            result.label(403, "同时显示（1～5 张）", 320, 80, 280, 22)?;
            result.edit(
                MAX,
                &config.notifications.max_visible.to_string(),
                320,
                106,
                120,
            )?;
            result.check(ENABLED, "启用自定义系统通知", 20, 146, 280)?;
            result.check(CORNER, "启用屏幕右上角热区", 320, 146, 280)?;
            result.check(
                SUPPRESS,
                "自动隐藏 Windows 通知横幅（失败会自动停用）",
                20,
                180,
                590,
            )?;
            result.button(NOTIFICATION_ACCESS, "通知路径/授权", 20, 218, 140)?;
            result.button(RADIO_ACCESS, "无线电授权", 170, 218, 140)?;
            result.button(TEST, "发送测试通知", 320, 218, 140)?;
            result.button(PROBE, "开始抑制测试", 20, 258, 140)?;
            result.button(QUALIFY, "记录测试结果", 170, 258, 140)?;
            result.button(OPEN_CONFIG, "打开 TOML", 320, 258, 140)?;
            result.label(404, "全局热键（如 Win+Alt+C）", 20, 304, 280, 22)?;
            result.edit(HOTKEY, &config.hotkey, 20, 330, 280)?;
            result.label(405, "右上角等待（毫秒，1000=1秒）", 320, 304, 280, 22)?;
            result.edit(
                DWELL,
                &config.hot_corner.dwell_ms.to_string(),
                320,
                330,
                280,
            )?;
            result.label(406, "岛仔窗口标题（精确匹配）", 20, 370, 280, 22)?;
            result.edit(TITLE, &config.island.window_title, 20, 396, 280)?;
            result.label(407, "进程路径或文件名提示（可留空）", 320, 370, 280, 22)?;
            result.edit(PROCESS, &config.island.process_hint, 320, 396, 280)?;
            result.label(408, "同名候选窗口（选择后更新进程提示）", 20, 436, 590, 22)?;
            result.combo(CANDIDATE, 20, 462, 580)?;
            result.label(409, "水平偏移 DIP", 20, 504, 170, 22)?;
            result.edit(X, &config.island.offset_x.to_string(), 20, 530, 170)?;
            result.label(410, "垂直偏移 DIP", 220, 504, 170, 22)?;
            result.edit(Y, &config.island.offset_y.to_string(), 220, 530, 170)?;
            result.label(STATUS, "正在读取系统状态…", 20, 572, 580, 140)?;
            result.button(SAVE, "保存并应用", 20, 724, 140)?;
            result.button(RELOAD, "重新载入配置", 170, 724, 140)?;
            result.button(QUIT, "退出程序", 460, 724, 140)?;
            result.button(OPEN_TOAST_LOG, "打开隐藏日志", 470, 258, 140)?;
            for control in result.controls.values_mut() {
                if control.rect.1 >= 146 {
                    control.rect.1 += 32;
                }
            }
            result.label(
                411,
                "0=不自动消失；正整数不限30秒，悬停暂停，仅影响自家卡片。",
                20,
                136,
                580,
                22,
            )?;
            result.check(MUSIC_ENABLED, "在岛左侧显示音乐胶囊", 20, 588, 580)?;
            result.check(LYRICS, "联网同步歌词（默认开，可关闭）", 20, 622, 580)?;
            result.label(
                450,
                "歌词会向网易云/LRCLIB发送曲名、歌手及访问IP；关闭不再请求。",
                20,
                654,
                590,
                40,
            )?;
            result.check(
                PLAYING_ONLY,
                "仅播放时显示（不勾选则暂停仍保留）",
                20,
                698,
                580,
            )?;
            result.label(451, "亮度控制目标", 20, 742, 280, 22)?;
            result.combo(BRIGHTNESS_TARGET, 20, 768, 280)?;
            for item in ["控制中心所在屏幕", "内置屏幕"] {
                send(
                    result.control(BRIGHTNESS_TARGET),
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(item).as_ptr() as isize),
                );
            }
            result.label(452, "物理目标（多个物理屏时需指定）", 320, 742, 280, 22)?;
            result.combo(PHYSICAL, 320, 768, 280)?;
            send(
                result.control(PHYSICAL),
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide("自动（仅单物理目标）").as_ptr() as isize),
            );
            for i in 1..=32 {
                send(
                    result.control(PHYSICAL),
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(&format!("物理目标 {i}")).as_ptr() as isize),
                );
            }
            result.button(BRIGHTNESS_REPROBE, "重新检测亮度", 20, 808, 180)?;
            result.label(
                453,
                "固定应用（最多16个；在前，按保存顺序）",
                20,
                854,
                580,
                22,
            )?;
            result.combo(PINS, 20, 880, 580)?;
            result.button(PIN_UP, "前移", 20, 922, 100)?;
            result.button(PIN_DOWN, "后移", 130, 922, 100)?;
            result.button(PIN_REMOVE, "取消固定", 240, 922, 140)?;
            result.label(454, "从运行应用添加固定项", 20, 968, 580, 22)?;
            result.combo(RUNNING, 20, 994, 580)?;
            result.button(PIN_ADD_RUNNING, "固定所选运行应用", 20, 1036, 220)?;
            result.button(PIN_ADD_FILE, "选择 EXE/快捷方式…", 260, 1036, 250)?;
            result.label(
                455,
                "岛可见边距 DIP（左,上,右,下；透明留白校准）",
                20,
                1082,
                580,
                22,
            )?;
            result.edit(INSETS, "0,0,0,0", 20, 1108, 580)?;
            result.controls.get_mut(&STATUS).unwrap().rect.1 = 1152;
            result.controls.get_mut(&STATUS).unwrap().rect.3 = 180;
            for id in [SAVE, RELOAD, QUIT] {
                result.controls.get_mut(&id).unwrap().rect.1 = 1344;
            }
            result.populate(config, true);
            let (work, _) = super::desktop::work_area(Some(hwnd));
            let width = daozai_cc_core::layout::px(650., dpi).min(work.w);
            let height = daozai_cc_core::layout::px(750., dpi).min(work.h);
            SetWindowPos(
                hwnd,
                None,
                work.x + (work.w - width) / 2,
                work.y + (work.h - height) / 2,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
            result.layout(dpi)?;
            Ok(result)
        }
    }
    pub fn control(&self, id: u16) -> HWND {
        self.controls.get(&id).map(|c| c.hwnd).unwrap_or_default()
    }
    unsafe fn add(
        &mut self,
        id: u16,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        r: (i32, i32, i32, i32),
    ) -> Result<()> {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(wide(text).as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            r.0,
            r.1,
            r.2,
            r.3,
            Some(self.hwnd),
            Some(HMENU(id as usize as *mut _)),
            None,
            None,
        )?;
        self.controls.insert(id, Control { hwnd, rect: r });
        Ok(())
    }
    unsafe fn label(&mut self, id: u16, text: &str, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        self.add(id, w!("STATIC"), text, WINDOW_STYLE(0), (x, y, w, h))
    }
    unsafe fn edit(&mut self, id: u16, text: &str, x: i32, y: i32, w: i32) -> Result<()> {
        self.add(
            id,
            w!("EDIT"),
            text,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            (x, y, w, 28),
        )
    }
    unsafe fn combo(&mut self, id: u16, x: i32, y: i32, w: i32) -> Result<()> {
        self.add(
            id,
            w!("COMBOBOX"),
            "",
            WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            (x, y, w, 240),
        )
    }
    unsafe fn check(&mut self, id: u16, text: &str, x: i32, y: i32, w: i32) -> Result<()> {
        self.add(
            id,
            w!("BUTTON"),
            text,
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            (x, y, w, 28),
        )
    }
    unsafe fn button(&mut self, id: u16, text: &str, x: i32, y: i32, w: i32) -> Result<()> {
        self.add(
            id,
            w!("BUTTON"),
            text,
            WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            (x, y, w, 30),
        )
    }
    fn checked(&self, id: u16) -> bool {
        unsafe {
            send(self.control(id), BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == BST_CHECKED.0 as isize
        }
    }
    fn set_check(&self, id: u16, value: bool) {
        unsafe {
            send(
                self.control(id),
                BM_SETCHECK,
                WPARAM(if value {
                    BST_CHECKED.0 as usize
                } else {
                    BST_UNCHECKED.0 as usize
                }),
                LPARAM(0),
            );
        }
    }
    pub fn populate(&self, config: &Config, _qualified: bool) {
        unsafe {
            for (id, text) in [
                (COUNT, config.apps.visible_count.to_string()),
                (DURATION, config.notifications.duration_seconds.to_string()),
                (MAX, config.notifications.max_visible.to_string()),
                (HOTKEY, config.hotkey.clone()),
                (DWELL, config.hot_corner.dwell_ms.to_string()),
                (TITLE, config.island.window_title.clone()),
                (PROCESS, config.island.process_hint.clone()),
                (X, config.island.offset_x.to_string()),
                (Y, config.island.offset_y.to_string()),
                (
                    INSETS,
                    config.island.insets.map(|v| v.to_string()).join(","),
                ),
            ] {
                let _ = SetWindowTextW(self.control(id), PCWSTR(wide(&text).as_ptr()));
            }
            self.set_check(MUSIC_ENABLED, config.music.enabled);
            self.set_check(LYRICS, config.music.lyrics_enabled);
            self.set_check(PLAYING_ONLY, config.music.playing_only);
            send(
                self.control(BRIGHTNESS_TARGET),
                CB_SETCURSEL,
                WPARAM(usize::from(
                    config.brightness.target == daozai_cc_core::config::BrightnessScreen::Internal,
                )),
                LPARAM(0),
            );
            send(
                self.control(PHYSICAL),
                CB_SETCURSEL,
                WPARAM(config.brightness.physical_index.map(|i| i + 1).unwrap_or(0)),
                LPARAM(0),
            );
            send(self.control(PINS), CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for pin in &config.apps.pinned {
                send(
                    self.control(PINS),
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(&pin.name).as_ptr() as isize),
                );
            }
            send(self.control(PINS), CB_SETCURSEL, WPARAM(0), LPARAM(0));
            self.set_check(ENABLED, config.notifications.enabled);
            self.set_check(CORNER, config.hot_corner.enabled);
            self.set_check(SUPPRESS, config.notifications.hide_native_toasts);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                self.control(SUPPRESS),
                true,
            );
            send(
                self.control(POSITION),
                CB_SETCURSEL,
                WPARAM(match config.notifications.position {
                    NotificationPosition::TopRight => 0,
                    NotificationPosition::BelowIsland => 1,
                    NotificationPosition::BottomRight => 2,
                }),
                LPARAM(0),
            );
        }
    }
    pub fn read(&self, base: &Config) -> std::result::Result<Config, String> {
        let mut c = base.clone();
        c.apps.visible_count = title(self.control(COUNT))
            .parse()
            .map_err(|_| "图标个数不是整数")?;
        c.notifications.enabled = self.checked(ENABLED);
        c.notifications.hide_native_toasts = self.checked(SUPPRESS);
        if c.notifications.hide_native_toasts {
            c.notifications.suppression_disabled_reason = None;
        }
        c.notifications.duration_seconds = title(self.control(DURATION))
            .parse()
            .map_err(|_| "通知秒数不是整数")?;
        c.notifications.max_visible = title(self.control(MAX))
            .parse()
            .map_err(|_| "并发通知数不是整数")?;
        c.notifications.position =
            match unsafe { send(self.control(POSITION), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 } {
                1 => NotificationPosition::BelowIsland,
                2 => NotificationPosition::BottomRight,
                _ => NotificationPosition::TopRight,
            };
        c.hotkey = title(self.control(HOTKEY));
        c.hot_corner.enabled = self.checked(CORNER);
        c.hot_corner.dwell_ms = title(self.control(DWELL))
            .parse()
            .map_err(|_| "驻留毫秒不是整数")?;
        c.island.window_title = title(self.control(TITLE));
        c.island.process_hint = title(self.control(PROCESS));
        c.island.offset_x = title(self.control(X))
            .parse()
            .map_err(|_| "水平偏移不是整数")?;
        c.island.offset_y = title(self.control(Y))
            .parse()
            .map_err(|_| "垂直偏移不是整数")?;
        c.music.enabled = self.checked(MUSIC_ENABLED);
        c.music.lyrics_enabled = self.checked(LYRICS);
        c.music.playing_only = self.checked(PLAYING_ONLY);
        c.brightness.target = if self.selected(BRIGHTNESS_TARGET) == Some(1) {
            daozai_cc_core::config::BrightnessScreen::Internal
        } else {
            daozai_cc_core::config::BrightnessScreen::Current
        };
        c.brightness.physical_index = self.selected(PHYSICAL).and_then(|i| i.checked_sub(1));
        let insets: Vec<u32> = title(self.control(INSETS))
            .split(',')
            .map(|n| n.trim().parse::<u32>())
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| "边距格式应为 左,上,右,下 四个非负整数")?;
        c.island.insets = insets.try_into().map_err(|_| "边距必须有四个数字")?;
        c.validate()?;
        Ok(c)
    }
    pub fn selected(&self, id: u16) -> Option<usize> {
        usize::try_from(unsafe { send(self.control(id), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 })
            .ok()
    }
    pub fn selected_pin(&self) -> Option<usize> {
        self.selected(PINS)
    }
    pub fn select_pin(&self, index: usize) {
        unsafe {
            send(self.control(PINS), CB_SETCURSEL, WPARAM(index), LPARAM(0));
        }
    }
    pub fn selected_running(&self) -> Option<&daozai_cc_core::model::App> {
        self.selected(RUNNING).and_then(|i| self.running.get(i))
    }
    pub fn running_apps(&mut self, apps: &[daozai_cc_core::model::App]) {
        self.running = apps
            .iter()
            .filter(|a| !a.windows.is_empty())
            .take(256)
            .cloned()
            .collect();
        unsafe {
            send(self.control(RUNNING), CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for app in &self.running {
                send(
                    self.control(RUNNING),
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(&app.name).as_ptr() as isize),
                );
            }
            send(self.control(RUNNING), CB_SETCURSEL, WPARAM(0), LPARAM(0));
        }
    }
    pub fn status(&self, text: &str) {
        if self.status_text.borrow().as_str() == text {
            return;
        }
        *self.status_text.borrow_mut() = text.into();
        unsafe {
            let _ = SetWindowTextW(self.control(STATUS), PCWSTR(wide(text).as_ptr()));
        }
    }
    pub fn candidates(&mut self, windows: &[isize]) {
        if self.candidates == windows {
            return;
        }
        self.candidates = windows.to_vec();
        unsafe {
            send(
                self.control(CANDIDATE),
                CB_RESETCONTENT,
                WPARAM(0),
                LPARAM(0),
            );
            for raw in windows {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd(*raw), Some(&mut pid));
                let name = format!(
                    "PID {pid} · {} · {}",
                    class(hwnd(*raw)),
                    process_path(pid).unwrap_or_default()
                );
                send(
                    self.control(CANDIDATE),
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(&name).as_ptr() as isize),
                );
            }
        }
    }
    pub fn selected_candidate(&self) -> Option<isize> {
        unsafe {
            let selected = send(self.control(CANDIDATE), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            let window = *self.candidates.get(usize::try_from(selected).ok()?)?;
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd(window), Some(&mut pid));
            if let Some(path) = process_path(pid) {
                let _ = SetWindowTextW(self.control(PROCESS), PCWSTR(wide(&path).as_ptr()));
            }
            Some(window)
        }
    }
    pub fn layout(&mut self, dpi: u32) -> Result<()> {
        unsafe {
            self.dpi = dpi.max(96);
            let scale = |v: i32| daozai_cc_core::layout::px(v as f32, self.dpi);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            self.font = CreateFontW(
                -scale(14),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32,
                w!("Microsoft YaHei UI"),
            );
            let mut client = RECT::default();
            GetClientRect(self.hwnd, &mut client)?;
            let max_scroll = (scale(1400) - client.bottom).max(0);
            self.scroll = self.scroll.clamp(0, max_scroll);
            SetScrollInfo(
                self.hwnd,
                SB_VERT,
                &SCROLLINFO {
                    cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                    fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                    nMin: 0,
                    nMax: scale(1400),
                    nPage: client.bottom.max(1) as u32,
                    nPos: self.scroll,
                    ..Default::default()
                },
                true,
            );
            for control in self.controls.values() {
                let r = control.rect;
                SetWindowPos(
                    control.hwnd,
                    None,
                    scale(r.0),
                    scale(r.1) - self.scroll,
                    scale(r.2),
                    scale(r.3),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )?;
                send(
                    control.hwnd,
                    WM_SETFONT,
                    WPARAM(self.font.0 as usize),
                    LPARAM(1),
                );
            }
            Ok(())
        }
    }
    pub fn scroll(&mut self, command: u16, thumb: i32) -> Result<()> {
        self.scroll = match SCROLLBAR_COMMAND(command as i32) {
            SB_LINEUP => self.scroll - 24,
            SB_LINEDOWN => self.scroll + 24,
            SB_PAGEUP => self.scroll - 200,
            SB_PAGEDOWN => self.scroll + 200,
            SB_THUMBTRACK | SB_THUMBPOSITION => thumb,
            _ => self.scroll,
        };
        self.layout(self.dpi)
    }
    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }
}
impl Drop for Settings {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}

// 编号：1：新增
// 主要修改内容：实现中文原生设置、配置校验、权限/兼容测试入口、候选窗口选择及 DPI 滚动布局。
// 修改目的：所有主要参数可持久化，不要求用户手动改源码；长页面在小屏仍可操作。

// 编号：2：修改
// 主要修改内容：设置状态文字仅变化时发送 WM_SETTEXT。
// 修改目的：低频校验不再让静态设置控件重复失效重绘。
// 完成后简述：保持所有设置行为，仅跳过相同内容。

// 编号：2：修改
// 主要修改内容：通知入口改为路径/授权说明，普通 EXE 自动走快照兜底。
// 修改目的：避免界面暗示必须安装 MSIX 或获得包权限。
// 完成后简述：已有配置和兼容测试保持。

// 编号：3：修改
// 主要修改内容：隐藏开关不再由测试资格锁定；通知时长/右上角等待改直白中文，增加日志入口和完整路径状态空间。
// 修改目的：日常配置可理解、可直接开关和排障。
// 完成后简述：3～30 秒默认 5、悬停暂停保持，支持滚动和 DPI。

// 编号：4：修改
// 主要修改内容：音乐/默认歌词与出网说明、固定管理、亮度目标/重探、可见边距和0秒永久通知。
// 修改目的：0.1.4 功能均可设置，不要求改源码。
// 完成后简述：滚动DPI布局；图标总数仍1～10，固定16项上限。
