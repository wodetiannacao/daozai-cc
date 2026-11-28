; Inno Setup 6：普通用户安装，路径全部由编译参数/Windows 常量解析。
#ifndef MyAppVersion
  #define MyAppVersion "0.1.9"
#endif
#ifndef SourceRoot
  #define SourceRoot "..\dist\payload"
#endif
#ifndef OutputRoot
  #define OutputRoot "..\dist"
#endif

[Setup]
AppId={{1FBA9DB7-5991-4450-82E5-8B1624B3CCD2}
AppName=岛仔控制中心
AppVersion={#MyAppVersion}
AppPublisher=DaozaiCC
AppPublisherURL=https://github.com/wodetiannacao/daozai-cc
DefaultDirName={localappdata}\Programs\DaozaiCC
DefaultGroupName=DaozaiCC
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputRoot}
OutputBaseFilename=DaozaiCC-Setup-{#MyAppVersion}-x64
SetupIconFile=..\assets\app.ico
UninstallDisplayIcon={app}\daozai-cc.exe
LicenseFile=..\LICENSE
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
UsePreviousTasks=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: unchecked
Name: "autostart"; Description: "登录 Windows 时启动岛仔控制中心"; GroupDescription: "附加任务："; Flags: unchecked

[Files]
Source: "{#SourceRoot}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\岛仔控制中心"; Filename: "{app}\daozai-cc.exe"; AppUserModelID: "DaozaiCC"
Name: "{autodesktop}\岛仔控制中心"; Filename: "{app}\daozai-cc.exe"; Tasks: desktopicon; AppUserModelID: "DaozaiCC"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "DaozaiCC"; ValueData: """{app}\daozai-cc.exe"""; Tasks: autostart; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "DaozaiCC"; Tasks: not autostart; Flags: deletevalue
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\DaozaiCC"; ValueType: string; ValueName: "DisplayName"; ValueData: "岛仔控制中心"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\DaozaiCC"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\daozai-cc.exe"

[Run]
Filename: "{app}\daozai-cc.exe"; Description: "立即启动岛仔控制中心"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'DaozaiCC');
end;

{ 编号：1：新增
  主要修改内容：Inno Setup 标准用户安装、开始菜单/可选桌面、默认关闭的 HKCU 自启及卸载。
  修改目的：普通 EXE 无证书交付，不采用自定义 C++ 安装器。
  完成后简述：安装默认 LocalAppData/Programs/DaozaiCC，卸载不触碰任务栏或用户系统通知。 }

{ 编号：2：修改；主要修改内容：默认版本 0.1.3；修改目的：交付五项反馈修复；完成后简述：最低权限、自定义安装路径与卸载行为不变。 }

{ 编号：5：修改；主要修改内容：版本同步0.1.4；修改目的：交付已确认方案；完成后简述：普通EXE/Inno及原安装标识不变。 }

{ 编号：6：修改；主要修改内容：版本同步0.1.5；修改目的：交付本机反馈修复；完成后简述：默认EXE/Inno、原AppId及用户数据不变。 }

{ 编号：7：修改；主要修改内容：同步 0.1.6；修改目的：交付附属窗口跟随修复；完成后简述：安装 AppId 和用户配置位置不变。 }

{ 编号：8：修改；主要修改内容：同步 0.1.7 版本；修改目的：交付跟随、显隐和应用图标修复；完成后简述：沿用原 AppId 和安装路径。 }

{ 编号：9：修改；主要修改内容：同步 0.1.8；修改目的：交付跟随加速和音乐横条交互更新。 }

{ 编号：10：修改；主要修改内容：同步 0.1.9；修改目的：交付可信区域让位与像素尾差修复，保持安装身份不变。 }
