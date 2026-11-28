use super::util::wide;
use daozai_cc_core::config::{Config, resolve_config};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{Storage::FileSystem::*, UI::Shell::*},
    core::PCWSTR,
};

pub struct Store {
    pub path: PathBuf,
    pub data: PathBuf,
}
impl Store {
    pub fn new(explicit: Option<&Path>) -> Result<Self, String> {
        let data = super::util::known_folder(&FOLDERID_LocalAppData)
            .map_err(|e| e.to_string())?
            .join("DaozaiCC");
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Ok(Self {
            path: resolve_config(&exe, &data, explicit),
            data,
        })
    }
    /// 解析失败绝不覆盖原文件；调用方显示错误并允许用户打开修正。
    pub fn load(&self) -> Result<Config, String> {
        match fs::read_to_string(&self.path) {
            Ok(text) => {
                let mut config = Config::parse(&text)?;
                if config.migrate_auto_hide() {
                    self.save(&config)?;
                    self.log("0.1.3 已迁移自动隐藏策略：不再需要测试资格，可在设置关闭");
                }
                Ok(config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = Config::default();
                self.save(&c)?;
                Ok(c)
            }
            Err(e) => Err(format!("读取配置失败：{e}")),
        }
    }
    pub fn save(&self, config: &Config) -> Result<(), String> {
        config.validate()?;
        let parent = self.path.parent().ok_or("配置路径没有父目录")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temporary = self
            .path
            .with_extension(format!("toml.{}.{nonce}.tmp", std::process::id()));
        let mut created = false;
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
                .map_err(|e| e.to_string())?;
            created = true;
            file.write_all(
                toml::to_string_pretty(config)
                    .map_err(|e| e.to_string())?
                    .as_bytes(),
            )
            .map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            drop(file);
            unsafe {
                MoveFileExW(
                    PCWSTR(wide(&temporary.to_string_lossy()).as_ptr()),
                    PCWSTR(wide(&self.path.to_string_lossy()).as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
                .map_err(|e| e.to_string())
            }
        })();
        if result.is_err() && created {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
    pub fn log(&self, message: &str) {
        // 只接收状态/错误，不接收通知正文；日志最大约 1 MiB，保留一份上次日志。
        let _ = fs::create_dir_all(&self.data);
        let path = self.data.join("diagnostic.log");
        if fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
            let _ = fs::rename(&path, self.data.join("diagnostic.previous.log"));
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let _ = writeln!(file, "{now} {message}");
        }
    }
    fn suppression_marker(&self) -> PathBuf {
        self.path.with_extension("toast-active")
    }
    pub fn recover_suppression(&self, config: &mut Config) -> Result<bool, String> {
        let marker = self.suppression_marker();
        if !marker.try_exists().map_err(|e| e.to_string())? {
            return Ok(false);
        }
        config.notifications.hide_native_toasts = false;
        config.notifications.suppression_disabled_reason =
            Some("上次隐藏会话异常结束；请检查日志后重新启用".into());
        config.notifications.validated_environment = None;
        self.save(config)?;
        fs::remove_file(marker).map_err(|e| e.to_string())?;
        self.log("检测到上次兼容抑制异常结束，已持久化禁用并清除资格");
        Ok(true)
    }
    pub fn arm_suppression(&self) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.suppression_marker())
            .map_err(|e| e.to_string())?;
        file.write_all(b"DaozaiCC native toast session active\n")
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())
    }
    pub fn disarm_suppression(&self) {
        match fs::remove_file(self.suppression_marker()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => self.log("会话标记无法移除；下次启动会保守禁用抑制"),
        }
    }
}

// 编号：1：新增
// 主要修改内容：实现包/用户数据路径、TOML 原子写入、错误保留及限量诊断日志。
// 修改目的：配置不依赖工作目录，保存失败不破坏原文件。

// 编号：2：修改
// 主要修改内容：默认用户数据目录统一为 LocalAppData/DaozaiCC。
// 修改目的：普通 EXE/Setup 安装使用同一配置，不依赖 MSIX 身份。
// 完成后简述：保留相对配置解析、原子保存和抑制异常恢复。

// 编号：3：修改
// 主要修改内容：迁移自动隐藏策略并保存异常会话停用原因。
// 修改目的：普通/自定义安装盘不影响用户目录配置与恢复。
// 完成后简述：迁移只执行一次，后续显式关闭不被覆盖。
