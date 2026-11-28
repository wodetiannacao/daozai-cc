//! 与操作系统无关的配置、布局、应用排序和通知队列。
pub mod activation;
pub mod brightness;
pub mod cache;
pub mod config;
pub mod devices;
pub mod follow_trace;
pub mod interaction;
pub mod island;
pub mod layout;
pub mod lyrics;
pub mod model;
pub mod notifications;
pub mod runtime;
pub mod toast;
pub mod toast_payload;

// 编号：1：新增
// 主要修改内容：导出核心模块。
// 修改目的：将可验证逻辑与 Windows 句柄操作隔离。

// 编号：2：修改
// 主要修改内容：导出缓存预算与阻塞信号模块。
// 修改目的：为低占用运行机制提供跨平台测试。
// 完成后简述：缓存和唤醒逻辑不依赖 Windows，Linux 可直接验证。

// 编号：3：修改
// 主要修改内容：导出交互去抖、文本行预算和岛展开门控。
// 修改目的：将本轮关键修复纳入 Linux 纯逻辑回归。
// 完成后简述：不依赖 Windows UI 或硬件。

// 编号：4：修改
// 主要修改内容：导出通知库载荷解码模块。
// 修改目的：在 Linux 验证无身份通知兜底的格式边界。
// 完成后简述：未引入平台依赖。

// 编号：5：修改
// 主要修改内容：导出二级页代次及 toast 纯识别规则。
// 修改目的：五项修复可做跨平台回归。
// 完成后简述：核心不引入 Windows 依赖。

// 编号：6：修改
// 主要修改内容：导出亮度匹配、通知激活身份及歌词时间轴。
// 修改目的：0.1.4关键策略可跨平台回归。
// 完成后简述：无Windows或网络测试依赖。

// 编号：7：修改；主要修改内容：导出跟随诊断计量；修改目的：允许 Linux 回放验证同一套耗时口径。
