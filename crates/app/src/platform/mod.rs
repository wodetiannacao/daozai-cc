#![allow(unsafe_op_in_unsafe_fn)]
// Windows FFI 均限制在本模块；回调不持有 Rust 界面对象，避免消息重入别名。
mod app_launch;
mod desktop;
mod device_lists;
mod display;
mod follow_log;
mod glass;
mod graphics;
mod icons;
mod lyrics_net;
mod media;
mod mouse;
mod notification;
mod notification_db;
mod settings;
mod store;
mod system;
mod toast_identity;
mod toast_log;
mod ui;
mod util;
mod wake;

pub use ui::run;
pub use util::fatal;

// 编号：1：新增
// 主要修改内容：隔离 Windows FFI、界面及平台服务。
// 修改目的：明确 unsafe 边界并避免在系统回调内执行 UI 业务。

// 编号：2：修改
// 主要修改内容：接入合并的工作结果消息唤醒。
// 修改目的：让 UI 仅在真实事件到达时处理后台结果。
// 完成后简述：保留原模块边界，不引入额外运行时。

// 编号：3：修改
// 主要修改内容：接入独立玻璃合成层。
// 修改目的：修复透明圆角浮层而不改变后台服务边界。
// 完成后简述：平台依赖继续隔离在 Windows 模块。

// 编号：4：修改
// 主要修改内容：接入通知库只读兜底与普通 EXE toast 注册。
// 修改目的：移除运行时对 MSIX 身份的依赖。
// 完成后简述：保留平台隔离和原服务边界。

// 编号：5：修改
// 主要修改内容：接入 toast 诊断及可见二级列表后台。
// 修改目的：完成 0.1.3 本机反馈修复。
// 完成后简述：保持 Windows 边界隔离。

// 编号：6：修改
// 主要修改内容：接入共享媒体、歌词、应用激活与显示拓扑模块。
// 修改目的：实现已确认 0.1.4 范围。
// 完成后简述：平台调用继续隔离。

// 编号：7：修改；主要修改内容：注册有界跟随日志；修改目的：隔离诊断 IO；完成后简述：仅 Windows 后端使用。
