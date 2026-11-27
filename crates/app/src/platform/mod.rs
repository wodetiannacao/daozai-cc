#![allow(unsafe_op_in_unsafe_fn)]
// Windows FFI 均限制在本模块；回调不持有 Rust 界面对象，避免消息重入别名。
mod desktop;
mod graphics;
mod icons;
mod notification;
mod settings;
mod store;
mod system;
mod ui;
mod util;

pub use ui::run;
pub use util::fatal;

// 编号：1：新增
// 主要修改内容：隔离 Windows FFI、界面及平台服务。
// 修改目的：明确 unsafe 边界并避免在系统回调内执行 UI 业务。
