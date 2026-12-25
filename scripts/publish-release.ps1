<#
.SYNOPSIS
    本地一键编译 MeshMate NSIS 安装包并借助 GitHub CLI (gh) 发布到 GitHub Releases。

.EXAMPLE
    .\scripts\publish-release.ps1 -Version 5.1.0 -Notes "全新品牌 MeshMate 登场，新增 Shift 多选与在线更新"

.EXAMPLE
    .\scripts\publish-release.ps1 -NotesFile .\RELEASE_NOTES.md

.EXAMPLE
    .\scripts\publish-release.ps1 -SkipBuild -Draft
#>
[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Notes = "",
    [string]$NotesFile = "",
    [string]$Repo = "iziheng01-oss/MeshMate",
    [switch]$SkipBuild,
    [switch]$SkipTests,
    [switch]$Draft,
    [switch]$Prerelease
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot

try {
    # 确保 Cargo 工具链在 PATH 中
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if ((Test-Path $cargoBin) -and ($env:PATH -notlike "*$cargoBin*")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }

    # 1. 检查 gh CLI 与登录状态
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
        throw "未检测到 GitHub CLI (gh)。请先安装 https://cli.github.com/ 并执行 gh auth login。"
    }
    gh auth status *> $null
    if ($LASTEXITCODE -ne 0) {
        throw "GitHub CLI 尚未登录，请先运行: gh auth login"
    }

    # 2. 解析版本号（优先参数，其次读取 src-tauri/tauri.conf.json）
    $tauriConfPath = Join-Path $RepoRoot "src-tauri\tauri.conf.json"
    $tauriConf = Get-Content -Raw -Encoding UTF8 $tauriConfPath | ConvertFrom-Json
    $confVersion = ([string]$tauriConf.version).Trim()

    if ([string]::IsNullOrWhiteSpace($Version)) {
        $Version = $confVersion
    } else {
        $Version = $Version.Trim().TrimStart('v', 'V')
    }

    if ([string]::IsNullOrWhiteSpace($Version)) {
        throw "无法确定发布版本号，请通过 -Version 参数传入（例如 -Version 5.1.0）。"
    }

    if ($Version -ne $confVersion) {
        Write-Warning "传入版本号 ($Version) 与 tauri.conf.json 中的版本 ($confVersion) 不一致，请确认无误。"
    }

    $TagName = "v$Version"
    Write-Host "========================================" -ForegroundColor Cyan
    Write-Host "  MeshMate Release Publisher ($TagName)" -ForegroundColor Cyan
    Write-Host "========================================" -ForegroundColor Cyan

    # 3. 运行 Rust 单元测试
    if (-not $SkipTests) {
        Write-Host "`n[1/4] 运行 Rust 单元测试..." -ForegroundColor Yellow
        & cargo test --manifest-path "src-tauri/Cargo.toml" --release --lib
        if ($LASTEXITCODE -ne 0) {
            throw "Rust 单元测试失败，已中止发布。"
        }
    } else {
        Write-Host "`n[1/4] 已跳过单元测试 (-SkipTests)" -ForegroundColor DarkGray
    }

    # 4. 编译 Tauri NSIS 安装包
    if (-not $SkipBuild) {
        Write-Host "`n[2/4] 构建 Tauri Windows NSIS 安装包..." -ForegroundColor Yellow
        & npm.cmd run tauri -- build --bundles nsis
        if ($LASTEXITCODE -ne 0) {
            throw "Tauri 构建失败，已中止发布。"
        }
    } else {
        Write-Host "`n[2/4] 已跳过构建 (-SkipBuild)" -ForegroundColor DarkGray
    }

    # 5. 定位并校验 NSIS 安装包
    Write-Host "`n[3/4] 校验构建产物..." -ForegroundColor Yellow
    $nsisDir = Join-Path $RepoRoot "src-tauri\target\release\bundle\nsis"
    if (-not (Test-Path $nsisDir)) {
        throw "未找到 NSIS 输出目录: $nsisDir"
    }

    $installer = Get-ChildItem -Path $nsisDir -Filter "*$Version*setup*.exe" |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1

    if (-not $installer) {
        $installer = Get-ChildItem -Path $nsisDir -Filter "*-setup.exe" |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1
    }

    if (-not $installer) {
        throw "在 $nsisDir 中未找到 *-setup.exe 安装包。"
    }

    if ($installer.Length -le 102400) {
        throw "安装包体积异常（$($installer.Length) 字节），请检查构建日志。"
    }

    $sizeMB = [Math]::Round($installer.Length / 1MB, 2)
    Write-Host "  安装包: $($installer.FullName) ($sizeMB MB)" -ForegroundColor Green

    if (-not [string]::IsNullOrWhiteSpace($NotesFile) -and -not (Test-Path $NotesFile)) {
        throw "指定的更新日志文件不存在: $NotesFile"
    }

    # 6. 发布或更新 GitHub Release
    Write-Host "`n[4/4] 发布到 GitHub Releases ($TagName)..." -ForegroundColor Yellow
    $repoArgs = @()
    if (-not [string]::IsNullOrWhiteSpace($Repo)) {
        $repoArgs = @("--repo", $Repo.Trim())
    }

    $releaseExists = $false
    & gh release view $TagName @repoArgs *> $null
    if ($LASTEXITCODE -eq 0) {
        $releaseExists = $true
    }

    if ($releaseExists) {
        Write-Host "  Release $TagName 已存在，将覆盖上传安装包..." -ForegroundColor Yellow
        & gh release upload $TagName $installer.FullName --clobber @repoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "上传安装包到已有 Release 失败。"
        }

        if (-not [string]::IsNullOrWhiteSpace($NotesFile)) {
            & gh release edit $TagName --notes-file $NotesFile @repoArgs
        } elseif (-not [string]::IsNullOrWhiteSpace($Notes)) {
            & gh release edit $TagName --notes $Notes @repoArgs
        }
        if ($LASTEXITCODE -ne 0) {
            throw "更新已有 Release 的更新日志失败。"
        }
    } else {
        $createArgs = @(
            "release", "create", $TagName,
            $installer.FullName,
            "--title", "MeshMate $TagName"
        )
        if (-not [string]::IsNullOrWhiteSpace($NotesFile)) {
            $createArgs += @("--notes-file", $NotesFile)
        } elseif (-not [string]::IsNullOrWhiteSpace($Notes)) {
            $createArgs += @("--notes", $Notes)
        } else {
            $createArgs += "--generate-notes"
        }
        if ($Draft) {
            $createArgs += "--draft"
        }
        if ($Prerelease) {
            $createArgs += "--prerelease"
        }
        $createArgs += $repoArgs

        & gh @createArgs
        if ($LASTEXITCODE -ne 0) {
            throw "创建 GitHub Release 失败。"
        }
    }

    $releaseUrl = (& gh release view $TagName --json url --jq ".url" @repoArgs).Trim()
    Write-Host "`n[完成] MeshMate $TagName 已成功发布!" -ForegroundColor Green
    if (-not [string]::IsNullOrWhiteSpace($releaseUrl)) {
        Write-Host "  Release 页面: $releaseUrl" -ForegroundColor Cyan
    }
}
finally {
    Pop-Location
}
