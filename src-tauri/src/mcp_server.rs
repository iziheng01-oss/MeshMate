use crate::stl_fast::run_fast_binary_stl_multi;
use crate::viewer_engine::load_mesh_from_file;
use crate::{
    collect_blender_candidates, ensure_script, hidden_cmd, load_settings_internal,
    open_in_blender_internal, probe_blender_version, resolve_blender_cli_exe, JSON_PREFIX,
    WORKER_SCRIPT,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::AtomicBool;

fn find_active_blender() -> Option<PathBuf> {
    let cfg = load_settings_internal();
    if !cfg.blender_path.trim().is_empty() {
        let info = probe_blender_version(Path::new(cfg.blender_path.trim()));
        if info.valid { return Some(PathBuf::from(info.path)); }
    }
    for c in collect_blender_candidates() {
        let info = probe_blender_version(&c);
        if info.valid { return Some(PathBuf::from(info.path)); }
    }
    None
}

fn run_blender_single_job(
    blender_cli: &Path, inputs: &[PathBuf], merged_name: Option<&str>, out_dir: &str,
    format: &str, suffix: &str, mode: &str, target_bytes: u64, ratio: f64, structure: &str,
) -> Result<Value, String> {
    let worker = ensure_script("decimate_worker.py", WORKER_SCRIPT)?;
    let mf = std::env::temp_dir().join(format!("meshmate_mcp_mf_{}.json", std::process::id()));
    let manifest = json!({
        "items": [{
            "id": "mcp_0", "index": 0, "total": 1,
            "path": inputs[0].to_string_lossy(),
            "paths": inputs.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
            "merged_name": merged_name,
            "mode": mode, "target_bytes": target_bytes, "structure": structure,
        }],
        "format": format, "suffix": suffix, "mode": mode, "target_bytes": target_bytes,
        "ratio": ratio, "structure": structure, "min_part_faces": 200, "min_ratio": 0.005,
        "output_dir": out_dir,
    });
    fs::write(&mf, manifest.to_string()).map_err(|e| e.to_string())?;
    let out = hidden_cmd(blender_cli.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python"]).arg(&worker)
        .args(["--", "--manifest"]).arg(&mf)
        .stdout(Stdio::piped()).stderr(Stdio::piped())
        .output().map_err(|e| format!("启动 Blender 失败: {e}"))?;
    let _ = fs::remove_file(&mf);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut last_err = None;
    for line in stdout.lines() {
        if let Some(js) = line.strip_prefix(JSON_PREFIX) {
            if let Ok(v) = serde_json::from_str::<Value>(js) {
                match v.get("type").and_then(|t| t.as_str()) {
                    Some("result") => return Ok(v),
                    Some("error") => last_err = v.get("message").and_then(|m| m.as_str()).map(str::to_string),
                    _ => {}
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| format!("Blender 处理失败: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("未知错误"))))
}

fn exec_decimate_common(args: &Value, inputs: Vec<PathBuf>, merged_name: Option<String>) -> Result<Value, String> {
    if inputs.is_empty() { return Err("至少需要一个输入文件路径".into()); }
    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("stl").to_ascii_lowercase();
    let suffix = args.get("suffix").and_then(|v| v.as_str()).unwrap_or("_lite");
    let structure = if inputs.len() > 1 { "join" } else { args.get("structure").and_then(|v| v.as_str()).unwrap_or("join") };
    let out_dir_str = args.get("output_dir").and_then(|v| v.as_str()).unwrap_or("").trim();
    let (mode, target_bytes, ratio) = if let Some(r) = args.get("ratio").and_then(|v| v.as_f64()) {
        ("ratio", 50 * 1024 * 1024u64, r.clamp(0.01, 1.0))
    } else {
        let mb = args.get("target_mb").and_then(|v| v.as_f64()).unwrap_or(50.0).clamp(0.1, 10000.0);
        ("size", (mb * 1024.0 * 1024.0).round() as u64, 0.5)
    };
    let all_stl = inputs.iter().all(|p| p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("stl")).unwrap_or(false));
    if structure == "join" && (format == "stl" || format == "same") && all_stl {
        let odir = if !out_dir_str.is_empty() { PathBuf::from(out_dir_str) } else { inputs[0].parent().unwrap_or(Path::new(".")).to_path_buf() };
        let cancel = AtomicBool::new(false);
        if let Some(res) = run_fast_binary_stl_multi(&inputs, merged_name.as_deref(), &odir, suffix, mode, target_bytes, ratio, 0.005, &cancel) {
            let ok = res?;
            return Ok(json!({
                "engine": "rust_fast_qem", "output_path": ok.output_path,
                "input_bytes": ok.input_bytes, "output_bytes": ok.output_bytes,
                "orig_faces": ok.orig_faces, "final_faces": ok.final_faces,
                "actual_ratio": ok.actual_ratio, "saved_percent": ok.saved_percent, "note": ok.note,
            }));
        }
    }
    let blender = find_active_blender().ok_or("未检测到本机 Blender，无法处理非 Binary STL 格式")?;
    run_blender_single_job(&blender, &inputs, merged_name.as_deref(), out_dir_str, &format, suffix, mode, target_bytes, ratio, structure)
}

pub fn handle_mcp_request(req: &Value) -> Option<Value> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned();
    // Notifications have no id -> no response
    let id = id?;

    let ok_resp = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    let err_resp = |code: i64, msg: &str| Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } }));

    match method {
        "initialize" => ok_resp(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "meshmate", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => ok_resp(json!({})),
        "tools/list" => ok_resp(json!({
            "tools": [
                {
                    "name": "meshlite_inspect_mesh",
                    "description": "Inspect a 3D model's geometry (triangle count, bounding box X/Y/Z dimensions, file size) and optionally run MoldCheck Pro draft + BVH shadow undercut analysis.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Absolute path to 3D model (STL/OBJ/GLB/3MF/FBX/PLY/USD/ABC/BLEND)" },
                            "moldcheck_pull_dir": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "Optional pull axis vector e.g. [0,1,0] to run MoldCheck Pro analysis" },
                            "draft_angle_deg": { "type": "number", "default": 1.5 },
                            "shadow_undercut": { "type": "boolean", "default": true }
                        },
                        "required": ["path"]
                    }
                },
                {
                    "name": "meshlite_decimate",
                    "description": "Clean a 3D model to pure white mesh and decimate it to a target file size (MB) or collapse ratio.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "input_path": { "type": "string" },
                            "target_mb": { "type": "number", "default": 50.0 },
                            "ratio": { "type": "number", "description": "Optional collapse ratio (0.01..1.0); overrides target_mb when provided" },
                            "format": { "type": "string", "default": "stl" },
                            "structure": { "type": "string", "enum": ["join", "parts"], "default": "join" },
                            "suffix": { "type": "string", "default": "_lite" },
                            "output_dir": { "type": "string" }
                        },
                        "required": ["input_path"]
                    }
                },
                {
                    "name": "meshlite_merge_decimate",
                    "description": "Merge multiple 3D models (preserving world coordinates, pure Join) and decimate as a single pure white mesh.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "input_paths": { "type": "array", "items": { "type": "string" }, "minItems": 2 },
                            "merged_name": { "type": "string" },
                            "target_mb": { "type": "number", "default": 50.0 },
                            "ratio": { "type": "number" },
                            "format": { "type": "string", "default": "stl" },
                            "suffix": { "type": "string", "default": "_lite" },
                            "output_dir": { "type": "string" }
                        },
                        "required": ["input_paths"]
                    }
                },
                {
                    "name": "meshlite_preview",
                    "description": "Open one or more 3D models in Blender GUI (no console window) for visual inspection.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "paths": { "type": "array", "items": { "type": "string" }, "minItems": 1 }
                        },
                        "required": ["paths"]
                    }
                }
            ]
        })),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let res: Result<Value, String> = match name {
                "meshlite_inspect_mesh" => (|| {
                    let p = args.get("path").and_then(|v| v.as_str()).ok_or("缺少 path 参数")?;
                    let bl = find_active_blender();
                    let (mesh, load_ms) = load_mesh_from_file(Path::new(p), bl.as_deref())?;
                    let size_xyz = [
                        ((mesh.bbox_max[0] - mesh.bbox_min[0]) as f64 * 1000.0).round() / 1000.0,
                        ((mesh.bbox_max[1] - mesh.bbox_min[1]) as f64 * 1000.0).round() / 1000.0,
                        ((mesh.bbox_max[2] - mesh.bbox_min[2]) as f64 * 1000.0).round() / 1000.0,
                    ];
                    let mut out = json!({
                        "name": mesh.name, "format": mesh.format, "file_bytes": mesh.file_bytes,
                        "tri_count": mesh.tri_count(), "bbox_min": mesh.bbox_min, "bbox_max": mesh.bbox_max,
                        "size_xyz": size_xyz, "load_ms": (load_ms * 10.0).round() / 10.0,
                    });
                    if let Some(arr) = args.get("moldcheck_pull_dir").and_then(|v| v.as_array()) {
                        if arr.len() == 3 {
                            let pull = [arr[0].as_f64().unwrap_or(0.0) as f32, arr[1].as_f64().unwrap_or(1.0) as f32, arr[2].as_f64().unwrap_or(0.0) as f32];
                            let deg = args.get("draft_angle_deg").and_then(|v| v.as_f64()).unwrap_or(1.5) as f32;
                            let shadow = args.get("shadow_undercut").and_then(|v| v.as_bool()).unwrap_or(true);
                            let (stats, _) = mesh.analyze_moldcheck(pull, deg, shadow);
                            out["moldcheck"] = serde_json::to_value(stats).unwrap_or(json!(null));
                        }
                    }
                    Ok(out)
                })(),
                "meshlite_decimate" => (|| {
                    let p = args.get("input_path").and_then(|v| v.as_str()).ok_or("缺少 input_path 参数")?;
                    exec_decimate_common(&args, vec![PathBuf::from(p)], None)
                })(),
                "meshlite_merge_decimate" => (|| {
                    let list = args.get("input_paths").and_then(|v| v.as_array()).ok_or("缺少 input_paths 参数")?;
                    let inputs: Vec<PathBuf> = list.iter().filter_map(|v| v.as_str()).map(PathBuf::from).collect();
                    let mname = args.get("merged_name").and_then(|v| v.as_str()).map(str::to_string);
                    exec_decimate_common(&args, inputs, mname)
                })(),
                "meshlite_preview" => (|| {
                    let list = args.get("paths").and_then(|v| v.as_array()).ok_or("缺少 paths 参数")?;
                    let paths: Vec<String> = list.iter().filter_map(|v| v.as_str()).map(str::to_string).collect();
                    let bl = find_active_blender().ok_or("未检测到本机 Blender")?;
                    let cli = resolve_blender_cli_exe(&bl).ok_or("Blender 路径无效")?;
                    open_in_blender_internal(&cli, paths.first().map(String::as_str).unwrap_or(""), Some(paths.clone()))?;
                    Ok(json!({ "ok": true, "opened": paths }))
                })(),
                _ => Err(format!("未知工具: {name}")),
            };
            match res {
                Ok(v) => ok_resp(json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }], "isError": false })),
                Err(e) => ok_resp(json!({ "content": [{ "type": "text", "text": e }], "isError": true })),
            }
        }
        _ => err_resp(-32601, &format!("Method not found: {method}")),
    }
}

pub fn run_stdio() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in BufReader::new(stdin.lock()).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() { continue; }
        let resp = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => handle_mcp_request(&req),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("Parse error: {e}") } })),
        };
        if let Some(r) = resp {
            let _ = writeln!(out, "{}", r);
            let _ = out.flush();
        }
    }
}
