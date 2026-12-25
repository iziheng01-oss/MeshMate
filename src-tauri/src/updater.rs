use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 默认 GitHub 仓库（格式 `owner/name`）。
pub const DEFAULT_GITHUB_REPO: &str = "iziheng01-oss/MeshMate";

/// 下载安装包后的最小合法文件大小（100 KB），用于拦截错误页或截断下载。
const MIN_INSTALLER_BYTES: u64 = 100 * 1024;

/// 允许下载安装包的安全 URL 前缀白名单（防 SSRF 与任意协议执行）。
const ALLOWED_DOWNLOAD_PREFIXES: &[&str] = &[
    "https://github.com/",
    "https://objects.githubusercontent.com/",
    "https://release-assets.githubusercontent.com/",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub download_url: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub repo: String,
}

#[derive(Debug, Deserialize)]
struct GithubReleasePayload {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// 将版本号字符串解析为 `(major, minor, patch)` 三元组。
///
/// 会自动忽略首尾空白、前导 `v`/`V` 前缀以及 `-beta` / `+build` 等预发布或构建后缀；
/// 缺失或无法解析的段默认为 `0`。
pub fn parse_semver_tuple(v: &str) -> (u64, u64, u64) {
    let trimmed = v.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    // 去掉预发布后缀（如 `-beta.1`）与构建元数据（如 `+20261225`）
    let core = without_v
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .trim();

    let mut parts = core.split('.');
    let major = parse_numeric_segment(parts.next());
    let minor = parse_numeric_segment(parts.next());
    let patch = parse_numeric_segment(parts.next());
    (major, minor, patch)
}

fn parse_numeric_segment(seg: Option<&str>) -> u64 {
    let Some(raw) = seg else {
        return 0;
    };
    let digits: String = raw
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        0
    } else {
        digits.parse::<u64>().unwrap_or(0)
    }
}

/// 判断 `latest` 是否严格新于 `current`（忽略 `v`/`V` 前缀与 `-beta` 等后缀，按 `(major, minor, patch)` 比较）。
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    parse_semver_tuple(latest) > parse_semver_tuple(current)
}

/// 校验 GitHub 仓库格式是否为合法的 `owner/name`（仅允许 `[A-Za-z0-9._-]+/[A-Za-z0-9._-]+`）。
pub fn validate_github_repo(repo: &str) -> Result<String, String> {
    let trimmed = repo.trim();
    if trimmed.is_empty() {
        return Err("未配置 GitHub 仓库地址（格式应为 owner/repo）".into());
    }
    let mut parts = trimmed.split('/');
    let owner = parts.next().unwrap_or("");
    let name = parts.next().unwrap_or("");
    if parts.next().is_some() || owner.is_empty() || name.is_empty() {
        return Err("GitHub 仓库格式无效，应为 owner/name".into());
    }
    if owner == "." || owner == ".." || name == "." || name == ".." {
        return Err("GitHub 仓库路径段不合法".into());
    }
    let valid_seg = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    if !valid_seg(owner) || !valid_seg(name) {
        return Err("GitHub 仓库名仅允许字母、数字、点号、下划线与短横线".into());
    }
    Ok(format!("{owner}/{name}"))
}

/// 校验安装包下载链接是否属于受信任的 GitHub 官方域名白名单。
pub fn validate_download_url(download_url: &str) -> Result<(), String> {
    let url = download_url.trim();
    if url.is_empty() {
        return Err("下载链接为空".into());
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) || url.contains('\\') || url.contains("..") {
        return Err("下载链接包含非法空白、反斜杠、路径穿越或控制字符".into());
    }
    let allowed = ALLOWED_DOWNLOAD_PREFIXES
        .iter()
        .any(|prefix| url.starts_with(prefix));
    if !allowed {
        return Err(
            "下载链接不在安全白名单内（仅允许 github.com 与 GitHub Release 官方存储域）".into(),
        );
    }
    Ok(())
}

/// 将资源文件名清洗为安全的 `.exe` 文件名（去除路径分隔符与非法字符）。
pub fn sanitize_installer_filename(asset_name: &str) -> String {
    let base = asset_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();

    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();

    cleaned = cleaned
        .trim_matches(|c| c == '.' || c == '_' || c == '-')
        .to_string();

    if cleaned.is_empty() {
        return "MeshMate_setup.exe".into();
    }

    if !cleaned.to_ascii_lowercase().ends_with(".exe") {
        cleaned.push_str(".exe");
    }

    if cleaned.eq_ignore_ascii_case(".exe") {
        "MeshMate_setup.exe".into()
    } else {
        cleaned
    }
}

fn select_installer_asset(assets: &[GithubReleaseAsset]) -> Option<&GithubReleaseAsset> {
    // 优先匹配 *setup*.exe（忽略大小写）
    if let Some(asset) = assets.iter().find(|a| {
        if a.name.trim().is_empty() || a.browser_download_url.trim().is_empty() {
            return false;
        }
        let lower = a.name.to_ascii_lowercase();
        lower.contains("setup") && lower.ends_with(".exe")
    }) {
        return Some(asset);
    }

    // 其次回退到任意 *.exe
    assets.iter().find(|a| {
        if a.name.trim().is_empty() || a.browser_download_url.trim().is_empty() {
            return false;
        }
        a.name.to_ascii_lowercase().ends_with(".exe")
    })
}

fn parse_github_release_json(
    repo: &str,
    current_version: &str,
    json_body: &str,
) -> Result<UpdateCheckResult, String> {
    let payload: GithubReleasePayload =
        serde_json::from_str(json_body).map_err(|e| format!("解析 GitHub Release JSON 失败: {e}"))?;

    let tag_raw = payload.tag_name.trim();
    if tag_raw.is_empty() {
        return Err("GitHub Release 返回缺少 tag_name 字段".into());
    }

    let latest_version = tag_raw
        .strip_prefix('v')
        .or_else(|| tag_raw.strip_prefix('V'))
        .unwrap_or(tag_raw)
        .trim()
        .to_string();

    let current_clean = current_version.trim().to_string();
    let has_update = is_newer_version(&current_clean, tag_raw);

    let release_name = if payload.name.trim().is_empty() {
        tag_raw.to_string()
    } else {
        payload.name.trim().to_string()
    };

    let release_notes = payload.body.unwrap_or_default();
    let release_url = payload.html_url.trim().to_string();

    let (download_url, asset_name, asset_size) = match select_installer_asset(&payload.assets) {
        Some(asset) => (
            asset.browser_download_url.trim().to_string(),
            asset.name.trim().to_string(),
            asset.size,
        ),
        None => (String::new(), String::new(), 0),
    };

    Ok(UpdateCheckResult {
        current_version: current_clean,
        latest_version,
        has_update,
        release_name,
        release_notes,
        release_url,
        download_url,
        asset_name,
        asset_size,
        repo: repo.to_string(),
    })
}

#[cfg(target_os = "windows")]
fn run_hidden_powershell(script: &str, envs: &[(&str, &str)]) -> Result<String, String> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ]);
    cmd.creation_flags(CREATE_NO_WINDOW);
    for (k, v) in envs {
        cmd.env(k, v);
    }

    let output = cmd
        .output()
        .map_err(|e| format!("启动 PowerShell 失败: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("退出码 {}", output.status.code().unwrap_or(-1))
        };
        return Err(detail);
    }

    String::from_utf8(output.stdout).map_err(|e| format!("PowerShell 输出非有效 UTF-8: {e}"))
}

/// 查询指定 GitHub 仓库的最新发布版（`/releases/latest`）并与当前版本比较。
pub fn check_github_release(repo: &str, current_version: &str) -> Result<UpdateCheckResult, String> {
    let normalized_repo = validate_github_repo(repo)?;
    let api_url = format!("https://api.github.com/repos/{normalized_repo}/releases/latest");

    #[cfg(target_os = "windows")]
    {
        const PS_FETCH_RELEASE: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
} catch {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
}
try {
    $req = [System.Net.HttpWebRequest]::Create($env:MESHMATE_API_URL)
    $req.Method = 'GET'
    $req.UserAgent = 'MeshMate'
    $req.Accept = 'application/vnd.github+json'
    $req.Timeout = 10000
    $req.ReadWriteTimeout = 10000
    $resp = $req.GetResponse()
    try {
        $reader = New-Object System.IO.StreamReader($resp.GetResponseStream(), [System.Text.Encoding]::UTF8)
        try {
            [Console]::Write($reader.ReadToEnd())
        } finally {
            $reader.Dispose()
        }
    } finally {
        $resp.Dispose()
    }
} catch [System.Net.WebException] {
    $status = ''
    if ($_.Exception.Response -ne $null) {
        $code = [int]$_.Exception.Response.StatusCode
        $status = "HTTP $code "
    }
    [Console]::Error.WriteLine("$status$($_.Exception.Message)")
    exit 1
}
"#;

        let body = run_hidden_powershell(PS_FETCH_RELEASE, &[("MESHMATE_API_URL", &api_url)])
            .map_err(|e| format!("检查 GitHub 更新失败: {e}"))?;

        parse_github_release_json(&normalized_repo, current_version, &body)
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (api_url, current_version);
        Err("在线更新检查目前仅支持 Windows 平台".into())
    }
}

fn installer_target_path(asset_name: &str) -> Result<PathBuf, String> {
    let safe_name = sanitize_installer_filename(asset_name);
    let update_dir = std::env::temp_dir().join("MeshMate_updates");
    fs::create_dir_all(&update_dir).map_err(|e| format!("创建更新缓存目录失败: {e}"))?;
    Ok(update_dir.join(safe_name))
}

/// 从受信任的 GitHub Release 链接下载安装包到 `%TEMP%\MeshMate_updates\<安全文件名>.exe`，
/// 校验文件大小大于 100KB 后拉起安装程序，并返回安装包完整路径。
pub fn download_and_launch_installer(
    download_url: &str,
    asset_name: &str,
) -> Result<String, String> {
    validate_download_url(download_url)?;
    let url = download_url.trim();
    let final_path = installer_target_path(asset_name)?;
    let part_path = final_path.with_extension("exe.part");
    let part_str = part_path.to_string_lossy().to_string();

    #[cfg(target_os = "windows")]
    {
        const PS_DOWNLOAD_INSTALLER: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
} catch {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
}
try {
    $req = [System.Net.HttpWebRequest]::Create($env:MESHMATE_DOWNLOAD_URL)
    $req.Method = 'GET'
    $req.UserAgent = 'MeshMate'
    $req.AllowAutoRedirect = $true
    $req.Timeout = 30000
    $req.ReadWriteTimeout = 60000
    $resp = $req.GetResponse()
    try {
        $inStream = $resp.GetResponseStream()
        $outStream = [System.IO.File]::Create($env:MESHMATE_OUT_PATH)
        try {
            $inStream.CopyTo($outStream, 65536)
            $outStream.Flush()
        } finally {
            $outStream.Dispose()
            $inStream.Dispose()
        }
    } finally {
        $resp.Dispose()
    }
} catch [System.Net.WebException] {
    $status = ''
    if ($_.Exception.Response -ne $null) {
        $code = [int]$_.Exception.Response.StatusCode
        $status = "HTTP $code "
    }
    [Console]::Error.WriteLine("$status$($_.Exception.Message)")
    exit 1
}
"#;

        let _ = fs::remove_file(&part_path);

        if let Err(err) = run_hidden_powershell(
            PS_DOWNLOAD_INSTALLER,
            &[
                ("MESHMATE_DOWNLOAD_URL", url),
                ("MESHMATE_OUT_PATH", &part_str),
            ],
        ) {
            let _ = fs::remove_file(&part_path);
            return Err(format!("下载安装包失败: {err}"));
        }

        let meta = fs::metadata(&part_path).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            format!("下载后的安装包不存在或无法读取: {e}")
        })?;

        if meta.len() <= MIN_INSTALLER_BYTES {
            let _ = fs::remove_file(&part_path);
            return Err(format!(
                "下载的安装包体积异常（仅 {} 字节，需大于 {} 字节），已中止安装",
                meta.len(),
                MIN_INSTALLER_BYTES
            ));
        }

        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
        }
        fs::rename(&part_path, &final_path).map_err(|e| {
            let _ = fs::remove_file(&part_path);
            format!("保存安装包文件失败（可能已有旧安装程序正在运行）: {e}")
        })?;

        Command::new(&final_path)
            .spawn()
            .map_err(|e| format!("拉起安装程序失败: {e}"))?;

        Ok(final_path.to_string_lossy().to_string())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (url, final_path, part_path, part_str);
        Err("在线下载与安装目前仅支持 Windows 平台".into())
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn parse_semver_handles_prefixes_suffixes_and_edge_cases() {
        assert_eq!(parse_semver_tuple("5.1.0"), (5, 1, 0));
        assert_eq!(parse_semver_tuple("v5.1.0"), (5, 1, 0));
        assert_eq!(parse_semver_tuple("V5.1.2"), (5, 1, 2));
        assert_eq!(parse_semver_tuple("  v10.20.30  "), (10, 20, 30));
        assert_eq!(parse_semver_tuple("v5.1.0-beta"), (5, 1, 0));
        assert_eq!(parse_semver_tuple("5.2.3-rc.1+build.99"), (5, 2, 3));
        assert_eq!(parse_semver_tuple("5.2"), (5, 2, 0));
        assert_eq!(parse_semver_tuple("5"), (5, 0, 0));
        assert_eq!(parse_semver_tuple("5.1.2.9"), (5, 1, 2));
        assert_eq!(parse_semver_tuple(""), (0, 0, 0));
        assert_eq!(parse_semver_tuple("invalid"), (0, 0, 0));
        assert_eq!(parse_semver_tuple("v0.0.0-alpha"), (0, 0, 0));
    }

    #[test]
    fn is_newer_version_compares_strictly_by_tuple() {
        assert!(is_newer_version("5.0.0", "5.1.0"));
        assert!(is_newer_version("5.1.0", "v5.1.1"));
        assert!(is_newer_version("v5.1.9", "V5.2.0"));
        assert!(is_newer_version("5.9.9", "6.0.0"));
        assert!(is_newer_version("5.1.0", "v5.1.1-beta.1"));
        assert!(is_newer_version("5.2", "5.2.1"));

        // 相同版本或更低版本均应返回 false
        assert!(!is_newer_version("5.1.0", "5.1.0"));
        assert!(!is_newer_version("5.1.0", "v5.1.0"));
        assert!(!is_newer_version("5.1.0", "V5.1.0-beta"));
        assert!(!is_newer_version("5.1.0-beta", "5.1.0"));
        assert!(!is_newer_version("5.2.0", "5.1.9"));
        assert!(!is_newer_version("6.0.0", "5.99.99"));
        assert!(!is_newer_version("5.1.0", "invalid"));
    }

    #[test]
    fn validate_github_repo_blocks_injection_and_accepts_valid() {
        assert_eq!(
            validate_github_repo(DEFAULT_GITHUB_REPO).unwrap(),
            "iziheng01-oss/MeshMate"
        );
        assert_eq!(
            validate_github_repo("octocat/MeshMate").unwrap(),
            "octocat/MeshMate"
        );
        assert_eq!(
            validate_github_repo("  my-org_1/mesh.mate-2  ").unwrap(),
            "my-org_1/mesh.mate-2"
        );

        assert!(validate_github_repo("").is_err());
        assert!(validate_github_repo("onlyowner").is_err());
        assert!(validate_github_repo("a/b/c").is_err());
        assert!(validate_github_repo("owner/").is_err());
        assert!(validate_github_repo("/repo").is_err());
        assert!(validate_github_repo("../repo").is_err());
        assert!(validate_github_repo("owner/..").is_err());
        assert!(validate_github_repo("owner/repo; calc").is_err());
        assert!(validate_github_repo("owner/repo$(whoami)").is_err());
        assert!(validate_github_repo("https://github.com/a/b").is_err());
    }

    #[test]
    fn validate_download_url_enforces_github_whitelist() {
        assert!(validate_download_url(
            "https://github.com/owner/MeshMate/releases/download/v5.1.0/MeshMate_5.1.0_x64-setup.exe"
        )
        .is_ok());
        assert!(validate_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/123"
        )
        .is_ok());
        assert!(validate_download_url(
            "https://release-assets.githubusercontent.com/github-production-release-asset/456"
        )
        .is_ok());

        // 拒绝非 HTTPS、其他域名、协议注入与控制字符
        assert!(validate_download_url("http://github.com/owner/repo/a.exe").is_err());
        assert!(validate_download_url("https://evil.com/github.com/a.exe").is_err());
        assert!(validate_download_url("https://github.com.evil.com/a.exe").is_err());
        assert!(validate_download_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_download_url("https://github.com/a/b\ncalc.exe").is_err());
        assert!(validate_download_url("https://github.com/a/b c.exe").is_err());
        assert!(validate_download_url("").is_err());
    }

    #[test]
    fn sanitize_installer_filename_prevents_traversal_and_enforces_exe() {
        assert_eq!(
            sanitize_installer_filename("MeshMate_5.1.0_x64-setup.exe"),
            "MeshMate_5.1.0_x64-setup.exe"
        );
        assert_eq!(
            sanitize_installer_filename(r"..\..\evil\MeshMate Setup (x64).exe"),
            "MeshMate_Setup__x64_.exe"
        );
        assert_eq!(
            sanitize_installer_filename("MeshMate_5.2.0"),
            "MeshMate_5.2.0.exe"
        );
        assert_eq!(sanitize_installer_filename("..."), "MeshMate_setup.exe");
        assert_eq!(sanitize_installer_filename(""), "MeshMate_setup.exe");
    }

    #[test]
    fn parse_release_json_prefers_setup_exe_over_plain_exe() {
        let sample = r#"{
            "tag_name": "v5.2.0",
            "name": "MeshMate v5.2.0",
            "body": "新增 Shift 多选与在线更新",
            "html_url": "https://github.com/acme/MeshMate/releases/tag/v5.2.0",
            "assets": [
                {
                    "name": "mesh-mate.exe",
                    "browser_download_url": "https://github.com/acme/MeshMate/releases/download/v5.2.0/mesh-mate.exe",
                    "size": 12000000
                },
                {
                    "name": "MeshMate_5.2.0_x64-setup.exe",
                    "browser_download_url": "https://github.com/acme/MeshMate/releases/download/v5.2.0/MeshMate_5.2.0_x64-setup.exe",
                    "size": 15000000
                },
                {
                    "name": "checksums.txt",
                    "browser_download_url": "https://github.com/acme/MeshMate/releases/download/v5.2.0/checksums.txt",
                    "size": 256
                }
            ]
        }"#;

        let res = parse_github_release_json("acme/MeshMate", "5.1.0", sample).unwrap();
        assert_eq!(res.current_version, "5.1.0");
        assert_eq!(res.latest_version, "5.2.0");
        assert!(res.has_update);
        assert_eq!(res.release_name, "MeshMate v5.2.0");
        assert_eq!(res.release_notes, "新增 Shift 多选与在线更新");
        assert_eq!(
            res.release_url,
            "https://github.com/acme/MeshMate/releases/tag/v5.2.0"
        );
        assert_eq!(res.asset_name, "MeshMate_5.2.0_x64-setup.exe");
        assert_eq!(res.asset_size, 15000000);
        assert_eq!(res.repo, "acme/MeshMate");
    }

    #[test]
    fn parse_release_json_falls_back_to_plain_exe_and_handles_no_update() {
        let sample = r#"{
            "tag_name": "v5.1.0",
            "name": "",
            "body": null,
            "html_url": "https://github.com/acme/MeshMate/releases/tag/v5.1.0",
            "assets": [
                {
                    "name": "MeshMate_portable.exe",
                    "browser_download_url": "https://github.com/acme/MeshMate/releases/download/v5.1.0/MeshMate_portable.exe",
                    "size": 9876543
                }
            ]
        }"#;

        let res = parse_github_release_json("acme/MeshMate", "5.1.0", sample).unwrap();
        assert!(!res.has_update);
        assert_eq!(res.release_name, "v5.1.0");
        assert_eq!(res.release_notes, "");
        assert_eq!(res.asset_name, "MeshMate_portable.exe");
        assert_eq!(res.asset_size, 9876543);
    }
}
