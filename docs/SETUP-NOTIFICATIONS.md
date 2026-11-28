# 0.1.9：普通 EXE、Inno Setup 与无身份通知

用户已确认本轮变更 1A/2A：不再以 MSIX/证书作为默认安装及通知前提，允许读取通知库快照。此前文档中“禁止通知数据库”“需要 MSIX”是旧版本历史，本页与 README 的当前行为优先。3A 省电真实状态及设置入口、功能取舍、玻璃样式、亮度去抖、岛展开现在仍显示，整体隐藏才跟随隐藏，详见 V013-FEEDBACK.md。

## 安装与发布

- Rust 版本 0.1.9，Setup 版本 0.1.9，EXE 清单数值版本 0.1.9.0。主脚本 `packaging/Build-Setup.ps1`：Windows 构建带图标和 asInvoker/DPI manifest 的 EXE，静态 CRT，收集项目/MacDock/Cargo 许可，调用 Inno Setup 6 的 ISCC。
- `packaging/DaozaiCC.iss` 使用固定自有 AppId、`PrivilegesRequired=lowest`，默认 `{localappdata}\Programs\DaozaiCC`；用户开始菜单快捷方式始终创建。桌面/自启均为默认不勾的附加任务，每次安装需按意愿选择。HKCU Run 的命令路径带引号，取消选项移除旧值；卸载清安装文件、快捷方式、Run 和自有 AUMID 注册，不清用户 TOML。
- 自启仅用户级；不安装服务、不提权、不操作任务栏。运行中升级/卸载请先从设置退出，Inno 的 Restart Manager 可提示关闭占用文件的程序；不移植 MacDock 自定义安装器的进程强杀。
- 默认产物 `dist/DaozaiCC-Setup-0.1.9-x64.exe`、`dist/daozai-cc.exe`、`dist/DaozaiCC-0.1.9-x64-portable.zip`、`SHA256.txt` 和 `licenses/`。便携 ZIP 包含全部许可证；分发裸 EXE 时应同时分发许可文件。
- CI `windows-latest` 执行 `choco install innosetup --yes --no-progress`、Windows 全目标测试和脚本，上传 artifact；Linux 作纯逻辑测试与 Windows 类型/Clippy 检查。不签名、不创建证书、不自动安装、不发 Release、不修改计费。无签名可能触发 SmartScreen/企业策略，这不等于需要信任自签证书。
- 旧 MSIX 工具保留为非默认调试路径；Setup 不自动卸载旧包或读迁移旧包数据。旧用户应退出、备份配置、在系统设置卸载旧包，再安装和迁移 TOML。

## 通知来源与读取

| 阶段 | 实现 |
|---|---|
| 优先路径 | 尝试 UserNotificationListener 与 GetAccessStatus；有权限则用 NotificationChanged 和系统列表，不因没有包身份失败退出 |
| 自动兜底 | 运行时解析 FOLDERID_LocalAppData，源为 `Microsoft/Windows/Notifications/wpndatabase.db`；复制存在的 DB、`-wal`、`-shm` 到 `DaozaiCC/notification-cache/snapshot-PID` |
| 一致性/空间 | 复制前后比较三个文件大小和修改时间；复制时限制长度，不锁住系统写入。DB/WAL 各最大 128MiB，SHM 最大 8MiB；变化/超限/访问失败就返回不健康，等待事件或低频重试。这是尽力一致的文件快照，不是 VSS/事务级原子备份 |
| 只读查询 | 用 LOAD_LIBRARY_SEARCH_SYSTEM32 加载系统 winsqlite3；SQLite 仅打开副本，SQLITE_OPEN_READONLY，固定 SELECT 连接 Notification/NotificationHandler，最多最新 256 行。保留 WAL，不使用 immutable 忽略未 checkpoint 数据；没有写库、删除系统通知或源库 checkpoint |
| 载荷 | 单条最多 64KiB；UTF-8、带/不带 BOM 的常见 UTF-16 编码。系统 XML DOM 禁 DTD/外部解析，深度最多 32，最多 8 个文本，标题 200/正文 1000 字符；不支持或不完整载荷跳过 |
| 来源信息 | PrimaryId 保留为应用身份；Shell AppsFolder 取真实名称/图标，不可用时使用可读标识/中性铃铛，不信任 XML 图片路径加载任意文件。名称缓存 64 项/32KiB，图标仍 32 项/512KiB，每轮至多提取 5 个新/可见来源 |
| 基线 | 两条路径不合并，按可用性优先。首次、切换来源、锁屏/关闭恢复、失败恢复时建立基线，不重放历史；64 位行 ID 不截断；本地关闭不影响系统记录 |

快照包含用户通知内容，仅在本地读取期间存在。正常作用域结束删除 DB/WAL/SHM；读取前清理本 PID 残留，并限量清理确认进程不存在的本程序快照目录。强杀、断电、权限故障可能留下副本；下次成功读取清理，用户也可在退出后删除 `DaozaiCC/notification-cache`。不上传，不把正文写入诊断日志；这与“从不落盘正文”不同。

## 事件与低占用

通知后台仍使用条件变量和有界消息队列。兜底时另有阻塞目录监视线程：FindFirstChangeNotification＋WaitForMultipleObjects；目录写入/文件名/大小变化才唤醒，真实事件之后进入一次性 250ms 合并窗口。实际读取至多每 250ms 一次，未变文件只复用快照结果，不反复复制/执行 SQL。

正常事件路径 30 秒权限/状态健康校验；WinRT 事件或目录监视不可用才降为 5 秒校验/尝试，目录注册失败 30 秒重试。关闭通知或锁屏立即通知后台停用目录句柄、清缓存并无限等待；已开始的复制/系统 API 可能完成一次，迟到结果按代次丢弃。控制中心关闭后仍需接收通知，因此不停止必要的通知监听，但继续停止系统控制采样及释放该面板渲染资源。

UI 的 5 秒维护、30 秒发现、可见面板 2 秒/硬件 10 秒、按需一次性期限保持。没有新增常驻高频渲染/动画，隐藏释放交换链的行为不变。

## 自测、toast 隐藏与降级

普通 EXE 的“发送测试通知/开始抑制测试”使用 Win32 AUMID `DaozaiCC`，注册用户 `Software\Classes\AppUserModelId\DaozaiCC` 与必要的开始菜单 `DaozaiCC/岛仔控制中心.lnk`；这不是包身份。Setup 提前写入同样的标识和快捷方式，卸载删除；直接运行的便携版若测试后不再使用，可退出后仅删除上述自有项/快捷方式。移动便携 EXE 后再次自测会更新本程序自有快捷方式目标；不修改其他应用的快捷方式。

0.1.3 按已确认要求改为自动兼容隐藏，默认启用，旧配置一次性迁移；无测试/指纹前置。WinEvent 候选识别后立即 SW_HIDE＋异步移出屏幕，严格排除其它 Shell 功能窗和任务栏；200ms 核实，恢复核对同 PID/类及原显示器。三秒内无新卡片首绘、反复失败、目标变化、读取超时、绘制失败或会话异常会自动停用并写明原因。测试按钮仅辅助。

用户数据下 `logs/toast-hide.log` 保存限量、脱敏的 API/候选诊断，设置显示完整路径并可打开。与 D 盘等自定义安装位置无关。识别/停用规则、恢复时限、日志字段和五项验收见 [V013-FEEDBACK.md](V013-FEEDBACK.md)。不是弹出前取消 API，不承诺零闪现或所有 Windows build 可用。

系统通知数据库是未公开 schema；访问拒绝、活跃写入、加密/压缩载荷、系统更新等均可能使此兼容路径不可用。此时提示状态、禁用抑制，其它功能继续。微信自有弹窗不会因数据库兜底变成可读取的系统通知，仍不实现微信或手机通道。

验收见 WINDOWS-ACCEPTANCE.md，真实结果见 VALIDATION.md。本 Linux 环境没有运行 Windows/Inno/系统通知库/真实 toast 隐藏；Windows CI 的合成库测试也不能代替实机验证。

<!-- 编号：1：新增；主要修改内容：说明 0.1.2 安装器、无身份双来源、快照隐私/限制和事件调度；修改目的：使已确认改方案可审计；完成后简述：明确旧方案历史、降级与 Windows 待验收。 -->

<!-- 编号：2：修改；主要修改内容：同步 0.1.3 交付、250ms 调度、自动隐藏/诊断及展开策略；修改目的：当前说明不再要求旧手动资格；完成后简述：保留只读快照与安装路径规则。 -->

0.1.4 保持已安装D盘路径与同一AppId，用户数据/日志不在安装盘。通知点击按来源身份激活，不重放任意launch命令；时长0永久、正整数无30秒上限；三秒恢复原生横幅兜底保持。新增联网歌词默认开及关闭说明见 [V014-IMPLEMENTATION.md](V014-IMPLEMENTATION.md)。

<!-- 编号：3：修改；主要修改内容：同步0.1.4交付及通知点击/永久时长/三秒兜底；修改目的：指导自定义路径升级；完成后简述：MSIX仍非默认，无证书要求。 -->

## 0.1.5 点击诊断与覆盖安装

使用同一AppId与原D盘安装目录覆盖，配置/日志仍在Known Folder用户数据下，不写安装盘。主产物 `dist/DaozaiCC-Setup-0.1.9-x64.exe`；现有windows-latest工作流无需修改，用户推送后构建/上传Setup、EXE、SHA256与许可证。本轮Linux不生成Setup。

点击卡片先枚举当前运行窗口并尝试激活，再桥接AppsFolder注册身份，失败继续全部安全兜底。详细结果在 `%LOCALAPPDATA%\DaozaiCC\logs\notice-activate.log`，当前/上一份各至多约256KiB，设置状态区显示完整路径。原toast-hide.log及3秒未首绘恢复原生横幅机制保持。见 [0.1.5 专项说明](V015-FIXES.md)。

<!-- 编号：4：修改；主要修改内容：更新0.1.5安装默认版本、通知激活日志和覆盖验收；修改目的：定位桌面Handler身份差异；完成后简述：不要求证书/包身份。 -->

0.1.6：退出 0.1.5 后，选原 D 盘安装目录覆盖。设置状态区列出用户数据目录下的 `logs/follow.log`，不随安装盘切换。

<!-- 编号：5：修改；主要修改内容：更新 0.1.6 默认产物；修改目的：覆盖安装验收；完成后简述：通知链路不变。 -->

0.1.9 沿用同一个 Inno AppId，退出旧进程，在原安装目录（包括 D 盘）覆盖。

<!-- 编号：6：修改；主要修改内容：更新默认安装包与便携包文件名；修改目的：同步 0.1.7 的行为与验证边界；完成后简述：不改变通知激活与电源行为。 -->

<!-- 编号：7：修改；主要修改内容：同步 0.1.8 产物；修改目的：沿用原 AppId 覆盖安装。 -->

<!-- 编号：8：修改；主要修改内容：同步 0.1.9 安装产物版本；修改目的：明确本次覆盖安装包。 -->
