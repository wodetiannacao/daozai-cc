# 第三方说明

本程序的 Win32 窗口过滤、图标回退、WLAN/Radio、WMI/DDC、Core Audio、SMTC、通知基线和独立浮窗调用顺序，第一轮参考了 MacDock 中用户允许的模块，并以 Rust 重新组织实现。

参考模块：`ControlCenterWindow.*`、`SystemControl.*`、`SystemAudio.*`、`MediaSession.*`、`WindowTracker.*`、`IconExtractor.*`、`IconCache.*`、`NotificationFeed.*`、`NotificationCenterWindow.*`、`HotkeyManager.*`。没有整文件拷贝；未读取或移植 TaskbarController。第一轮未采用通知数据库兜底；0.1.2 按新授权增加只读快照。此前未采用窗口移出屏幕；0.1.3 仅按本轮授权移动已识别的原生 toast HWND，详见下文。未采用 Gamma 调色、歌词服务或系统任务栏控制。

MacDock：MIT，Copyright (c) 2026 爱运动的Cc。完整许可见 [MacDock-LICENSE.txt](MacDock-LICENSE.txt)，随源码和安装包分发。此说明也覆盖参考实现中有实质借鉴的调用结构，不因语言改写而遗漏声明。

Cargo 依赖以 `Cargo.lock` 为准；发布包的依赖许可清单由打包流程收集。系统字体使用 Windows 已安装字体，不随包分发字体文件。`assets/` 的应用图形由本项目生成，未从 MacDock 提取。

<!-- 编号：1：新增；主要修改内容：记录参考模块和版权义务；修改目的：保留来源与 MIT 声明。 -->

## 本轮视觉与亮度修复的实际参考

参考版本：[MacDock v3.2.0，提交 81bf134](https://github.com/wanghcongcong-lulu/MacDock/tree/81bf134)，Copyright (c) 2026 爱运动的Cc，MIT。参考检出仅作只读对照，源程序没有依赖该检出的运行路径。

| 实际读取文件 | 借鉴范围 |
|---|---|
| `src/ui/ControlCenterWindow.cpp`、`.h` | 控件胶囊、348 DIP 宽度、字号/间距、媒体区域及拖动时跳过刷新；按本项目功能重排，不加入参考实现的任务栏/夜间等控制 |
| `src/ui/NotificationCenterWindow.cpp`、`.h` | 334×86 DIP 横幅、20 DIP 圆角、12.6/11.4 字号、完整行省略和有限过渡的观感；本项目使用真实应用图标而非统一蓝色铃铛 |
| `src/render/GlassSurfaceWindow.cpp`、`.h` | DesktopWindowTarget、独立 HostBackdrop/tint/前景层、圆角几何裁剪、圆角阴影与隐藏释放；本项目前景接入现有 DXGI 交换链 |
| `src/render/GlassPlate.cpp`、`.h`、`LiquidGlass.h` | 玻璃高光、柔和边缘、饱和度及独立圆角遮罩；没有移植 Dock 底托、预设系统或无关功能 |
| `src/render/BackdropEffects.h`、`CompositionHost.cpp`、`.h` | Windows Composition 的 D2D 效果互操作、DispatcherQueue 和表面更新偏移/裁剪；Rust 自行实现效果对象和生命周期 |
| `src/app/Theme.cpp`、`.h` | 深色玻璃中性色与文字透明度；没有移植系统主题切换功能 |
| `src/ui/MacIcons.cpp`、`.h` | Wi-Fi、蓝牙、太阳、媒体/扬声器等小尺寸矢量图标的比例和圆角线条，按 Rust 绘制接口组织 |
| `src/dock/StackPopupWindow.cpp`、`.h`、`DockPreviewWindow.cpp`、`.h` | 应用浮层的共用玻璃、圆角、hover、字体和阴影；保留本项目 MRU 下拉，不增加文件夹堆栈/实时缩略图 |
| `src/shell/SystemControl.cpp`、`.h`、`SystemAudio.cpp`、`.h` | WMI 背光、DDC/CI 范围及音量接口；额外增加最新值邮箱、去抖和控制对象缓存。明确不采用 Gamma/色温回退 |

没有整段搬运 C++，没有读取或移植 `TaskbarController.*`。上述玻璃参数、图标比例和接口思路的借鉴按 MIT 义务保留来源与完整许可；[MacDock-LICENSE.txt](MacDock-LICENSE.txt) 原文保持不变，并继续由现有打包流程随安装包/许可证 artifact 分发。

<!-- 编号：2：修改；主要修改内容：按实际对照列出 81bf134 的视觉、合成、图标、浮层和硬件文件；修改目的：履行 MIT 来源/版权与许可保留义务；完成后简述：没有引入任务栏控制、Gamma 或无关 C++ 模块。 -->

## 0.1.2 安装与无身份通知的实际参考

继续参考 MacDock v3.2.0 / `81bf134`，完整 MIT 许可原文保持。

| 文件 | 本轮借鉴点 |
|---|---|
| `installer/MacDock.iss` | Inno Setup 的最低权限、LocalAppData 安装、用户快捷方式、可选 HKCU Run 和卸载；本项目自有 AppId/名称/路径 |
| `installer/setup_main.cpp` | 只了解用户级安装/卸载/自启行为；没有移植自定义 C++ 安装器、强杀升级或任务栏恢复代码 |
| `package_release.ps1` | 发布 EXE、版本化文件名、便携包和 SHA256 的组织；本项目使用 Rust＋ISCC，不采用 C++ 编译、网站同步或自动安装 |
| `src/shell/NotificationFeed.cpp`、`.h` | WinRT→通知库双路径、系统 winsqlite3、Notification/NotificationHandler schema、XML 文本及 WinEvent/HWND 识别。改为限量一致性快照、SQLITE_OPEN_READONLY、禁 DTD 的系统 XML、文件事件/秒级合并；不移植源库删除、横幅移出屏幕或宽泛匹配 |

本轮仍未读取或移植 TaskbarController，也未采用 Gamma。MIT 版权和许可随 Setup、便携包、源码和 CI artifact 分发；系统 winsqlite3/Windows XML DLL 使用操作系统自带版本，不将这些 DLL 打包分发。

<!-- 编号：3：修改；主要修改内容：列出本轮实际读取的安装器/发布和通知源码及适配边界；修改目的：更新 MIT 来源义务；完成后简述：保留完整原许可，不整段搬运 C++。 -->

## 0.1.3 五项修复的实际参考

仍为 MacDock v3.2.0 / 81bf134、MIT、Copyright (c) 2026 爱运动的Cc；原 MacDock-LICENSE.txt 保持并随包分发。

| 文件 | 本轮借鉴/适配 |
|---|---|
| `src/shell/NotificationFeed.cpp`、`.h` | IsWindowsNativeToastPopup、HideNativeToastHwnd、WinEvent 过滤/复用；本项目以实际 EXE 文件名核对，标题与几何分支适配，增加同 PID/类/原 DPI 恢复、有限核实/事后卡片健康、失败停用及脱敏有界日志 |
| `src/ui/ControlCenterWindow.cpp`、`.h` | Wi-Fi/蓝牙/声音 chevron、主区与箭头分开的命中、返回/刷新/列表圆角和行距；适配现有 Rust Surface，同页显示，不移植密码输入或其它功能 |
| `src/shell/SystemControl.cpp`、`.h` | WLAN 网络/profile/连接/断开与经典蓝牙记忆设备枚举（不 inquiry）；本项目不写密码 profile，蓝牙连接/断开委托系统设置 |
| `src/shell/SystemAudio.cpp`、`.h` | Core Audio 默认端点/音量接口风格；本项目自行补充播放设备枚举及 IPolicyConfig 兼容切换，并提供失败设置回退 |

没有整段搬运 C++、没有读取或移植 TaskbarController。移动仅针对已识别的原生 toast HWND（本轮明确授权），不操作其它 Shell 窗口/任务栏；通知库继续只读快照，不改源库，不使用 Gamma。

<!-- 编号：4：修改；主要修改内容：补充本轮实际参考的通知识别、二级面板与硬件文件及 Rust 适配边界；修改目的：履行 MIT 来源与许可义务；完成后简述：完整许可原文保留，不移植无关模块。 -->
