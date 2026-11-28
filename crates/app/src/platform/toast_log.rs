use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
/// 最多当前/上一份各 256KiB；不接收通知正文，候选标题由调用者先脱敏。
pub struct ToastLog {
    pub path: PathBuf,
}
impl ToastLog {
    pub fn write(&self, message: &str) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::metadata(&self.path).is_ok_and(|m| m.len() > 256 * 1024)
            && fs::rename(&self.path, self.path.with_extension("previous.log")).is_err()
        {
            return;
        }
        if let Ok(mut file) = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.path)
        {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let safe: String = message
                .chars()
                .filter(|c| !c.is_control())
                .take(3000)
                .collect();
            let _ = writeln!(file, "{now} {safe}");
        }
    }
}
// 编号：1：新增
// 主要修改内容：用户数据目录下的 toast 专项限量轮转日志。
// 修改目的：自定义安装盘不影响排障路径，不保存通知正文或账号。
// 完成后简述：每份 256KiB，状态变化/候选事件才写，无常驻刷新线程。
