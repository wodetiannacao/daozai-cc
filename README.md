# daozai-cc

为「岛仔」灵动岛配套的 Windows 11 独立控制中心小程序。不修改岛仔本身。

## 已实现的功能

- 按窗口标题「岛仔」定位灵动岛，在岛右侧贴一个控制中心小点；岛隐藏时，小点和程序图标一起隐藏
- 小点右侧并排显示最近激活的程序图标（默认 3 个，可设置），其余收成「+N」下拉；单击图标切换窗口
- 控制中心面板：Wi-Fi、蓝牙、媒体、亮度、音量、电池、网络、省电、截图。不含勿扰、夜间模式、飞行模式。也可通过右上角热区或 `Win+Alt+C` 唤出
- 自定义系统通知：通过 `UserNotificationListener` 读取，显示独立卡片；右上（默认）、岛下居中、右下三种位置，支持停留时长和堆叠
- TOML 设置、通知/无线电授权、候选窗口选择、原生 toast 兼容测试、标准 MSIX 打包和 GitHub Actions

本程序不改动 Windows 任务栏，不修改岛仔，不访问系统通知数据库。代码采用 Rust + Win32/COM/WinRT + Direct2D/DirectWrite/DirectComposition，Windows 11 x64。

0.1.1 对照 MacDock v3.2.0 修复玻璃合成、通知图标/排版、岛展开隐藏及亮度拖动，详见 [本轮修复说明](docs/UI-REPAIR.md)。Windows 上已反馈的旧版问题与本轮待复验项分开记录，不能仅凭编译宣称视觉完全一致。

## 当前验证结论

完整功能路径已经实现，Linux Windows-target 类型检查和核心逻辑测试见 [验证记录](docs/VALIDATION.md)。本开发环境没有 Windows、岛仔和真实系统通知，**不代表 Windows 运行验收通过**；安装、通知授权、玻璃效果、硬件和兼容抑制需要按 [Windows 验收步骤](docs/WINDOWS-ACCEPTANCE.md)实测。

常驻路径使用事件唤醒，面板关闭停止后台系统采样，隐藏浮层释放交换链；具体间隔、缓存上限和待执行的 Windows 测量见 [资源占用说明](docs/PERFORMANCE.md)。当前没有 Windows 占用实测，不能承诺具体 CPU/内存数值。

原生 toast 自动抑制为兼容模式，默认关闭：必须通知监听正常、本机测试通过、显式开启且 OS build/补丁/语言/程序版本资格匹配才运行。无法识别的横幅放行；不保证零闪现或所有版本可用。省电卡片读取真实状态，点击打开 Windows 设置，不切换电源计划。

## 构建与安装

Linux 检查：

```sh
rustup target add x86_64-pc-windows-msvc
cargo test --locked
cargo check --locked --target x86_64-pc-windows-msvc --all-targets
```

Windows 安装 Rust MSVC 工具链、Visual Studio C++ Build Tools 和 Windows SDK 后，在仓库根目录执行：

```powershell
./packaging/Build-Msix.ps1 -SignTest
```

生成 `dist/DaozaiCC_0.1.1.0_x64.msix`、测试公钥证书 `dist/DaozaiCC-Development.cer`、EXE 和 SHA256。脚本不安装证书或安装包；测试证书仅用于个人验收。更换签名者时使用 `-Publisher` 和 `-CertificatePath`，Subject 必须一致，私钥不要提交。

工作流 [.github/workflows/build.yml](.github/workflows/build.yml) 使用 `windows-latest`，产物名 `DaozaiCC-Windows-x64`，仅上传 Actions artifact；不创建 Release、不修改计费或远程设置。需要用户推送后才会运行。本次 Linux 开发未生成或运行 MSIX。

## 使用

从开始菜单启动“岛仔控制中心”。岛仔未启动时显示设置；运行中右击入口空白处或面板“设置…”可打开设置。再次启动同配置实例会打开现有设置。

- 单击圆点、在右上角驻留（默认 250ms）或按 `Win+Alt+C` 打开面板。
- 单击应用切换到最近窗口；右击应用显示该应用的窗口列表；`+N` 显示其他应用，鼠标滚轮可滚动。
- 面板支持 Tab/上下移动焦点、Enter/空格操作、左右调整滑块、Esc 关闭。
- 截图调用 Windows 截图工具；省电调用 Windows 设置。
- 通知需要在设置点击“通知读取授权”；无线电操作被拒绝时点击“无线电授权”。
- 设置支持图标个数、三种通知位置、停留秒数、并发卡片数、热键、热区、岛标题、进程提示与锚点偏移。

可用参数：`--settings`、`--config 路径`、`--test-notification`、`--help`。相对配置路径以 EXE 目录解析，默认使用 MSIX 本地数据目录或 Windows Known Folder 用户数据目录。不要将自定义配置放在只读安装目录内。

配置损坏时保留原文件并提示，不覆盖；配置保存采用临时文件和原子替换。通知正文仅在内存中处理，诊断日志不记录正文。详见 [配置说明](docs/CONFIGURATION.md)。

## 能力边界

| 项目 | 当前行为 |
|---|---|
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
