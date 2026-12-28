pub mod fbx_export;
pub mod lan_render;
pub mod mcp_server;
pub mod png_fast;
pub mod stl_fast;
pub mod updater;
pub mod viewer_engine;
#[cfg(test)]
mod tests;

use lan_render::{LanNodeStatus, LanPeer, LanState};
pub use png_fast::encode_rgba_png_bytes;
use png_fast::{stitch_ten_view_from_files, write_rgba_png, TenViewSession};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use stl_fast::{canonical_clean_path, run_fast_binary_stl_multi, write_binary_stl, Mesh};
pub use stl_fast::sanitize_filename;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, Manager, State};
use viewer_engine::{
    export_baked_scene, load_blender_matcaps, load_mesh_from_file, pick_scene_layers,
    LayerTransformInput, MatCapEntry, ViewerMesh,
};
use walkdir::WalkDir;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(target_os = "windows")]
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

pub(crate) const WORKER_SCRIPT: &str = include_str!("../resources/decimate_worker.py");
const PREVIEW_SCRIPT: &str = include_str!("../resources/preview_in_blender.py");
pub(crate) const BLEND_RENDER_SCRIPT: &str = include_str!("../resources/blend_render_worker.py");
pub(crate) const JSON_PREFIX: &str = "@@MESHLITE_JSON@@";
pub const SUPPORTED_EXTS: &[&str] = &["stl", "obj", "glb", "gltf", "fbx", "ply", "usd", "usdc", "usda", "usdz", "abc", "blend", "3mf", "stp", "step", "igs", "iges"];
pub const RENDER_INPUT_EXTS: &[&str] = &["blend", "stl", "obj", "glb", "gltf", "fbx", "ply", "usd", "usdc", "usda", "usdz", "abc", "3mf"];
const VALID_FORMATS: &[&str] = &["same", "stl", "obj", "glb", "fbx", "ply", "usd", "abc", "blend"];

#[derive(Default)]
pub struct AppState {
    cancel_flag: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    active_child: Arc<Mutex<Option<Child>>>,
    pub(crate) render_cancel: Arc<AtomicBool>,
    pub(crate) render_running: Arc<AtomicBool>,
    pub(crate) render_child: Arc<Mutex<Option<Child>>>,
    viewer_assets: Arc<Mutex<HashMap<String, ViewerMesh>>>,
    ten_view_session: Arc<Mutex<Option<TenViewSession>>>,
    pub(crate) lan: LanState,
}

pub fn default_hotkeys() -> HashMap<String, String> {
    [
        ("toggle_ortho", "KeyB"),
        ("grab", "KeyG"),
        ("rotate", "KeyR"),
        ("scale", "KeyS"),
        ("duplicate", "Shift+KeyD"),
        ("reset_pos", "Alt+KeyG"),
        ("reset_rot", "Alt+KeyR"),
        ("reset_scale", "Alt+KeyS"),
        ("measure_undo", "Ctrl+KeyZ"),
        ("blink_compare", "Space"),
        ("view_front", "Numpad1"),
        ("view_back", "Ctrl+Numpad1"),
        ("view_right", "Numpad3"),
        ("view_left", "Ctrl+Numpad3"),
        ("view_top", "Numpad7"),
        ("view_bottom", "Ctrl+Numpad7"),
        ("view_home", "Home"),
        ("view_iso", "KeyI"),
        ("toggle_n_panel", "KeyN"),
        ("select_all", "KeyA"),
        ("deselect_all", "Alt+KeyA"),
        ("focus_selected", "KeyF"),
        ("hide_selected", "KeyH"),
        ("unhide_all", "Alt+KeyH"),
        ("isolate_selected", "F5"),
        ("command_palette", "Ctrl+KeyK"),
        ("copy_screenshot", "Ctrl+Shift+KeyC"),
        ("toggle_turntable", "KeyT"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    pub blender_path: String, pub mode: String, pub target_value: f64, pub target_unit: String,
    pub ratio: f64, pub structure: String, pub min_part_faces: u32, pub min_ratio: f64,
    pub same_dir: bool, pub custom_output_dir: String, pub format: String, pub suffix: String,
    pub theme: String, pub auto_run: bool, pub viewer_bg: String,
    pub language: String,
    pub ui_mode: String,
    pub point_cloud_fx: bool,
    pub point_cloud_style: String,
    pub point_cloud_speed: String,
    pub point_cloud_orbit: bool,
    pub camera_inertia: bool,
    pub zoom_to_mouse: bool,
    pub auto_fade_toolbar: bool,
    pub show_floor_grid: bool,
    pub random_part_color: bool,
    pub shading_mode: String,
    pub auto_smooth_deg: f64,
    pub lan_worker_enabled: bool, pub lan_worker_pin: String,
    pub github_repo: String,
    pub hotkeys: HashMap<String, String>,
}
impl Default for AppSettings {
    fn default() -> Self {
        Self {
            blender_path: "".into(), mode: "size".into(), target_value: 50.0, target_unit: "MB".into(),
            ratio: 0.5, structure: "join".into(), min_part_faces: 200, min_ratio: 0.005,
            same_dir: true, custom_output_dir: "".into(), format: "stl".into(), suffix: "_lite".into(),
            theme: "light".into(), auto_run: false, viewer_bg: "white".into(),
            language: "zh-CN".into(),
            ui_mode: "compact".into(),
            point_cloud_fx: true,
            point_cloud_style: "adaptive".into(),
            point_cloud_speed: "standard".into(),
            point_cloud_orbit: true,
            camera_inertia: true,
            zoom_to_mouse: true,
            auto_fade_toolbar: true,
            show_floor_grid: false,
            random_part_color: false,
            shading_mode: "auto".into(),
            auto_smooth_deg: 42.0,
            lan_worker_enabled: false, lan_worker_pin: "".into(),
            github_repo: updater::DEFAULT_GITHUB_REPO.into(),
            hotkeys: default_hotkeys(),
        }
    }
}
impl AppSettings {
    pub fn sanitized(mut self) -> Self {
        if self.mode != "size" && self.mode != "ratio" { self.mode = "size".into(); }
        self.target_value = if self.target_value.is_finite() { self.target_value.clamp(0.1, 10000.0) } else { 50.0 };
        if self.target_unit != "MB" && self.target_unit != "KB" { self.target_unit = "MB".into(); }
        self.ratio = if self.ratio.is_finite() { self.ratio.clamp(0.01, 1.0) } else { 0.5 };
        if self.structure != "join" && self.structure != "parts" { self.structure = "join".into(); }
        self.min_part_faces = self.min_part_faces.min(50000);
        self.min_ratio = if self.min_ratio.is_finite() { self.min_ratio.clamp(0.001, 0.2) } else { 0.005 };
        if !VALID_FORMATS.contains(&self.format.as_str()) { self.format = "stl".into(); }
        if self.theme != "light" && self.theme != "dark" { self.theme = "light".into(); }
        if !["white", "transparent", "black", "blue", "slate"].contains(&self.viewer_bg.as_str()) {
            self.viewer_bg = "white".into();
        }
        if self.language != "zh-CN" && self.language != "en" { self.language = "zh-CN".into(); }
        if self.ui_mode != "compact" && self.ui_mode != "advanced" { self.ui_mode = "compact".into(); }
        if self.point_cloud_style != "adaptive" && self.point_cloud_style != "night" {
            self.point_cloud_style = "adaptive".into();
        }
        if !["fast", "standard", "cinematic"].contains(&self.point_cloud_speed.as_str()) {
            self.point_cloud_speed = "standard".into();
        }
        if !["auto", "smooth", "flat"].contains(&self.shading_mode.as_str()) {
            self.shading_mode = "auto".into();
        }
        self.auto_smooth_deg = if self.auto_smooth_deg.is_finite() { self.auto_smooth_deg.clamp(0.0, 180.0) } else { 42.0 };
        self.github_repo = self.github_repo.trim().to_string();
        let defs = default_hotkeys();
        for (k, v) in defs { self.hotkeys.entry(k).or_insert(v); }
        self
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BlenderInfo { pub path: String, pub version: String, pub valid: bool, pub message: String }
#[derive(Debug, Clone, Serialize)]
pub struct FileEntry { pub path: String, pub name: String, pub dir: String, pub ext: String, pub size_bytes: u64 }
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemInput {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub merged_name: Option<String>,
    #[serde(default)]
    pub custom_target_bytes: Option<u64>,
}

pub fn item_input_paths(it: &BatchItemInput) -> Vec<PathBuf> {
    if !it.paths.is_empty() {
        it.paths.iter().map(PathBuf::from).collect()
    } else {
        vec![PathBuf::from(&it.path)]
    }
}

pub fn effective_item_params<'a>(it: &BatchItemInput, req: &'a BatchRequest) -> (&'a str, u64, &'a str) {
    let is_merged = item_input_paths(it).len() > 1;
    let structure = if is_merged { "join" } else { req.structure.as_str() };
    match it.custom_target_bytes {
        Some(tb) if tb > 0 => ("size", tb, structure),
        _ => (req.mode.as_str(), req.target_bytes, structure),
    }
}
#[derive(Debug, Clone, Deserialize)]
pub struct BatchRequest {
    pub blender_path: String, pub items: Vec<BatchItemInput>, pub mode: String, pub target_bytes: u64,
    pub ratio: f64, pub structure: String, pub min_part_faces: u32, pub min_ratio: f64,
    pub same_dir: bool, pub custom_output_dir: String, pub format: String, pub suffix: String,
}

fn settings_path() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("MeshMate").join("settings.json")
}
fn legacy_settings_path() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("MeshLite").join("settings.json")
}
pub(crate) fn ensure_script(name: &str, content: &str) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("MeshMate_scripts_v5");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建脚本目录: {e}"))?;
    let p = dir.join(name);
    if fs::read_to_string(&p).ok().as_deref() != Some(content) {
        fs::write(&p, content).map_err(|e| format!("无法写入内嵌脚本 {name}: {e}"))?;
    }
    Ok(p)
}
pub(crate) fn hidden_cmd(prog: &str) -> Command {
    let mut c = Command::new(prog);
    #[cfg(target_os = "windows")]
    c.creation_flags(CREATE_NO_WINDOW);
    c
}
fn hidden_low_prio_cmd(prog: &str) -> Command {
    let mut c = Command::new(prog);
    #[cfg(target_os = "windows")]
    c.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    c
}

/// Strictly map picked path to `blender.exe`; never returns `blender-launcher.exe`.
pub fn resolve_blender_cli_exe(path: &Path) -> Option<PathBuf> {
    let fname = path.file_name()?.to_str()?;
    if fname.eq_ignore_ascii_case("blender-launcher.exe") {
        let sib = path.parent()?.join("blender.exe");
        return sib.is_file().then_some(sib);
    }
    path.is_file().then(|| path.to_path_buf())
}
pub fn resolve_blender_launcher_exe(cli_exe: &Path) -> Option<PathBuf> {
    let l = cli_exe.parent()?.join("blender-launcher.exe");
    l.is_file().then_some(l)
}
pub fn parse_blender_version_stdout(stdout: &str) -> Option<String> {
    let first = stdout.lines().next()?.trim();
    first.starts_with("Blender").then(|| first.split('(').next().unwrap_or(first).trim().into())
}
pub fn probe_blender_version(path: &Path) -> BlenderInfo {
    let Some(cli) = resolve_blender_cli_exe(path) else {
        return BlenderInfo { path: path.to_string_lossy().into(), version: "".into(), valid: false, message: "未找到有效的 blender.exe（选择 blender-launcher.exe 时同目录须存在 blender.exe）".into() };
    };
    let ps = cli.to_string_lossy().to_string();
    match hidden_cmd(&ps).arg("--version").output() {
        Ok(o) if o.status.success() => match parse_blender_version_stdout(&String::from_utf8_lossy(&o.stdout)) {
            Some(ver) => BlenderInfo { path: ps, version: ver, valid: true, message: "Blender 可用".into() },
            None => BlenderInfo { path: ps, version: "".into(), valid: false, message: "该可执行文件不是有效的 Blender".into() },
        },
        Ok(o) => BlenderInfo { path: ps, version: "".into(), valid: false, message: format!("Blender 执行失败 (退出码 {:?})", o.status.code()) },
        Err(e) => BlenderInfo { path: ps, version: "".into(), valid: false, message: format!("无法启动 Blender: {e}") },
    }
}
pub(crate) fn collect_blender_candidates() -> Vec<PathBuf> {
    let mut cands = Vec::new();
    if let Some(paths) = std::env::var_os("PATH") {
        cands.extend(std::env::split_paths(&paths).map(|p| p.join("blender.exe")).filter(|p| p.is_file()));
    }
    for root in [r"C:\Program Files\Blender Foundation", r"D:\Program Files\Blender Foundation", r"C:\Software\blender", r"D:\Software\blender"] {
        if let Ok(rd) = fs::read_dir(root) {
            let mut dirs: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|v| v.path())).filter(|p| p.is_dir()).collect();
            dirs.sort(); dirs.reverse();
            cands.extend(dirs.into_iter().map(|d| d.join("blender.exe")).filter(|p| p.is_file()));
        }
    }
    let steam = PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Blender\blender.exe");
    if steam.is_file() { cands.push(steam); }
    let mut seen = HashSet::new();
    cands.into_iter().filter(|p| seen.insert(p.to_string_lossy().to_lowercase())).collect()
}
pub fn is_supported_model(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| SUPPORTED_EXTS.contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false)
}
pub fn compute_batch_summary(total_in: u64, total_out: u64) -> (i128, f64) {
    let saved = total_in as i128 - total_out as i128;
    let pct = if total_in > 0 { ((saved as f64 / total_in as f64) * 10000.0).round() / 100.0 } else { 0.0 };
    (saved, pct)
}
fn emit_ev(app: &AppHandle, kind: &str, item_id: Option<&str>, payload: serde_json::Value) {
    let _ = app.emit("decimate-event", serde_json::json!({ "kind": kind, "item_id": item_id, "payload": payload }));
}

pub fn load_settings_from_paths(primary: &Path, legacy: &Path) -> AppSettings {
    let src = if primary.is_file() { primary } else if legacy.is_file() { legacy } else { return AppSettings::default(); };
    fs::read_to_string(src).ok().and_then(|r| serde_json::from_str::<AppSettings>(&r).ok()).map(AppSettings::sanitized).unwrap_or_default()
}
pub(crate) fn load_settings_internal() -> AppSettings {
    load_settings_from_paths(&settings_path(), &legacy_settings_path())
}
#[tauri::command]
fn load_settings() -> AppSettings { load_settings_internal() }
#[tauri::command]
fn save_settings(settings: AppSettings) -> Result<(), String> {
    let p = settings_path();
    if let Some(par) = p.parent() { fs::create_dir_all(par).map_err(|e| e.to_string())?; }
    fs::write(&p, serde_json::to_string_pretty(&settings.sanitized()).map_err(|e| e.to_string())?).map_err(|e| format!("无法保存配置: {e}"))
}
pub(crate) fn detect_blender_internal(preferred_path: Option<&str>) -> BlenderInfo {
    let saved = load_settings_internal();
    for cand_str in [preferred_path.unwrap_or(""), saved.blender_path.as_str()] {
        let t = cand_str.trim();
        if !t.is_empty() {
            let info = probe_blender_version(Path::new(t));
            if info.valid { return info; }
        }
    }
    for c in collect_blender_candidates() {
        let info = probe_blender_version(&c);
        if info.valid { return info; }
    }
    BlenderInfo { path: "".into(), version: "".into(), valid: false, message: "未自动检测到 Blender，请在“设置”中手动选择 blender.exe 路径".into() }
}
#[tauri::command]
fn detect_blender(preferred_path: Option<String>) -> BlenderInfo {
    detect_blender_internal(preferred_path.as_deref())
}
#[tauri::command]
fn validate_blender_path(path: String) -> BlenderInfo { probe_blender_version(Path::new(path.trim())) }

pub fn collect_model_entries(paths: Vec<String>) -> Vec<FileEntry> {
    let (mut out, mut seen) = (Vec::new(), HashSet::new());
    let mut add = |p: &Path| {
        if !p.is_file() || !is_supported_model(p) { return; }
        let c = canonical_clean_path(p);
        if !seen.insert(c.to_string_lossy().to_lowercase()) { return; }
        if let (Ok(m), Some(n)) = (fs::metadata(&c), c.file_name()) {
            out.push(FileEntry {
                path: c.to_string_lossy().into(), name: n.to_string_lossy().into(),
                dir: c.parent().map(|d| d.to_string_lossy().into()).unwrap_or_default(),
                ext: c.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default(), size_bytes: m.len(),
            });
        }
    };
    for raw in paths {
        let p = PathBuf::from(&raw);
        if p.is_file() { add(&p); }
        else if p.is_dir() { for e in WalkDir::new(&p).into_iter().filter_map(Result::ok) { add(e.path()); } }
    }
    out
}

#[tauri::command]
fn inspect_paths(paths: Vec<String>) -> Vec<FileEntry> { collect_model_entries(paths) }

fn can_fast_stl(it: &BatchItemInput, req: &BatchRequest) -> bool {
    let paths = item_input_paths(it);
    let (_, _, structure) = effective_item_params(it, req);
    !paths.is_empty()
        && structure == "join"
        && (req.format == "stl" || req.format == "same")
        && paths.iter().all(|p| p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("stl")).unwrap_or(false))
}

#[derive(Default)]
struct Totals { done: usize, errs: usize, in_b: u64, out_b: u64, last_out: String }

fn run_blender_session(
    app: &AppHandle, exe: &Path, items: &[(usize, BatchItemInput)], total: usize,
    req: &BatchRequest, cancel: &AtomicBool, active: &Mutex<Option<Child>>, t: &mut Totals,
) -> Result<(), String> {
    let worker = ensure_script("decimate_worker.py", WORKER_SCRIPT)?;
    let mf_path = std::env::temp_dir().join(format!("meshmate_manifest_{}.json", std::process::id()));
    let manifest = serde_json::json!({
        "items": items.iter().map(|(i, it)| {
            let paths = item_input_paths(it);
            let (mode, target_bytes, structure) = effective_item_params(it, req);
            serde_json::json!({
                "id": it.id, "index": i, "total": total, "path": it.path,
                "paths": paths.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
                "merged_name": it.merged_name, "mode": mode, "target_bytes": target_bytes, "structure": structure,
            })
        }).collect::<Vec<_>>(),
        "format": req.format, "suffix": req.suffix, "mode": req.mode, "target_bytes": req.target_bytes,
        "ratio": req.ratio, "structure": req.structure, "min_part_faces": req.min_part_faces,
        "min_ratio": req.min_ratio, "output_dir": if !req.same_dir { req.custom_output_dir.trim() } else { "" },
    });
    fs::write(&mf_path, manifest.to_string()).map_err(|e| format!("写入任务清单失败: {e}"))?;
    let mut child = hidden_cmd(exe.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python"]).arg(&worker).args(["--", "--manifest"]).arg(&mf_path)
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
        .map_err(|e| { let _ = fs::remove_file(&mf_path); format!("启动 Blender 失败: {e}") })?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let err_h = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr { for l in BufReader::new(e).lines().map_while(Result::ok) { if s.len() < 4000 { s.push_str(&l); s.push('\n'); } } }
        s
    });
    if let Ok(mut g) = active.lock() { *g = Some(child); }
    let mut done_ids = HashSet::new();
    if let Some(out) = stdout {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let Some(js) = line.strip_prefix(JSON_PREFIX) else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(js) else { continue };
            let iid = v.get("item_id").and_then(|x| x.as_str()).map(str::to_string);
            match v.get("type").and_then(|x| x.as_str()) {
                Some("item-start") => emit_ev(app, "item-start", iid.as_deref(), v),
                Some("progress") => emit_ev(app, "item-progress", iid.as_deref(), v),
                Some("log") => emit_ev(app, "item-log", iid.as_deref(), v),
                Some("result") => {
                    if let Some(ref id) = iid { done_ids.insert(id.clone()); }
                    t.done += 1;
                    t.in_b += v.get("input_bytes").and_then(|x| x.as_u64()).unwrap_or(0);
                    t.out_b += v.get("output_bytes").and_then(|x| x.as_u64()).unwrap_or(0);
                    if let Some(op) = v.get("output_path").and_then(|x| x.as_str()) { t.last_out = op.into(); }
                    emit_ev(app, "item-done", iid.as_deref(), v);
                }
                Some("error") => {
                    if let Some(ref id) = iid { done_ids.insert(id.clone()); }
                    t.errs += 1;
                    emit_ev(app, "item-error", iid.as_deref(), v);
                }
                _ => {}
            }
        }
    }
    let _ = active.lock().ok().and_then(|mut g| g.take()).and_then(|mut c| c.wait().ok());
    let err_txt = err_h.join().unwrap_or_default();
    let _ = fs::remove_file(&mf_path);
    for (_, it) in items {
        if !done_ids.contains(&it.id) {
            let msg = if cancel.load(Ordering::SeqCst) { "已手动停止".into() }
            else { format!("Blender 处理异常退出: {}", err_txt.lines().next().unwrap_or("未知错误")) };
            t.errs += 1;
            emit_ev(app, "item-error", Some(&it.id), serde_json::json!({ "message": msg }));
        }
    }
    Ok(())
}

#[tauri::command]
fn run_batch_decimate(app: AppHandle, state: State<AppState>, request: BatchRequest) -> Result<(), String> {
    if state.running.swap(true, Ordering::SeqCst) { return Err("已有精简任务正在运行中".into()); }
    state.cancel_flag.store(false, Ordering::SeqCst);
    if request.items.is_empty() { state.running.store(false, Ordering::SeqCst); return Err("任务列表为空".into()); }
    let blender_exe = resolve_blender_cli_exe(Path::new(request.blender_path.trim()));
    if request.items.iter().any(|it| !can_fast_stl(it, &request)) && blender_exe.is_none() {
        state.running.store(false, Ordering::SeqCst);
        return Err("Blender 路径无效，请在“设置”中指定 blender.exe".into());
    }
    let (cancel, running, active) = (state.cancel_flag.clone(), state.running.clone(), state.active_child.clone());
    std::thread::spawn(move || {
        let (total, mut totals) = (request.items.len(), Totals::default());
        let (mut fast, mut bl): (Vec<_>, Vec<_>) = request.items.iter().cloned().enumerate().partition(|(_, it)| can_fast_stl(it, &request));

        if !fast.is_empty() {
            let res_box = Mutex::new(Vec::new());
            let nw = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(fast.len());
            let q = Mutex::new(std::mem::take(&mut fast));
            std::thread::scope(|s| {
                for _ in 0..nw {
                    s.spawn(|| loop {
                        if cancel.load(Ordering::SeqCst) { break; }
                        let Some((idx, it)) = q.lock().ok().and_then(|mut g| (!g.is_empty()).then(|| g.remove(0))) else { break };
                        emit_ev(&app, "item-start", Some(&it.id), serde_json::json!({ "index": idx, "total": total, "path": it.path }));
                        emit_ev(&app, "item-progress", Some(&it.id), serde_json::json!({ "percent": 35, "message": "原生 Rust 极速引擎处理中..." }));
                        let paths = item_input_paths(&it);
                        let (eff_mode, eff_target, _) = effective_item_params(&it, &request);
                        let odir = if !request.same_dir && !request.custom_output_dir.trim().is_empty() { PathBuf::from(request.custom_output_dir.trim()) }
                        else { paths[0].parent().unwrap_or(Path::new(".")).to_path_buf() };
                        let r = run_fast_binary_stl_multi(
                            &paths, it.merged_name.as_deref(), &odir, &request.suffix,
                            eff_mode, eff_target, request.ratio, request.min_ratio, &cancel,
                        );
                        if let Ok(mut g) = res_box.lock() { g.push((idx, it, r)); }
                    });
                }
            });
            for (idx, it, maybe) in res_box.into_inner().unwrap_or_default() {
                match maybe {
                    None => bl.push((idx, it)),
                    Some(Ok(ok)) => {
                        totals.done += 1; totals.in_b += ok.input_bytes; totals.out_b += ok.output_bytes;
                        totals.last_out = ok.output_path.to_string_lossy().into();
                        emit_ev(&app, "item-done", Some(&it.id), serde_json::json!({
                            "output_path": totals.last_out, "is_dir": false, "input_bytes": ok.input_bytes,
                            "output_bytes": ok.output_bytes, "orig_faces": ok.orig_faces, "final_faces": ok.final_faces,
                            "actual_ratio": ok.actual_ratio, "saved_percent": ok.saved_percent, "iterations": 1,
                            "note": if ok.note.is_empty() { "Rust 极速直出" } else { &ok.note },
                        }));
                    }
                    Some(Err(m)) => { totals.errs += 1; emit_ev(&app, "item-error", Some(&it.id), serde_json::json!({ "message": m })); }
                }
            }
        }
        if !bl.is_empty() && !cancel.load(Ordering::SeqCst) {
            bl.sort_by_key(|(i, _)| *i);
            let err_msg = match blender_exe {
                Some(exe) => run_blender_session(&app, &exe, &bl, total, &request, &cancel, &active, &mut totals).err(),
                None => Some("需要 Blender 处理此格式，请在设置中配置 blender.exe".into()),
            };
            if let Some(m) = err_msg {
                for (_, it) in &bl { totals.errs += 1; emit_ev(&app, "item-error", Some(&it.id), serde_json::json!({ "message": m })); }
            }
        }
        let cancelled = cancel.load(Ordering::SeqCst);
        running.store(false, Ordering::SeqCst);
        let (saved_bytes, saved_percent) = compute_batch_summary(totals.in_b, totals.out_b);
        emit_ev(&app, "batch-complete", None, serde_json::json!({
            "total_done": totals.done, "total_errors": totals.errs, "cancelled": cancelled,
            "total_input_bytes": totals.in_b, "total_output_bytes": totals.out_b,
            "saved_bytes": saved_bytes, "saved_percent": saved_percent, "last_output_path": totals.last_out,
        }));
    });
    Ok(())
}

#[tauri::command]
fn cancel_batch(state: State<AppState>) -> Result<(), String> {
    state.cancel_flag.store(true, Ordering::SeqCst);
    if let Ok(mut g) = state.active_child.lock() { if let Some(ref mut c) = *g { let _ = c.kill(); } }
    Ok(())
}
pub(crate) fn open_in_blender_internal(cli: &Path, target_path: &str, target_paths: Option<Vec<String>>) -> Result<(), String> {
    let targets: Vec<PathBuf> = match target_paths {
        Some(list) if !list.is_empty() => list.into_iter().map(|s| PathBuf::from(s.trim())).collect(),
        _ => vec![PathBuf::from(target_path.trim())],
    };
    if targets.is_empty() || targets.iter().any(|t| !t.exists()) {
        return Err("目标模型文件或文件夹不存在".into());
    }
    let script = ensure_script("preview_in_blender.py", PREVIEW_SCRIPT)?;
    let mut cmd = resolve_blender_launcher_exe(cli).map(Command::new).unwrap_or_else(|| hidden_cmd(cli.to_string_lossy().as_ref()));
    cmd.args(["--python"]).arg(&script).arg("--");
    for t in &targets { cmd.arg(t); }
    cmd.spawn().map_err(|e| format!("无法打开 Blender 预览: {e}"))?;
    Ok(())
}

#[tauri::command]
fn open_in_blender(blender_path: String, target_path: String, target_paths: Option<Vec<String>>) -> Result<(), String> {
    let cli = resolve_blender_cli_exe(Path::new(blender_path.trim())).ok_or("Blender 路径无效，请先在设置中配置 blender.exe")?;
    open_in_blender_internal(&cli, &target_path, target_paths)
}

/// Normalize a target path for File Explorer location:
/// - Strips `\\?\` extended prefix and normalizes `/` -> `\` on Windows.
/// - Returns `(clean_target, select_as_file, fell_back_to_parent)`.
/// - If the target file was moved/deleted, walks up to the nearest existing ancestor directory!
pub fn resolve_explorer_target(raw: &Path) -> Result<(PathBuf, bool, bool), String> {
    let raw_s = raw.to_string_lossy();
    let trimmed = raw_s.trim().trim_matches('"');
    if trimmed.is_empty() { return Err("路径为空".into()); }
    #[cfg(target_os = "windows")]
    let normalized = {
        let s = trimmed.replace('/', "\\");
        let s = s.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}"))
            .or_else(|| s.strip_prefix(r"\\?\").map(str::to_string))
            .unwrap_or(s);
        PathBuf::from(s)
    };
    #[cfg(not(target_os = "windows"))]
    let normalized = PathBuf::from(trimmed);

    if normalized.is_file() {
        return Ok((canonical_clean_path(&normalized), true, false));
    }
    if normalized.is_dir() {
        return Ok((canonical_clean_path(&normalized), false, false));
    }
    let mut cur = normalized.parent();
    while let Some(dir) = cur {
        if dir.is_dir() {
            return Ok((canonical_clean_path(dir), false, true));
        }
        cur = dir.parent();
    }
    Err("目标文件及所在目录均不存在".into())
}

#[cfg(target_os = "windows")]
fn open_in_explorer_win32(target: &Path, select_file: bool) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }
    #[link(name = "shell32")]
    extern "system" {
        fn ILCreateFromPathW(path: *const u16) -> *mut c_void;
        fn SHOpenFolderAndSelectItems(pidl_folder: *const c_void, cidl: u32, apidl: *const *const c_void, flags: u32) -> i32;
        fn ILFree(pidl: *mut c_void);
        fn ShellExecuteW(hwnd: isize, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    }

    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    if !select_file {
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let rc = unsafe { ShellExecuteW(0, op.as_ptr(), wide.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
        if rc > 32 { return Ok(()); }
    } else {
        struct ComGuard(bool);
        impl Drop for ComGuard { fn drop(&mut self) { if self.0 { unsafe { CoUninitialize(); } } } }
        let hr_init = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        let _com = ComGuard(hr_init == S_OK || hr_init == S_FALSE);
        let pidl = unsafe { ILCreateFromPathW(wide.as_ptr()) };
        if !pidl.is_null() {
            let hr = unsafe { SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0) };
            unsafe { ILFree(pidl); }
            if hr >= 0 { return Ok(()); }
        }
    }

    // Bulletproof fallback using raw_arg so quotes wrap ONLY the path (NEVER before /select,!)
    let mut c = Command::new("explorer.exe");
    let s = target.to_string_lossy();
    if select_file {
        c.raw_arg(format!("/select,\"{s}\""));
    } else {
        c.raw_arg(format!("\"{s}\""));
    }
    c.spawn().map_err(|e| format!("无法打开资源管理器: {e}"))?;
    Ok(())
}

#[tauri::command]
fn open_in_explorer(path: String) -> Result<serde_json::Value, String> {
    let (target, select_file, fallback_parent) = resolve_explorer_target(Path::new(path.trim()))?;
    #[cfg(target_os = "windows")]
    open_in_explorer_win32(&target, select_file)?;
    Ok(serde_json::json!({
        "opened": target.to_string_lossy(),
        "selectedFile": select_file,
        "fallbackParent": fallback_parent,
    }))
}

#[tauri::command]
fn open_file_default(path: String) -> Result<(), String> {
    let p = PathBuf::from(path.trim());
    if !p.exists() { return Err("文件不存在".into()); }
    #[cfg(target_os = "windows")]
    {
        hidden_cmd("cmd").args(["/C", "start", ""]).arg(&p).spawn().map_err(|e| format!("无法打开文件: {e}"))?;
    }
    Ok(())
}

// ---- v3.2 .blend Internal Camera Render & 9177x5162 Ten-View Stitcher ----

#[derive(Debug, Clone, Deserialize)]
pub struct BlendRenderJobItem {
    pub id: String,
    pub path: String,
    pub cameras: Vec<String>,
    pub frames: Vec<i32>,
    #[serde(default)]
    pub stem_override: Option<String>,
    #[serde(default)]
    pub has_unpacked_external: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BlendRenderRequest {
    pub blender_path: String,
    pub items: Vec<BlendRenderJobItem>,
    pub layout_mode: String,          // "industrial" | "sequential"
    pub res_mode: String,             // "smart_fit" | "fit_1835" | "native"
    pub same_dir: bool,
    pub custom_output_dir: String,
    #[serde(default = "default_true")]
    pub safe_desktop: bool,
    #[serde(default = "default_true")]
    pub turbo_cycles: bool,
    #[serde(default)]
    pub persistent_data: Option<bool>, // None = auto by scene size
    pub draw_grid: bool,
    pub transparent_override: String, // "keep" | "transparent" | "opaque"
    pub samples_override: Option<u32>,
    #[serde(default = "default_render_mode")]
    pub render_mode: String,          // "scene" | "gray_workbench"
    #[serde(default)]
    pub matcap_path: Option<String>,
    #[serde(default)]
    pub matcap_name: Option<String>,
    #[serde(default)]
    pub target_nodes: Vec<String>,
    #[serde(default)]
    pub target_pin: Option<String>,
}
fn default_true() -> bool { true }
fn default_render_mode() -> String { "scene".into() }

/// Exact OS local calendar date formatted as `YYMMDD` (e.g. 2026-12-24 -> `"261224"`). Zero extra crates.
pub fn today_yymmdd() -> String {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct SystemTimeWin { y: u16, m: u16, _dow: u16, d: u16, _h: u16, _min: u16, _s: u16, _ms: u16 }
        extern "system" { fn GetLocalTime(st: *mut SystemTimeWin); }
        let mut st = SystemTimeWin { y: 2026, m: 1, _dow: 0, d: 1, _h: 0, _min: 0, _s: 0, _ms: 0 };
        unsafe { GetLocalTime(&mut st); }
        format!("{:02}{:02}{:02}", st.y % 100, st.m, st.d)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let z = secs.div_euclid(86400) + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let mut y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        if m <= 2 { y += 1; }
        format!("{:02}{:02}{:02}", y % 100, m, d)
    }
}

/// Resolve non-colliding dated sheet path: `<stem>[_<cam>]_<YYMMDD>.png`, then `_V1.png`, `_V2.png`...
pub fn resolve_versioned_sheet_path(out_dir: &Path, stem: &str, cam: Option<&str>, yymmdd: &str) -> PathBuf {
    let safe_stem = sanitize_filename(stem, "render");
    let base = match cam {
        Some(c) if !c.trim().is_empty() => format!("{safe_stem}_{}_{yymmdd}", sanitize_filename(c, "cam")),
        _ => format!("{safe_stem}_{yymmdd}"),
    };
    let first = out_dir.join(format!("{base}.png"));
    if !first.exists() { return first; }
    for v in 1u32..10000 {
        let cand = out_dir.join(format!("{base}_V{v}.png"));
        if !cand.exists() { return cand; }
    }
    out_dir.join(format!("{base}_V9999.png"))
}

pub(crate) fn emit_render_ev(app: &AppHandle, kind: &str, item_id: Option<&str>, payload: serde_json::Value) {
    let _ = app.emit("blend-render-event", serde_json::json!({ "kind": kind, "item_id": item_id, "payload": payload }));
}

/// Shared non-deadlocking Blender render + parallel Rust 9177x5162 stitcher (used by BOTH local & LAN worker).
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_blend_render_job(
    cli: &Path, job: &BlendRenderJobItem, req: &BlendRenderRequest, out_dir: &Path,
    frame_slots: Option<&[(usize, i32)]>, skip_stitch: bool,
    cancel: &AtomicBool, active: &Mutex<Option<Child>>,
    mut on_ev: impl FnMut(&str, serde_json::Value),
) -> Result<Vec<serde_json::Value>, String> {
    if job.cameras.is_empty() { return Err("未勾选任何摄像机".into()); }
    let script = ensure_script("blend_render_worker.py", BLEND_RENDER_SCRIPT)?;
    let blend_p = PathBuf::from(job.path.trim());
    let stem = job.stem_override.clone().unwrap_or_else(|| blend_p.file_stem().and_then(|s| s.to_str()).unwrap_or("render").into());
    let slots: Vec<[i64; 2]> = match frame_slots {
        Some(sl) if !sl.is_empty() => sl.iter().map(|&(si, fr)| [si as i64, fr as i64]).collect(),
        _ => {
            let fs: Vec<i32> = if job.frames.is_empty() { (1..=10).collect() } else { job.frames.clone() };
            fs.into_iter().enumerate().map(|(i, fr)| [i as i64, fr as i64]).collect()
        }
    };
    let multi_cam = job.cameras.len() > 1;
    let yymmdd = today_yymmdd();
    let mut sheet_paths_map = serde_json::Map::new();
    for cam in &job.cameras {
        let sp = resolve_versioned_sheet_path(out_dir, &stem, if multi_cam { Some(cam.as_str()) } else { None }, &yymmdd);
        sheet_paths_map.insert(cam.clone(), serde_json::json!(sp.to_string_lossy()));
    }
    let mf = std::env::temp_dir().join(format!("meshmate_render_mf_{}_{}.json", std::process::id(), sanitize_filename(&job.id, "job")));
    let manifest = serde_json::json!({
        "blend_path": blend_p.to_string_lossy(), "cameras": job.cameras, "frame_slots": slots,
        "res_mode": req.res_mode, "safe_desktop": req.safe_desktop, "turbo_cycles": req.turbo_cycles,
        "persistent_data": req.persistent_data, "transparent_override": req.transparent_override,
        "samples_override": req.samples_override, "output_dir": out_dir.to_string_lossy(),
        "render_mode": req.render_mode, "matcap_path": req.matcap_path, "matcap_name": req.matcap_name,
        "stem": stem, "multi_cam": multi_cam, "sheet_paths": sheet_paths_map,
    });
    fs::write(&mf, manifest.to_string()).map_err(|e| format!("写入任务清单失败: {e}"))?;

    on_ev("item-start", serde_json::json!({ "cameras": job.cameras, "total_frames": slots.len() }));
    let mut cmd = if req.safe_desktop { hidden_low_prio_cmd(cli.to_string_lossy().as_ref()) } else { hidden_cmd(cli.to_string_lossy().as_ref()) };
    cmd.args(["-b", "--factory-startup", "--python"]).arg(&script).args(["--", "--render-manifest"]).arg(&mf)
        .stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| { let _ = fs::remove_file(&mf); format!("启动 Blender 失败: {e}") })?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    if let Ok(mut g) = active.lock() { *g = Some(child); }

    // Always drain stderr concurrently so >4KB warnings NEVER deadlock the pipe!
    let stderr_h = std::thread::spawn(move || {
        let mut tail = Vec::new();
        if let Some(se) = stderr {
            for line in BufReader::new(se).lines().map_while(Result::ok) {
                let t = line.trim();
                if !t.is_empty() && (t.contains("Error") || t.contains("Exception") || t.contains("CUDA") || t.contains("OPTIX") || t.contains("Memory")) {
                    if tail.len() >= 6 { tail.remove(0); }
                    tail.push(t.to_string());
                }
            }
        }
        tail
    });

    let (mut outputs, mut item_err) = (Vec::new(), None::<String>);
    let mut last_live = std::time::Instant::now() - std::time::Duration::from_secs(2);

    if let Some(so) = stdout {
        for line in BufReader::new(so).lines().map_while(Result::ok) {
            if cancel.load(Ordering::SeqCst) { break; }
            if let Some(js) = line.strip_prefix(JSON_PREFIX) {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(js) else { continue };
                match v.get("type").and_then(|t| t.as_str()) {
                    Some("status") => on_ev("live-status", v),
                    Some("cam_start") => on_ev("cam-start", v),
                    Some("frame_start") => on_ev("frame-start", v),
                    Some("frame_done") => on_ev("frame-done", v),
                    Some("cam_done") => {
                        let cam = v.get("camera").and_then(|x| x.as_str()).unwrap_or("cam");
                        let tiles_dir = v.get("tiles_dir").and_then(|x| x.as_str()).unwrap_or("");
                        let sheet_str = v.get("sheet_path").and_then(|x| x.as_str()).unwrap_or("");
                        let is_trans = v.get("transparent").and_then(|x| x.as_bool()).unwrap_or(false);
                        let tpaths: Vec<PathBuf> = v.get("tile_paths").and_then(|x| x.as_array())
                            .map(|a| a.iter().filter_map(|e| e.get("path").or(Some(e)).and_then(|s| s.as_str())).map(PathBuf::from).collect())
                            .unwrap_or_default();
                        if skip_stitch {
                            outputs.push(serde_json::json!({ "camera": cam, "tiles_dir": tiles_dir, "sheet_path": sheet_str, "transparent": is_trans, "frame_count": tpaths.len() }));
                        } else if tpaths.len() != 10 {
                            let rec = serde_json::json!({
                                "camera": cam, "sheet_path": "", "tiles_dir": tiles_dir,
                                "bytes": 0, "stitch_ms": 0.0, "transparent": is_trans,
                                "tiles_only": true, "frame_count": tpaths.len(),
                            });
                            outputs.push(rec.clone());
                            on_ev("cam-stitched", rec);
                        } else {
                            on_ev("cam-stitching", serde_json::json!({ "camera": cam }));
                            match stitch_ten_view_from_files(&tpaths, Path::new(sheet_str), &req.layout_mode, req.draw_grid, is_trans) {
                                Ok((bytes, ms)) => {
                                    let rec = serde_json::json!({ "camera": cam, "sheet_path": sheet_str, "tiles_dir": tiles_dir, "bytes": bytes, "stitch_ms": ms, "transparent": is_trans, "tiles_only": false, "frame_count": tpaths.len() });
                                    outputs.push(rec.clone());
                                    on_ev("cam-stitched", rec);
                                }
                                Err(e) => on_ev("cam-error", serde_json::json!({ "camera": cam, "message": e })),
                            }
                        }
                    }
                    Some("cam_err") => on_ev("cam-error", v),
                    Some("error") => item_err = v.get("message").and_then(|m| m.as_str()).map(str::to_string),
                    _ => {}
                }
            } else if line.starts_with("Fra:") && last_live.elapsed().as_millis() >= 600 {
                last_live = std::time::Instant::now();
                let clean = line.split('|').skip(2).map(str::trim).collect::<Vec<_>>().join(" · ");
                if !clean.is_empty() { on_ev("live-status", serde_json::json!({ "message": clean })); }
            }
        }
    }

    let mut exit_code = None;
    if let Ok(mut g) = active.lock() {
        if let Some(mut c) = g.take() {
            if cancel.load(Ordering::SeqCst) { let _ = c.kill(); }
            exit_code = c.wait().ok().and_then(|s| s.code());
        }
    }
    let stderr_tail = stderr_h.join().unwrap_or_default();
    let _ = fs::remove_file(&mf);

    if cancel.load(Ordering::SeqCst) { return Err("渲染已取消".into()); }
    if item_err.is_none() && outputs.is_empty() && exit_code != Some(0) {
        item_err = Some(if !stderr_tail.is_empty() { stderr_tail.join(" | ") } else { format!("Blender 异常退出 (exit={exit_code:?})") });
    }
    match item_err { Some(e) => Err(e), None => Ok(outputs) }
}

#[tauri::command]
async fn inspect_blend_files(blender_path: String, paths: Vec<String>) -> Result<Vec<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cli = resolve_blender_cli_exe(Path::new(blender_path.trim()))
            .ok_or("未配置有效 Blender 路径，请先在设置中配置 blender.exe")?;
        let blends: Vec<PathBuf> = paths.into_iter().map(|s| PathBuf::from(s.trim()))
            .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()).map(|e| RENDER_INPUT_EXTS.contains(&e.to_ascii_lowercase().as_str())).unwrap_or(false))
            .collect();
        if blends.is_empty() { return Ok(vec![]); }
        let script = ensure_script("blend_render_worker.py", BLEND_RENDER_SCRIPT)?;
        let mut cmd = hidden_cmd(cli.to_string_lossy().as_ref());
        cmd.args(["-b", "--factory-startup", "--python"]).arg(&script).args(["--", "--inspect"]);
        for b in &blends { cmd.arg(b); }
        let out = cmd.output().map_err(|e| format!("启动 Blender 探测相机失败: {e}"))?;
        let results: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout).lines()
            .filter_map(|l| l.strip_prefix(JSON_PREFIX)).filter_map(|s| serde_json::from_str(s).ok()).collect();
        if results.is_empty() && !out.status.success() {
            return Err(format!("Blender 探测 .blend 失败: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("未知错误")));
        }
        Ok(results)
    }).await.map_err(|e| format!("探测任务异常: {e}"))?
}

#[tauri::command]
fn start_blend_render(app: AppHandle, state: State<AppState>, req: BlendRenderRequest) -> Result<(), String> {
    if state.render_running.swap(true, Ordering::SeqCst) { return Err("已有正在进行的渲染任务".into()); }
    state.render_cancel.store(false, Ordering::SeqCst);

    let raw_nodes: Vec<String> = if req.target_nodes.is_empty() { vec!["local".into()] } else { req.target_nodes.clone() };
    let mut targets: Vec<Option<LanPeer>> = Vec::new();
    for nid in &raw_nodes {
        if nid == "local" || nid.trim().is_empty() {
            targets.push(None);
        } else {
            let peer = state.lan.peers.lock().ok().and_then(|g| g.get(nid).cloned());
            match peer {
                Some(p) => targets.push(Some(p)),
                None => { state.render_running.store(false, Ordering::SeqCst); return Err(format!("局域网节点 {nid} 已离线")); }
            }
        }
    }
    let needs_local = targets.iter().any(|t| t.is_none());
    let local_cli = resolve_blender_cli_exe(Path::new(req.blender_path.trim()));
    if needs_local && local_cli.is_none() {
        state.render_running.store(false, Ordering::SeqCst);
        return Err("本机未配置有效 Blender 路径，请在设置中配置 blender.exe".into());
    }

    let (cancel, running, active) = (state.render_cancel.clone(), state.render_running.clone(), state.render_child.clone());
    let sender_host = state.lan.hostname.clone();
    std::thread::spawn(move || {
        let (mut total_sheets, mut total_errors, mut last_sheet) = (0usize, 0usize, String::new());
        let pin = req.target_pin.clone().unwrap_or_default();

        for job in &req.items {
            if cancel.load(Ordering::SeqCst) { break; }
            let blend_p = PathBuf::from(job.path.trim());
            let stem = sanitize_filename(blend_p.file_stem().and_then(|s| s.to_str()).unwrap_or("render"), "render");
            let out_dir = if !req.same_dir && !req.custom_output_dir.trim().is_empty() {
                PathBuf::from(req.custom_output_dir.trim())
            } else {
                blend_p.parent().unwrap_or(Path::new(".")).to_path_buf()
            };
            let frames: Vec<i32> = if job.frames.is_empty() { (1..=10).collect() } else { job.frames.clone() };
            let all_slots: Vec<(usize, i32)> = frames.iter().enumerate().map(|(i, &f)| (i, f)).collect();

            if targets.len() == 1 {
                // Single target (either local or one specific LAN node)
                let res = match &targets[0] {
                    None => execute_blend_render_job(local_cli.as_ref().unwrap(), job, &req, &out_dir, Some(&all_slots), false, &cancel, &active, |k, p| {
                        if k == "cam-stitched" {
                            total_sheets += 1;
                            if let Some(sp) = p.get("sheet_path").and_then(|v| v.as_str()) { last_sheet = sp.into(); }
                        }
                        emit_render_ev(&app, k, Some(&job.id), p);
                    }),
                    Some(peer) => {
                        emit_render_ev(&app, "item-start", Some(&job.id), serde_json::json!({ "cameras": job.cameras, "total_frames": frames.len(), "remote": peer.hostname }));
                        lan_render::dispatch_job_to_lan(peer, &pin, &sender_host, job, &req, &out_dir, &all_slots, false, local_cli.as_deref(), &cancel, |k, p| {
                            if k == "cam-stitched" {
                                total_sheets += 1;
                                if let Some(sp) = p.get("sheet_path").and_then(|v| v.as_str()) { last_sheet = sp.into(); }
                            }
                            emit_render_ev(&app, k, Some(&job.id), p);
                        }).map(|(outs, _)| outs)
                    }
                };
                if cancel.load(Ordering::SeqCst) { break; }
                match res {
                    Ok(outputs) => emit_render_ev(&app, "item-done", Some(&job.id), serde_json::json!({ "outputs": outputs })),
                    Err(err) => { total_errors += 1; emit_render_ev(&app, "item-error", Some(&job.id), serde_json::json!({ "message": err })); }
                }
            } else {
                // Multi-Node Parallel Frame-Splitting! Split 10 frames evenly across N machines, then stitch locally in Rust!
                let splits = lan_render::split_frame_slots(&frames, targets.len());
                let total_f = frames.len() * job.cameras.len();
                let done_f = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                emit_render_ev(&app, "item-start", Some(&job.id), serde_json::json!({ "cameras": job.cameras, "total_frames": frames.len(), "split_nodes": splits.len() }));
                emit_render_ev(&app, "live-status", Some(&job.id), serde_json::json!({ "message": format!("⚡ 多机并行拆帧启动：{} 台节点同时渲染 {} 帧", splits.len(), frames.len()) }));

                let errs = Mutex::new(Vec::<String>::new());
                let any_trans = AtomicBool::new(req.transparent_override == "transparent");

                std::thread::scope(|s| {
                    for (idx, slice) in splits.iter().enumerate() {
                        let target = &targets[idx];
                        let (app_r, cancel_r, active_r, cli_r, job_r, req_r, out_r, pin_r, sh_r, done_r, errs_r, trans_r) = (
                            &app, &cancel, &active, &local_cli, job, &req, &out_dir, &pin, &sender_host, &done_f, &errs, &any_trans,
                        );
                        s.spawn(move || {
                            let host_lbl = target.as_ref().map(|p| p.hostname.as_str()).unwrap_or("本机");
                            let r = match target {
                                None => execute_blend_render_job(cli_r.as_ref().unwrap(), job_r, req_r, out_r, Some(slice), true, cancel_r, active_r, |k, mut p| {
                                    if k == "frame-done" {
                                        let d = done_r.fetch_add(1, Ordering::SeqCst) + 1;
                                        p["global_done"] = serde_json::json!(d);
                                        p["global_total"] = serde_json::json!(total_f);
                                        p["node_name"] = serde_json::json!(host_lbl);
                                    }
                                    emit_render_ev(app_r, k, Some(&job_r.id), p);
                                }).map(|outs| outs.iter().any(|o| o.get("transparent").and_then(|v| v.as_bool()).unwrap_or(false))),
                                Some(peer) => lan_render::dispatch_job_to_lan(peer, pin_r, sh_r, job_r, req_r, out_r, slice, true, cli_r.as_deref(), cancel_r, |k, mut p| {
                                    if k == "frame-done" {
                                        let d = done_r.fetch_add(1, Ordering::SeqCst) + 1;
                                        p["global_done"] = serde_json::json!(d);
                                        p["global_total"] = serde_json::json!(total_f);
                                        p["node_name"] = serde_json::json!(host_lbl);
                                    }
                                    emit_render_ev(app_r, k, Some(&job_r.id), p);
                                }).map(|(_, tr)| tr),
                            };
                            match r {
                                Ok(tr) => if tr { trans_r.store(true, Ordering::SeqCst); },
                                Err(e) => if let Ok(mut g) = errs_r.lock() { g.push(format!("[{host_lbl}] {e}")); },
                            }
                        });
                    }
                });

                if cancel.load(Ordering::SeqCst) { break; }
                let split_errs = errs.into_inner().unwrap_or_default();
                if !split_errs.is_empty() {
                    total_errors += 1;
                    emit_render_ev(&app, "item-error", Some(&job.id), serde_json::json!({ "message": split_errs.join(" ; ") }));
                    continue;
                }

                // All N nodes finished -> Stitch each camera's 10 collected tmp/0001..0010.png tiles locally in parallel Rust!
                let mut outputs = Vec::new();
                let is_trans = any_trans.load(Ordering::SeqCst);
                let multi_cam = job.cameras.len() > 1;
                let yymmdd = today_yymmdd();
                for (ci, cam) in job.cameras.iter().enumerate() {
                    let safe_cam = sanitize_filename(cam, &format!("cam{}", ci + 1));
                    let tdir = if multi_cam { out_dir.join("tmp").join(&safe_cam) } else { out_dir.join("tmp") };
                    let sheet_p = resolve_versioned_sheet_path(&out_dir, &stem, if multi_cam { Some(cam.as_str()) } else { None }, &yymmdd);
                    let tile_paths: Vec<PathBuf> = (0..frames.len()).map(|si| tdir.join(format!("{:04}.png", si + 1))).collect();
                    if tile_paths.len() != 10 {
                        let rec = serde_json::json!({
                            "camera": cam, "sheet_path": "", "tiles_dir": tdir.to_string_lossy(),
                            "bytes": 0, "stitch_ms": 0.0, "tiles_only": true, "frame_count": tile_paths.len(),
                            "remote_host": format!("{}机并行", splits.len()),
                        });
                        outputs.push(rec.clone());
                        emit_render_ev(&app, "cam-stitched", Some(&job.id), rec);
                    } else {
                        emit_render_ev(&app, "cam-stitching", Some(&job.id), serde_json::json!({ "camera": cam }));
                        match stitch_ten_view_from_files(&tile_paths, &sheet_p, &req.layout_mode, req.draw_grid, is_trans) {
                            Ok((bytes, ms)) => {
                                total_sheets += 1;
                                last_sheet = sheet_p.to_string_lossy().into();
                                let rec = serde_json::json!({
                                    "camera": cam, "sheet_path": last_sheet, "tiles_dir": tdir.to_string_lossy(),
                                    "bytes": bytes, "stitch_ms": ms, "tiles_only": false, "frame_count": tile_paths.len(),
                                    "remote_host": format!("{}机并行", splits.len()),
                                });
                                outputs.push(rec.clone());
                                emit_render_ev(&app, "cam-stitched", Some(&job.id), rec);
                            }
                            Err(e) => {
                                total_errors += 1;
                                emit_render_ev(&app, "cam-error", Some(&job.id), serde_json::json!({ "camera": cam, "message": e }));
                            }
                        }
                    }
                }
                emit_render_ev(&app, "item-done", Some(&job.id), serde_json::json!({ "outputs": outputs }));
            }
        }
        let cancelled = cancel.load(Ordering::SeqCst);
        running.store(false, Ordering::SeqCst);
        emit_render_ev(&app, "batch-complete", None, serde_json::json!({
            "total_sheets": total_sheets, "total_errors": total_errors, "cancelled": cancelled, "last_sheet": last_sheet,
        }));
    });
    Ok(())
}

// ---- v4.0 LAN Distributed Render Commands ----

#[tauri::command]
fn get_lan_status(state: State<AppState>) -> LanNodeStatus {
    LanNodeStatus {
        enabled: state.lan.enabled.load(Ordering::SeqCst),
        node_id: state.lan.node_id.clone(),
        hostname: state.lan.hostname.clone(),
        local_ips: lan_render::get_local_lan_ips(),
        tcp_port: state.lan.tcp_port.lock().map(|g| *g).unwrap_or(lan_render::TCP_PORT_BASE),
        gpu_name: state.lan.gpu_name.clone(),
        has_pin: state.lan.pin.lock().map(|g| !g.trim().is_empty()).unwrap_or(false),
    }
}

#[tauri::command]
fn set_lan_worker_config(state: State<AppState>, enabled: bool, pin: String) -> LanNodeStatus {
    let clean_pin = pin.trim().to_string();
    state.lan.enabled.store(enabled, Ordering::SeqCst);
    if let Ok(mut g) = state.lan.pin.lock() { *g = clean_pin.clone(); }
    // Persist immediately so "开放本机接收局域网渲染" is remembered across restarts
    let mut cfg = load_settings_internal();
    cfg.lan_worker_enabled = enabled;
    cfg.lan_worker_pin = clean_pin;
    let _ = save_settings(cfg);
    get_lan_status(state)
}

#[tauri::command]
fn list_lan_peers(state: State<AppState>) -> Vec<LanPeer> {
    let mut list: Vec<LanPeer> = state.lan.peers.lock().map(|g| g.values().cloned().collect()).unwrap_or_default();
    list.sort_by(|a, b| a.hostname.cmp(&b.hostname));
    list
}

#[tauri::command]
async fn scan_lan_peers(state: State<'_, AppState>) -> Result<Vec<LanPeer>, String> {
    let peers = state.lan.peers.clone();
    let nid = state.lan.node_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let found = lan_render::scan_lan_subnet_peers(&nid, lan_render::TCP_PORT_BASE);
        if let Ok(mut g) = peers.lock() {
            for p in found { g.insert(p.node_id.clone(), p); }
            let mut list: Vec<LanPeer> = g.values().cloned().collect();
            list.sort_by(|a, b| a.hostname.cmp(&b.hostname));
            Ok(list)
        } else {
            Ok(vec![])
        }
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn add_manual_lan_peer(state: State<'_, AppState>, ip: String, port: u16) -> Result<LanPeer, String> {
    let peers = state.lan.peers.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let peer = lan_render::probe_manual_peer(&ip, port)?;
        if let Ok(mut g) = peers.lock() { g.insert(peer.node_id.clone(), peer.clone()); }
        Ok(peer)
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn cancel_blend_render(state: State<AppState>) -> Result<(), String> {
    state.render_cancel.store(true, Ordering::SeqCst);
    if let Ok(mut g) = state.render_child.lock() {
        if let Some(ref mut c) = *g { let _ = c.kill(); }
    }
    Ok(())
}

// ---- v3.1 Multi-Layer 3D Viewer, Baked Export, Fast PNG & Ten-View Commands ----

#[tauri::command]
fn load_viewer_mesh(state: State<AppState>, asset_id: String, path: String, blender_path: String) -> Result<Response, String> {
    let cli = resolve_blender_cli_exe(Path::new(blender_path.trim()));
    let (mesh, ms) = load_mesh_from_file(Path::new(path.trim()), cli.as_deref())?;
    let payload = mesh.pack_gpu_response(ms);
    if let Ok(mut g) = state.viewer_assets.lock() { g.insert(asset_id, mesh); }
    Ok(Response::new(payload))
}

#[tauri::command]
fn remove_viewer_asset(state: State<AppState>, asset_id: String) -> Result<(), String> {
    if let Ok(mut g) = state.viewer_assets.lock() { g.remove(&asset_id); }
    Ok(())
}

#[tauri::command]
fn recompute_viewer_normals(state: State<AppState>, asset_id: String, mode: String, angle_deg: f32) -> Result<Response, String> {
    let mut guard = state.viewer_assets.lock().map_err(|_| "锁异常")?;
    let mesh = guard.get_mut(&asset_id).ok_or("找不到对应的 3D 网格资产")?;
    let bytes = mesh.recompute_normals(&mode, angle_deg);
    Ok(Response::new(bytes))
}

#[tauri::command]
fn read_file_binary(path: String) -> Result<Response, String> {
    let bytes = fs::read(path.trim()).map_err(|e| format!("无法读取文件: {e}"))?;
    Ok(Response::new(bytes))
}

/// Parse a length-prefixed JSON + 4-byte-aligned binary IPC payload with strict bounds checking (never panics).
pub fn parse_binary_ipc_packet(raw: &[u8]) -> Result<(serde_json::Value, &[u8]), String> {
    if raw.len() < 4 { return Err("二进制缓冲长度无效".into()); }
    let meta_len = u32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize;
    let meta_end = 4usize.checked_add(meta_len).ok_or("二进制头长度溢出")?;
    let data_off = meta_end.checked_add(3).map(|v| v & !3).ok_or("二进制对齐偏移溢出")?;
    if meta_end > raw.len() || data_off > raw.len() {
        return Err("二进制缓冲头截断".into());
    }
    let meta: serde_json::Value = serde_json::from_slice(&raw[4..meta_end]).map_err(|e| e.to_string())?;
    Ok((meta, &raw[data_off..]))
}

fn parse_request_binary<'a>(request: &'a Request<'_>, err_msg: &str) -> Result<(serde_json::Value, &'a [u8]), String> {
    let raw = match request.body() {
        InvokeBody::Raw(b) => b,
        InvokeBody::Json(_) => return Err(err_msg.into()),
    };
    parse_binary_ipc_packet(raw)
}

#[tauri::command]
fn register_viewer_raw_mesh(state: State<AppState>, request: Request<'_>) -> Result<Response, String> {
    let t0 = std::time::Instant::now();
    let (meta, body) = parse_request_binary(&request, "需要二进制顶点缓冲")?;
    let asset_id = meta.get("assetId").or_else(|| meta.get("slot")).and_then(|v| v.as_str()).unwrap_or("primary").to_string();
    let name = meta.get("name").and_then(|v| v.as_str()).unwrap_or("cad_model").to_string();
    let format = meta.get("format").and_then(|v| v.as_str()).unwrap_or("STEP").to_string();
    let file_bytes = meta.get("fileBytes").and_then(|v| v.as_u64()).unwrap_or(0);
    if body.len() < 36 { return Err("模型不包含有效三角面".into()); }
    let mut pos = Vec::with_capacity(body.len() / 12);
    for ch in body.chunks_exact(12) {
        pos.push([
            f32::from_le_bytes(ch[0..4].try_into().unwrap()),
            f32::from_le_bytes(ch[4..8].try_into().unwrap()),
            f32::from_le_bytes(ch[8..12].try_into().unwrap()),
        ]);
    }
    let rem = pos.len() % 3;
    pos.truncate(pos.len() - rem);
    let mesh = ViewerMesh::from_raw_positions(pos, format, name, file_bytes)?;
    let payload = mesh.pack_gpu_response(t0.elapsed().as_secs_f64() * 1000.0);
    if let Ok(mut g) = state.viewer_assets.lock() { g.insert(asset_id, mesh); }
    Ok(Response::new(payload))
}

#[tauri::command]
fn export_viewer_mesh_to_temp_stl(state: State<AppState>, asset_id: String) -> Result<String, String> {
    let guard = state.viewer_assets.lock().map_err(|_| "锁异常")?;
    let mesh = guard.get(&asset_id).ok_or("当前无加载的 3D 模型")?;
    let verts: Vec<[f64; 3]> = mesh.pos.iter().map(|p| [p[0] as f64, p[1] as f64, p[2] as f64]).collect();
    let tris: Vec<[u32; 3]> = (0..mesh.tri_count()).map(|i| [(i*3) as u32, (i*3+1) as u32, (i*3+2) as u32]).collect();
    let stem = stl_fast::sanitize_filename(Path::new(&mesh.name).file_stem().and_then(|s| s.to_str()).unwrap_or("cad_model"), "cad_model");
    let out = std::env::temp_dir().join("MeshMate_cad_stl").join(format!("{stem}.stl"));
    write_binary_stl(&out, &Mesh { verts, tris })?;
    Ok(out.to_string_lossy().into())
}

#[tauri::command]
fn pick_scene_point(
    state: State<AppState>, layers: Vec<LayerTransformInput>, origin: [f32; 3], dir: [f32; 3],
) -> Option<serde_json::Value> {
    let guard = state.viewer_assets.lock().ok()?;
    pick_scene_layers(&guard, &layers, origin, dir)
        .map(|(pt, idx)| serde_json::json!({ "point": pt, "layerIndex": idx }))
}

#[tauri::command]
fn run_viewer_moldcheck(
    state: State<AppState>, asset_id: String, pull_dir: [f32; 3], draft_deg: f32, shadow_undercut: bool,
) -> Result<Response, String> {
    let guard = state.viewer_assets.lock().map_err(|_| "锁异常")?;
    let mesh = guard.get(&asset_id).ok_or("请先加载 3D 模型")?;
    let (stats, flags) = mesh.analyze_moldcheck(pull_dir, draft_deg, shadow_undercut);
    let meta = serde_json::to_string(&stats).map_err(|e| e.to_string())?;
    let mb = meta.as_bytes();
    let mut out = Vec::with_capacity(4 + mb.len() + flags.len());
    out.extend_from_slice(&(mb.len() as u32).to_le_bytes());
    out.extend_from_slice(mb);
    out.extend_from_slice(&flags);
    Ok(Response::new(out))
}

#[tauri::command]
fn save_scene_models(
    state: State<AppState>, layers: Vec<LayerTransformInput>, output_path: String, format: String,
) -> Result<serde_json::Value, String> {
    let guard = state.viewer_assets.lock().map_err(|_| "锁异常")?;
    let fmt = format.to_ascii_lowercase();
    let (bytes, tris, ms) = export_baked_scene(&guard, &layers, Path::new(output_path.trim()), &fmt)?;
    Ok(serde_json::json!({ "outputPath": output_path, "bytes": bytes, "triCount": tris, "elapsedMs": ms }))
}

#[tauri::command]
fn save_single_png(request: Request<'_>) -> Result<serde_json::Value, String> {
    let t0 = std::time::Instant::now();
    let (meta, pixels) = parse_request_binary(&request, "需要二进制 RGBA 像素缓冲")?;
    let path = meta.get("path").and_then(|v| v.as_str()).ok_or("缺少保存路径")?;
    let w = meta.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let h = meta.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let bytes = write_rgba_png(Path::new(path), w, h, pixels, true)?;
    Ok(serde_json::json!({ "path": path, "bytes": bytes, "elapsedMs": (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0 }))
}

/// Build a 32-bit BGRA `CF_DIBV5` buffer (124-byte `BITMAPV5HEADER` + bottom-up BGRA pixels).
/// Input `bottom_up_rgba` is WebGL `readPixels` RGBA8 order (already bottom-up, matching positive `bV5Height`).
pub fn build_dibv5_clipboard_buffer(width: u32, height: u32, bottom_up_rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("图像尺寸无效".into());
    }
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or("图像尺寸溢出")?;
    if pixel_bytes > u32::MAX as usize || width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Err("图像尺寸超出 DIBV5 范围".into());
    }
    if bottom_up_rgba.len() < pixel_bytes {
        return Err("RGBA 像素缓冲截断".into());
    }

    const HEADER_SIZE: usize = 124;
    const BI_BITFIELDS: u32 = 3;
    const LCS_SRGB: u32 = 0x7352_4742; // 'sRGB'
    const LCS_GM_IMAGES: u32 = 4;

    let mut buf = vec![0u8; HEADER_SIZE + pixel_bytes];
    buf[0..4].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes()); // bV5Size
    buf[4..8].copy_from_slice(&(width as i32).to_le_bytes());       // bV5Width
    buf[8..12].copy_from_slice(&(height as i32).to_le_bytes());     // bV5Height (positive = bottom-up)
    buf[12..14].copy_from_slice(&1u16.to_le_bytes());               // bV5Planes
    buf[14..16].copy_from_slice(&32u16.to_le_bytes());              // bV5BitCount
    buf[16..20].copy_from_slice(&BI_BITFIELDS.to_le_bytes());       // bV5Compression
    buf[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes()); // bV5SizeImage
    buf[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());     // bV5RedMask
    buf[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());     // bV5GreenMask
    buf[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());     // bV5BlueMask
    buf[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes());     // bV5AlphaMask
    buf[56..60].copy_from_slice(&LCS_SRGB.to_le_bytes());           // bV5CSType
    buf[108..112].copy_from_slice(&LCS_GM_IMAGES.to_le_bytes());    // bV5Intent

    // RGBA8 -> BGRA8 pixel swizzle (preserving bottom-up row order)
    let dst_pixels = &mut buf[HEADER_SIZE..];
    for (src, dst) in bottom_up_rgba[..pixel_bytes].chunks_exact(4).zip(dst_pixels.chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    Ok(buf)
}

#[cfg(target_os = "windows")]
fn write_windows_clipboard_image(dibv5: &[u8], png_bytes: &[u8]) -> Result<(), String> {
    use std::ffi::c_void;

    const CF_DIBV5: u32 = 17;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: isize) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, hmem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
        fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
    }

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe { let _ = CloseClipboard(); }
        }
    }

    unsafe fn set_format(format: u32, data: &[u8]) -> Result<(), String> {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len());
        if hmem.is_null() {
            return Err("剪贴板内存分配失败 (GlobalAlloc)".into());
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return Err("剪贴板内存锁定失败 (GlobalLock)".into());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(format, hmem).is_null() {
            let _ = GlobalFree(hmem);
            return Err(format!("写入剪贴板格式 {format} 失败 (SetClipboardData)"));
        }
        Ok(())
    }

    let mut opened = false;
    for _ in 0..5 {
        if unsafe { OpenClipboard(0) } != 0 {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    if !opened {
        return Err("无法打开系统剪贴板（可能正被其他程序占用）".into());
    }
    let _guard = ClipboardGuard;

    unsafe {
        if EmptyClipboard() == 0 {
            return Err("清空系统剪贴板失败".into());
        }
        let png_fmt_name: [u16; 4] = [b'P' as u16, b'N' as u16, b'G' as u16, 0];
        let cf_png = RegisterClipboardFormatW(png_fmt_name.as_ptr());
        if cf_png != 0 {
            set_format(cf_png, png_bytes)?;
        }
        set_format(CF_DIBV5, dibv5)?;
    }
    Ok(())
}

#[tauri::command]
fn copy_rgba_to_clipboard(request: Request<'_>) -> Result<serde_json::Value, String> {
    let t0 = std::time::Instant::now();
    let (meta, pixels) = parse_request_binary(&request, "需要二进制 RGBA 像素缓冲")?;
    let w = meta.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let h = meta.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let raw_len = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).ok_or("图像尺寸溢出")?;
    if w == 0 || h == 0 || pixels.len() < raw_len {
        return Err("RGBA 像素缓冲尺寸不匹配".into());
    }

    let dibv5 = build_dibv5_clipboard_buffer(w, h, &pixels[..raw_len])?;
    let png_bytes = encode_rgba_png_bytes(w, h, &pixels[..raw_len], true)?;

    #[cfg(target_os = "windows")]
    write_windows_clipboard_image(&dibv5, &png_bytes)?;

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (&dibv5, &png_bytes);
        return Err("当前平台暂不支持原生剪贴板图像复制".into());
    }

    let ms = (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0;
    Ok(serde_json::json!({ "bytes": raw_len, "elapsedMs": ms }))
}

#[tauri::command]
fn native_start_drag(window: tauri::WebviewWindow) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        extern "system" {
            fn ReleaseCapture() -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        }
        let hwnd = window.hwnd().map_err(|e| e.to_string())?;
        const WM_NCLBUTTONDOWN: u32 = 0x00A1;
        const HTCAPTION: usize = 2;
        unsafe {
            let _ = ReleaseCapture();
            if PostMessageW(hwnd.0 as isize, WM_NCLBUTTONDOWN, HTCAPTION, 0) == 0 {
                return Err("PostMessageW 触发窗口拖动失败".into());
            }
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        window.start_dragging().map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn begin_ten_view_export(
    state: State<AppState>, sheet_w: u32, sheet_h: u32, save_path: String, save_tiles: bool, draw_grid: bool,
    tiles_dir_override: Option<String>,
) -> Result<(), String> {
    let sess = TenViewSession::new(
        sheet_w, sheet_h, PathBuf::from(save_path.trim()), save_tiles, draw_grid,
        tiles_dir_override.filter(|s| !s.trim().is_empty()).map(PathBuf::from),
    )?;
    if let Ok(mut g) = state.ten_view_session.lock() { *g = Some(sess); }
    Ok(())
}

#[tauri::command]
fn resolve_blend_output_paths(
    blend_path: String, same_dir: bool, custom_output_dir: String, suffix_tag: Option<String>,
) -> Result<serde_json::Value, String> {
    let bp = PathBuf::from(blend_path.trim());
    let stem = sanitize_filename(bp.file_stem().and_then(|s| s.to_str()).unwrap_or("render"), "render");
    let out_dir = if !same_dir && !custom_output_dir.trim().is_empty() {
        PathBuf::from(custom_output_dir.trim())
    } else {
        bp.parent().unwrap_or(Path::new(".")).to_path_buf()
    };
    fs::create_dir_all(&out_dir).map_err(|e| format!("无法创建输出目录: {e}"))?;
    let yymmdd = today_yymmdd();
    let tag = suffix_tag.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let sheet_path = resolve_versioned_sheet_path(&out_dir, &stem, tag, &yymmdd);
    let tiles_dir = match tag {
        Some(t) => out_dir.join("tmp").join(sanitize_filename(t, "view")),
        None => out_dir.join("tmp"),
    };
    Ok(serde_json::json!({
        "outDir": out_dir.to_string_lossy(),
        "sheetPath": sheet_path.to_string_lossy(),
        "tilesDir": tiles_dir.to_string_lossy(),
    }))
}

#[tauri::command]
fn push_ten_view_tile(state: State<AppState>, request: Request<'_>) -> Result<(), String> {
    let (meta, body) = parse_request_binary(&request, "需要二进制 RGBA 子图缓冲")?;
    let x = meta.get("x").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let y = meta.get("y").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let w = meta.get("w").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let h = meta.get("h").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let tile_name = meta.get("tileName").and_then(|v| v.as_str()).unwrap_or("tile").to_string();
    let mut guard = state.ten_view_session.lock().map_err(|_| "锁异常")?;
    let sess = guard.as_mut().ok_or("未初始化十视图导出会话")?;
    sess.push_tile(x, y, w, h, tile_name, body.to_vec())
}

#[tauri::command]
fn finish_ten_view_export(state: State<AppState>) -> Result<serde_json::Value, String> {
    let sess = {
        let mut guard = state.ten_view_session.lock().map_err(|_| "锁异常")?;
        guard.take().ok_or("无活动十视图导出会话")?
    };
    let (sheet_path, tiles_dir, bytes, ms) = sess.finish()?;
    Ok(serde_json::json!({
        "sheetPath": sheet_path,
        "tilesDir": tiles_dir,
        "bytes": bytes,
        "elapsedMs": ms,
    }))
}

#[tauri::command]
async fn preview_blend_for_fbx(blender_path: String, blend_path: String) -> Result<fbx_export::FbxPreviewResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cli = resolve_blender_cli_exe(Path::new(blender_path.trim()))
            .ok_or("未配置有效 Blender 路径，请先在设置中配置 blender.exe")?;
        fbx_export::preview_blend_for_fbx(&cli, Path::new(blend_path.trim()))
    }).await.map_err(|e| format!("FBX 预览任务异常: {e}"))?
}

#[tauri::command]
async fn confirm_export_fbx_bundle(
    blender_path: String, staged_blend: String, output_parent_dir: String, stem: String,
) -> Result<fbx_export::FbxExportResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let cli = resolve_blender_cli_exe(Path::new(blender_path.trim()))
            .ok_or("未配置有效 Blender 路径，请先在设置中配置 blender.exe")?;
        fbx_export::confirm_export_fbx_bundle(&cli, Path::new(staged_blend.trim()), Path::new(output_parent_dir.trim()), &stem)
    }).await.map_err(|e| format!("FBX 导出任务异常: {e}"))?
}

#[tauri::command]
fn list_blender_matcaps(blender_path: String) -> Result<Vec<MatCapEntry>, String> {
    let cli = resolve_blender_cli_exe(Path::new(blender_path.trim()));
    load_blender_matcaps(cli.as_deref())
}

#[tauri::command]
async fn check_app_update(repo: Option<String>) -> Result<updater::UpdateCheckResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let saved = load_settings_internal();
        let target_repo = repo
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| (!saved.github_repo.trim().is_empty()).then(|| saved.github_repo.trim().to_string()))
            .or_else(|| (!updater::DEFAULT_GITHUB_REPO.trim().is_empty()).then(|| updater::DEFAULT_GITHUB_REPO.trim().to_string()))
            .ok_or_else(|| "尚未配置 GitHub 仓库（请在「设置 → 常规 → 在线更新」中填写 owner/repo）".to_string())?;
        updater::check_github_release(&target_repo, env!("CARGO_PKG_VERSION"))
    })
    .await
    .map_err(|e| format!("检查更新任务异常: {e}"))?
}

#[tauri::command]
async fn install_app_update(app: AppHandle, download_url: String, asset_name: String) -> Result<String, String> {
    let installer_path = tauri::async_runtime::spawn_blocking(move || {
        updater::download_and_launch_installer(&download_url, &asset_name)
    })
    .await
    .map_err(|e| format!("下载更新任务异常: {e}"))??;
    let app_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(350));
        app_handle.exit(0);
    });
    Ok(installer_path)
}

#[tauri::command]
fn get_mcp_config_snippet() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mesh-mate.exe"));
    serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            "meshmate": {
                "command": exe.to_string_lossy(),
                "args": ["--mcp"]
            }
        }
    })).unwrap_or_default()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .setup(|app| {
            let st = app.state::<AppState>();
            let saved = load_settings_internal();
            st.lan.enabled.store(saved.lan_worker_enabled, Ordering::SeqCst);
            if let Ok(mut g) = st.lan.pin.lock() { *g = saved.lan_worker_pin.clone(); }
            lan_render::start_lan_services(Some(app.handle().clone()), st.inner(), None);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            load_settings, save_settings, detect_blender, validate_blender_path,
            inspect_paths, run_batch_decimate, cancel_batch, open_in_blender, open_in_explorer,
            open_file_default, inspect_blend_files, start_blend_render, cancel_blend_render,
            get_lan_status, set_lan_worker_config, list_lan_peers, scan_lan_peers, add_manual_lan_peer,
            load_viewer_mesh, remove_viewer_asset, recompute_viewer_normals, read_file_binary, register_viewer_raw_mesh,
            export_viewer_mesh_to_temp_stl, pick_scene_point, run_viewer_moldcheck,
            save_scene_models, save_single_png, copy_rgba_to_clipboard, native_start_drag,
            begin_ten_view_export, push_ten_view_tile,
            finish_ten_view_export, resolve_blend_output_paths, preview_blend_for_fbx, confirm_export_fbx_bundle,
            list_blender_matcaps, check_app_update, install_app_update, get_mcp_config_snippet
        ])
        .run(tauri::generate_context!())
        .expect("error while running MeshMate");
}
