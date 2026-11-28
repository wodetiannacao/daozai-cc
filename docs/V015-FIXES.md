# 0.1.5：通知点击、展开跟随与直接播放控制

基线9e5f6ab（0.1.4）。普通EXE＋Inno Setup、最低权限、原安装AppId和配置路径不变；版本0.1.5，EXE/可选MSIX清单0.1.5.0。没有改变通知抑制3秒恢复、亮度/省电取舍、歌词默认开启、固定应用或永久通知配置。

## 0. 通知点击：身份桥接与全链兜底

源码可确认的根因：

- identity只允许ASCII及少量标点，桌面注册ID中的空格、括号/Unicode会被拒绝。
- 原计划先尝试AUMID，只精确比对进程AUMID/EXE；Electron可能把AUMID仅存于窗口属性，NotificationHandler.PrimaryId又可能是com.squirrel等注册名称，与进程返回值不同。
- Window切换失败直接返回，未再执行Shell/EXE；激活管理器原用INPROC_SERVER，而参考使用LOCAL_SERVER。
- 原已有AttachThreadInput和还原最小化，但缺少BringWindowToTop/AllowSetForegroundWindow和详细结果，无法判断前台切换具体在哪一步失败。

本环境没有Grok Bot安装及其真实Handler，不能声称查到了用户机器的确切PrimaryId。现以通用机制覆盖这类差异，不写死Grok程序名：

1. 点击时重新有限枚举运行应用（最多256应用/1024接受窗口、每应用64窗口）。窗口属性System.AppUserModel.ID优先于进程API。优先精确AUMID/规范化EXE，然后唯一进程名/应用名（支持排版空格及注册ID末段），最后唯一的标题开头完整名称＋分隔符；不匹配正文中任意出现的词，不按通用Chrome/Electron/Explorer/Notepad标题猜应用，不在同名歧义应用中选一个。无常驻扫描。
2. 核对窗口仍有效且PID一致，ShowWindowAsync恢复最小化、AllowSetForegroundWindow、RAII附加前台/目标线程、BringWindowToTop、SetForegroundWindow，并核对最终前台HWND。失败继续后续步骤，不打开设置窗打断链路，不发送伪造按键/强抢循环。
3. 点击时查询系统AppsFolder安装对象，桥接注册ID、友好名与Link.TargetParsingPath；精确ID优先，友好名必须完整枚举后唯一。上限512条、逐项300ms预算，达到上限不依据不完整列表猜名字；COM单次阻塞可能超过预算。
4. 使用IApplicationActivationManager（LOCAL_SERVER）、验证的shell:AppsFolder对象、系统Windows目录的explorer.exe启动该单一对象，最后尝试已配置/已解析的EXE或快捷方式。窗口、AUMID、Shell失败均继续；系统报告接受启动后停止，不无限重启软件。
5. 仅接受安全的来源ID/完整EXE，不读取/执行toast XML launch任意命令、URL或协议。EXE必须存在且扩展名匹配；Shell对象先验证。成功才关闭卡片，失败给简短提示并保留卡片。

日志：`%LOCALAPPDATA%\DaozaiCC\logs\notice-activate.log`，上一份`notice-activate.previous.log`，每份约256KiB上限，轮转失败停止追加；仅用户点击时写。设置状态显示完整路径。记录原始PrimaryId/app_id、来源显示名、解析结果、尝试身份、HWND/PID/EXE文件名/类名、API与Win32结果。不记录通知标题/正文、窗口标题、聊天或歌词；GetLastError仅在API定义支持且失败时有判读价值，需结合布尔/HRESULT和最终前台核对。没有把安装盘当用户数据目录。

限制：权限等级/安全桌面、退出竞态、Shell注册失效、只有托盘无普通窗口、重复同名身份仍可能阻止激活；Shell成功只说明接受了启动，不能证明播放器/桌面应用已展示。不会为了猜深链执行任意payload，不保证跳到原聊天。Grok Bot实机验收须附该日志，才能确认其具体身份路径。

## 1. 展开与收回：保留画布、同批移动

原实质问题是DIRTY_MESSAGE对已合并的HIDE/SHOW先无条件hide，导致canvas=None，随后follow又显示/重建/淡入；空区域/alpha=0/极小尺寸也会让锚点一帧变None；左右单独SetWindowPos并每次SWP_SHOWWINDOW；位置事件仅接受OBJID_WINDOW，会漏掉确认岛窗口树的OBJID_CLIENT变化。部分订阅失败只检查location，state失败不会重试。上述路径均已修正。

- 事件抵达后立即读取当前确认的HWND/PID/区域/实际矩形，丢弃过期HIDE动作；GetWindowRect始终为坐标基准，DWM只诊断，不在动画中切来源。窗口树内的CLIENT事件也可触发，拒绝其他进程/窗口树。
- hard_hidden区分真正销毁、WS_VISIBLE关闭、cloaked、最小化或整个窗口移出工作区：立即隐藏并释放附属交换链。空区域、alpha=0或微小尺寸为暂态：保留上次有效体与画布，持续几何变化可续期，静止220ms仍无效才隐藏。不会默认“展开即隐藏”。
- 事件立即follow，并启动仅运动期16ms补采，几何变化将静止期限延后120ms；稳定后约120～240ms取消，不再帧采样。无事件连续补采约2秒上限，不确定但实际仍运动时可延长到最后变化后220ms；这不是常驻轮询。已有5秒维护/30秒发现仅作遗漏事件/钩子失败安全兜底。
- 位置专用路径不发现/枚举应用、不刷新候选与状态控件、不抽图标/同步读取硬件。窗口位置/尺寸不变不提交；位置变化但尺寸/DPI不变不重绘、不改region。显示中不重复SWP_SHOWWINDOW，Z序不变使用SWP_NOZORDER。
- 左右Surface用同一DeferWindowPos批次提交，失败才逐项回退；动画不插值、不额外延迟贴边。右缘3DIP、顶部中心15DIP与校准保持，展开高度不导致下沉。真正隐藏后仍释放GPU资源。

边界：没有第三方岛仔源码/真实HWND。如果岛在固定透明HWND内做纯合成、又不暴露任何几何/区域/子窗口状态，无法由Win32推算内部可见岛体；校准仍适用。实际WS_VISIBLE关闭会作为真实隐藏处理，若第三方本身在展开中跨消息反复关闭该位，需依实机窗口记录进一步区分，不能在Linux证明此种行为不存在。

## 2. 横条直接控制

原0.1.4胶囊只注册MusicPlayer打开区，播放三按钮只在悬停控台。现扩为**272×48 DIP**，保留MacDock的15DIP圆角、玻璃、封面5DIP边距/38DIP图、字号/粉色按钮风格；右侧常显上一首、播放/暂停、下一首，每个命中区28×32DIP，曲名/歌词在其左侧省略。

空间不足压缩文字，最小156DIP仍保留封面和三个按钮；再窄时不跳到其它位置。按钮独立命中，不打开播放器，也不安排悬停控台；已入队的旧悬停WM_TIMER也要核对当前区域才生效。非按钮区域点击仍打开播放器，悬停控台保留音量/完整信息。沿用GSMTC事件服务、会话代次及能力位，无新增媒体轮询。控台外观/歌词及联网开关保持。

## 检查与本机验收

Linux核心测试覆盖放宽ID/危险payload、唯一名称/注册末段、拒绝浏览器误匹配、步骤顺序和窗口失败继续；连续矩形变化、空区域/微小尺寸保护/停止运动超时、真实隐藏即刻清除；新胶囊宽度/DPI和三个命中区不重叠。完整命令和结果见VALIDATION.md第七轮。本环境没有Windows运行、Grok Bot/岛仔或ISCC，未生成Setup、未触发远程工作流，编译通过不是运行验收通过。

用户本机顺序：退出旧进程→0.1.5 Setup覆盖原D盘目录→Grok Bot运行/最小化/退出分别点击通知→反复展开/收回/拖动/混合DPI多屏→胶囊三按钮及悬停区域→空闲CPU/GPU/句柄稳定。原亮度、固定、联网歌词开关、永久通知及3秒恢复须回归。

主产物 `dist/DaozaiCC-Setup-0.1.5-x64.exe`，仍由Windows本机或现有windows-latest工作流生成；本轮只本地提交，不push。

<!-- 编号：1：新增；主要修改内容：记录0.1.5三项根因、适配、日志、预算与实机边界；修改目的：可复盘而不把Linux检查当实机成功；完成后简述：保留原产品/隐私约束。 -->

区域暂时消失但窗口仍有效时，保留已确认区域的DIP留白并随实际矩形立即变化；不退回整个透明窗口右缘造成横跳。该缓存只属于当前确认目标，换HWND后重置。
