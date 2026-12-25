use crate::{ensure_script, sanitize_filename, JSON_PREFIX};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const FBX_WORKER_SCRIPT: &str = include_str!("../resources/fbx_export_worker.py");
static STAGE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FbxMaterialMigration {
    pub material: String,
    #[serde(default)]
    pub removed_groups: Vec<String>,
    #[serde(default)]
    pub migrated_channels: Vec<String>,
    #[serde(default)]
    pub textures: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FbxPreviewResult {
    pub preview_png: String,
    pub preview_data_url: String,
    pub staged_blend: String,
    pub source_blend: String,
    pub default_output_dir: String,
    pub default_stem: String,
    pub mesh_count: usize,
    pub applied_modifiers: usize,
    pub materials: Vec<FbxMaterialMigration>,
    pub texture_count: usize,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FbxExportResult {
    pub bundle_dir: String,
    pub fbx_path: String,
    pub fbx_bytes: u64,
    pub blend_path: String,
    pub blend_bytes: u64,
    pub textures_dir: String,
    pub texture_files: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct WorkerPreviewPayload {
    preview_png: String,
    staged_blend: String,
    mesh_count: usize,
    applied_modifiers: usize,
    #[serde(default)]
    materials: Vec<FbxMaterialMigration>,
    texture_count: usize,
    elapsed_ms: f64,
}

#[derive(Debug, Deserialize)]
struct WorkerExportPayload {
    bundle_dir: String,
    fbx_path: String,
    fbx_bytes: u64,
    blend_path: String,
    blend_bytes: u64,
    textures_dir: String,
    #[serde(default)]
    texture_files: Vec<String>,
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for ch in &mut chunks {
        let n = ((ch[0] as u32) << 16) | ((ch[1] as u32) << 8) | (ch[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    let rem = chunks.remainder();
    if rem.len() == 1 {
        let n = (rem[0] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem.len() == 2 {
        let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push('=');
    }
    out
}

fn spawn_blender_fbx_worker(
    cli: &Path,
    worker_args: &[String],
    expected_type: &str,
) -> Result<serde_json::Value, String> {
    if !cli.is_file() {
        return Err("未找到有效的 blender.exe，请先在设置中配置 Blender 路径".into());
    }
    let script = ensure_script("fbx_export_worker.py", FBX_WORKER_SCRIPT)?;

    let mut cmd = Command::new(cli);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.args(["-b", "--factory-startup", "--python"])
        .arg(&script)
        .arg("--")
        .args(worker_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 Blender FBX 管线进程失败: {e}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    // Always drain stderr concurrently so >4KB warnings/logs NEVER deadlock the pipe!
    let stderr_handle = std::thread::spawn(move || {
        let mut tail = Vec::with_capacity(16);
        if let Some(se) = stderr {
            for line in BufReader::new(se).lines().map_while(Result::ok) {
                let t = line.trim();
                if !t.is_empty() {
                    if tail.len() >= 16 {
                        tail.remove(0);
                    }
                    tail.push(t.to_string());
                }
            }
        }
        tail
    });

    let mut matched_ok: Option<serde_json::Value> = None;
    let mut worker_err: Option<String> = None;

    if let Some(so) = stdout {
        for line in BufReader::new(so).lines().map_while(Result::ok) {
            let Some(raw_json) = line.strip_prefix(JSON_PREFIX) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(raw_json) else {
                continue;
            };
            match v.get("type").and_then(|t| t.as_str()) {
                Some(t) if t == expected_type => {
                    matched_ok = Some(v);
                }
                Some("error") => {
                    worker_err = v
                        .get("message")
                        .and_then(|m| m.as_str())
                        .map(str::to_string);
                }
                _ => {}
            }
        }
    }

    let exit_status = child
        .wait()
        .map_err(|e| format!("等待 Blender 进程退出失败: {e}"))?;
    let stderr_tail = stderr_handle.join().unwrap_or_default();

    if let Some(msg) = worker_err {
        return Err(msg);
    }
    if let Some(ok_val) = matched_ok {
        return Ok(ok_val);
    }

    let detail = stderr_tail
        .iter()
        .rev()
        .find(|l| l.contains("Error") || l.contains("Exception") || l.contains("Traceback"))
        .or_else(|| stderr_tail.last())
        .cloned()
        .unwrap_or_else(|| format!("exit={:?}", exit_status.code()));
    Err(format!("Blender FBX 管线未返回有效结果 ({detail})"))
}

fn make_stage_dir(stem: &str) -> Result<PathBuf, String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let safe_stem = sanitize_filename(stem, "model");
    let dir = std::env::temp_dir()
        .join("MeshLite_fbx_stage")
        .join(format!("{}_{}_{}_{}", safe_stem, std::process::id(), ts, seq));
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建 FBX 暂存目录: {e}"))?;
    Ok(dir)
}

/// Phase 1: Open `.blend` safely (read-only), apply visible modifiers, migrate custom node groups
/// into clean Principled BSDF materials, stage a cleaned `.blend`, and render a 1024x1024 EEVEE preview.
pub fn preview_blend_for_fbx(
    cli: &Path,
    blend_path: impl AsRef<Path>,
) -> Result<FbxPreviewResult, String> {
    let src = blend_path.as_ref();
    if !src.is_file() {
        return Err(format!("找不到 .blend 文件: {}", src.display()));
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "blend" {
        return Err("转 FBX 预览仅支持 .blend 工程文件".into());
    }

    let raw_stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let safe_stem = sanitize_filename(raw_stem, "model");
    let default_output_dir = src
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_string_lossy()
        .to_string();

    let stage_dir = make_stage_dir(&safe_stem)?;
    let preview_png = stage_dir.join(format!("{safe_stem}_preview.png"));
    let staged_blend = stage_dir.join(format!("{safe_stem}_staged.blend"));

    let args = vec![
        "--preview".to_string(),
        src.to_string_lossy().to_string(),
        preview_png.to_string_lossy().to_string(),
        staged_blend.to_string_lossy().to_string(),
    ];
    let val = spawn_blender_fbx_worker(cli, &args, "preview_ok")?;
    let payload: WorkerPreviewPayload =
        serde_json::from_value(val).map_err(|e| format!("解析 FBX 预览结果失败: {e}"))?;

    let png_bytes = fs::read(&payload.preview_png)
        .map_err(|e| format!("读取 EEVEE 预览图失败 ({}): {e}", payload.preview_png))?;
    if png_bytes.is_empty() {
        return Err("生成的 EEVEE 预览图为空".into());
    }
    let preview_data_url = format!("data:image/png;base64,{}", encode_base64(&png_bytes));

    Ok(FbxPreviewResult {
        preview_png: payload.preview_png,
        preview_data_url,
        staged_blend: payload.staged_blend,
        source_blend: src.to_string_lossy().to_string(),
        default_output_dir,
        default_stem: safe_stem,
        mesh_count: payload.mesh_count,
        applied_modifiers: payload.applied_modifiers,
        materials: payload.materials,
        texture_count: payload.texture_count,
        elapsed_ms: payload.elapsed_ms,
    })
}

/// Phase 2: Export confirmed staged `.blend` into `<output_parent_dir>/<stem>_FBX/` containing
/// embedded-texture `<stem>.fbx`, packed cleaned `<stem>.blend`, and `textures/` directory.
pub fn confirm_export_fbx_bundle(
    cli: &Path,
    staged_blend: impl AsRef<Path>,
    output_parent_dir: impl AsRef<Path>,
    stem: &str,
) -> Result<FbxExportResult, String> {
    let staged = staged_blend.as_ref();
    if !staged.is_file() {
        return Err(format!("找不到暂存 .blend 文件，请重新生成预览: {}", staged.display()));
    }
    let out_parent = output_parent_dir.as_ref();
    if out_parent.as_os_str().is_empty() {
        return Err("输出目录不能为空".into());
    }
    fs::create_dir_all(out_parent).map_err(|e| format!("无法创建输出父目录: {e}"))?;

    let safe_stem = sanitize_filename(stem, "model");
    let args = vec![
        "--export".to_string(),
        staged.to_string_lossy().to_string(),
        out_parent.to_string_lossy().to_string(),
        safe_stem,
    ];
    let val = spawn_blender_fbx_worker(cli, &args, "export_ok")?;
    let payload: WorkerExportPayload =
        serde_json::from_value(val).map_err(|e| format!("解析 FBX 导出结果失败: {e}"))?;

    Ok(FbxExportResult {
        bundle_dir: payload.bundle_dir,
        fbx_path: payload.fbx_path,
        fbx_bytes: payload.fbx_bytes,
        blend_path: payload.blend_path,
        blend_bytes: payload.blend_bytes,
        textures_dir: payload.textures_dir,
        texture_files: payload.texture_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode_base64_rfc4648() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64(&[0x89, 0x50, 0x4e, 0x47]), "iVBORw==");
    }
}
