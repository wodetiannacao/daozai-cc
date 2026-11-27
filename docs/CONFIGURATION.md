# 配置与运行行为

配置文件为 `config.toml`，UTF-8，所有字段通过 serde/TOML 处理。首次启动生成默认配置。

默认路径由 `ApplicationData.Current.LocalFolder` 获取。未打包运行时使用 `FOLDERID_LocalAppData/DaozaiCC`；不使用源码中的本机绝对路径。`--config` 的绝对路径直接使用，相对路径以 EXE 所在目录解析。EXE 不在当前工作目录时也不会读错配置。

| 字段 | 默认值 | 说明 |
|---|---|---|
| `schema_version` | `1` | 非本版本支持的配置会拒绝加载并保留原文件 |
| `hotkey` | `Win+Alt+C` | 支持 Win/Alt/Ctrl/Shift 与字母、数字、Space、F1～F24；须有修饰键 |
| `apps.visible_count` | `3` | 1～10；屏幕宽度不足时继续折叠，`+N` 按应用计数 |
| `notifications.enabled` | `true` | 启用本程序通知显示；关闭时停止读取且停止横幅抑制 |
| `notifications.position` | `top_right` | `top_right` / `below_island` / `bottom_right` |
| `notifications.duration_seconds` | `5` | 3～30 秒；悬停暂停 |
| `notifications.max_visible` | `3` | 1～5 张，实际仍受工作区空间限制 |
| `notifications.hide_native_toasts` | `false` | 兼容抑制开关；仅资格匹配且监听/渲染就绪时生效 |
| `notifications.validated_environment` | 无 | 本机测试保存；包含 OS build、UBR、UI 语言、程序版本和识别规则版本，不应手动伪造 |
| `hot_corner.enabled` | `true` | 鼠标事件只比较缓存位置、进入后驻留计时；5 秒校验兜底，不创建拦截窗口 |
| `hot_corner.dwell_ms` | `250` | 100～3000ms；离开热区后才允许再次触发 |
| `island.window_title` | `岛仔` | 精确匹配标题，搜索也包括隐藏窗口 |
| `island.process_hint` | 空 | 可执行文件名或完整进程路径后缀；同名候选可在设置选择 |
| `island.offset_x` / `offset_y` | `0` / `0` | ±1000 DIP；补偿透明窗口留白，正数向右/下 |

未写字段使用默认值；未知字段报错，避免拼写错误被静默忽略。设置保存先校验数值与热键，热键被占用时保留原注册。写盘失败显示错误；不将失败当成已保存。

同应用多窗口按 AUMID、否则按 EXE 路径聚合。最小化窗口仍可切换；关闭最后一个有效窗口后移除。历史不持久化 HWND/PID，以免重启后误用旧句柄。若同一进程有多个相同标题/类的岛仔候选，当前会话可选择具体窗口；下次启动仍有歧义时需要再次选择，不持久化不可靠的 HWND。

通知第一次成功快照只建立基线，后续新增才弹出；同 ID 内容更新修改现有卡片，系统移除通知会移除本程序卡片。卡片关闭/超时不删除系统记录。等待队列最多 64 条、等待最多 30 秒；空间不足、突发过多时丢弃本地过期横幅，Windows 通知中心仍保留系统记录。锁屏暂停读取、清空本地队列并隐藏全部浮层，解锁重新建立基线。

岛下居中以岛的有效窗口矩形为锚点；面板打开时排到面板下方，无空间时等待。无有效岛锚点时回退屏幕右上。右下通知使用工作区边界，不覆盖系统任务栏。独立热键面板在没有岛时可在鼠标所在屏幕打开。

诊断日志位于同一用户数据目录，`diagnostic.log` 达到约 1MiB 时保留一份 `diagnostic.previous.log`。不保存通知历史、正文、媒体流或 Wi-Fi 密码。图标只做有界内存缓存：应用 64 项/2MiB、通知 logo 32 项/512KiB，像素以 Arc 共享。系统图片流限制 4MiB、2048×2048，解码先缩至最大边 192px；应用图标最大 128px、通知 logo 最大 48px。详细事件、计时和缓存预算见 [PERFORMANCE.md](PERFORMANCE.md)。

兼容抑制运行前创建配置旁的 `*.toast-active` 会话标记。正常停用/退出移除；下次启动若仍存在，自动禁用抑制并清除验证资格。无法写入标记时不执行抑制，无法持久化恢复时至少在当前会话禁用，不阻止其他功能运行。

<!-- 编号：1：新增；主要修改内容：记录全部配置、路径、持久化及通知/窗口行为；修改目的：让用户可自行调整参数和判断降级。 -->

性能调度间隔由程序维护，不新增会改变产品行为的轮询配置项。兼容规则已更新为 `toast-v2-events`，旧的 `validated_environment` 不再匹配，需要在 Windows 重新执行抑制测试。

<!-- 编号：2：修改；主要修改内容：同步热区事件、图片/缓存预算及 toast 规则版本；修改目的：说明降占用后的实际运行边界；完成后简述：现有 TOML 字段及默认值保持不变。 -->
