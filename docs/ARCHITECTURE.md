# 开发结构与接口边界

| 模块 | 职责 |
|---|---|
| `crates/core/src/config.rs` | TOML、默认值、配置校验、热键、路径规则 |
| `crates/core/src/model.rs` | 应用/窗口数据、固定项与去重MRU合并 |
| `core/lyrics.rs`、`activation.rs`、`brightness.rs` | LRC时间轴、来源激活优先级、内屏匹配安全规则 |
| `platform/media.rs`、`lyrics_net.rs` | 共享GSMTC事件/会话代次、系统HTTPS歌词与有界内存缓存 |
| `platform/app_launch.rs`、`display.rs` | 用户固定目标/通知来源激活、显示拓扑与内外屏身份 |
| `crates/core/src/layout.rs` | DIP/像素换算、尾巴折叠、工作区约束、通知排布 |
| `crates/core/src/interaction.rs`、`island.rs` | 最新值去抖、文本行预算及岛整体可见几何判断 |
| `crates/core/src/cache.rs`、`runtime.rs` | 双预算 LRU、可停止条件变量信号 |
| `crates/core/src/notifications.rs` | 基线、去重、更新、移除、队列和计时 |
| `crates/app/src/platform/desktop.rs` | 岛发现、WinEvent、可见性、窗口枚举和前台切换 |
| `crates/app/src/platform/system.rs` | 系统控制工作线程、亮度/硬件/网络状态（媒体已独立） |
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

窗口事件回调向最多 128 条的事件缓冲合并句柄/类型，再向消息窗口投递一次唤醒；岛位置事件按 PID/已确认 HWND树过滤，先处理位置、无动画。岛跟随在主线程执行；应用扫描按事件合并（最短 100ms），岛缓存状态每 5 秒校验，完整查找/应用枚举每 30 秒兜底，未变化不重绘。附属入口由单个窗口绘制，跟随时小点和图标不会分别移动。只读取岛和应用窗口；SetWindowPos 用于自有窗口，以及经过识别的原生 toast（保存坐标/同 PID 恢复）；不用于其它 Shell 窗口。

系统控制线程在面板关闭时无限阻塞，可见时以 2 秒采样状态、10 秒更新较慢硬件（操作/跨屏立即刷新）。通知以变更事件和条件变量唤醒，正常每 30 秒校验，事件不可用时 5 秒兜底，暂停时无限阻塞。后台结果通过有界通道及合并的 WM_APP 唤醒 UI，不靠短周期 UI tick。滑块请求合并并限频；显示器切换后重新发送监视器目标。内屏 WMI 规范化匹配配对实例，仅已确认内屏且唯一活动实例时回退；外屏不试WMI，采用DDC/VCP。外屏物理监视器句柄在作用域结束销毁。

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

0.1.4媒体从system.rs抽出，控制中心与左条共用manager/会话和命令，不因关闭主面板而失效。五类SMTC事件按代次合并，歌词网络与媒体分线程，下一句一次性唤醒；普通时间轴校准不造成UI持续重绘。0.1.8 删除悬停控台、专属音量订阅与进度重绘；横条和控制中心继续共享 GSMTC。右入口与音乐共用实际/区域锚点，DWM只诊断，竖直对齐顶部15DIP。

通知点击只由core/activation.rs生成可信来源的候选优先级，平台依次尝试；不解析执行任意toast launch。duration_seconds=0对应remaining_ms=None，超大有限值饱和换算并分段计时。5A三秒恢复未改。固定项与MRU在core合并，配置保存顺序稳定，离线图标仍可按缓存提取；启动路径运行时展开，相对路径以EXE目录解析。

<!-- 编号：6：修改；主要修改内容：新增共享媒体/HTTPS/激活/拓扑模块，明确1A/3B/4B/5A和永久计时边界；修改目的：便于继续维护0.1.4；完成后简述：无任务栏/Gamma/系统库写入。 -->

## 0.1.5 历史实现（跟随部分已替换）

`core::FollowVisibility`区分硬隐藏与暂态区域/alpha/尺寸，运动中沿用有效锚点，静止220ms仍无效才隐藏。LOCATION/CLIENT事件只接受确认的岛窗口树；位置路径不发现/枚举应用，不更新设置候选/状态控件。左右Surface以DeferWindowPos同批提交，位置/尺寸不变不改region或invalidate，显示中的窗口不重复SHOW/改Z序。原5秒维护/30秒发现仅作安全兜底。

事件立即跟随，并启动16ms短时补采；有效几何改变把静止期限推后120ms，连续事件维持活动，稳定后取消。单次事件补采上限约2秒（持续不确定运动可延长到最后变化后的220ms）；没有常驻帧循环。整体隐藏立即释放；不确定过渡期不调用hide，不重建交换链/重播淡入。

通知点击使用新的完整安全步骤执行器：刷新运行窗口（窗口属性AUMID优先于进程API）、精确身份/唯一进程名/有界标题匹配、受限前台激活、注册AppsFolder桥接与本地服务激活管理器、Shell/系统Explorer及验证文件。失败继续，成功才关闭卡片。诊断仅记录身份和API，不记录窗口标题（可能有聊天内容）。详情见V015-FIXES.md。

<!-- 编号：7：修改；主要修改内容：补充0.1.5跟随、激活与胶囊控制行为；修改目的：说明资源预算和兼容性；完成后简述：保持事件驱动与实机验收边界。 -->

区域暂时消失但窗口仍有效时，保留已确认区域的DIP留白并随实际矩形立即变化；不退回整个透明窗口右缘造成横跳。该缓存只属于当前确认目标，换HWND后重置。

0.1.6：`desktop::island_anchor` 每次只采一组窗口证据：WS_VISIBLE、最小化、DWM cloak、目标身份、实际矩形是否离开所有显示器；DWM 边框和分层 alpha 仅诊断。`RegionBounds::anchor` 选择区域/实际矩形并应用 DIP 留白；取不到可用几何时 `FollowVisibility` 保持已显示的位置与显示器。明确隐藏时保存一个固定截止时间，250ms 后重查；可见或不确定采样撤销截止。锁屏例外，立即隐藏。

岛根或同 PID 子树的 WinEvent 合并投递一次即处理，不用帧采样。系统和回调均过滤本进程；自己的附属 HWND 不接纳 DPI 建议矩形来覆盖锚点。窗口移动只提交位置，左右都要移动时同批提交；大小和 DPI 不变不重设区域、不重画。真正隐藏才释放画布；无会话或关闭音乐仍单独收起音乐条。通知点击继续用 0.1.5 的激活路径。

<!-- 编号：8：修改；主要修改内容：记录 0.1.6 证据、滞回和摆位边界；修改目的：可审查显隐生命周期；完成后简述：不捕屏、不读岛进程内存。 -->

0.1.7 依据岛仔 `main.rs` / `native.rs` / `layered.rs`：全屏隐藏会提交空区域；兼容渲染的输入主窗 alpha=1，独立的 `DaozaiLayeredDisplay` 才是显示层。关联已知同 PID/线程且矩形相交或直接紧邻主窗上方的显示层；显示层还须在屏幕上且未 cloak。`DaozaiGlassBackdrop` 是可选的模糊底板，不把底板隐藏当成岛隐藏。真正空区/零尺寸/零 alpha 需要区别于查询失败、非零小尺寸、仍在显示的桥接层；硬隐藏和渲染隐藏均需短复核。

岛仔 `window_bounds.rs` 会按需先扩大为完整画布，待紧框稳定 160ms 再收窄。观察者使用屏幕物理坐标、裁剪 region 与窗口框的交集，并对外形变化使用独立 210ms 静稳截止；首显和跨屏不套用旧工作区。布局先找不遮挡的顶部带，必要时用相邻行。如果岛实际占满工作区，完整同高、在屏内且在岛外在几何上无解，此时优先完整可点；仅在与岛窗重叠且 Z 序落后时调整自家窗口的相对顺序，不移动岛或系统窗口。

<!-- 编号：9：修改；主要修改内容：说明渲染层证据、交接和空间不足时的取舍；修改目的：同步 0.1.7 的行为与验证边界；完成后简述：不改变通知激活与电源行为。 -->

0.1.8：`SideLayout::project` 用同一套完整岛体避让规则预演和实际摆位。`SideFollow` 只比较两侧矩形、避让方向、DPI 与折叠数；普通顶部的两个终点用相对顶部中心的 DIP 保存在内存中。真实区域、开合方向、已学习轮廓和安全空间必须同时匹配；不依赖跨进程同步消息。画布本身不能作为缓存证据。未匹配的摆位继续用 210ms 稳定确认；明确还在裁框交接的内区等待真实紧框，只有外框确实停用裁剪、同一内区持续 900ms 才保守采用。岛的可见性另由原状态机决定。

<!-- 编号：10：修改；主要修改内容：说明终点条件和音乐条生命周期；修改目的：区分位置、可见性与媒体订阅。 -->

0.1.9 优先按完整区域预演双侧布局。顶部内区可靠且发生遮挡时本轮即批量摆位；缺失、跨框裁剪、整块画布不是内收证据。画布比例由 402 逻辑高度、宽高关系与岛仔允许的缩放步长联验，不用于 Windows 控件。固定画布的普通开合不再等待两端缓存或静稳截止；紧框交接保留原有保护。
