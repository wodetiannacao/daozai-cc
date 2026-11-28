use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    pub apps: Apps,
    pub notifications: Notifications,
    pub hotkey: String,
    pub hot_corner: HotCorner,
    pub island: Island,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Apps {
    pub visible_count: usize,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotificationPosition {
    #[default]
    TopRight,
    BelowIsland,
    BottomRight,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    pub enabled: bool,
    pub position: NotificationPosition,
    pub duration_seconds: u64,
    pub max_visible: usize,
    pub hide_native_toasts: bool,
    /// 旧测试指纹仅作辅助记录，不再作为隐藏前提。
    #[serde(default)]
    pub auto_hide_policy_version: u32,
    pub suppression_disabled_reason: Option<String>,
    pub validated_environment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct HotCorner {
    pub enabled: bool,
    pub dwell_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Island {
    pub window_title: String,
    pub process_hint: String,
    pub offset_x: i32,
    pub offset_y: i32,
    /// 启动时已经展开无法直接获取状态，以可配置的收起尺寸上限防止误学习。
    pub compact_max_width: u32,
    pub compact_max_height: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: 1,
            apps: Apps::default(),
            notifications: Notifications::default(),
            hotkey: "Win+Alt+C".into(),
            hot_corner: HotCorner::default(),
            island: Island::default(),
        }
    }
}
impl Default for Apps {
    fn default() -> Self {
        Self { visible_count: 3 }
    }
}
impl Default for Notifications {
    fn default() -> Self {
        Self {
            enabled: true,
            position: NotificationPosition::TopRight,
            duration_seconds: 5,
            max_visible: 3,
            hide_native_toasts: true,
            auto_hide_policy_version: 1,
            suppression_disabled_reason: None,
            validated_environment: None,
        }
    }
}
impl Default for HotCorner {
    fn default() -> Self {
        Self {
            enabled: true,
            dwell_ms: 250,
        }
    }
}
impl Default for Island {
    fn default() -> Self {
        Self {
            window_title: "岛仔".into(),
            process_hint: String::new(),
            offset_x: 0,
            offset_y: 0,
            compact_max_width: 600,
            compact_max_height: 56,
        }
    }
}

impl Config {
    /// 0.1.2 没有策略版本：一次性升级旧默认关闭状态，后续尊重用户开关。
    pub fn migrate_auto_hide(&mut self) -> bool {
        if self.notifications.auto_hide_policy_version == 0 {
            self.notifications.auto_hide_policy_version = 1;
            self.notifications.hide_native_toasts = true;
            self.notifications.validated_environment = None;
            self.notifications.suppression_disabled_reason = None;
            true
        } else {
            false
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.notifications.auto_hide_policy_version > 1 {
            return Err("不支持的通知隐藏策略版本".into());
        }
        if self.schema_version != 1 {
            return Err("不支持的配置版本；保留原文件，请升级程序".into());
        }
        if !(1..=10).contains(&self.apps.visible_count) {
            return Err("程序图标个数须为 1～10".into());
        }
        if !(3..=30).contains(&self.notifications.duration_seconds) {
            return Err("通知停留须为 3～30 秒".into());
        }
        if !(1..=5).contains(&self.notifications.max_visible) {
            return Err("并发通知须为 1～5 张".into());
        }
        if !(100..=3000).contains(&self.hot_corner.dwell_ms) {
            return Err("热区驻留须为 100～3000 毫秒".into());
        }
        if self.island.window_title.trim().is_empty() {
            return Err("岛仔窗口标题不能为空".into());
        }
        if self.island.offset_x.abs_diff(0) > 1000 || self.island.offset_y.abs_diff(0) > 1000 {
            return Err("锚点偏移须在 ±1000 DIP 以内".into());
        }
        if !(60..=2000).contains(&self.island.compact_max_width)
            || !(24..=200).contains(&self.island.compact_max_height)
        {
            return Err("收起尺寸上限须为宽 60～2000、高 24～200 DIP".into());
        }
        Hotkey::parse(&self.hotkey)?;
        Ok(())
    }
    pub fn parse(s: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(s).map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(config)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub key: u32,
}
impl Hotkey {
    /// Win32 MOD_ALT=1 / CONTROL=2 / SHIFT=4 / WIN=8；不支持抢占系统保留组合。
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut modifiers = 0;
        let mut key = None;
        for token in text.split('+').map(|s| s.trim().to_ascii_uppercase()) {
            let bit = match token.as_str() {
                "ALT" => 1,
                "CTRL" | "CONTROL" => 2,
                "SHIFT" => 4,
                "WIN" => 8,
                _ => 0,
            };
            if bit != 0 {
                if modifiers & bit != 0 {
                    return Err("热键修饰键重复".into());
                }
                modifiers |= bit;
            } else {
                let value = if token.len() == 1 && token.as_bytes()[0].is_ascii_alphanumeric() {
                    token.as_bytes()[0] as u32
                } else if token == "SPACE" {
                    0x20
                } else if let Some(num) = token
                    .strip_prefix('F')
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| (1..=24).contains(n))
                {
                    0x70 + num - 1
                } else {
                    return Err("热键格式示例：Win+Alt+C、Ctrl+Shift+F9".into());
                };
                if key.replace(value).is_some() {
                    return Err("热键只能有一个主键".into());
                }
            }
        }
        if modifiers == 0 {
            return Err("热键至少需要一个修饰键".into());
        }
        Ok(Self {
            modifiers,
            key: key.ok_or("热键缺少主键")?,
        })
    }
}

/// 显式相对配置路径以 EXE 目录解析；默认数据目录由 Windows Known Folder/包 API 提供。
pub fn resolve_config(exe: &Path, data: &Path, explicit: Option<&Path>) -> PathBuf {
    match explicit {
        Some(path) if path.is_absolute() => path.into(),
        Some(path) => exe.parent().unwrap_or(Path::new(".")).join(path),
        None => data.join("config.toml"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_round_trip_and_bounds() {
        let config = Config::default();
        assert_eq!(
            Config::parse(&toml::to_string(&config).unwrap()).unwrap(),
            config
        );
        assert!(Config::parse("schema_version = 2").is_err());
        assert!(Config::parse("[apps]\nvisible_count = 0").is_err());
        assert!(Config::parse("[notifications]\nduration_seconds = 1").is_err());
        assert!(Config::parse("unknown_setting = true").is_err());
        assert!(Config::parse("[island]\ncompact_max_height = 0").is_err());
        assert_eq!(
            Config::parse("[island]\noffset_x = 3")
                .unwrap()
                .island
                .compact_max_width,
            600
        );
    }
    #[test]
    fn old_auto_hide_policy_migrates_once_and_keeps_explicit_off_afterward() {
        let mut c = Config::parse("[notifications]\nhide_native_toasts = false").unwrap();
        assert!(c.migrate_auto_hide());
        assert!(c.notifications.hide_native_toasts);
        c.notifications.hide_native_toasts = false;
        let mut saved = Config::parse(&toml::to_string(&c).unwrap()).unwrap();
        assert!(!saved.migrate_auto_hide());
        assert!(!saved.notifications.hide_native_toasts);
    }
    #[test]
    fn hotkey_rejects_ambiguous_input() {
        assert_eq!(
            Hotkey::parse("Win+Alt+C").unwrap(),
            Hotkey {
                modifiers: 9,
                key: 67
            }
        );
        assert_eq!(Hotkey::parse("Ctrl+Shift+F9").unwrap().key, 0x78);
        for value in ["C", "Win+", "Ctrl+Ctrl+C", "Win+C+D", "Win+F25"] {
            assert!(Hotkey::parse(value).is_err(), "{value}");
        }
    }
    #[test]
    fn paths_do_not_follow_working_directory() {
        assert_eq!(
            resolve_config(
                Path::new("/install/cc.exe"),
                Path::new("/data"),
                Some(Path::new("portable/config.toml"))
            ),
            Path::new("/install/portable/config.toml")
        );
        assert_eq!(
            resolve_config(Path::new("/install/cc.exe"), Path::new("/data"), None),
            Path::new("/data/config.toml")
        );
    }
}

// 编号：1：新增
// 主要修改内容：定义 TOML 默认值、边界校验、热键解析和相对路径规则。
// 修改目的：保证配置持久化可验证，防止错误配置触发越界或无效热键。

// 编号：2：修改
// 主要修改内容：增加岛收起尺寸宽高上限（默认 600×56 DIP）的兼容参数及校验。
// 修改目的：允许不同岛仔版本/主题通过 TOML 调整，避免不可调的展开误判。
// 完成后简述：旧配置自动使用默认值，现有设置保存保留新字段。

// 编号：3：修改
// 主要修改内容：自动隐藏默认启用、旧策略一次性迁移及停用原因持久化，指纹只留辅助记录。
// 修改目的：不再要求先完成手工测试，后续尊重用户关闭。
// 完成后简述：旧 compact_max 字段保留解析但不控制展开行为。
