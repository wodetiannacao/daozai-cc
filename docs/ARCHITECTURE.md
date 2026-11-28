# 开发结构与接口边界

| 模块 | 职责 |
|---|---|
| `crates/core/src/config.rs` | TOML、默认值、配置校验、热键、路径规则 |
| `crates/core/src/model.rs` | 应用/窗口数据、AUMID/EXE 聚合后的 MRU 排序 |
| `crates/core/src/layout.rs` | DIP/像素换算、尾巴折叠、工作区约束、通知排布 |
| `crates/core/src/interaction.rs`、`island.rs` | 最新值去抖、文本行预算及岛整体可见几何判断 |
| `crates/core/src/cache.rs`、`runtime.rs` | 双预算 LRU、可停止条件变量信号 |
| `crates/core/src/notifications.rs` | 基线、去重、更新、移除、队列和计时 |
| `crates/app/src/platform/desktop.rs` | 岛发现、WinEvent、可见性、窗口枚举和前台切换 |
| `crates/app/src/platform/system.rs` | 系统控制工作线程、硬件/媒体/网络状态 |
| `crates/app/src/platform/icons.rs` | 异步 Shell/窗口图标、透明位图、WIC 流解码 |
| `crates/app/src/platform/notification_db.rs`、`toast_identity.rs` | 系统 SQLite 只读快照、目录事件、自测 AUMID |
| `crates/app/src/platform/notification.rs` | 监听工作线程、UI 授权、测试通知、toast 识别、事后健康与失败停用 |
| `crates/app/src/platform/graphics.rs`、`glass.rs` | Windows Composition 圆角 HostBackdrop/阴影/tint、DXGI 透明前景、Direct2D/DirectWrite |
| `crates/app/src/platform/settings.rs` | 原生设置控件、滚动和 DPI 布局 |
| `crates/app/src/platform/wake.rs`、`mouse.rs` | 有界结果消息唤醒、热区鼠标事件 |
| `crates/app/src/platform/ui.rs` | 消息循环、窗口生命周期、绘制/命中、状态协调 |
| `crates/app/src/platform/store.rs` | 用户目录、原子配置写入、限量日志 |
| `packaging/`、`.github/workflows/` | EXE 资源、Inno Setup 和构建产物（MSIX 仅遗留可选） |

主界面线程为 STA，后台系统控制、图标和通知线程为 MTA。消息通道有界，后台只返回普通 Rust 数据；主线程不等待 WMI/DDC、媒体和通知异步结果。通知授权和 Radio 授权在 UI 线程发起，用完成回调返回普通数据。

WndProc 不借用 Controller。原生控件同步发送的 WM_COMMAND、WM_CLOSE、DPI/大小/滚动/锁屏消息转为队列事件，在外层循环处理，避免 SetWindowPos、控件和模态系统界面的同步消息造成 Rust 可变借用重入。DPI 建议矩形在原消息有效期内复制/应用，不把临时 RECT 指针传到下一轮。

窗口事件回调向最多 128 条的事件缓冲合并句柄/类型，再向消息窗口投递一次唤醒；岛位置事件按 PID/目标 HWND 过滤。岛跟随在主线程执行；应用扫描按事件合并（最短 100ms），岛缓存状态每 5 秒校验，完整查找/应用枚举每 30 秒兜底，未变化不重绘。附属入口由单个窗口绘制，跟随时小点和图标不会分别移动。只读取岛和应用窗口；SetWindowPos 用于自有窗口，以及经过识别的原生 toast（保存坐标/同 PID 恢复）；不用于其它 Shell 窗口。

系统控制线程在面板关闭时无限阻塞，可见时以 2 秒采样状态、10 秒更新较慢硬件（操作/跨屏立即刷新）。通知以变更事件和条件变量唤醒，正常每 30 秒校验，事件不可用时 5 秒兜底，暂停时无限阻塞。后台结果通过有界通道及合并的 WM_APP 唤醒 UI，不靠短周期 UI tick。滑块请求合并并限频；显示器切换后重新发送监视器目标。内屏 WMI 按设备实例名匹配，不用第一个亮度实例冒充当前显示器。外屏物理监视器句柄在作用域结束销毁。

自动隐藏不再依赖手工资格、已读取通知或自家卡片前置。WinEvent 候选识别后立即 ShowWindowAsync＋异步 SetWindowPos；200ms 核实，三次/连续失败、目标改变、隐藏后三秒无新卡片绘制等停用，设置保存原因。恢复核对同 PID/类及当前分类，过期只还原坐标不重放显示。详见 V013-FEEDBACK.md。

正常退出卸载钩子、释放热键、销毁自己的窗口，尝试恢复最近仍确认有效的横幅。强杀没有正常清理保证。后续可在有实机证据时增加特定 OS/Shell 版本规则；不允许通过模糊标题、仅尺寸或仅象限匹配扩大抑制范围。

Linux 核心测试不链接 Windows API；Windows-target 检查真实编译平台模块，非 Windows 入口只显示不支持运行提示，不替代 Windows 实现。EXE 资源嵌入需显式 `embed-manifest` 功能并在 Windows 构建；类型检查不依赖 SDK/链接器。

已核对的官方接口说明：

- [Notification listener](https://learn.microsoft.com/en-us/windows/apps/design/shell/tiles-and-notifications/notification-listener)：授权须在 UI 线程发起、需检查权限、支持变更事件和读取，不是 toast 弹出前拦截接口。
- [uap3:Capability](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap3-capability)：`userNotificationListener`。
- [uap7:Capability](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap7-capability)：`globalMediaControl`；不误放到 restricted capability 命名空间。
- [GlobalSystemMediaTransportControlsSessionManager](https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessionmanager)：仅控制发布给系统的媒体会话。

<!-- 编号：1：新增；主要修改内容：记录模块、线程、消息、系统控制和抑制边界；修改目的：便于后续开发和实机问题定位。 -->

渲染资源在可见 WM_PAINT 惰性创建，隐藏后解绑并释放交换链；全部自绘浮层隐藏时 Trim 并释放共享设备。图标、字体和纹理缓存有硬上限，媒体/图标像素以 Arc 共享，没有持续动画或每帧调度。完整间隔、缓存预算和实测步骤见 [PERFORMANCE.md](PERFORMANCE.md)。

<!-- 编号：2：修改；主要修改内容：记录事件合并、后台阻塞及按需图形生命周期；修改目的：与降占用实现保持一致；完成后简述：线程与模块边界保持不变。 -->

0.1.1 的合成层、字号/几何参数、拖动保护和尺寸门控详见 [UI-REPAIR.md](UI-REPAIR.md)。亮度使用容量一邮箱、250ms 去抖和至少 350ms 写间隔；拖动期间暂停采样，写后保护 700ms，快照修订号过滤旧回读。WMI/DDC 对象仅缓存当前目标，关闭且无最终待写值时释放。

<!-- 编号：3：修改；主要修改内容：记录玻璃视觉树、交互邮箱及展开门控的新边界；修改目的：便于继续修复 Windows 视觉和硬件问题；完成后简述：工作线程与低频调度原则不变。 -->

0.1.2 的普通 EXE/Setup 和通知双路径详见 [SETUP-NOTIFICATIONS.md](SETUP-NOTIFICATIONS.md)。来源切换重建通知基线；Windows 合成测试使用自建库，生产查询只打开副本且只读。WinRT 身份失败不结束后台或程序。

<!-- 编号：4：修改；主要修改内容：新增只读库/自测注册边界与默认安装方案；修改目的：普通 EXE 无包身份运行；完成后简述：保留 UI/硬件/玻璃和事件架构。 -->

`device_lists.rs` 在 MTA 以页面选择/代次管理最多 64 行的 WLAN、蓝牙配对和 Core Audio 输出数据；仅页可见时 5 秒查询，返回/关闭阻塞。有界命令 8/结果 4；默认输出切换使用兼容 IPolicyConfig，失败提示并跳系统设置。`core/devices.rs` 与 `core/toast.rs` 提供可测试的页面代次和分类规则。

<!-- 编号：5：修改；主要修改内容：新增二级列表模块与自动 toast 生命周期、展开可见性边界；修改目的：说明五项反馈适配的线程和 API；完成后简述：不引入常驻扫描或帧循环。 -->
