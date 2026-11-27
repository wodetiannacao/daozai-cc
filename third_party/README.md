# 第三方说明

本程序的 Win32 窗口过滤、图标回退、WLAN/Radio、WMI/DDC、Core Audio、SMTC、通知基线和独立浮窗调用顺序，参考了 `/tmp/MacDock` 中用户允许的模块，并以 Rust 重新组织实现。

参考模块：`ControlCenterWindow.*`、`SystemControl.*`、`SystemAudio.*`、`MediaSession.*`、`WindowTracker.*`、`IconExtractor.*`、`IconCache.*`、`NotificationFeed.*`、`NotificationCenterWindow.*`、`HotkeyManager.*`。没有整文件拷贝；未读取或移植 TaskbarController。未采用通知数据库兜底、窗口移出屏幕、Gamma 调色、歌词服务或系统任务栏控制。

MacDock：MIT，Copyright (c) 2026 爱运动的Cc。完整许可见 [MacDock-LICENSE.txt](MacDock-LICENSE.txt)，随源码和安装包分发。此说明也覆盖参考实现中有实质借鉴的调用结构，不因语言改写而遗漏声明。

Cargo 依赖以 `Cargo.lock` 为准；发布包的依赖许可清单由打包流程收集。系统字体使用 Windows 已安装字体，不随包分发字体文件。`assets/` 的应用图形由本项目生成，未从 MacDock 提取。

<!-- 编号：1：新增；主要修改内容：记录参考模块和版权义务；修改目的：保留来源与 MIT 声明。 -->
