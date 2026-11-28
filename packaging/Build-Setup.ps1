[CmdletBinding()]
param(
    [ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '0.1.9',
    [string]$IsccPath
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$RepoRoot = Split-Path $PSScriptRoot -Parent
$OutputRoot = Join-Path $RepoRoot 'dist'
New-Item -ItemType Directory -Force $OutputRoot | Out-Null
if (-not $IsccPath) {
    $Command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($Command) { $IsccPath = $Command.Source }
    else {
        $Candidates = @((Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'), (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'))
        $IsccPath = $Candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
}
if (-not $IsccPath -or -not (Test-Path -LiteralPath $IsccPath)) { throw '需要 Inno Setup 6：安装后使用 -IsccPath 指定 ISCC.exe' }
$SdkRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$SdkBin = Get-ChildItem $SdkRoot -Directory | Where-Object { Test-Path (Join-Path $_.FullName 'x64\rc.exe') } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $SdkBin) { throw '需要 Windows SDK 的 rc.exe 以嵌入 EXE manifest/图标' }
$env:PATH = "$(Join-Path $SdkBin.FullName 'x64');$env:PATH"
Push-Location $RepoRoot
try {
    $Workspace = Get-Content (Join-Path $RepoRoot 'Cargo.toml') -Raw
    if ($Workspace -notmatch ('(?m)^version = "' + [regex]::Escape($Version) + '"\r?$')) { throw '安装版本必须与 Cargo.toml 一致' }
    cargo build --locked --release --target x86_64-pc-windows-msvc -p daozai-cc --features embed-manifest
    if ($LASTEXITCODE -ne 0) { throw 'Cargo 构建失败' }
    $Stage = Join-Path $OutputRoot ('stage-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $Stage | Out-Null
    try {
        Copy-Item (Join-Path $RepoRoot 'target\x86_64-pc-windows-msvc\release\daozai-cc.exe') $Stage
        Copy-Item (Join-Path $RepoRoot 'LICENSE') $Stage
        Copy-Item (Join-Path $RepoRoot 'third_party') $Stage -Recurse
        Copy-Item (Join-Path $RepoRoot 'docs\WINDOWS-ACCEPTANCE.md') $Stage
        $MetadataJson = & cargo metadata --locked --format-version 1
        if ($LASTEXITCODE -ne 0) { throw '无法读取依赖清单' }
        $Metadata = $MetadataJson | ConvertFrom-Json
        $Notices = [System.Collections.Generic.List[string]]::new()
        foreach ($Crate in $Metadata.packages | Where-Object { $_.source }) {
            $Notices.Add(($Crate.name + ' ' + $Crate.version + ' | ' + $Crate.license + ' | ' + $Crate.source))
            $CrateRoot = Split-Path $Crate.manifest_path -Parent
            $LicenseFiles = @(Get-ChildItem -LiteralPath $CrateRoot -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE)' })
            if ($LicenseFiles.Count -eq 0) { throw ('缺少可分发依赖许可：' + $Crate.name) }
            $Directory = Join-Path $Stage ('third_party\cargo\' + $Crate.name + '-' + $Crate.version)
            New-Item -ItemType Directory -Force $Directory | Out-Null
            $LicenseFiles | Copy-Item -Destination $Directory
        }
        $Notices | Out-File (Join-Path $Stage 'third_party\THIRD-PARTY-NOTICES.txt') -Encoding utf8
        & $IsccPath "/DMyAppVersion=$Version" "/DSourceRoot=$Stage" "/DOutputRoot=$OutputRoot" (Join-Path $PSScriptRoot 'DaozaiCC.iss')
        if ($LASTEXITCODE -ne 0) { throw 'Inno Setup 编译失败' }
        $Setup = Join-Path $OutputRoot "DaozaiCC-Setup-$Version-x64.exe"
        if (-not (Test-Path -LiteralPath $Setup)) { throw '未找到 Setup 产物' }
        Copy-Item (Join-Path $Stage 'daozai-cc.exe') (Join-Path $OutputRoot 'daozai-cc.exe') -Force
        # 便携 EXE 及全部许可作为同一目录交付；不要求包身份、证书或旁置运行时。
        $Portable = Join-Path $OutputRoot "DaozaiCC-$Version-x64-portable.zip"
        Compress-Archive -Path (Join-Path $Stage '*') -DestinationPath $Portable -Force
        $Licenses = Join-Path $OutputRoot 'licenses'
        if (-not (Test-Path $Licenses)) { New-Item -ItemType Directory $Licenses | Out-Null }
        Copy-Item (Join-Path $Stage 'third_party\*') $Licenses -Recurse -Force
        $Hashes = foreach ($Path in @($Setup, (Join-Path $OutputRoot 'daozai-cc.exe'), $Portable)) {
            $Hash = Get-FileHash -Algorithm SHA256 -LiteralPath $Path
            "$($Hash.Hash.ToLowerInvariant())  $(Split-Path $Path -Leaf)"
        }
        $Hashes | Out-File (Join-Path $OutputRoot 'SHA256.txt') -Encoding utf8
        Write-Host "产物：$Setup；不创建证书、不自动安装或发布"
    } finally {
        if ($Stage -and (Split-Path $Stage -Parent) -eq $OutputRoot -and (Split-Path $Stage -Leaf).StartsWith('stage-')) { Remove-Item -LiteralPath $Stage -Recurse -Force }
    }
} finally { Pop-Location }

# 编号：1：新增
# 主要修改内容：构建带资源普通 EXE、收集许可证、调用 Inno Setup、输出 Setup/便携 ZIP/EXE/SHA256。
# 修改目的：标准无管理员、无证书交付，替代默认 MSIX 构建。
# 完成后简述：仅清理自建暂存目录，不安装、不推送、不修改远程或计费。

# 编号：4：修改
# 主要修改内容：版本同步 0.1.3。
# 修改目的：交付本机五项反馈修复。
# 完成后简述：安装器及工作区版本一致。

# 编号：5：修改；主要修改内容：版本同步0.1.4；修改目的：交付已确认方案；完成后简述：普通EXE/Inno及原安装标识不变。

# 编号：6：修改；主要修改内容：版本同步0.1.5；修改目的：交付本机反馈修复；完成后简述：默认EXE/Inno、原AppId及用户数据不变。

# 编号：7：修改；主要修改内容：同步 0.1.6；修改目的：交付附属窗口跟随修复；完成后简述：安装 AppId 和用户配置位置不变。

# 编号：8：修改；主要修改内容：同步 0.1.7 版本；修改目的：交付跟随、显隐和应用图标修复；完成后简述：沿用原 AppId 和安装路径。

# 编号：9：修改；主要修改内容：同步 0.1.8；修改目的：交付跟随加速和音乐横条交互更新。

# 编号：10：修改；主要修改内容：同步 0.1.9；修改目的：交付可信区域让位与像素尾差修复，保持安装身份不变。
