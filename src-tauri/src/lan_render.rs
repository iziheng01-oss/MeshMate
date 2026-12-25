use crate::{
    detect_blender_internal, ensure_script, execute_blend_render_job, hidden_cmd,
    resolve_blender_cli_exe, resolve_versioned_sheet_path, sanitize_filename, today_yymmdd, AppState,
    BlendRenderJobItem, BlendRenderRequest, BLEND_RENDER_SCRIPT,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

pub const LAN_MAGIC: &[u8; 4] = b"MLRN";
pub const UDP_PORT: u16 = 45821;
pub const TCP_PORT_BASE: u16 = 45822;
pub const MAX_HEADER_BYTES: usize = 1_048_576;
pub const MAX_PAYLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;

pub const MSG_HELLO: u8 = 1;
pub const MSG_PROBE_PATH: u8 = 2;
pub const MSG_PROBE_RESP: u8 = 3;
pub const MSG_SUBMIT_JOB: u8 = 4;
pub const MSG_PROGRESS: u8 = 5;
pub const MSG_FILE_BACK: u8 = 6;
pub const MSG_JOB_DONE: u8 = 7;
pub const MSG_ERROR: u8 = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanPeer {
    pub node_id: String, pub hostname: String, pub ip: String, pub tcp_port: u16,
    pub gpu_name: String, pub blender_version: String, pub has_pin: bool,
    pub busy: bool, pub manual: bool, pub last_seen_epoch: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LanNodeStatus {
    pub enabled: bool, pub node_id: String, pub hostname: String,
    pub local_ips: Vec<String>, pub tcp_port: u16, pub gpu_name: String, pub has_pin: bool,
}

pub struct LanState {
    pub node_id: String, pub hostname: String, pub gpu_name: String,
    pub enabled: Arc<AtomicBool>, pub pin: Arc<Mutex<String>>, pub tcp_port: Arc<Mutex<u16>>,
    pub peers: Arc<Mutex<HashMap<String, LanPeer>>>, pub started: Arc<AtomicBool>,
}

impl Default for LanState {
    fn default() -> Self {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let hostname = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "MeshMate-PC".into());
        Self {
            node_id: format!("ml-{:x}-{:x}", std::process::id(), (nanos & 0xffff_ffff) as u32),
            hostname, gpu_name: detect_gpu_short_name(),
            enabled: Arc::new(AtomicBool::new(false)), pin: Arc::new(Mutex::new(String::new())),
            tcp_port: Arc::new(Mutex::new(TCP_PORT_BASE)), peers: Arc::new(Mutex::new(HashMap::new())),
            started: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn now_epoch() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

fn detect_gpu_short_name() -> String {
    #[cfg(target_os = "windows")]
    if let Ok(o) = hidden_cmd("nvidia-smi").args(["--query-gpu=name", "--format=csv,noheader"]).output() {
        if o.status.success() {
            if let Some(l) = String::from_utf8_lossy(&o.stdout).lines().next() {
                let s = l.trim().replace("NVIDIA GeForce ", "");
                if !s.is_empty() { return s; }
            }
        }
    }
    "GPU/CPU".into()
}

/// True ONLY for real RFC-1918 LAN IPv4 addresses (strictly excludes Clash/Meta 198.18.*, Tailscale 100.64.*, APIPA 169.254.*, loopback).
pub fn is_real_lan_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    (a == 192 && b == 168) || a == 10 || (a == 172 && (16..=31).contains(&b))
}

/// Language-independent `ipconfig` parser returning all real private LAN `(ipv4, subnet_broadcast)` pairs.
pub fn parse_ipconfig_lan_ifaces(text: &str) -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut out = Vec::new();
    let mut pending_ip: Option<Ipv4Addr> = None;
    for line in text.lines() {
        let Some((_, rhs)) = line.split_once(':') else { continue };
        let token = rhs.trim().split('(').next().unwrap_or("").trim();
        let Ok(ip) = token.parse::<Ipv4Addr>() else { continue };
        let oct = ip.octets();
        if oct[0] == 255 {
            // Subnet mask line paired with previous IPv4!
            if let Some(host_ip) = pending_ip.take() {
                if is_real_lan_ipv4(host_ip) {
                    let h = u32::from(host_ip);
                    let m = u32::from(ip);
                    let bcast = Ipv4Addr::from((h & m) | !m);
                    if !out.iter().any(|(x, _)| *x == host_ip) { out.push((host_ip, bcast)); }
                }
            }
        } else if is_real_lan_ipv4(ip) {
            pending_ip = Some(ip);
        } else {
            pending_ip = None;
        }
    }
    // Note: intentionally do NOT flush unpaired trailing pending_ip (that would be a Default Gateway, not a host NIC!)
    out
}

pub fn get_local_lan_ifaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    #[cfg(target_os = "windows")]
    if let Ok(o) = hidden_cmd("ipconfig").output() {
        let txt = String::from_utf8_lossy(&o.stdout);
        let parsed = parse_ipconfig_lan_ifaces(&txt);
        if !parsed.is_empty() { return parsed; }
    }
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect("192.168.1.1:80").is_ok() || s.connect("10.0.0.1:80").is_ok() {
            if let Ok(SocketAddr::V4(v4)) = s.local_addr() {
                let ip = *v4.ip();
                if is_real_lan_ipv4(ip) {
                    let [a, b, c, _] = ip.octets();
                    return vec![(ip, Ipv4Addr::new(a, b, c, 255))];
                }
            }
        }
    }
    vec![]
}

pub fn get_local_lan_ips() -> Vec<String> {
    let v: Vec<String> = get_local_lan_ifaces().into_iter().map(|(ip, _)| ip.to_string()).collect();
    if v.is_empty() { vec!["127.0.0.1".into()] } else { v }
}

/// Ultra-fast ~0.35s parallel `/24` LAN scanner: probes all 254 IPs on TCP 45822 concurrently, bypassing UDP/VPN/router broadcast blocks!
pub fn scan_lan_subnet_peers(self_node_id: &str, port: u16) -> Vec<LanPeer> {
    let ifaces = get_local_lan_ifaces();
    if ifaces.is_empty() { return vec![]; }
    let self_ips: Vec<Ipv4Addr> = ifaces.iter().map(|(ip, _)| *ip).collect();
    let mut targets: Vec<Ipv4Addr> = Vec::new();
    for (ip, _) in ifaces.iter().take(2) {
        let [a, b, c, _] = ip.octets();
        for host in 1..=254u8 {
            let cand = Ipv4Addr::new(a, b, c, host);
            if !self_ips.contains(&cand) { targets.push(cand); }
        }
    }
    let found = Mutex::new(Vec::<LanPeer>::new());
    // 64 worker threads scan 254 IPs with 220ms connect timeout -> completes in ~0.4-0.9s total!
    let chunk_sz = (targets.len() + 63) / 64;
    std::thread::scope(|s| {
        for chunk in targets.chunks(chunk_sz.max(1)) {
            let found_r = &found;
            s.spawn(move || {
                for &ip in chunk {
                    let addr = SocketAddr::from((ip, port));
                    if let Ok(mut sock) = TcpStream::connect_timeout(&addr, Duration::from_millis(220)) {
                        let _ = sock.set_read_timeout(Some(Duration::from_millis(1200)));
                        let _ = sock.set_write_timeout(Some(Duration::from_millis(500)));
                        if write_frame(&mut sock, MSG_HELLO, &json!({}), None).is_ok() {
                            if let Ok((MSG_HELLO, hdr, _)) = read_frame_header(&mut sock) {
                                let nid = hdr.get("node_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                if !nid.is_empty() && nid != self_node_id {
                                    let peer = LanPeer {
                                        node_id: nid,
                                        hostname: hdr.get("hostname").and_then(|x| x.as_str()).unwrap_or(&ip.to_string()).into(),
                                        ip: ip.to_string(), tcp_port: port,
                                        gpu_name: hdr.get("gpu_name").and_then(|x| x.as_str()).unwrap_or("").into(),
                                        blender_version: hdr.get("blender_version").and_then(|x| x.as_str()).unwrap_or("").into(),
                                        has_pin: hdr.get("has_pin").and_then(|x| x.as_bool()).unwrap_or(false),
                                        busy: hdr.get("busy").and_then(|x| x.as_bool()).unwrap_or(false),
                                        manual: false, last_seen_epoch: now_epoch(),
                                    };
                                    if let Ok(mut g) = found_r.lock() { g.push(peer); }
                                }
                            }
                        }
                    }
                }
            });
        }
    });
    found.into_inner().unwrap_or_default()
}

/// Strictly validates a single path component under `parent` (prevents `..` path traversal).
pub fn safe_child_path(parent: &Path, raw_name: &str, fallback: &str) -> PathBuf {
    let mut clean = sanitize_filename(raw_name, fallback);
    while clean.contains("..") { clean = clean.replace("..", "_"); }
    parent.join(sanitize_filename(&clean, fallback))
}

/// Constant-time PIN check (empty server PIN allows passwordless LAN connect).
pub fn verify_pin(expected: &str, provided: &str) -> bool {
    let e = expected.trim().as_bytes();
    if e.is_empty() { return true; }
    let p = provided.trim().as_bytes();
    let mut diff = (e.len() ^ p.len()) as u8;
    for i in 0..e.len().max(p.len()) { diff |= e.get(i).copied().unwrap_or(0) ^ p.get(i).copied().unwrap_or(0); }
    diff == 0
}

/// Balanced disjoint partition of frame slots `[(slot_idx, frame)]` across `n_nodes` workers.
pub fn split_frame_slots(frames: &[i32], n_nodes: usize) -> Vec<Vec<(usize, i32)>> {
    let k = n_nodes.max(1).min(frames.len().max(1));
    let mut buckets: Vec<Vec<(usize, i32)>> = vec![Vec::new(); k];
    let (q, rem) = (frames.len() / k, frames.len() % k);
    let mut pos = 0usize;
    for (bi, bucket) in buckets.iter_mut().enumerate() {
        let take = q + usize::from(bi < rem);
        for _ in 0..take { bucket.push((pos, frames[pos])); pos += 1; }
    }
    buckets.into_iter().filter(|b| !b.is_empty()).collect()
}

/// Pack unpacked external textures into a temporary `.blend` copy (NEVER mutates source `.blend`).
pub fn maybe_pack_blend_temp_copy(cli: Option<&Path>, src: &Path, has_unpacked: bool) -> Result<(PathBuf, Option<PathBuf>), String> {
    if !has_unpacked { return Ok((src.to_path_buf(), None)); }
    let Some(bl) = cli else { return Ok((src.to_path_buf(), None)); };
    let script = ensure_script("blend_render_worker.py", BLEND_RENDER_SCRIPT)?;
    let tmp = std::env::temp_dir().join(format!("meshmate_packed_{}_{}.blend", std::process::id(), now_epoch()));
    let out = hidden_cmd(bl.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python"]).arg(&script)
        .args(["--", "--pack-copy"]).arg(src).arg(&tmp)
        .output().map_err(|e| format!("打包外部贴图失败: {e}"))?;
    if out.status.success() && tmp.is_file() { Ok((tmp.clone(), Some(tmp))) } else { Ok((src.to_path_buf(), None)) }
}

// ---- Wire Framing (Constant 256KB RAM even for multi-GB .blend files) ----

pub fn write_frame<W: Write>(w: &mut W, kind: u8, header: &Value, payload: Option<(&mut dyn Read, u64)>) -> Result<(), String> {
    let hb = serde_json::to_vec(header).map_err(|e| e.to_string())?;
    if hb.len() > MAX_HEADER_BYTES { return Err("协议头超过 1MB 上限".into()); }
    let plen = payload.as_ref().map(|(_, l)| *l).unwrap_or(0);
    if plen > MAX_PAYLOAD_BYTES { return Err("负载超过 4GB 上限".into()); }
    w.write_all(LAN_MAGIC).and_then(|_| w.write_all(&[kind]))
        .and_then(|_| w.write_all(&(hb.len() as u32).to_le_bytes()))
        .and_then(|_| w.write_all(&plen.to_le_bytes()))
        .and_then(|_| w.write_all(&hb)).map_err(|e| format!("发送协议头失败: {e}"))?;
    if let Some((reader, len)) = payload {
        let mut buf = vec![0u8; 256 * 1024];
        let mut rem = len;
        while rem > 0 {
            let ask = (rem as usize).min(buf.len());
            let n = reader.read(&mut buf[..ask]).map_err(|e| format!("读取负载失败: {e}"))?;
            if n == 0 { return Err("发送负载提前遇到 EOF".into()); }
            w.write_all(&buf[..n]).map_err(|e| format!("网络发送失败: {e}"))?;
            rem -= n as u64;
        }
    }
    w.flush().map_err(|e| format!("刷新网络缓冲失败: {e}"))
}

pub fn read_frame_header<R: Read>(r: &mut R) -> Result<(u8, Value, u64), String> {
    let mut pre = [0u8; 17];
    r.read_exact(&mut pre).map_err(|e| format!("读取消息头失败: {e}"))?;
    if &pre[0..4] != LAN_MAGIC { return Err("无效协议魔数 (非 MeshMate 节点)".into()); }
    let kind = pre[4];
    let hlen = u32::from_le_bytes(pre[5..9].try_into().unwrap()) as usize;
    let plen = u64::from_le_bytes(pre[9..17].try_into().unwrap());
    if hlen > MAX_HEADER_BYTES { return Err(format!("非法协议头长度: {hlen}")); }
    if plen > MAX_PAYLOAD_BYTES { return Err(format!("非法负载长度: {plen}")); }
    let mut hb = vec![0u8; hlen];
    r.read_exact(&mut hb).map_err(|e| format!("读取 JSON 头失败: {e}"))?;
    Ok((kind, serde_json::from_slice(&hb).map_err(|e| format!("协议 JSON 无效: {e}"))?, plen))
}

pub fn read_payload_to_file<R: Read>(r: &mut R, len: u64, dst: &Path) -> Result<(), String> {
    if let Some(p) = dst.parent() { fs::create_dir_all(p).map_err(|e| e.to_string())?; }
    let mut fw = BufWriter::with_capacity(256 * 1024, File::create(dst).map_err(|e| e.to_string())?);
    let copied = io::copy(&mut r.take(len), &mut fw).map_err(|e| format!("接收文件流失败: {e}"))?;
    if copied != len { return Err(format!("文件接收不完整: {copied}/{len}")); }
    fw.flush().map_err(|e| e.to_string())
}

// ---- Worker Connection Handler & Background Services ----

#[allow(clippy::too_many_arguments)]
pub fn handle_worker_conn(
    mut stream: TcpStream, enabled: &AtomicBool, pin: &Mutex<String>,
    render_running: &Arc<AtomicBool>, render_cancel: &Arc<AtomicBool>,
    render_child: &Arc<Mutex<Option<std::process::Child>>>,
    node_id: &str, hostname: &str, gpu_name: &str, app: Option<&AppHandle>,
) -> Result<(), String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let expected_pin = pin.lock().map(|g| g.clone()).unwrap_or_default();

    loop {
        let Ok((kind, hdr, plen)) = read_frame_header(&mut stream) else { return Ok(()); };
        if !enabled.load(Ordering::SeqCst) {
            let _ = write_frame(&mut stream, MSG_ERROR, &json!({ "message": "对方未开启“局域网渲染节点”开关" }), None);
            return Ok(());
        }
        let prov_pin = hdr.get("pin").and_then(|x| x.as_str()).unwrap_or("");
        if kind != MSG_HELLO && !verify_pin(&expected_pin, prov_pin) {
            let _ = write_frame(&mut stream, MSG_ERROR, &json!({ "message": "局域网节点 PIN 校验失败" }), None);
            return Ok(());
        }
        match kind {
            MSG_HELLO => {
                let bl = detect_blender_internal(None);
                write_frame(&mut stream, MSG_HELLO, &json!({
                    "node_id": node_id, "hostname": hostname, "gpu_name": gpu_name,
                    "blender_version": if bl.valid { bl.version } else { "".into() },
                    "has_pin": !expected_pin.trim().is_empty(), "busy": render_running.load(Ordering::SeqCst),
                }), None)?;
            }
            MSG_PROBE_PATH => {
                let unc = hdr.get("unc_path").and_then(|x| x.as_str()).unwrap_or("");
                let want_sz = hdr.get("size_bytes").and_then(|x| x.as_u64()).unwrap_or(0);
                let ok = (unc.starts_with("\\\\") || unc.starts_with("//"))
                    && fs::metadata(unc).map(|m| m.is_file() && m.len() == want_sz).unwrap_or(false);
                write_frame(&mut stream, MSG_PROBE_RESP, &json!({ "accessible": ok }), None)?;
            }
            MSG_SUBMIT_JOB => {
                let stage_dir = std::env::temp_dir().join(format!("meshmate_lan_{}_{}", std::process::id(), now_epoch()));
                fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;
                let use_unc = hdr.get("use_unc").and_then(|x| x.as_bool()).unwrap_or(false);
                let blend_name = hdr.get("blend_name").and_then(|x| x.as_str()).unwrap_or("scene.blend").to_string();
                let sender_host = hdr.get("sender_host").and_then(|x| x.as_str()).unwrap_or("局域网主机").to_string();
                let blend_path = if use_unc {
                    PathBuf::from(hdr.get("unc_path").and_then(|x| x.as_str()).unwrap_or(""))
                } else {
                    let dst = safe_child_path(&stage_dir, &blend_name, "scene.blend");
                    read_payload_to_file(&mut stream, plen, &dst)?;
                    dst
                };
                if render_running.swap(true, Ordering::SeqCst) {
                    let _ = fs::remove_dir_all(&stage_dir);
                    write_frame(&mut stream, MSG_ERROR, &json!({ "message": "目标节点正忙，请稍候" }), None)?;
                    return Ok(());
                }
                render_cancel.store(false, Ordering::SeqCst);
                let bl_info = detect_blender_internal(None);
                let Some(cli) = resolve_blender_cli_exe(Path::new(&bl_info.path)) else {
                    render_running.store(false, Ordering::SeqCst);
                    let _ = fs::remove_dir_all(&stage_dir);
                    write_frame(&mut stream, MSG_ERROR, &json!({ "message": "目标节点未检测到可用 Blender" }), None)?;
                    return Ok(());
                };
                let out_dir = stage_dir.join("out");
                let _ = fs::create_dir_all(&out_dir);
                let cameras: Vec<String> = hdr.get("cameras").and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default();
                let slots: Vec<(usize, i32)> = hdr.get("frame_slots").and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|e| {
                        let arr = e.as_array()?;
                        Some((arr.first()?.as_u64()? as usize, arr.get(1)?.as_i64()? as i32))
                    }).collect()).unwrap_or_default();
                let frames: Vec<i32> = if !slots.is_empty() { slots.iter().map(|s| s.1).collect() } else { (1..=10).collect() };
                let skip_stitch = hdr.get("skip_stitch").and_then(|v| v.as_bool()).unwrap_or(false);
                let total_steps = (cameras.len().max(1) * frames.len().max(1)) as f64;
                let job = BlendRenderJobItem {
                    id: "lan".into(), path: blend_path.to_string_lossy().into(), cameras: cameras.clone(), frames,
                    stem_override: hdr.get("stem").and_then(|v| v.as_str()).map(str::to_string),
                    has_unpacked_external: false,
                };
                let req = BlendRenderRequest {
                    blender_path: cli.to_string_lossy().into(), items: vec![job.clone()],
                    layout_mode: hdr.get("layout_mode").and_then(|v| v.as_str()).unwrap_or("industrial").into(),
                    res_mode: hdr.get("res_mode").and_then(|v| v.as_str()).unwrap_or("smart_fit").into(),
                    same_dir: false, custom_output_dir: out_dir.to_string_lossy().into(),
                    safe_desktop: hdr.get("safe_desktop").and_then(|v| v.as_bool()).unwrap_or(true),
                    turbo_cycles: hdr.get("turbo_cycles").and_then(|v| v.as_bool()).unwrap_or(true),
                    persistent_data: hdr.get("persistent_data").and_then(|v| v.as_bool()),
                    draw_grid: hdr.get("draw_grid").and_then(|v| v.as_bool()).unwrap_or(false),
                    transparent_override: hdr.get("transparent_override").and_then(|v| v.as_str()).unwrap_or("keep").into(),
                    samples_override: hdr.get("samples_override").and_then(|v| v.as_u64()).map(|x| x as u32),
                    render_mode: hdr.get("render_mode").and_then(|v| v.as_str()).unwrap_or("scene").into(),
                    matcap_path: hdr.get("matcap_path").and_then(|v| v.as_str()).map(str::to_string),
                    matcap_name: hdr.get("matcap_name").and_then(|v| v.as_str()).map(str::to_string),
                    target_nodes: vec![], target_pin: None,
                };

                // Immediately notify receiver UI banner that a remote render job has arrived!
                if let Some(a) = app {
                    let _ = a.emit("blend-render-event", json!({
                        "kind": "lan-worker-progress",
                        "payload": { "active": true, "sender_host": sender_host, "blend_name": blend_name, "percent": 2.0, "message": "已接收任务，正在启动 Blender..." }
                    }));
                }

                let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
                let s_arc = Arc::new(Mutex::new(stream));
                let s_cb = s_arc.clone();
                let mut done_cnt = 0usize;
                let mut cur_cam = String::new();
                let res = execute_blend_render_job(
                    &cli, &job, &req, &out_dir, if slots.is_empty() { None } else { Some(&slots) }, skip_stitch,
                    render_cancel, render_child,
                    |k, p| {
                        if k == "cam-start" { cur_cam = p.get("camera").and_then(|v| v.as_str()).unwrap_or("").into(); }
                        if k == "frame-done" { done_cnt += 1; }
                        if let Some(a) = app {
                            let pct = if k == "cam-stitching" { 96.0 } else { ((done_cnt as f64 / total_steps) * 94.0).clamp(3.0, 95.0) };
                            let msg = match k {
                                "cam-start" => format!("相机 {cur_cam} 准备渲染..."),
                                "frame-start" => format!("相机 {cur_cam} · 帧 F{} 渲染中...", p.get("frame").and_then(|v| v.as_i64()).unwrap_or(0)),
                                "frame-done" => {
                                    let eta = p.get("eta_sec").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                    format!("相机 {cur_cam} · 已完成 {done_cnt}/{} 帧{}", total_steps as usize, if eta > 0.5 { format!(" · 预计剩 {eta:.0}s") } else { "".into() })
                                }
                                "live-status" => format!("{}{}", if cur_cam.is_empty() { "".into() } else { format!("{cur_cam} · ") }, p.get("message").and_then(|v| v.as_str()).unwrap_or("")),
                                "cam-stitching" => format!("相机 {cur_cam} 正在拼合 9177×5162 十视图..."),
                                _ => String::new(),
                            };
                            if !msg.is_empty() {
                                let _ = a.emit("blend-render-event", json!({
                                    "kind": "lan-worker-progress",
                                    "payload": { "active": true, "sender_host": sender_host, "blend_name": blend_name, "percent": pct, "message": msg }
                                }));
                            }
                        }
                        if let Ok(mut s) = s_cb.lock() { let _ = write_frame(&mut *s, MSG_PROGRESS, &json!({ "kind": k, "payload": p }), None); }
                    },
                );

                let multi_cam = cameras.len() > 1;
                if let Ok(mut s) = s_arc.lock() {
                    match res {
                        Ok(outputs) => {
                            let mut sent_sheets = 0usize;
                            for o in &outputs {
                                let cam = o.get("camera").and_then(|v| v.as_str()).unwrap_or("cam");
                                let tiles_d = PathBuf::from(o.get("tiles_dir").and_then(|v| v.as_str()).unwrap_or(""));
                                let sheet_p = PathBuf::from(o.get("sheet_path").and_then(|v| v.as_str()).unwrap_or(""));
                                let stitch_ms = o.get("stitch_ms").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                let is_trans = o.get("transparent").and_then(|v| v.as_bool()).unwrap_or(false);
                                let safe_cam = sanitize_filename(cam, "cam");
                                if tiles_d.is_dir() {
                                    if let Ok(rd) = fs::read_dir(&tiles_d) {
                                        for e in rd.flatten() {
                                            let p = e.path();
                                            if p.is_file() {
                                                let fnm = p.file_name().and_then(|x| x.to_str()).unwrap_or("0001.png");
                                                if let Ok(mut f) = File::open(&p) {
                                                    let flen = f.metadata().map(|m| m.len()).unwrap_or(0);
                                                    let _ = write_frame(&mut *s, MSG_FILE_BACK, &json!({
                                                        "rel_kind": "tile", "camera": cam, "cam_sub": if multi_cam { safe_cam.as_str() } else { "" },
                                                        "file_name": fnm, "transparent": is_trans,
                                                    }), Some((&mut f, flen)));
                                                }
                                            }
                                        }
                                    }
                                }
                                let tiles_only = o.get("tiles_only").and_then(|v| v.as_bool()).unwrap_or(false);
                                let fcnt = o.get("frame_count").and_then(|v| v.as_u64()).unwrap_or(0);
                                if !skip_stitch && tiles_only {
                                    let _ = write_frame(&mut *s, MSG_FILE_BACK, &json!({
                                        "rel_kind": "tiles_only", "camera": cam, "multi_cam": multi_cam,
                                        "cam_sub": if multi_cam { safe_cam.as_str() } else { "" },
                                        "frame_count": fcnt,
                                    }), None);
                                } else if !skip_stitch && sheet_p.is_file() {
                                    if let Ok(mut f) = File::open(&sheet_p) {
                                        let flen = f.metadata().map(|m| m.len()).unwrap_or(0);
                                        let _ = write_frame(&mut *s, MSG_FILE_BACK, &json!({
                                            "rel_kind": "sheet", "camera": cam, "multi_cam": multi_cam,
                                            "cam_sub": if multi_cam { safe_cam.as_str() } else { "" },
                                            "stitch_ms": stitch_ms,
                                        }), Some((&mut f, flen)));
                                        sent_sheets += 1;
                                    }
                                }
                            }
                            let _ = write_frame(&mut *s, MSG_JOB_DONE, &json!({ "ok": true, "total_sheets": sent_sheets }), None);
                        }
                        Err(e) => { let _ = write_frame(&mut *s, MSG_ERROR, &json!({ "message": e }), None); }
                    }
                }
                if let Some(a) = app {
                    let _ = a.emit("blend-render-event", json!({
                        "kind": "lan-worker-progress",
                        "payload": { "active": false, "sender_host": sender_host, "blend_name": blend_name, "percent": 100.0, "message": "代渲已完成并回传成品" }
                    }));
                }
                render_running.store(false, Ordering::SeqCst);
                let _ = fs::remove_dir_all(&stage_dir);
                return Ok(());
            }
            _ => { let _ = write_frame(&mut stream, MSG_ERROR, &json!({ "message": "未知协议指令" }), None); return Ok(()); }
        }
    }
}

pub fn start_lan_services(app: Option<AppHandle>, state: &AppState, preferred_port: Option<u16>) -> u16 {
    if state.lan.started.swap(true, Ordering::SeqCst) {
        return state.lan.tcp_port.lock().map(|g| *g).unwrap_or(TCP_PORT_BASE);
    }
    let start_p = preferred_port.unwrap_or(TCP_PORT_BASE);
    let mut listener_opt = None;
    let mut bound_port = start_p;
    for port in start_p..=start_p + 10 {
        if let Ok(l) = TcpListener::bind(("0.0.0.0", port)) { bound_port = port; listener_opt = Some(l); break; }
    }
    if let Ok(mut g) = state.lan.tcp_port.lock() { *g = bound_port; }

    let (en, pn, peers, rr, rc, rch, nid, host, gpu) = (
        state.lan.enabled.clone(), state.lan.pin.clone(), state.lan.peers.clone(),
        state.render_running.clone(), state.render_cancel.clone(), state.render_child.clone(),
        state.lan.node_id.clone(), state.lan.hostname.clone(), state.lan.gpu_name.clone(),
    );

    if let Some(listener) = listener_opt {
        let (en, pn, rr, rc, rch, nid, host, gpu, app_c) = (en.clone(), pn.clone(), rr.clone(), rc.clone(), rch.clone(), nid.clone(), host.clone(), gpu.clone(), app.clone());
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let (en, pn, rr, rc, rch, nid, host, gpu, app_c) = (en.clone(), pn.clone(), rr.clone(), rc.clone(), rch.clone(), nid.clone(), host.clone(), gpu.clone(), app_c.clone());
                std::thread::spawn(move || { let _ = handle_worker_conn(conn, &en, &pn, &rr, &rc, &rch, &nid, &host, &gpu, app_c.as_ref()); });
            }
        });
    }

    std::thread::spawn(move || {
        let recv_sock = UdpSocket::bind(("0.0.0.0", UDP_PORT)).ok();
        if let Some(ref s) = recv_sock { let _ = s.set_read_timeout(Some(Duration::from_millis(800))); }
        let send_sock = UdpSocket::bind("0.0.0.0:0").ok();
        if let Some(ref s) = send_sock { let _ = s.set_broadcast(true); }
        let mut last_b = std::time::Instant::now() - Duration::from_secs(10);
        let mut buf = [0u8; 2048];
        loop {
            if en.load(Ordering::SeqCst) && last_b.elapsed() >= Duration::from_secs(2) {
                last_b = std::time::Instant::now();
                let bl = detect_blender_internal(None);
                let has_pin = pn.lock().map(|g| !g.trim().is_empty()).unwrap_or(false);
                let pkt = json!({
                    "magic": "MLRN_BEACON", "node_id": nid, "hostname": host, "tcp_port": bound_port,
                    "gpu_name": gpu, "blender_version": if bl.valid { bl.version } else { "".into() },
                    "has_pin": has_pin, "busy": rr.load(Ordering::SeqCst),
                });
                if let (Some(ref s), Ok(bytes)) = (&send_sock, serde_json::to_vec(&pkt)) {
                    // Broadcast to EVERY real physical LAN subnet (bypasses Clash/Meta 198.18.0.1 TUN hijack!)
                    for (_, bcast) in get_local_lan_ifaces() {
                        let _ = s.send_to(&bytes, (bcast, UDP_PORT));
                    }
                    let _ = s.send_to(&bytes, ("255.255.255.255", UDP_PORT));
                }
            }
            if let Some(ref rs) = recv_sock {
                if let Ok((n, from)) = rs.recv_from(&mut buf) {
                    if let Ok(v) = serde_json::from_slice::<Value>(&buf[..n]) {
                        if v.get("magic").and_then(|x| x.as_str()) == Some("MLRN_BEACON") {
                            let pid = v.get("node_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            if !pid.is_empty() && pid != nid {
                                let peer = LanPeer {
                                    node_id: pid.clone(),
                                    hostname: v.get("hostname").and_then(|x| x.as_str()).unwrap_or("Peer").into(),
                                    ip: from.ip().to_string(),
                                    tcp_port: v.get("tcp_port").and_then(|x| x.as_u64()).unwrap_or(TCP_PORT_BASE as u64) as u16,
                                    gpu_name: v.get("gpu_name").and_then(|x| x.as_str()).unwrap_or("").into(),
                                    blender_version: v.get("blender_version").and_then(|x| x.as_str()).unwrap_or("").into(),
                                    has_pin: v.get("has_pin").and_then(|x| x.as_bool()).unwrap_or(false),
                                    busy: v.get("busy").and_then(|x| x.as_bool()).unwrap_or(false),
                                    manual: false, last_seen_epoch: now_epoch(),
                                };
                                if let Ok(mut g) = peers.lock() { g.insert(pid, peer); }
                            }
                        }
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(800));
            }
            let cut = now_epoch().saturating_sub(15);
            if let Ok(mut g) = peers.lock() { g.retain(|_, p| p.manual || p.last_seen_epoch >= cut); }
        }
    });
    bound_port
}

pub fn run_headless_node(args: &[String]) {
    let pin = args.windows(2).find(|w| w[0] == "--pin").map(|w| w[1].clone()).unwrap_or_default();
    let port = args.windows(2).find(|w| w[0] == "--port").and_then(|w| w[1].parse::<u16>().ok());
    let st = AppState::default();
    st.lan.enabled.store(true, Ordering::SeqCst);
    if let Ok(mut g) = st.lan.pin.lock() { *g = pin.clone(); }
    let bound = start_lan_services(None, &st, port);
    eprintln!(
        "[MeshMate Render Node] Ready on {}:{} | Host={} | GPU={} | PIN={}",
        get_local_lan_ips().first().map(String::as_str).unwrap_or("0.0.0.0"),
        bound, st.lan.hostname, st.lan.gpu_name, if pin.is_empty() { "OFF" } else { "ON" }
    );
    loop { std::thread::sleep(Duration::from_secs(3600)); }
}

pub fn probe_manual_peer(ip: &str, port: u16) -> Result<LanPeer, String> {
    let addr: SocketAddr = format!("{}:{port}", ip.trim()).parse().map_err(|_| "IP 或端口格式无效")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| format!("无法连接 {addr}: {e}"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    write_frame(&mut s, MSG_HELLO, &json!({}), None)?;
    let (kind, hdr, _) = read_frame_header(&mut s)?;
    if kind == MSG_ERROR { return Err(hdr.get("message").and_then(|x| x.as_str()).unwrap_or("连接被拒").into()); }
    Ok(LanPeer {
        node_id: hdr.get("node_id").and_then(|x| x.as_str()).unwrap_or(ip).into(),
        hostname: hdr.get("hostname").and_then(|x| x.as_str()).unwrap_or(ip).into(),
        ip: ip.trim().into(), tcp_port: port,
        gpu_name: hdr.get("gpu_name").and_then(|x| x.as_str()).unwrap_or("").into(),
        blender_version: hdr.get("blender_version").and_then(|x| x.as_str()).unwrap_or("").into(),
        has_pin: hdr.get("has_pin").and_then(|x| x.as_bool()).unwrap_or(false),
        busy: hdr.get("busy").and_then(|x| x.as_bool()).unwrap_or(false),
        manual: true, last_seen_epoch: now_epoch(),
    })
}

/// Dispatch a `.blend` render job (or frame-split slice) to a LAN peer.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_job_to_lan(
    peer: &LanPeer, pin: &str, sender_host: &str, job: &BlendRenderJobItem, req: &BlendRenderRequest,
    out_dir: &Path, frame_slots: &[(usize, i32)], skip_stitch: bool, local_cli: Option<&Path>,
    cancel: &AtomicBool, mut on_event: impl FnMut(&str, Value),
) -> Result<(Vec<Value>, bool), String> {
    let addr: SocketAddr = format!("{}:{}", peer.ip, peer.tcp_port).parse().map_err(|_| "节点地址无效")?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("无法连接 {} ({addr}): {e}", peer.hostname))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(600)));

    let blend_p = PathBuf::from(job.path.trim());
    let fsize = fs::metadata(&blend_p).map_err(|e| format!("无法读取源文件: {e}"))?.len();
    let blend_name = blend_p.file_name().and_then(|x| x.to_str()).unwrap_or("scene.blend");
    let stem = job.stem_override.clone().unwrap_or_else(|| blend_p.file_stem().and_then(|x| x.to_str()).unwrap_or("render").into());

    let mut use_unc = false;
    if job.path.starts_with("\\\\") || job.path.starts_with("//") {
        write_frame(&mut stream, MSG_PROBE_PATH, &json!({ "pin": pin, "unc_path": job.path, "size_bytes": fsize }), None)?;
        let (rk, rh, _) = read_frame_header(&mut stream)?;
        if rk == MSG_ERROR { return Err(rh.get("message").and_then(|v| v.as_str()).unwrap_or("远端校验失败").into()); }
        use_unc = rk == MSG_PROBE_RESP && rh.get("accessible").and_then(|v| v.as_bool()).unwrap_or(false);
    }

    let (send_path, temp_packed) = if use_unc {
        (blend_p.clone(), None)
    } else {
        if job.has_unpacked_external {
            on_event("live-status", json!({ "message": format!("检测到外链贴图，临时打包副本发往 {}...", peer.hostname) }));
        }
        maybe_pack_blend_temp_copy(local_cli, &blend_p, job.has_unpacked_external)?
    };
    let send_size = fs::metadata(&send_path).map_err(|e| e.to_string())?.len();
    let slots_json: Vec<[i64; 2]> = frame_slots.iter().map(|&(si, fr)| [si as i64, fr as i64]).collect();

    let submit_hdr = json!({
        "pin": pin, "sender_host": sender_host, "use_unc": use_unc, "unc_path": if use_unc { job.path.as_str() } else { "" },
        "blend_name": blend_name, "stem": stem, "cameras": job.cameras, "frame_slots": slots_json,
        "skip_stitch": skip_stitch, "layout_mode": req.layout_mode, "res_mode": req.res_mode,
        "safe_desktop": req.safe_desktop, "turbo_cycles": req.turbo_cycles,
        "persistent_data": req.persistent_data, "draw_grid": req.draw_grid,
        "transparent_override": req.transparent_override, "samples_override": req.samples_override,
        "render_mode": req.render_mode, "matcap_path": req.matcap_path, "matcap_name": req.matcap_name,
    });

    if use_unc {
        on_event("live-status", json!({ "message": format!("⚡ 零拷贝直连 {}（共享盘秒传）", peer.hostname) }));
        write_frame(&mut stream, MSG_SUBMIT_JOB, &submit_hdr, None)?;
    } else {
        on_event("live-status", json!({ "message": format!("正在上传 ({:.1} MB) 到 {}...", send_size as f64 / 1048576.0, peer.hostname) }));
        let mut f = BufReader::with_capacity(256 * 1024, File::open(&send_path).map_err(|e| e.to_string())?);
        let r = write_frame(&mut stream, MSG_SUBMIT_JOB, &submit_hdr, Some((&mut f, send_size)));
        if let Some(tp) = temp_packed { let _ = fs::remove_file(tp); }
        r?;
    }

    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let yymmdd = today_yymmdd();
    let (mut outputs, mut any_trans) = (Vec::new(), false);
    loop {
        if cancel.load(Ordering::SeqCst) { return Err("已取消远程渲染".into()); }
        let (kind, hdr, plen) = read_frame_header(&mut stream)?;
        match kind {
            MSG_PROGRESS => {
                let k = hdr.get("kind").and_then(|v| v.as_str()).unwrap_or("live-status");
                let p = hdr.get("payload").cloned().unwrap_or(json!({}));
                if k != "cam-stitched" { on_event(k, p); }
            }
            MSG_FILE_BACK => {
                let rel = hdr.get("rel_kind").and_then(|v| v.as_str()).unwrap_or("tile");
                let cam_sub = hdr.get("cam_sub").and_then(|v| v.as_str()).unwrap_or("");
                if hdr.get("transparent").and_then(|v| v.as_bool()).unwrap_or(false) { any_trans = true; }
                let tmp_root = out_dir.join("tmp");
                let tdir = if cam_sub.is_empty() { tmp_root } else { safe_child_path(&tmp_root, cam_sub, "cam") };
                if rel == "tile" {
                    let fname = hdr.get("file_name").and_then(|v| v.as_str()).unwrap_or("0001.png");
                    let dst = safe_child_path(&tdir, fname, "0001.png");
                    read_payload_to_file(&mut stream, plen, &dst)?;
                } else if rel == "tiles_only" {
                    let cam = hdr.get("camera").and_then(|v| v.as_str()).unwrap_or("cam");
                    let rec = json!({
                        "camera": cam, "sheet_path": "", "tiles_dir": tdir.to_string_lossy(),
                        "bytes": 0, "stitch_ms": 0.0, "tiles_only": true,
                        "frame_count": hdr.get("frame_count").and_then(|v| v.as_u64()).unwrap_or(0),
                        "remote_host": peer.hostname,
                    });
                    outputs.push(rec.clone());
                    on_event("cam-stitched", rec);
                } else {
                    let cam = hdr.get("camera").and_then(|v| v.as_str()).unwrap_or("cam");
                    let multi = hdr.get("multi_cam").and_then(|v| v.as_bool()).unwrap_or(false);
                    let dst = resolve_versioned_sheet_path(out_dir, &stem, if multi { Some(cam) } else { None }, &yymmdd);
                    read_payload_to_file(&mut stream, plen, &dst)?;
                    let rec = json!({
                        "camera": cam, "sheet_path": dst.to_string_lossy(),
                        "tiles_dir": tdir.to_string_lossy(),
                        "bytes": plen, "stitch_ms": hdr.get("stitch_ms").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        "remote_host": peer.hostname,
                    });
                    outputs.push(rec.clone());
                    on_event("cam-stitched", rec);
                }
            }
            MSG_JOB_DONE => return Ok((outputs, any_trans)),
            MSG_ERROR => return Err(hdr.get("message").and_then(|v| v.as_str()).unwrap_or("远程渲染失败").into()),
            _ => {}
        }
    }
}
