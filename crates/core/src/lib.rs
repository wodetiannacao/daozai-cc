//! 与操作系统无关的配置、布局、应用排序和通知队列。
pub mod config;
pub mod layout;
pub mod model;
pub mod notifications;

// 编号：1：新增
// 主要修改内容：导出核心模块。
// 修改目的：将可验证逻辑与 Windows 句柄操作隔离。
