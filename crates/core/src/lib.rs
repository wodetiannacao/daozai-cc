//! 与操作系统无关的配置、布局、应用排序和通知队列。
pub mod cache;
pub mod config;
pub mod layout;
pub mod model;
pub mod notifications;
pub mod runtime;

// 编号：1：新增
// 主要修改内容：导出核心模块。
// 修改目的：将可验证逻辑与 Windows 句柄操作隔离。

// 编号：2：修改
// 主要修改内容：导出缓存预算与阻塞信号模块。
// 修改目的：为低占用运行机制提供跨平台测试。
// 完成后简述：缓存和唤醒逻辑不依赖 Windows，Linux 可直接验证。
