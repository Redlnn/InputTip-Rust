[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$SkipPortable,
    [switch]$SkipInstaller,
    [switch]$UiAccess,
    [string]$IsccPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Push-Location $repoRoot
try {
    $cargoToml = Get-Content (Join-Path $repoRoot "Cargo.toml") -Raw
    $verMatch = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $verMatch.Success) {
        throw "无法从 Cargo.toml 解析版本号"
    }
    $pkgVer = $verMatch.Groups[1].Value
    Write-Host "=== InputTip v$pkgVer 本地构建与打包 ===" -ForegroundColor Cyan

    if (-not $SkipBuild) {
        $prevUiAccess = $env:INPUTTIP_UIACCESS
        try {
            if ($UiAccess) {
                $env:INPUTTIP_UIACCESS = "1"
                Write-Host "[1/3] 编译 Release 二进制 (INPUTTIP_UIACCESS=1)..." -ForegroundColor Yellow
            } else {
                Remove-Item Env:INPUTTIP_UIACCESS -ErrorAction SilentlyContinue
                Write-Host "[1/3] 编译 Release 二进制..." -ForegroundColor Yellow
            }
            & cargo build --locked --release
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build --release 失败 (exit code $LASTEXITCODE)"
            }
        } finally {
            if ($null -ne $prevUiAccess) {
                $env:INPUTTIP_UIACCESS = $prevUiAccess
            } else {
                Remove-Item Env:INPUTTIP_UIACCESS -ErrorAction SilentlyContinue
            }
        }
    } else {
        Write-Host "[1/3] 跳过 cargo build（复用已有 target\release 产物）" -ForegroundColor DarkGray
    }

    $daemonExe = Join-Path $repoRoot "target\release\input-tip.exe"
    $settingsExe = Join-Path $repoRoot "target\release\input-tip-settings.exe"
    foreach ($bin in @($daemonExe, $settingsExe)) {
        if (-not (Test-Path $bin)) {
            throw "缺少 Release 产物：$bin（请去掉 -SkipBuild 后重试）"
        }
    }

    $distDir = Join-Path $repoRoot "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null

    if (-not $SkipPortable) {
        Write-Host "[2/3] 打包便携版 ZIP（含顶层 InputTip/ 目录与 .portable 标记）..." -ForegroundColor Yellow
        $stageDir = Join-Path $distDir "InputTip"
        if (Test-Path $stageDir) {
            Remove-Item -Recurse -Force $stageDir
        }
        New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
        Copy-Item $daemonExe $stageDir
        Copy-Item $settingsExe $stageDir
        Copy-Item (Join-Path $repoRoot "README.md") $stageDir
        Copy-Item (Join-Path $repoRoot "LICENSE") $stageDir
        Set-Content -Path (Join-Path $stageDir ".portable") -Value "InputTip portable mode marker" -Encoding UTF8

        $zipPath = Join-Path $distDir "InputTip-portable-windows-x64.zip"
        $prevProgress = $ProgressPreference
        try {
            $ProgressPreference = "SilentlyContinue"
            Compress-Archive -Path $stageDir -DestinationPath $zipPath -Force
        } finally {
            $ProgressPreference = $prevProgress
        }

        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
        try {
            $entries = $zip.Entries | ForEach-Object { $_.FullName -replace '\\', '/' }
            foreach ($expected in @("InputTip/input-tip.exe", "InputTip/input-tip-settings.exe", "InputTip/.portable")) {
                if ($entries -notcontains $expected) {
                    throw "便携包 ZIP 校验失败，缺少：$expected"
                }
            }
        } finally {
            $zip.Dispose()
        }
    } else {
        Write-Host "[2/3] 跳过便携版 ZIP 打包" -ForegroundColor DarkGray
    }

    if (-not $SkipInstaller) {
        Write-Host "[3/3] 使用 Inno Setup 编译安装包..." -ForegroundColor Yellow
        $iscc = $null
        if ($IsccPath) {
            if (-not (Test-Path $IsccPath)) {
                throw "指定的 ISCC.exe 不存在：$IsccPath"
            }
            $iscc = $IsccPath
        } else {
            $candidates = @(
                "${env:ProgramFiles}\Inno Setup 7\ISCC.exe",
                "${env:ProgramFiles(x86)}\Inno Setup 7\ISCC.exe",
                "$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe",
                "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
                "${env:ProgramFiles}\Inno Setup 6\ISCC.exe",
                "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
            )
            foreach ($c in $candidates) {
                if (Test-Path $c) {
                    $iscc = $c
                    break
                }
            }
            if (-not $iscc) {
                $cmd = Get-Command iscc -ErrorAction SilentlyContinue | Select-Object -First 1
                if ($cmd) {
                    $iscc = $cmd.Source
                }
            }
        }
        if (-not $iscc) {
            throw "未找到 Inno Setup 7/6 (ISCC.exe)。请确认已安装到默认目录，或通过 -IsccPath 指定路径。"
        }

        $icoArgs = @()
        $builtIco = Get-ChildItem -Path (Join-Path $repoRoot "target\release\build") -Filter app.ico -Recurse -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1
        if ($builtIco) {
            $icoCopy = Join-Path $distDir "app.ico"
            Copy-Item $builtIco.FullName $icoCopy -Force
            $icoArgs = @("/DAppIcon=$icoCopy")
        }

        $issPath = Join-Path $repoRoot "installer\InputTip.iss"
        & $iscc "/DAppVersion=$pkgVer" @icoArgs $issPath
        if ($LASTEXITCODE -ne 0) {
            throw "ISCC 编译失败 (exit code $LASTEXITCODE)"
        }
    } else {
        Write-Host "[3/3] 跳过 Inno Setup 安装包编译" -ForegroundColor DarkGray
    }

    Write-Host "`n=== 构建完成 ===" -ForegroundColor Green
    foreach ($artifact in @(
        (Join-Path $distDir "InputTip-Setup-windows-x64.exe"),
        (Join-Path $distDir "InputTip-portable-windows-x64.zip")
    )) {
        if (Test-Path $artifact) {
            $mb = [math]::Round((Get-Item $artifact).Length / 1MB, 2)
            Write-Host "  $artifact ($mb MB)"
        }
    }
} finally {
    Pop-Location
}
