# 旧版可选路径，不是默认交付；推荐 Build-Setup.ps1。
[CmdletBinding()]
param(
    [ValidatePattern('^\d+\.\d+\.\d+\.\d+$')][string]$Version = '0.1.9.0',
    [string]$Publisher = 'CN=DaozaiCC Development',
    [switch]$SignTest,
    [string]$CertificatePath,
    [string]$CertificatePassword
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$RepoRoot = Split-Path $PSScriptRoot -Parent
$OutputRoot = Join-Path $RepoRoot 'dist'
New-Item -ItemType Directory -Force $OutputRoot | Out-Null
$SdkRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$SdkBin = Get-ChildItem $SdkRoot -Directory | Where-Object { Test-Path (Join-Path $_.FullName 'x64\makeappx.exe') } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $SdkBin) { throw '需要 Windows 10/11 SDK（rc.exe、MakeAppx.exe、SignTool.exe）' }
$ToolDirectory = Join-Path $SdkBin.FullName 'x64'
$env:PATH = "$ToolDirectory;$env:PATH"

Push-Location $RepoRoot
try {
    cargo build --locked --release --target x86_64-pc-windows-msvc -p daozai-cc --features embed-manifest
    if ($LASTEXITCODE -ne 0) { throw 'Cargo 构建失败' }
    # 每次独立暂存，避免将旧版本或用户文件打进安装包；仅清理此脚本创建的目录。
    $Stage = Join-Path $OutputRoot ('stage-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $Stage | Out-Null
    try {
        Copy-Item (Join-Path $RepoRoot 'target\x86_64-pc-windows-msvc\release\daozai-cc.exe') (Join-Path $Stage 'daozai-cc.exe')
        Copy-Item (Join-Path $RepoRoot 'assets\msix') (Join-Path $Stage 'Assets') -Recurse
        Copy-Item (Join-Path $RepoRoot 'LICENSE') $Stage
        Copy-Item (Join-Path $RepoRoot 'third_party') $Stage -Recurse
        $MetadataJson = & cargo metadata --locked --format-version 1
        if ($LASTEXITCODE -ne 0) { throw '无法读取依赖清单' }
        $Metadata = $MetadataJson | ConvertFrom-Json
        $Notices = [System.Collections.Generic.List[string]]::new()
        foreach ($Crate in $Metadata.packages | Where-Object { $_.source }) {
            $Notices.Add(($Crate.name + ' ' + $Crate.version + ' | ' + $Crate.license + ' | ' + $Crate.source))
            $CrateRoot = Split-Path $Crate.manifest_path -Parent
            $LicenseFiles = @(Get-ChildItem -LiteralPath $CrateRoot -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE)' })
            if ($LicenseFiles.Count -eq 0) { throw ('缺少可分发依赖许可：' + $Crate.name) }
            $LicenseDirectory = Join-Path $Stage ('third_party\cargo\' + $Crate.name + '-' + $Crate.version)
            New-Item -ItemType Directory -Force $LicenseDirectory | Out-Null
            $LicenseFiles | Copy-Item -Destination $LicenseDirectory
        }
        $Notices | Out-File (Join-Path $Stage 'third_party\THIRD-PARTY-NOTICES.txt') -Encoding utf8
        Copy-Item (Join-Path $RepoRoot 'docs\WINDOWS-ACCEPTANCE.md') $Stage
        [xml]$Manifest = Get-Content (Join-Path $PSScriptRoot 'AppxManifest.xml') -Raw
        $Manifest.Package.Identity.Version = $Version
        $Manifest.Package.Identity.Publisher = $Publisher
        $Manifest.Save((Join-Path $Stage 'AppxManifest.xml'))
        $Msix = Join-Path $OutputRoot "DaozaiCC_${Version}_x64.msix"
        & (Join-Path $ToolDirectory 'makeappx.exe') pack /d $Stage /p $Msix /o
        if ($LASTEXITCODE -ne 0) { throw 'MakeAppx 打包/清单验证失败' }
        $GeneratedCert = $null
        try {
            if ($SignTest) {
                if ($CertificatePath) { throw '-SignTest 与 -CertificatePath 不能同时使用' }
                $GeneratedCert = New-SelfSignedCertificate -Type Custom -Subject $Publisher -KeyUsage DigitalSignature `
                    -KeyAlgorithm RSA -KeyLength 2048 -FriendlyName 'DaozaiCC development signing' `
                    -CertStoreLocation 'Cert:\CurrentUser\My' -NotAfter (Get-Date).AddMonths(6) `
                    -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
                Export-Certificate -Cert $GeneratedCert -FilePath (Join-Path $OutputRoot 'DaozaiCC-Development.cer') | Out-Null
                & (Join-Path $ToolDirectory 'signtool.exe') sign /fd SHA256 /sha1 $GeneratedCert.Thumbprint $Msix
                if ($LASTEXITCODE -ne 0) { throw '测试签名失败' }
            } elseif ($CertificatePath) {
                $SigningArgs = @('sign', '/fd', 'SHA256', '/f', $CertificatePath)
                if ($CertificatePassword) { $SigningArgs += @('/p', $CertificatePassword) }
                & (Join-Path $ToolDirectory 'signtool.exe') @SigningArgs $Msix
                if ($LASTEXITCODE -ne 0) { throw '证书签名失败：Publisher 必须匹配证书 Subject' }
            }
            if ($SignTest -or $CertificatePath) {
                # /pa 的信任检查在用户安装测试证书后执行；CI 此处先确认签名确实存在。
                $Signature = Get-AuthenticodeSignature $Msix
                if (-not $Signature.SignerCertificate) { throw '安装包缺少签名证书' }
            }
        } finally {
            if ($GeneratedCert) { Remove-Item -LiteralPath ('Cert:\CurrentUser\My\' + $GeneratedCert.Thumbprint) }
        }
        Copy-Item (Join-Path $RepoRoot 'target\x86_64-pc-windows-msvc\release\daozai-cc.exe') (Join-Path $OutputRoot 'daozai-cc.exe') -Force
        Copy-Item (Join-Path $Stage 'third_party') (Join-Path $OutputRoot 'licenses') -Recurse -Force
        Get-FileHash -Algorithm SHA256 $Msix | Format-List | Out-File (Join-Path $OutputRoot 'SHA256.txt') -Encoding utf8
        Write-Host "产物：$Msix"
        if (-not $SignTest -and -not $CertificatePath) { Write-Host '当前 MSIX 未签名，签名后才能正常安装。' }
    } finally {
        if ($Stage -and (Split-Path $Stage -Parent) -eq $OutputRoot -and (Split-Path $Stage -Leaf).StartsWith('stage-')) { Remove-Item -LiteralPath $Stage -Recurse -Force }
    }
} finally { Pop-Location }

# 编号：1：新增
# 主要修改内容：构建带资源 EXE、验证/打包 MSIX、可选测试或用户证书签名、输出校验值。
# 修改目的：让 Windows 本机和 CI 生成可安装产物；不自动安装证书、不发布、不改变远程设置。

# 编号：2：修改
# 主要修改内容：默认 MSIX 版本升至 0.1.1.0。
# 修改目的：交付可升级安装的视觉/亮度修复包。
# 完成后简述：签名与只读仓库权限、产物输出逻辑不变。

# 编号：3：修改
# 主要修改内容：MSIX 降为遗留可选路径，默认交付转至 Build-Setup.ps1，版本同步。
# 修改目的：保留旧包调试能力，不要求普通 EXE 用户安装证书。
# 完成后简述：CI 不再调用此脚本。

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
