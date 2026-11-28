# daozai-cc

为「岛仔」灵动岛配套的 Windows 11 独立控制中心小程序。不修改岛仔本身。

当前版本 **0.1.3**，五项本机反馈修复见 [修复与验收依据](docs/V013-FEEDBACK.md)。

## 已实现的功能

- 按窗口标题「岛仔」定位灵动岛，在岛右侧贴一个控制中心小点；岛整体隐藏时，小点和程序图标一起隐藏；岛展开仍显示并跟随
- 小点右侧并排显示最近激活的程序图标（默认 3 个，可设置），其余收成「+N」下拉；单击图标切换窗口
- 控制中心面板：Wi-Fi/蓝牙/声音右侧箭头打开二级列表，支持保存网络连接/断开、蓝牙配对列表及系统设置、默认输出切换；媒体、亮度、音量、电池、网络、省电、截图。不含勿扰、夜间模式、飞行模式。也可通过右上角热区或 `Win+Alt+C` 唤出
- 自定义系统通知：优先通过 `UserNotificationListener`，不可用时读取系统通知库的只读快照，显示独立卡片；右上（默认）、岛下居中、右下三种位置，支持停留时长和堆叠
- TOML 设置、通知/无线电授权、候选窗口选择、原生 toast 兼容测试、标准 Inno Setup 安装包和 GitHub Actions

本程序不改动 Windows 任务栏，不修改岛仔，只复制系统通知数据库及 WAL/SHM 到自有缓存后只读查询，不改写源库或删除系统通知。代码采用 Rust + Win32/COM/WinRT + Direct2D/DirectWrite/DirectComposition，Windows 11 x64。

沿用 MacDock v3.2.0 风格的玻璃合成与亮度去抖，历史视觉修复见 [说明](docs/UI-REPAIR.md)；0.1.3 已取消展开隐藏。Windows 上已反馈的旧版问题与本轮待复验项分开记录，不能仅凭编译宣称视觉完全一致。

## 当前验证结论

完整功能路径已经实现，Linux Windows-target 类型检查和核心逻辑测试见 [验证记录](docs/VALIDATION.md)。本开发环境没有 Windows、岛仔和真实系统通知，**不代表 Windows 运行验收通过**；安装、通知授权、玻璃效果、硬件和兼容抑制需要按 [Windows 验收步骤](docs/WINDOWS-ACCEPTANCE.md)实测。

常驻路径使用事件唤醒，面板关闭停止后台系统采样，隐藏浮层释放交换链；具体间隔、缓存上限和待执行的 Windows 测量见 [资源占用说明](docs/PERFORMANCE.md)。当前没有 Windows 占用实测，不能承诺具体 CPU/内存数值。

原生 toast 使用自动兼容隐藏，默认启用，旧配置一次性迁移；不再要求先点确认测试或匹配指纹。识别后立即隐藏/移出可视区，仅操作已识别 toast；未绘制自家卡片、反复失败、目标改变等自动停用并保存原因。可在设置关闭或查看 `%LOCALAPPDATA%\DaozaiCC\logs\toast-hide.log`（实际完整路径在设置中）。可能闪现/被系统更新影响，Windows 本机仍需验收。省电保持真实状态＋只打开系统设置。

## 构建与安装

Linux 检查：

```sh
rustup target add x86_64-pc-windows-msvc
cargo test --locked
cargo check --locked --target x86_64-pc-windows-msvc --all-targets
```

Windows 安装 Rust MSVC 工具链、Visual Studio C++ Build Tools、Windows SDK 与 Inno Setup 6 后，在仓库根目录执行：

```powershell
./packaging/Build-Setup.ps1
# ISCC.exe 未在标准安装位置时：
# ./packaging/Build-Setup.ps1 -IsccPath '路径\ISCC.exe'
```

安装与通知细节见 [安装与通知说明](docs/SETUP-NOTIFICATIONS.md)。版本 **0.1.3**，生成 `dist/DaozaiCC-Setup-0.1.3-x64.exe`、`dist/daozai-cc.exe`、便携 ZIP、`SHA256.txt` 和依赖许可证。Setup 使用 `PrivilegesRequired=lowest`，默认安装到 `%LOCALAPPDATA%\Programs\DaozaiCC`，创建开始菜单快捷方式；桌面快捷方式和开机自启均可选，默认不勾。自启仅写 HKCU Run 项，卸载清理安装文件、快捷方式、自启和自有 AUMID 项，保留用户配置。无需证书和包身份；普通 EXE 直接运行也可工作。

工作流 [.github/workflows/build.yml](.github/workflows/build.yml) 使用 `windows-latest`，通过 Chocolatey 安装 Inno Setup、执行 Windows 测试及构建；主产物为 Setup.exe，artifact 名 `DaozaiCC-Windows-x64`，同时含 EXE、便携包、校验值和许可证。仅上传 artifact，不创建 Release、不修改计费或远程设置。本次 Linux 未生成安装器、未运行 Windows UI。

现有 `Build-Msix.ps1` 和 Appx 清单仅保留为旧版可选调试路径，默认文档和 CI 均不使用。旧 MSIX 用户请先退出旧程序、备份 TOML，再从 Windows 设置卸载旧包后安装 Setup；两种安装不会自动互相升级，勿同时运行。默认配置现在统一在 `%LOCALAPPDATA%\DaozaiCC`。

## 使用

从开始菜单启动“岛仔控制中心”。岛仔未启动时显示设置；运行中右击入口空白处或面板“设置…”可打开设置。再次启动同配置实例会打开现有设置。

- 单击圆点、在右上角驻留（默认 250ms）或按 `Win+Alt+C` 打开面板。
- 单击应用切换到最近窗口；右击应用显示该应用的窗口列表；`+N` 显示其他应用，鼠标滚轮可滚动。
- 面板支持 Tab/上下移动焦点、Enter/空格操作、左右调整滑块、Esc 关闭。
- 截图调用 Windows 截图工具；省电调用 Windows 设置。
- 通知自动选择路径，“通知路径/授权”显示当前授权说明；无线电操作被拒绝时点击“无线电授权”。
- 设置支持图标个数、三种通知位置、通知显示时长（秒）、并发卡片数、热键、热区、岛标题、进程提示与锚点偏移。

可用参数：`--settings`、`--config 路径`、`--test-notification`、`--help`。相对配置路径以 EXE 目录解析，默认使用 Windows Known Folder 用户数据目录 `%LOCALAPPDATA%\DaozaiCC`。不要将自定义配置放在只读安装目录内。

配置损坏时保留原文件并提示，不覆盖；配置保存采用临时文件和原子替换。诊断日志不记录通知正文；数据库兜底会短暂产生含通知内容的本地快照，正常读取后删除，异常残留会在后续读取清理。详见 [配置说明](docs/CONFIGURATION.md)。

## 能力边界

| 项目 | 当前行为 |
|---|---|
| 通知库兜底 | 私有 schema、文件占用、快照一致性或系统策略可能使读取失败；只影响通知，面板继续工作。未在 Windows 实机验收 |
| 微信 | 电脑版微信通常不进入 Windows 系统通知，接不到的消息不会显示；不实现手机连接或专用微信通道 |
| 原生横幅 | 没有公开的弹出前拦截接口；严格识别、异步隐藏、实机验证后启用，不合格时保留原生通知 |
| 通知点击 | 尽力打开来源应用；不重放回复按钮、原通知参数或精确聊天跳转 |
| 岛仔视觉隐藏 | 支持标准隐藏、最小化、cloaking、屏幕外移动和可查询整体透明度；纯自绘透明动画需实机确认 |
| 应用历史 | 只跟踪当前会话中的打开/激活；首次启动不伪造过去的使用记录 |
| 前台切换 | 尽力遵循 Windows 前台限制；失败显示不激活的设置提示，不反复抢焦点 |
| 亮度 | WMI 精确匹配内屏、DDC/CI 控制外屏；不支持则禁用，不用遮黑蒙版 |
| 状态数据 | 未知电池时间、SSID、媒体会话等如实显示未知，不填设计稿的演示数值 |
| 玻璃 | DWM 支持时启用；系统关闭透明效果或版本不支持时回退深色卡片 |

源代码及 MacDock 参考部分的许可证见 [LICENSE](LICENSE) 和 [third_party/](third_party/)。

## 设计稿

见 [`docs/design/`](docs/design/)：

- `daozai-cc-v4-1560x1040.png`：控制中心、程序图标与整体桌面效果
- `daozai-notify-v4.png`：自定义通知位置与样式
- `design.html`：效果图源稿

<!-- 编号：1：修改；主要修改内容：更新完整实现、构建/安装、使用方法和能力边界；修改目的：区分编译证明与 Windows 实机验收。 -->

<!-- 编号：2：修改；主要修改内容：增加资源占用说明入口并使用完整 workspace 测试命令；修改目的：公开事件驱动和实测边界；完成后简述：保留产品功能和安装方案。 -->

<!-- 编号：3：修改；主要修改内容：增加 0.1.1 视觉/亮度修复入口并同步安装包版本；修改目的：说明真实修复范围和实机待验收；完成后简述：不将类型检查当作外观验证。 -->

<!-- 编号：4：修改；主要修改内容：默认改为 0.1.2 普通 EXE/Inno Setup、双路径通知、旧包迁移和快照隐私说明；修改目的：实现用户确认的免证书交付；完成后简述：明确本地/CI 产物及待实机限制。 -->

<!-- 编号：5：修改；主要修改内容：同步 0.1.3、自动隐藏/诊断、低延迟、展开跟随和二级列表；修改目的：按本机反馈更新默认行为与使用方法；完成后简述：明确蓝牙设置降级和 Windows 待验收。 -->
