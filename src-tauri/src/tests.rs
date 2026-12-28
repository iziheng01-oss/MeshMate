use crate::stl_fast::*;
use crate::*;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Deterministic xorshift64 PRNG for reproducible property-based testing.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self { Self(seed.max(1)) }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn usize(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next_u64() as usize % (hi - lo + 1))
    }
    fn f64(&mut self, lo: f64, hi: f64) -> f64 {
        let u = (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64);
        lo + u * (hi - lo)
    }
    fn ascii_str(&mut self, max_len: usize) -> String {
        const ALPHABET: &[u8] = b"abcXYZ0129 _-.<>:\"/\\|?*CONAUX";
        let len = self.usize(0, max_len);
        (0..len).map(|_| ALPHABET[self.usize(0, ALPHABET.len() - 1)] as char).collect()
    }
}

fn temp_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("meshlite_prop_{tag}_{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Build a closed UV-sphere or open terrain grid mesh for QEM property tests.
fn gen_grid_mesh(nx: usize, ny: usize, scale: f64, jitter: f64, rng: &mut Rng) -> Mesh {
    let mut verts = Vec::with_capacity((nx + 1) * (ny + 1));
    for j in 0..=ny {
        for i in 0..=nx {
            let u = i as f64 / nx as f64;
            let v = j as f64 / ny as f64;
            let z = ((u * 6.28).sin() * (v * 6.28).cos() + rng.f64(-jitter, jitter)) * scale * 0.2;
            verts.push([(u - 0.5) * scale, (v - 0.5) * scale, z]);
        }
    }
    let mut tris = Vec::with_capacity(nx * ny * 2);
    let stride = nx + 1;
    for j in 0..ny {
        for i in 0..nx {
            let a = (j * stride + i) as u32;
            let b = a + 1;
            let c = ((j + 1) * stride + i) as u32;
            let d = c + 1;
            tris.push([a, b, d]);
            tris.push([a, d, c]);
        }
    }
    Mesh { verts, tris }
}

fn gen_sphere_mesh(seg_u: usize, seg_v: usize, radius: f64) -> Mesh {
    let mut verts = Vec::new();
    for j in 0..=seg_v {
        let phi = std::f64::consts::PI * (j as f64 / seg_v as f64);
        for i in 0..seg_u {
            let theta = 2.0 * std::f64::consts::PI * (i as f64 / seg_u as f64);
            verts.push([radius * phi.sin() * theta.cos(), radius * phi.sin() * theta.sin(), radius * phi.cos()]);
        }
    }
    let mut tris = Vec::new();
    for j in 0..seg_v {
        for i in 0..seg_u {
            let ni = (i + 1) % seg_u;
            let a = (j * seg_u + i) as u32;
            let b = (j * seg_u + ni) as u32;
            let c = ((j + 1) * seg_u + i) as u32;
            let d = ((j + 1) * seg_u + ni) as u32;
            if j > 0 { tris.push([a, b, d]); }
            if j + 1 < seg_v { tris.push([a, d, c]); }
        }
    }
    Mesh { verts, tris }
}

fn encode_binary_stl_bytes(mesh: &Mesh) -> Vec<u8> {
    let mut out = vec![0u8; 84 + 50 * mesh.tris.len()];
    out[..16].copy_from_slice(b"MeshLiteTestMesh");
    out[80..84].copy_from_slice(&(mesh.tris.len() as u32).to_le_bytes());
    for (i, &[a, b, c]) in mesh.tris.iter().enumerate() {
        let base = 84 + i * 50 + 12;
        for (k, vid) in [a, b, c].into_iter().enumerate() {
            let p = mesh.verts[vid as usize];
            for axis in 0..3 {
                let off = base + k * 12 + axis * 4;
                out[off..off + 4].copy_from_slice(&(p[axis] as f32).to_le_bytes());
            }
        }
    }
    out
}

fn mesh_aabb(mesh: &Mesh) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in &mesh.verts {
        for k in 0..3 { lo[k] = lo[k].min(p[k]); hi[k] = hi[k].max(p[k]); }
    }
    (lo, hi)
}

#[test]
fn prop_sanitize_filename_windows_safe() {
    let mut rng = Rng::new(0xA11CE);
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM9", "LPT1", "LPT9", "con.stl", "Aux.txt", "  CON . "];
    for s in reserved {
        let out = sanitize_filename(s, "part");
        let stem = out.split('.').next().unwrap().to_ascii_uppercase();
        assert!(!["CON", "PRN", "AUX", "NUL", "COM1", "COM9", "LPT1", "LPT9"].contains(&stem.as_str()), "reserved leaked: {s} -> {out}");
    }
    for _ in 0..500 {
        let raw = rng.ascii_str(32);
        let out = sanitize_filename(&raw, "fallback");
        assert!(!out.is_empty());
        assert!(!out.ends_with(' ') && !out.ends_with('.'));
        assert!(!out.chars().any(|c| "<>:\"/\\|?*".contains(c) || c <= '\x1f'));
        let stem = out.split('.').next().unwrap().to_ascii_uppercase();
        assert!(!["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"].contains(&stem.as_str()));
    }
}

#[test]
fn prop_never_overwrite_input_path() {
    let dir = temp_test_dir("no_overwrite");
    let mut rng = Rng::new(0xBEEF);
    let suffixes = ["", "_lite", "{size}", "{ratio}", "_{size}_{ratio}", " ", "...", "CON", "a/b\\c"];
    for i in 0..200 {
        let inp = dir.join(format!("Model_{i}.stl"));
        fs::write(&inp, b"dummy").unwrap();
        let sfx = if i < suffixes.len() { suffixes[i].to_string() } else { rng.ascii_str(12) };
        let bytes = rng.next_u64() % (500 * 1024 * 1024);
        let ratio = rng.f64(0.005, 1.0);
        let out = resolve_output_path(&inp, &dir, "stl", &sfx, bytes, ratio);
        assert_ne!(
            canonical_clean_path(&out).to_string_lossy().to_lowercase(),
            canonical_clean_path(&inp).to_string_lossy().to_lowercase(),
            "output collided with input for suffix={sfx:?}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_blender_launcher_resolution_and_rejection() {
    let dir_both = temp_test_dir("bl_both");
    let cli = dir_both.join("blender.exe");
    let launcher = dir_both.join("blender-launcher.exe");
    fs::write(&cli, b"").unwrap();
    fs::write(&launcher, b"").unwrap();
    // Picking blender-launcher.exe MUST resolve to sibling blender.exe
    assert_eq!(resolve_blender_cli_exe(&launcher).as_deref(), Some(cli.as_path()));
    // Picking blender.exe MUST find sibling launcher for preview
    assert_eq!(resolve_blender_launcher_exe(&cli).as_deref(), Some(launcher.as_path()));

    // Counterexample 3a regression: launcher WITHOUT sibling blender.exe MUST return None!
    let dir_only_launcher = temp_test_dir("bl_only_launcher");
    let orphan_launcher = dir_only_launcher.join("blender-launcher.exe");
    fs::write(&orphan_launcher, b"").unwrap();
    assert!(resolve_blender_cli_exe(&orphan_launcher).is_none());

    // Counterexample 3b regression: non-Blender --version stdout MUST be rejected!
    assert_eq!(parse_blender_version_stdout("Blender 5.3.1\n\tbuild date: 2026"), Some("Blender 5.3.1".into()));
    assert_eq!(parse_blender_version_stdout("Blender 4.2.0 (hash abc)"), Some("Blender 4.2.0".into()));
    assert!(parse_blender_version_stdout("").is_none());
    assert!(parse_blender_version_stdout("v22.14.0").is_none());
    assert!(parse_blender_version_stdout("git version 2.45.0").is_none());
    assert!(parse_blender_version_stdout("Python 3.11.9").is_none());

    let _ = fs::remove_dir_all(&dir_both);
    let _ = fs::remove_dir_all(&dir_only_launcher);
}

#[test]
fn prop_settings_sanitization_bounds() {
    let mut rng = Rng::new(0xC0FFEE);
    // Default must be 50 MB / STL / _lite / join / white bg / KeyB toggle_ortho + v5.3 defaults
    let def = AppSettings::default();
    assert_eq!(def.target_value, 50.0);
    assert_eq!(def.target_unit, "MB");
    assert_eq!(def.format, "stl");
    assert_eq!(def.suffix, "_lite");
    assert_eq!(def.viewer_bg, "white");
    assert_eq!(def.language, "zh-CN");
    assert_eq!(def.ui_mode, "compact");
    assert!(def.point_cloud_fx);
    assert_eq!(def.point_cloud_style, "adaptive");
    assert_eq!(def.point_cloud_speed, "standard");
    assert!(def.point_cloud_orbit);
    assert!(def.camera_inertia);
    assert!(def.zoom_to_mouse);
    assert!(def.auto_fade_toolbar);
    assert!(!def.show_floor_grid);
    assert!(!def.random_part_color);
    assert_eq!(def.hotkeys.get("toggle_ortho").map(String::as_str), Some("KeyB"));
    assert_eq!(def.hotkeys.get("select_all").map(String::as_str), Some("KeyA"));
    assert_eq!(def.hotkeys.get("deselect_all").map(String::as_str), Some("Alt+KeyA"));
    assert_eq!(def.hotkeys.get("focus_selected").map(String::as_str), Some("KeyF"));
    assert_eq!(def.hotkeys.get("hide_selected").map(String::as_str), Some("KeyH"));
    assert_eq!(def.hotkeys.get("unhide_all").map(String::as_str), Some("Alt+KeyH"));
    assert_eq!(def.hotkeys.get("isolate_selected").map(String::as_str), Some("F5"));
    assert_eq!(def.hotkeys.get("command_palette").map(String::as_str), Some("Ctrl+KeyK"));
    assert_eq!(def.hotkeys.get("copy_screenshot").map(String::as_str), Some("Ctrl+Shift+KeyC"));
    assert_eq!(def.hotkeys.get("toggle_turntable").map(String::as_str), Some("KeyT"));

    let modes = ["size", "ratio", "bogus", ""];
    let units = ["MB", "KB", "TB", ""];
    let structs = ["join", "parts", "boolean"];
    let fmts = ["same", "stl", "obj", "glb", "fbx", "ply", "usd", "abc", "blend", "exe", "dae"];
    let bgs = ["white", "transparent", "black", "blue", "slate", "neon", ""];
    let langs = ["zh-CN", "en", "ja", ""];
    let ui_modes = ["compact", "advanced", "pro", ""];
    let pc_styles = ["adaptive", "night", "neon", ""];
    let pc_speeds = ["fast", "standard", "cinematic", "turbo", ""];
    for i in 0..500 {
        let mut hk = std::collections::HashMap::new();
        if i % 3 == 0 { hk.insert("toggle_ortho".into(), "Numpad5".into()); }
        if i % 5 == 0 { hk.insert("bogus_key".into(), "KeyX".into()); }
        let dirty = AppSettings {
            blender_path: rng.ascii_str(20),
            mode: modes[rng.usize(0, modes.len() - 1)].into(),
            target_value: if i % 10 == 0 { f64::NAN } else if i % 11 == 0 { f64::INFINITY } else { rng.f64(-1000.0, 50000.0) },
            target_unit: units[rng.usize(0, units.len() - 1)].into(),
            ratio: if i % 13 == 0 { f64::NAN } else { rng.f64(-5.0, 5.0) },
            structure: structs[rng.usize(0, structs.len() - 1)].into(),
            min_part_faces: (rng.next_u64() % 200000) as u32,
            min_ratio: if i % 17 == 0 { f64::NEG_INFINITY } else { rng.f64(-1.0, 2.0) },
            same_dir: i % 2 == 0,
            custom_output_dir: rng.ascii_str(10),
            format: fmts[rng.usize(0, fmts.len() - 1)].into(),
            suffix: rng.ascii_str(8),
            theme: if i % 3 == 0 { "dark".into() } else if i % 3 == 1 { "light".into() } else { "bogus".into() },
            auto_run: i % 2 == 0,
            viewer_bg: bgs[rng.usize(0, bgs.len() - 1)].into(),
            language: langs[rng.usize(0, langs.len() - 1)].into(),
            ui_mode: ui_modes[rng.usize(0, ui_modes.len() - 1)].into(),
            point_cloud_fx: i % 2 == 0,
            point_cloud_style: pc_styles[rng.usize(0, pc_styles.len() - 1)].into(),
            point_cloud_speed: pc_speeds[rng.usize(0, pc_speeds.len() - 1)].into(),
            point_cloud_orbit: i % 3 == 0,
            camera_inertia: i % 2 == 1,
            zoom_to_mouse: i % 4 != 0,
            auto_fade_toolbar: i % 5 != 0,
            show_floor_grid: i % 3 == 1,
            random_part_color: i % 7 == 0,
            shading_mode: ["auto", "smooth", "flat", "bogus"][i % 4].into(),
            auto_smooth_deg: if i % 9 == 0 { f64::NAN } else { rng.f64(-90.0, 360.0) },
            lan_worker_enabled: i % 2 == 0,
            lan_worker_pin: rng.ascii_str(6),
            github_repo: rng.ascii_str(12),
            hotkeys: hk,
        };
        let clean = dirty.sanitized();
        assert!(clean.theme == "light" || clean.theme == "dark");
        assert!(clean.mode == "size" || clean.mode == "ratio");
        assert!(clean.target_value.is_finite() && (0.1..=10000.0).contains(&clean.target_value));
        assert!(clean.target_unit == "MB" || clean.target_unit == "KB");
        assert!(clean.ratio.is_finite() && (0.01..=1.0).contains(&clean.ratio));
        assert!(clean.structure == "join" || clean.structure == "parts");
        assert!(clean.min_part_faces <= 50000);
        assert!(clean.min_ratio.is_finite() && (0.001..=0.2).contains(&clean.min_ratio));
        assert!(["same", "stl", "obj", "glb", "fbx", "ply", "usd", "abc", "blend"].contains(&clean.format.as_str()));
        assert!(["white", "transparent", "black", "blue", "slate"].contains(&clean.viewer_bg.as_str()));
        assert!(clean.language == "zh-CN" || clean.language == "en");
        assert!(clean.ui_mode == "compact" || clean.ui_mode == "advanced");
        assert!(clean.point_cloud_style == "adaptive" || clean.point_cloud_style == "night");
        assert!(["fast", "standard", "cinematic"].contains(&clean.point_cloud_speed.as_str()));
        for k in [
            "toggle_ortho", "measure_undo", "select_all", "deselect_all", "focus_selected",
            "hide_selected", "unhide_all", "isolate_selected", "command_palette",
            "copy_screenshot", "toggle_turntable",
        ] {
            assert!(clean.hotkeys.contains_key(k), "missing default hotkey {k}");
        }
        // Idempotence: sanitize(sanitize(x)) == sanitize(x)
        assert_eq!(clean.clone().sanitized(), clean);
    }
}

#[test]
fn prop_canonical_inspect_paths_dedup() {
    let dir = temp_test_dir("dedup");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let stl = sub.join("PartA.stl");
    let txt = sub.join("readme.txt");
    fs::write(&stl, b"abc").unwrap();
    fs::write(&txt, b"ignore").unwrap();

    // Counterexample 4a regression: mixed slashes, uppercase, relative `..`, and folder scan must deduplicate to 1
    let p1 = stl.to_string_lossy().to_string();
    let p2 = p1.replace('\\', "/").to_uppercase();
    let p3 = format!("{}\\sub\\..\\sub\\PartA.stl", dir.to_string_lossy());
    let p4 = dir.to_string_lossy().to_string();
    let entries = collect_model_entries(vec![p1, p2, p3, p4, txt.to_string_lossy().into()]);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].ext, "STL");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_batch_summary_no_overflow() {
    let mut rng = Rng::new(0x5A1E);
    for (a, b) in [(0, 0), (u64::MAX, 0), (0, u64::MAX), (u64::MAX, u64::MAX), (1000, 500), (500, 1000)] {
        let (saved, pct) = compute_batch_summary(a, b);
        assert_eq!(saved, a as i128 - b as i128);
        assert!(pct.is_finite());
    }
    for _ in 0..500 {
        let a = rng.next_u64();
        let b = rng.next_u64();
        let (saved, pct) = compute_batch_summary(a, b);
        assert_eq!(saved, a as i128 - b as i128);
        assert!(pct.is_finite());
    }
}

#[test]
fn prop_ascii_stl_and_corrupt_binary_rejected() {
    // 1. Standard ASCII STL
    let ascii = b"solid cube\n  facet normal 0 0 1\n    outer loop\n      vertex 0 0 0\n      vertex 1 0 0\n      vertex 0 1 0\n    endloop\n  endfacet\nendsolid cube\n";
    assert!(parse_binary_stl(ascii).is_none());

    // 2. Adversarial ASCII STL padded to exact 84 + 50*N bytes
    let mut adv = b"solid evil".to_vec();
    adv.resize(80, b' ');
    adv.extend_from_slice(&2u32.to_le_bytes()); // claims 2 tris -> expects 184 bytes
    adv.extend_from_slice(b"  facet normal 0 0 1 outer loop vertex 0 0 0 endloop endfacet");
    adv.resize(184, b' ');
    assert!(parse_binary_stl(&adv).is_none());

    // 3. Truncated & zero-triangle binary STL
    assert!(parse_binary_stl(&vec![0u8; 50]).is_none());
    assert!(parse_binary_stl(&vec![0u8; 84]).is_none());

    // 4. NaN coordinate binary STL
    let mut nan_stl = vec![0u8; 134];
    nan_stl[80..84].copy_from_slice(&1u32.to_le_bytes());
    nan_stl[96..100].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(parse_binary_stl(&nan_stl).is_none());
}

#[test]
fn prop_qem_decimate_all_invariants() {
    let dir = temp_test_dir("qem_props");
    let mut rng = Rng::new(0xD3C1A7E);
    let cancel = AtomicBool::new(false);

    for case in 0..40 {
        let mesh = if case % 2 == 0 {
            gen_sphere_mesh(rng.usize(8, 24), rng.usize(6, 18), rng.f64(1.0, 200.0))
        } else {
            gen_grid_mesh(rng.usize(4, 16), rng.usize(4, 16), rng.f64(1.0, 200.0), rng.f64(0.0, 0.3), &mut rng)
        };
        let in_bytes = encode_binary_stl_bytes(&mesh);
        let in_path = dir.join(format!("mesh_{case}.stl"));
        fs::write(&in_path, &in_bytes).unwrap();
        let (in_lo, in_hi) = mesh_aabb(&mesh);
        let diag = ((in_hi[0] - in_lo[0]).powi(2) + (in_hi[1] - in_lo[1]).powi(2) + (in_hi[2] - in_lo[2]).powi(2)).sqrt().max(1.0);

        let mode = if case % 4 == 0 { "ratio" } else { "size" };
        // Include already-under-target cases, tight targets, and extreme small targets
        let target_bytes = match case % 5 {
            0 => in_bytes.len() as u64 + 10_000, // already under target -> lossless passthrough
            1 => 80,                             // < 134 bytes -> min_ratio floor
            _ => rng.usize(250, in_bytes.len().max(260)) as u64,
        };
        let ratio = rng.f64(0.05, 1.0);
        let min_ratio = rng.f64(0.005, 0.1);

        let out = run_fast_binary_stl(&in_path, &dir, "_lite", mode, target_bytes, ratio, min_ratio, &cancel)
            .expect("valid binary STL must use fast path")
            .expect("fast path must succeed");

        // P6: Source file bit-for-bit untouched & output path distinct
        assert_eq!(fs::read(&in_path).unwrap(), in_bytes, "source file mutated!");
        assert_ne!(out.output_path, in_path);

        // P1: Exact Binary STL byte formula: output_bytes == 84 + 50 * final_faces
        let written = fs::read(&out.output_path).unwrap();
        assert_eq!(written.len() as u64, out.output_bytes);
        assert_eq!(out.output_bytes, 84 + 50 * out.final_faces as u64);

        // P3: Valid non-empty mesh, finite coords, zero degenerate tris, zero loose verts
        let parsed = parse_binary_stl(&written).expect("output must be valid binary STL");
        assert!(!parsed.tris.is_empty());
        assert_eq!(parsed.tris.len(), out.final_faces);
        let mut used_v = HashSet::new();
        for &[a, b, c] in &parsed.tris {
            assert!(a != b && b != c && c != a, "degenerate tri in output");
            used_v.insert(a); used_v.insert(b); used_v.insert(c);
        }
        assert_eq!(used_v.len(), parsed.verts.len(), "loose vertices in output");
        for p in &parsed.verts {
            assert!(p.iter().all(|x| x.is_finite()), "non-finite vertex in output");
        }

        // P4: Bounding-box stability (no vertex explodes outside local neighborhood)
        let (out_lo, out_hi) = mesh_aabb(&parsed);
        let pad = diag * 0.5 + 1e-3;
        for k in 0..3 {
            assert!(out_lo[k] >= in_lo[k] - pad && out_hi[k] <= in_hi[k] + pad, "AABB explosion on case {case}");
        }

        // P2 & P5: Target satisfaction or lossless passthrough
        if mode == "size" {
            let floor_tris = ((out.orig_faces as f64) * min_ratio.clamp(0.001, 0.5)).ceil().max(1.0) as usize;
            let max_tris = if target_bytes >= 134 { ((target_bytes - 84) / 50) as usize } else { 0 };
            if out.orig_faces <= max_tris {
                assert_eq!(out.final_faces, out.orig_faces, "already under target should not decimate");
            } else if max_tris >= floor_tris && max_tris >= 4 {
                assert!(out.output_bytes <= target_bytes, "case {case}: {} > {target_bytes}", out.output_bytes);
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bench_real_stl_fast_path_and_invariants() {
    let dir = temp_test_dir("real_bench");
    let cancel = AtomicBool::new(false);
    for (rel, target_bytes) in [
        (r"d:\AIProjects\plugin\moldcheck\卡卡西头发.stl", 50 * 1024 * 1024u64),
        (r"d:\AIProjects\plugin\moldcheck\卡卡西头发.stl", 2 * 1024 * 1024u64),
        (r"d:\AIProjects\plugin\moldcheck\粒粒小人国.stl", 7 * 1024 * 1024u64),
    ] {
        let p = Path::new(rel);
        if !p.is_file() { continue; }
        let t0 = Instant::now();
        let res = run_fast_binary_stl(p, &dir, "_v2bench", "size", target_bytes, 0.5, 0.005, &cancel)
            .expect("real STL should use fast path")
            .expect("fast path should succeed");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(res.output_bytes <= target_bytes, "{} > {}", res.output_bytes, target_bytes);
        assert_eq!(res.output_bytes, 84 + 50 * res.final_faces as u64);
        eprintln!(
            "[BENCH] {} (target={}MB) | {} -> {} tris | {} -> {} B | ratio={:.4} | {:.1} ms",
            p.file_name().unwrap().to_string_lossy(),
            target_bytes / (1024 * 1024),
            res.orig_faces, res.final_faces, res.input_bytes, res.output_bytes, res.actual_ratio, ms
        );
    }
    // Parallel 8-file batch benchmark
    let kakashi = Path::new(r"d:\AIProjects\plugin\moldcheck\卡卡西头发.stl");
    if kakashi.is_file() {
        let batch_dir = dir.join("batch8");
        fs::create_dir_all(&batch_dir).unwrap();
        let copies: Vec<PathBuf> = (0..8).map(|i| {
            let dst = batch_dir.join(format!("hair_{i}.stl"));
            fs::copy(kakashi, &dst).unwrap();
            dst
        }).collect();
        let t0 = Instant::now();
        std::thread::scope(|s| {
            for cp in &copies {
                let c_ref = &cancel;
                let bd = &batch_dir;
                s.spawn(move || {
                    let r = run_fast_binary_stl(cp, bd, "_lite", "size", 2 * 1024 * 1024, 0.5, 0.005, c_ref).unwrap().unwrap();
                    assert!(r.output_bytes <= 2 * 1024 * 1024);
                });
            }
        });
        eprintln!("[BENCH] 8x parallel batch 卡卡西头发.stl -> 2MB | total {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_merged_binary_stl_fast_path_and_no_overwrite() {
    let dir = temp_test_dir("merged_stl");
    let mut rng = Rng::new(0x4E86ED);
    let cancel = AtomicBool::new(false);

    let mut inputs = Vec::new();
    let mut orig_bytes_all = Vec::new();
    let mut expected_tris = 0usize;
    for k in 0..3 {
        let mut m = gen_sphere_mesh(10, 8, 10.0);
        for v in &mut m.verts { v[0] += (k as f64) * 50.0; }
        let bytes = encode_binary_stl_bytes(&m);
        let p = dir.join(format!("part_{k}.stl"));
        fs::write(&p, &bytes).unwrap();
        expected_tris += m.tris.len();
        orig_bytes_all.push(bytes);
        inputs.push(p);
    }

    // 1. Adversarial collision: merged_stem matches inputs[1] with empty suffix
    let target_bytes = (84 + 50 * (expected_tris / 2)) as u64;
    let out = run_fast_binary_stl_multi(
        &inputs, Some("part_1"), &dir, "", "size", target_bytes, 0.5, 0.005, &cancel,
    ).expect("all Binary STL must use fast path").expect("merged fast path must succeed");

    assert!(out.output_bytes <= target_bytes);
    assert_eq!(out.output_bytes, 84 + 50 * out.final_faces as u64);
    assert_eq!(out.orig_faces, expected_tris);
    for (p, raw) in inputs.iter().zip(orig_bytes_all.iter()) {
        assert_ne!(canonical_clean_path(&out.output_path), canonical_clean_path(p), "overwrote source in merged group!");
        assert_eq!(&fs::read(p).unwrap(), raw, "source mutated!");
    }

    // 2. Verify world coordinates preserved (x spans across [0-10 .. 100+10])
    let parsed = parse_binary_stl(&fs::read(&out.output_path).unwrap()).unwrap();
    let (lo, hi) = mesh_aabb(&parsed);
    assert!(lo[0] < 0.0 && hi[0] > 90.0, "merged AABB collapsed: lo={lo:?} hi={hi:?}");

    // 3. Mixed Binary + ASCII STL in a merged group MUST return None (fallback to Blender)
    let ascii_p = dir.join("ascii_part.stl");
    fs::write(&ascii_p, b"solid x\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid x\n").unwrap();
    let mixed = vec![inputs[0].clone(), ascii_p];
    assert!(run_fast_binary_stl_multi(&mixed, Some("mix"), &dir, "_lite", "size", 50_000, 0.5, 0.005, &cancel).is_none());

    // 4. Random merged_stem collision fuzzing against any input
    for _ in 0..100 {
        let pick = rng.usize(0, inputs.len() - 1);
        let stem = format!("part_{pick}");
        let cand = resolve_output_path_multi(&inputs, Some(&stem), &dir, "stl", "", 1024, 0.5);
        for p in &inputs {
            assert_ne!(canonical_clean_path(&cand).to_string_lossy().to_lowercase(), canonical_clean_path(p).to_string_lossy().to_lowercase());
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_per_item_custom_target_priority_over_global_ratio() {
    let req_ratio = BatchRequest {
        blender_path: String::new(), items: vec![], mode: "ratio".into(), target_bytes: 50 * 1024 * 1024,
        ratio: 0.4, structure: "parts".into(), min_part_faces: 200, min_ratio: 0.005,
        same_dir: true, custom_output_dir: String::new(), format: "stl".into(), suffix: "_lite".into(),
    };
    let single_default = BatchItemInput { id: "1".into(), path: "a.stl".into(), paths: vec![], merged_name: None, custom_target_bytes: None };
    let single_custom = BatchItemInput { id: "2".into(), path: "b.stl".into(), paths: vec![], merged_name: None, custom_target_bytes: Some(20 * 1024 * 1024) };
    let merged_custom = BatchItemInput { id: "3".into(), path: "a.stl".into(), paths: vec!["a.stl".into(), "b.stl".into()], merged_name: Some("ab".into()), custom_target_bytes: Some(15 * 1024 * 1024) };
    let merged_default = BatchItemInput { id: "4".into(), path: "a.stl".into(), paths: vec!["a.stl".into(), "b.stl".into()], merged_name: Some("ab2".into()), custom_target_bytes: None };

    assert_eq!(effective_item_params(&single_default, &req_ratio), ("ratio", 50 * 1024 * 1024, "parts"));
    assert_eq!(effective_item_params(&single_custom, &req_ratio), ("size", 20 * 1024 * 1024, "parts"));
    assert_eq!(effective_item_params(&merged_custom, &req_ratio), ("size", 15 * 1024 * 1024, "join"));
    assert_eq!(effective_item_params(&merged_default, &req_ratio), ("ratio", 50 * 1024 * 1024, "join"));
}

#[test]
fn prop_viewer_obj_parser_quads_and_negative_indices() {
    let obj = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1/1/1 2/2/2 3/3/3 4/4/4\nf -4 -3 -2\n";
    let pos = crate::viewer_engine::parse_obj_bytes(obj).expect("OBJ should parse");
    // 1 quad (2 tris) + 1 tri = 3 tris = 9 vertices
    assert_eq!(pos.len(), 9);
}

#[test]
fn prop_viewer_bvh_ray_picking_and_moldcheck_correctness() {
    use crate::viewer_engine::{load_mesh_from_file, ViewerMesh};

    // 1. Two stacked horizontal plates facing +Z: top at z=10, bottom at z=0.
    // Along pull=+Z, bottom plate is completely shadowed by top plate -> trapped_pct == 50%!
    let stacked: Vec<[f32; 3]> = vec![
        // Bottom plate (z=0, normal +Z)
        [0.0,0.0,0.0], [10.0,0.0,0.0], [10.0,10.0,0.0],
        [0.0,0.0,0.0], [10.0,10.0,0.0], [0.0,10.0,0.0],
        // Top plate (z=10, normal +Z)
        [0.0,0.0,10.0], [10.0,0.0,10.0], [10.0,10.0,10.0],
        [0.0,0.0,10.0], [10.0,10.0,10.0], [0.0,10.0,10.0],
    ];
    let vm = ViewerMesh::from_raw_positions(stacked, "TEST".into(), "stacked".into(), 0).unwrap();

    // Ray straight down from (5,5,20) must hit top plate at z=10
    let (_, pt, _) = vm.bvh.pick_ray(&vm.pos, [5.0, 5.0, 20.0], [0.0, 0.0, -1.0]).expect("should hit top plate");
    assert!((pt[2] - 10.0).abs() < 1e-4, "expected z=10, got {pt:?}");

    // MoldCheck without shadow: both plates face +Z -> 100% back_pct, 0% trapped
    let (s_no_shadow, _) = vm.analyze_moldcheck([0.0, 0.0, 1.0], 1.5, false);
    assert!((s_no_shadow.back_pct - 100.0).abs() < 0.1);
    assert_eq!(s_no_shadow.trapped_pct, 0.0);

    // MoldCheck WITH shadow: bottom plate blocked by top plate -> 50% back, 50% trapped!
    let (s_shadow, flags) = vm.analyze_moldcheck([0.0, 0.0, 1.0], 1.5, true);
    assert!((s_shadow.back_pct - 50.0).abs() < 0.1, "got {s_shadow:?}");
    assert!((s_shadow.trapped_pct - 50.0).abs() < 0.1, "got {s_shadow:?}");
    assert_eq!(flags[0], 3);
    assert_eq!(flags[2], 1);

    // Pull along +X -> plates are parallel to pull (+Z normal dot +X == 0) -> 100% zero_pct!
    let (s_zero, _) = vm.analyze_moldcheck([1.0, 0.0, 0.0], 1.5, true);
    assert!((s_zero.zero_pct - 100.0).abs() < 0.1);

    // Real-world benchmark on 粒粒小人国.stl (296k tris): load + BVH build + 100 ray picks + full shadow MoldCheck!
    let real = Path::new(r"d:\AIProjects\plugin\moldcheck\粒粒小人国.stl");
    if real.is_file() {
        let (mesh, load_ms) = load_mesh_from_file(real, None).unwrap();
        let ctr = [
            (mesh.bbox_min[0] + mesh.bbox_max[0]) * 0.5,
            (mesh.bbox_min[1] + mesh.bbox_max[1]) * 0.5,
            (mesh.bbox_min[2] + mesh.bbox_max[2]) * 0.5,
        ];
        let t_pick = Instant::now();
        let mut hits = 0;
        for i in 0..100 {
            let off = (i as f32 - 50.0) * 0.05;
            if mesh.bvh.pick_ray(&mesh.pos, [ctr[0] + off, ctr[1] - 500.0, ctr[2]], [0.0, 1.0, 0.0]).is_some() {
                hits += 1;
            }
        }
        let pick_us = (t_pick.elapsed().as_secs_f64() * 1e6) / 100.0;
        let (mc_stats, _) = mesh.analyze_moldcheck([0.0, 1.0, 0.0], 1.5, true);
        eprintln!(
            "[VIEWER BENCH] 粒粒小人国.stl ({} tris) | load+BVH={:.1}ms | pick={:.1}us (hits={}) | MoldCheck+Shadow={:.1}ms (F={}% B={}% Z={}% Trap={}%)",
            mesh.tri_count(), load_ms, pick_us, hits, mc_stats.elapsed_ms,
            mc_stats.front_pct, mc_stats.back_pct, mc_stats.zero_pct, mc_stats.trapped_pct
        );
        assert!(hits > 0);
    }
}

#[test]
fn test_mcp_jsonrpc_protocol_and_tools() {
    use crate::mcp_server::handle_mcp_request;
    use serde_json::json;

    let init = handle_mcp_request(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "meshmate");
    assert_eq!(init["result"]["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));

    // Notification (no id) returns None
    assert!(handle_mcp_request(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());

    let list = handle_mcp_request(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 4);

    let unknown = handle_mcp_request(&json!({"jsonrpc":"2.0","id":3,"method":"does/not/exist"})).unwrap();
    assert_eq!(unknown["error"]["code"], -32601);

    let real = Path::new(r"d:\AIProjects\plugin\moldcheck\卡卡西头发.stl");
    if real.is_file() {
        let call = handle_mcp_request(&json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params": {
                "name": "meshlite_inspect_mesh",
                "arguments": { "path": real.to_string_lossy(), "moldcheck_pull_dir": [0,1,0], "draft_angle_deg": 1.5, "shadow_undercut": true }
            }
        })).unwrap();
        assert_eq!(call["result"]["isError"], false);
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(parsed["tri_count"].as_u64().unwrap() > 80_000);
        assert!(parsed["moldcheck"]["trapped_pct"].is_number());
    }
}

#[test]
fn test_appdata_matcap_latest_version_and_z_matcap_gray_first() {
    use crate::viewer_engine::{find_user_appdata_matcap_dir, load_blender_matcaps};
    if let Some(dir) = find_user_appdata_matcap_dir() {
        let entries = load_blender_matcaps(None).expect("load_blender_matcaps must succeed");
        assert!(!entries.is_empty(), "expected user matcaps in {}", dir.display());
        assert_eq!(entries[0].source, "user");
        // Verify Z-MatCap Gray is prioritized #1 when present in user folder
        if dir.join("Z-MatCap Gray.png").is_file() {
            assert_eq!(entries[0].name, "Z-MatCap Gray");
            assert!(entries[0].data_url.starts_with("data:image/png;base64,"));
        }
        // Verify .psd files are never included
        assert!(!entries.iter().any(|e| e.png_path.to_ascii_lowercase().ends_with(".psd")));
        eprintln!("[MATCAP] dir={} | count={} | first={}", dir.display(), entries.len(), entries[0].name);
    }
}

#[test]
fn prop_multi_layer_pick_and_baked_export_stl_obj_glb() {
    use crate::viewer_engine::{
        export_baked_scene, parse_glb_bytes, parse_obj_bytes, pick_scene_layers,
        LayerTransformInput, ViewerMesh,
    };
    use std::collections::HashMap;

    // Unit square plate at z=0 in [0..10, 0..10, 0]
    let plate: Vec<[f32; 3]> = vec![
        [0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0],
        [0.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0],
    ];
    let vm = ViewerMesh::from_raw_positions(plate, "TEST".into(), "plate".into(), 0).unwrap();
    let mut assets = HashMap::new();
    assets.insert("a1".to_string(), vm);

    // Layer 0: translated to (+100, 0, +5), uniform scale 2x -> spans [100..120, 0..20, 5]
    // Layer 1 (zero-VRAM duplicate of a1!): translated to (+100, 0, +25), scale 2x -> spans [100..120, 0..20, 25]
    let layers = vec![
        LayerTransformInput {
            asset_id: "a1".into(),
            model_mat: [2.0,0.0,0.0,0.0, 0.0,2.0,0.0,0.0, 0.0,0.0,2.0,0.0, 100.0,0.0,5.0,1.0],
        },
        LayerTransformInput {
            asset_id: "a1".into(),
            model_mat: [2.0,0.0,0.0,0.0, 0.0,2.0,0.0,0.0, 0.0,0.0,2.0,0.0, 100.0,0.0,25.0,1.0],
        },
    ];

    // Ray from top (110, 10, 50) going -Z MUST hit Layer 1 first at z=25
    let (pt, li) = pick_scene_layers(&assets, &layers, [110.0, 10.0, 50.0], [0.0, 0.0, -1.0]).expect("should hit layer 1");
    assert_eq!(li, 1);
    assert!((pt[0] - 110.0).abs() < 1e-3 && (pt[1] - 10.0).abs() < 1e-3 && (pt[2] - 25.0).abs() < 1e-3);

    // Ray from bottom (110, 10, -10) going +Z MUST hit Layer 0 first at z=5
    let (pt0, li0) = pick_scene_layers(&assets, &layers, [110.0, 10.0, -10.0], [0.0, 0.0, 1.0]).expect("should hit layer 0");
    assert_eq!(li0, 0);
    assert!((pt0[2] - 5.0).abs() < 1e-3);

    // Baked export round-trip: STL / OBJ / GLB must all have 4 triangles and baked world Z in [5, 25]
    let dir = temp_test_dir("baked_export");
    for fmt in ["stl", "obj", "glb"] {
        let out_p = dir.join(format!("scene.{fmt}"));
        let (bytes, tris, _ms) = export_baked_scene(&assets, &layers, &out_p, fmt).expect("baked export must succeed");
        assert_eq!(tris, 4);
        assert!(bytes > 0);
        let raw = fs::read(&out_p).unwrap();
        match fmt {
            "stl" => {
                assert_eq!(raw.len(), 84 + 50 * 4);
                let parsed = parse_binary_stl(&raw).unwrap();
                assert_eq!(parsed.tris.len(), 4);
                let (lo, hi) = mesh_aabb(&parsed);
                assert!((lo[0] - 100.0).abs() < 1e-3 && (hi[0] - 120.0).abs() < 1e-3);
                assert!((lo[2] - 5.0).abs() < 1e-3 && (hi[2] - 25.0).abs() < 1e-3);
            }
            "obj" => {
                let pos = parse_obj_bytes(&raw).unwrap();
                assert_eq!(pos.len(), 12);
                assert!(pos.iter().any(|p| (p[2] - 25.0).abs() < 1e-3));
                assert!(pos.iter().any(|p| (p[2] - 5.0).abs() < 1e-3));
            }
            "glb" => {
                let pos = parse_glb_bytes(&raw).unwrap();
                assert_eq!(pos.len(), 12);
                assert!(pos.iter().any(|p| (p[2] - 25.0).abs() < 1e-3));
                assert!(pos.iter().any(|p| (p[2] - 5.0).abs() < 1e-3));
            }
            _ => unreachable!(),
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_fast_png_and_ten_view_9177x5162_pipeline() {
    use crate::png_fast::{write_rgba_png, TenViewSession};

    let dir = temp_test_dir("ten_view");
    // 1. Single transparent RGBA PNG check
    let single_p = dir.join("shot.png");
    let px = vec![0u8, 128, 255, 0, 255, 255, 255, 255, 10, 20, 30, 128, 40, 50, 60, 255];
    let sz = write_rgba_png(&single_p, 2, 2, &px, true).expect("write_rgba_png must succeed");
    assert!(sz > 40);
    let raw = fs::read(&single_p).unwrap();
    assert_eq!(&raw[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(&raw[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(raw[16..20].try_into().unwrap()), 2);
    assert_eq!(u32::from_be_bytes(raw[20..24].try_into().unwrap()), 2);
    assert_eq!(raw[25], 6); // 32-bit RGBA

    // 2. Full-scale 9177x5162 Ten-View pipeline benchmark + 10 parallel single-tile PNGs!
    let sheet_p = dir.join("model_十视图_正交.png");
    let mut sess = TenViewSession::new(9177, 5162, sheet_p.clone(), true, true, None).unwrap();
    let cols: [(u32, u32); 5] = [(0, 1835), (1835, 1835), (3670, 1835), (5505, 1835), (7340, 1837)];
    let names = [
        "01_正面_0度", "02_右前_45度", "03_右侧_90度", "04_右后_135度", "09_顶视图",
        "05_背面_180度", "06_左后_225度", "07_左侧_270度", "08_左前_315度", "10_底视图",
    ];
    for idx in 0..10usize {
        let row = (idx / 5) as u32;
        let (x, w) = cols[idx % 5];
        let y = row * 2581;
        let h = 2581u32;
        let mut tile = vec![255u8; (w as usize) * (h as usize) * 4];
        // Stamp a distinct center swatch so image isn't trivially uniform
        for py in 900..1600usize {
            for px in 500..1300usize {
                let o = (py * w as usize + px) * 4;
                tile[o] = ((idx * 23 + px) & 255) as u8;
                tile[o + 1] = ((idx * 41 + py) & 255) as u8;
                tile[o + 2] = 180;
                tile[o + 3] = 255;
            }
        }
        sess.push_tile(x, y, w, h, names[idx].into(), tile).unwrap();
    }
    let (out_sheet, out_dir, sheet_bytes, ms) = sess.finish().expect("9177x5162 ten-view finish must succeed");
    assert_eq!(out_sheet, sheet_p);
    assert!(sheet_bytes > 10_000);
    let hdr = fs::read(&out_sheet).unwrap();
    assert_eq!(u32::from_be_bytes(hdr[16..20].try_into().unwrap()), 9177);
    assert_eq!(u32::from_be_bytes(hdr[20..24].try_into().unwrap()), 5162);
    let tdir = out_dir.expect("tiles dir must exist");
    for n in names {
        let tp = tdir.join(format!("{n}.png"));
        assert!(tp.is_file(), "missing tile png: {}", tp.display());
    }
    eprintln!("[TEN-VIEW BENCH] 9177x5162 sheet ({:.2} MB) + 10 full-res tiles | {:.1} ms", sheet_bytes as f64 / (1024.0 * 1024.0), ms);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_png_decoder_and_ten_view_stitcher_industrial_vs_sequential() {
    use crate::png_fast::{decode_png_rgba, stitch_ten_view_from_files, write_rgba_png};

    let dir = temp_test_dir("png_stitch");
    let mut tile_paths = Vec::new();
    // Create 10 distinct 64x64 solid-color RGBA PNGs (tests aspect-preserving bilinear fit too!)
    for idx in 0..10usize {
        let mut px = vec![0u8; 64 * 64 * 4];
        let r = ((idx + 1) * 20) as u8;
        let g = (250 - idx * 20) as u8;
        let b = ((idx * 37) & 255) as u8;
        for p in px.chunks_exact_mut(4) { p.copy_from_slice(&[r, g, b, 255]); }
        let tp = dir.join(format!("tile_{idx:02}.png"));
        write_rgba_png(&tp, 64, 64, &px, false).unwrap();
        let (dw, dh, dec) = decode_png_rgba(&tp).expect("decode_png_rgba must succeed");
        assert_eq!((dw, dh), (64, 64));
        assert_eq!(&dec[0..4], &[r, g, b, 255]);
        tile_paths.push(tp);
    }

    // 1. Industrial layout: slot 4 (Row 1 Col 5, center ~(7340+918, 1290)) MUST be frame #9 (idx=8 -> r=180)
    let sh_ind = dir.join("sheet_industrial.png");
    let (b_ind, ms_ind) = stitch_ten_view_from_files(&tile_paths, &sh_ind, "industrial", false, false).unwrap();
    assert!(b_ind > 10_000);
    let (sw, sh, dec_ind) = decode_png_rgba(&sh_ind).unwrap();
    assert_eq!((sw, sh), (9177, 5162));
    let px_top_right = ((1290 * 9177) + (7340 + 918)) * 4;
    assert_eq!(dec_ind[px_top_right], 180, "industrial row1 col5 must hold frame #9 (r=180)");

    // 2. Sequential layout: slot 4 (Row 1 Col 5) MUST be frame #5 (idx=4 -> r=100)
    let sh_seq = dir.join("sheet_seq.png");
    let (_, ms_seq) = stitch_ten_view_from_files(&tile_paths, &sh_seq, "sequential", true, true).unwrap();
    let (_, _, dec_seq) = decode_png_rgba(&sh_seq).unwrap();
    assert_eq!(dec_seq[px_top_right], 100, "sequential row1 col5 must hold frame #5 (r=100)");

    eprintln!("[STITCH BENCH] industrial={ms_ind:.1}ms | sequential={ms_seq:.1}ms (9177x5162)");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_blend_render_worker_inspect_and_render_e2e() {
    use crate::png_fast::stitch_ten_view_from_files;
    let Some(cli) = collect_blender_candidates().into_iter().find(|p| probe_blender_version(p).valid) else {
        return; // skip if Blender not installed
    };
    let dir = temp_test_dir("blend_e2e");
    let blend_p = dir.join("turntable_test.blend");

    // 1. Generate a real .blend containing C1 (PERSP 50mm) + C2 (ORTHO) and 10 keyframed frames
    let mk_py = r#"
import sys, math, bpy
out_path = sys.argv[sys.argv.index("--")+1]
bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.render.engine = 'BLENDER_WORKBENCH'
scene.render.resolution_x = 64
scene.render.resolution_y = 64
scene.render.resolution_percentage = 100
scene.frame_start = 1
scene.frame_end = 10
bpy.ops.mesh.primitive_cube_add(size=2.0, location=(0,0,0))
cube = bpy.context.active_object
for f in range(1, 11):
    cube.rotation_euler = (0, 0, math.radians((f - 1) * 45))
    cube.keyframe_insert(data_path='rotation_euler', frame=f)
c1d = bpy.data.cameras.new('C1'); c1d.type = 'PERSP'; c1d.lens = 50.0
c1 = bpy.data.objects.new('C1', c1d); c1.location = (0, -6, 0); c1.rotation_euler = (math.radians(90), 0, 0)
scene.collection.objects.link(c1)
c2d = bpy.data.cameras.new('C2'); c2d.type = 'ORTHO'; c2d.ortho_scale = 5.0
c2 = bpy.data.objects.new('C2', c2d); c2.location = (0, -6, 0); c2.rotation_euler = (math.radians(90), 0, 0)
scene.collection.objects.link(c2)
scene.camera = c1
bpy.ops.wm.save_as_mainfile(filepath=out_path)
"#;
    let mk = hidden_cmd(cli.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python-expr", mk_py, "--"])
        .arg(&blend_p)
        .output()
        .unwrap();
    assert!(mk.status.success() && blend_p.is_file(), "failed to create test .blend");

    // 2. Test --inspect detects C1 (PERSP 50mm) and C2 (ORTHO) + frames 1..10
    let script = ensure_script("blend_render_worker.py", include_str!("../resources/blend_render_worker.py")).unwrap();
    let insp = hidden_cmd(cli.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python"]).arg(&script)
        .args(["--", "--inspect"]).arg(&blend_p)
        .output().unwrap();
    let insp_out = String::from_utf8_lossy(&insp.stdout);
    let insp_json: serde_json::Value = insp_out.lines()
        .filter_map(|l| l.strip_prefix(JSON_PREFIX))
        .filter_map(|s| serde_json::from_str(s).ok())
        .find(|v: &serde_json::Value| v["type"] == "inspect_ok")
        .expect("inspect_ok JSON must be emitted");
    let cams = insp_json["cameras"].as_array().unwrap();
    assert_eq!(cams.len(), 2);
    assert_eq!(cams[0]["name"], "C1");
    assert_eq!(cams[0]["cam_type"], "PERSP");
    assert_eq!(cams[1]["name"], "C2");
    assert_eq!(cams[1]["cam_type"], "ORTHO");

    // 3. Test --render-manifest renders C1 & C2 across 10 frames in a SINGLE Blender session & Rust stitches 9177x5162!
    let mf = dir.join("mf.json");
    fs::write(&mf, serde_json::json!({
        "blend_path": blend_p.to_string_lossy(),
        "cameras": ["C1", "C2"],
        "frames": [1,2,3,4,5,6,7,8,9,10],
        "res_mode": "native",
        "persistent_data": true,
        "transparent_override": "keep",
        "samples_override": null,
        "output_dir": dir.to_string_lossy(),
        "stem": "turntable_test"
    }).to_string()).unwrap();

    let t0 = Instant::now();
    let ren = hidden_cmd(cli.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python"]).arg(&script)
        .args(["--", "--render-manifest"]).arg(&mf)
        .output().unwrap();
    assert!(ren.status.success(), "render-manifest failed: {}", String::from_utf8_lossy(&ren.stderr));
    let ren_out = String::from_utf8_lossy(&ren.stdout);
    let cam_dones: Vec<serde_json::Value> = ren_out.lines()
        .filter_map(|l| l.strip_prefix(JSON_PREFIX))
        .filter_map(|s| serde_json::from_str(s).ok())
        .filter(|v: &serde_json::Value| v["type"] == "cam_done")
        .collect();
    assert_eq!(cam_dones.len(), 2, "must emit cam_done for both C1 and C2");

    for cd in &cam_dones {
        let tiles: Vec<PathBuf> = cd["tile_paths"].as_array().unwrap().iter()
            .map(|e| PathBuf::from(e.get("path").or(Some(e)).unwrap().as_str().unwrap()))
            .collect();
        assert_eq!(tiles.len(), 10);
        let sheet = PathBuf::from(cd["sheet_path"].as_str().unwrap());
        let (bytes, sms) = stitch_ten_view_from_files(&tiles, &sheet, "industrial", false, false).unwrap();
        assert!(bytes > 10_000 && sheet.is_file());
        eprintln!("[BLEND E2E] cam={} | 10 frames rendered + stitched 9177x5162 ({:.2} KB, stitch={:.1}ms)", cd["camera"], bytes as f64 / 1024.0, sms);
    }
    eprintln!("[BLEND E2E] total 2 cameras x 10 frames + 2x 9177x5162 sheets = {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_adler32_combine_exact_equivalence() {
    use crate::png_fast::{adler32_combine, adler32_slice};
    let mut rng = Rng::new(0xAD1332);
    for _ in 0..500 {
        let len = rng.usize(0, 14000);
        let data: Vec<u8> = (0..len).map(|_| (rng.next_u64() & 0xff) as u8).collect();
        let split = rng.usize(0, len);
        let seq = adler32_slice(&data);
        let a = adler32_slice(&data[..split]);
        let b = adler32_slice(&data[split..]);
        let comb = adler32_combine(a, b, (len - split) as u64);
        assert_eq!(comb, seq, "adler32_combine mismatch at len={len}, split={split}");
    }
}

#[test]
fn prop_lan_path_traversal_and_constant_time_pin() {
    use crate::lan_render::{safe_child_path, verify_pin};
    let base = temp_test_dir("lan_sec");
    let attacks = [
        "..\\..\\Windows\\System32\\evil.png",
        "../../../etc/passwd",
        "CON.png",
        "NUL",
        "sub/dir\\file.png",
        "...",
        "",
        "a\x00b.png",
    ];
    for a in attacks {
        let p = safe_child_path(&base, a, "safe.png");
        assert_eq!(p.parent(), Some(base.as_path()), "path escaped base: {a:?} -> {}", p.display());
        assert!(!p.to_string_lossy().contains(".."));
    }
    let mut rng = Rng::new(0x5EC0DE);
    for _ in 0..300 {
        let raw = rng.ascii_str(32);
        let p = safe_child_path(&base, &raw, "fallback.png");
        assert_eq!(p.parent(), Some(base.as_path()));
    }
    assert!(verify_pin("", ""));
    assert!(verify_pin("", "anything"));
    assert!(verify_pin("1234", "1234"));
    assert!(!verify_pin("1234", ""));
    assert!(!verify_pin("1234", "123"));
    assert!(!verify_pin("1234", "12345"));
    assert!(!verify_pin("1234", "1235"));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn prop_lan_wire_framing_dos_and_truncation_guards() {
    use crate::lan_render::{read_frame_header, read_payload_to_file, write_frame, LAN_MAGIC, MSG_HELLO};
    use std::io::Cursor;

    // 1. Bad magic rejected
    let bad_magic = b"HTTP/1.1 200 OK\r\n";
    assert!(read_frame_header(&mut Cursor::new(bad_magic.as_slice())).is_err());

    // 2. Oversized header length (u32::MAX DOS attack) rejected immediately without OOM
    let mut dos_hdr = Vec::new();
    dos_hdr.extend_from_slice(LAN_MAGIC);
    dos_hdr.push(MSG_HELLO);
    dos_hdr.extend_from_slice(&u32::MAX.to_le_bytes());
    dos_hdr.extend_from_slice(&0u64.to_le_bytes());
    assert!(read_frame_header(&mut Cursor::new(dos_hdr)).is_err());

    // 3. Oversized payload length (u64::MAX DOS attack) rejected immediately
    let mut dos_pay = Vec::new();
    dos_pay.extend_from_slice(LAN_MAGIC);
    dos_pay.push(MSG_HELLO);
    dos_pay.extend_from_slice(&2u32.to_le_bytes());
    dos_pay.extend_from_slice(&u64::MAX.to_le_bytes());
    dos_pay.extend_from_slice(b"{}");
    assert!(read_frame_header(&mut Cursor::new(dos_pay)).is_err());

    // 4. Valid frame + truncated payload rejected by read_payload_to_file
    let mut wire = Vec::new();
    let payload = b"hello_lan_world";
    write_frame(&mut wire, MSG_HELLO, &serde_json::json!({"ok": true}), Some((&mut Cursor::new(payload.as_slice()), payload.len() as u64))).unwrap();
    wire.truncate(wire.len() - 5); // simulate mid-stream disconnect
    let mut cur = Cursor::new(wire);
    let (k, h, plen) = read_frame_header(&mut cur).unwrap();
    assert_eq!(k, MSG_HELLO);
    assert_eq!(h["ok"], true);
    assert_eq!(plen, payload.len() as u64);
    let tmp = temp_test_dir("lan_trunc");
    assert!(read_payload_to_file(&mut cur, plen, &tmp.join("out.bin")).is_err());
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn prop_split_frame_slots_exact_partition_and_balance() {
    use crate::lan_render::split_frame_slots;
    for n_frames in 1..=30usize {
        let frames: Vec<i32> = (1..=n_frames as i32).collect();
        for n_nodes in 1..=16usize {
            let parts = split_frame_slots(&frames, n_nodes);
            assert_eq!(parts.len(), n_nodes.min(n_frames));
            let min_l = parts.iter().map(|p| p.len()).min().unwrap();
            let max_l = parts.iter().map(|p| p.len()).max().unwrap();
            assert!(max_l - min_l <= 1, "unbalanced split for F={n_frames}, N={n_nodes}");
            let flat: Vec<(usize, i32)> = parts.into_iter().flatten().collect();
            let expected: Vec<(usize, i32)> = frames.iter().enumerate().map(|(i, &f)| (i, f)).collect();
            assert_eq!(flat, expected, "partition did not exactly cover frames");
        }
    }
}

#[test]
fn prop_stderr_flood_never_deadlocks_subprocess() {
    // Regression for v3.2.0 Zsiga bug: >128KB written to stderr while stdout is also active MUST NOT deadlock!
    let Some(cli) = collect_blender_candidates().into_iter().find(|p| probe_blender_version(p).valid) else {
        return;
    };
    let py = "import sys\nfor i in range(2500):\n sys.stderr.write(f'WARNING driver cycle {i:04d} ' + 'x'*48 + '\\n')\n sys.stderr.flush()\nprint('@@OK_DONE@@', flush=True)\n";
    let mut child = hidden_cmd(cli.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python-expr", py])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (so, se) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let err_h = std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
        BufReader::new(se).lines().map_while(Result::ok).count()
    });
    let out_lines: Vec<String> = {
        use std::io::{BufRead, BufReader};
        BufReader::new(so).lines().map_while(Result::ok).collect()
    };
    let status = child.wait().unwrap();
    let err_cnt = err_h.join().unwrap();
    assert!(status.success());
    assert!(err_cnt >= 2500, "stderr lines={err_cnt}");
    assert!(out_lines.iter().any(|l| l.contains("@@OK_DONE@@")));
}

#[test]
fn test_lan_loopback_e2e_pin_busy_and_streamed_render() {
    use crate::lan_render::{dispatch_job_to_lan, handle_worker_conn, probe_manual_peer};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    let Some(cli) = collect_blender_candidates().into_iter().find(|p| probe_blender_version(p).valid) else {
        return;
    };
    let dir = temp_test_dir("lan_e2e");
    let blend_p = dir.join("lan_cube.blend");
    let mk_py = r#"
import sys, math, bpy
out_path = sys.argv[sys.argv.index("--")+1]
bpy.ops.wm.read_factory_settings(use_empty=True)
sc = bpy.context.scene
sc.render.engine = 'BLENDER_WORKBENCH'
sc.render.resolution_x = 48; sc.render.resolution_y = 48; sc.render.resolution_percentage = 100
sc.frame_start = 1; sc.frame_end = 10
bpy.ops.mesh.primitive_cube_add(size=2.0)
c1d = bpy.data.cameras.new('C1'); c1d.type = 'PERSP'
c1 = bpy.data.objects.new('C1', c1d); c1.location = (0, -6, 0); c1.rotation_euler = (math.radians(90), 0, 0)
sc.collection.objects.link(c1); sc.camera = c1
bpy.ops.wm.save_as_mainfile(filepath=out_path)
"#;
    let mk = hidden_cmd(cli.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python-expr", mk_py, "--"]).arg(&blend_p).output().unwrap();
    assert!(mk.status.success() && blend_p.is_file());

    // Start isolated localhost LAN worker with PIN="4242"
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let enabled = Arc::new(AtomicBool::new(true));
    let pin = Arc::new(Mutex::new("4242".to_string()));
    let rr = Arc::new(AtomicBool::new(false));
    let rc = Arc::new(AtomicBool::new(false));
    let rch = Arc::new(Mutex::new(None));

    let (en_s, pn_s, rr_s, rc_s, rch_s) = (enabled.clone(), pin.clone(), rr.clone(), rc.clone(), rch.clone());
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let (en, pn, rr, rc, rch) = (en_s.clone(), pn_s.clone(), rr_s.clone(), rc_s.clone(), rch_s.clone());
            std::thread::spawn(move || {
                let _ = handle_worker_conn(conn, &en, &pn, &rr, &rc, &rch, "test-node", "TEST-LAN-HOST", "RTX-TEST", None);
            });
        }
    });

    // 1. Probe manual peer via MSG_HELLO
    let peer = probe_manual_peer("127.0.0.1", port).expect("probe_manual_peer must succeed");
    assert_eq!(peer.hostname, "TEST-LAN-HOST");
    assert!(peer.has_pin);

    let out_dir = dir.join("sender_out");
    let job = BlendRenderJobItem {
        id: "j1".into(), path: blend_p.to_string_lossy().into(), cameras: vec!["C1".into()],
        frames: (1..=10).collect(), stem_override: Some("lan_cube".into()), has_unpacked_external: false,
    };
    let req = BlendRenderRequest {
        blender_path: cli.to_string_lossy().into(), items: vec![job.clone()],
        layout_mode: "industrial".into(), res_mode: "native".into(), same_dir: false,
        custom_output_dir: out_dir.to_string_lossy().into(), safe_desktop: true,
        turbo_cycles: true, persistent_data: None, draw_grid: false, transparent_override: "keep".into(),
        samples_override: None, render_mode: "scene".into(), matcap_path: None, matcap_name: None,
        target_nodes: vec![peer.node_id.clone()], target_pin: Some("4242".into()),
    };
    let slots: Vec<(usize, i32)> = (0..10).map(|i| (i, i as i32 + 1)).collect();
    let cancel = AtomicBool::new(false);

    // 2. Wrong PIN must be rejected!
    let bad = dispatch_job_to_lan(&peer, "0000", "SENDER-PC", &job, &req, &out_dir, &slots, false, None, &cancel, |_, _| {});
    assert!(bad.is_err(), "wrong PIN must be rejected");

    // 3. Busy node must be rejected (mutual exclusion invariant)!
    rr.store(true, std::sync::atomic::Ordering::SeqCst);
    let busy = dispatch_job_to_lan(&peer, "4242", "SENDER-PC", &job, &req, &out_dir, &slots, false, None, &cancel, |_, _| {});
    assert!(busy.is_err(), "busy worker must reject concurrent render");
    rr.store(false, std::sync::atomic::Ordering::SeqCst);

    // 4. Valid PIN streams .blend -> remote renders 10 frames -> parallel stitches 9177x5162 -> returns tmp/0001..0010.png & lan_cube_<YYMMDD>.png!
    let t0 = Instant::now();
    let (outs, _) = dispatch_job_to_lan(&peer, "4242", "SENDER-PC", &job, &req, &out_dir, &slots, false, None, &cancel, |_, _| {})
        .expect("LAN E2E render must succeed");
    assert_eq!(outs.len(), 1);
    let sheet_p = PathBuf::from(outs[0]["sheet_path"].as_str().unwrap());
    let tiles_d = PathBuf::from(outs[0]["tiles_dir"].as_str().unwrap());
    assert!(sheet_p.is_file());
    assert!(sheet_p.file_name().unwrap().to_string_lossy().starts_with(&format!("lan_cube_{}", today_yymmdd())));
    assert!(tiles_d.join("0001.png").is_file() && tiles_d.join("0010.png").is_file());
    let tile_cnt = fs::read_dir(&tiles_d).unwrap().filter_map(Result::ok).count();
    assert_eq!(tile_cnt, 10, "all 10 single tile PNGs must return to sender tmp/");
    eprintln!("[LAN E2E] 127.0.0.1 streamed .blend + tmp/0001..0010.png + {} returned | {:.1} ms", sheet_p.file_name().unwrap().to_string_lossy(), t0.elapsed().as_secs_f64() * 1000.0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_real_lan_ipconfig_parser_skips_clash_meta_tun() {
    use crate::lan_render::{is_real_lan_ipv4, parse_ipconfig_lan_ifaces};
    use std::net::Ipv4Addr;

    assert!(!is_real_lan_ipv4(Ipv4Addr::new(198, 18, 0, 1)));
    assert!(!is_real_lan_ipv4(Ipv4Addr::new(100, 64, 0, 5)));
    assert!(!is_real_lan_ipv4(Ipv4Addr::new(169, 254, 10, 2)));
    assert!(!is_real_lan_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
    assert!(is_real_lan_ipv4(Ipv4Addr::new(192, 168, 3, 43)));
    assert!(is_real_lan_ipv4(Ipv4Addr::new(10, 0, 1, 20)));
    assert!(is_real_lan_ipv4(Ipv4Addr::new(172, 16, 5, 9)));

    let sample = "\
未知适配器 Meta:
   IPv4 地址 . . . . . . . . . . . . : 198.18.0.1(首选)
   子网掩码  . . . . . . . . . . . . : 255.255.255.252
以太网适配器 以太网:
   IPv4 地址 . . . . . . . . . . . . : 192.168.3.43(首选)
   子网掩码  . . . . . . . . . . . . : 255.255.255.0
   默认网关. . . . . . . . . . . . . : 192.168.3.1
";
    let ifaces = parse_ipconfig_lan_ifaces(sample);
    assert_eq!(ifaces, vec![(Ipv4Addr::new(192, 168, 3, 43), Ipv4Addr::new(192, 168, 3, 255))]);
}

#[test]
fn prop_dated_versioned_sheet_naming_and_today_yymmdd() {
    let dt = today_yymmdd();
    assert_eq!(dt.len(), 6);
    assert!(dt.chars().all(|c| c.is_ascii_digit()));

    let dir = temp_test_dir("yymmdd_ver");
    // Single cam: 大鼠闹钟 V3_261224.png -> _V1.png -> _V2.png
    let p0 = resolve_versioned_sheet_path(&dir, "大鼠闹钟 V3", None, "261224");
    assert_eq!(p0.file_name().unwrap().to_string_lossy(), "大鼠闹钟 V3_261224.png");
    fs::write(&p0, b"x").unwrap();
    let p1 = resolve_versioned_sheet_path(&dir, "大鼠闹钟 V3", None, "261224");
    assert_eq!(p1.file_name().unwrap().to_string_lossy(), "大鼠闹钟 V3_261224_V1.png");
    fs::write(&p1, b"x").unwrap();
    let p2 = resolve_versioned_sheet_path(&dir, "大鼠闹钟 V3", None, "261224");
    assert_eq!(p2.file_name().unwrap().to_string_lossy(), "大鼠闹钟 V3_261224_V2.png");

    // Multi cam: includes camera tag and versions independently
    let m0 = resolve_versioned_sheet_path(&dir, "大鼠闹钟 V3", Some("C1"), "261224");
    assert_eq!(m0.file_name().unwrap().to_string_lossy(), "大鼠闹钟 V3_C1_261224.png");
    fs::write(&m0, b"x").unwrap();
    let m1 = resolve_versioned_sheet_path(&dir, "大鼠闹钟 V3", Some("C1"), "261224");
    assert_eq!(m1.file_name().unwrap().to_string_lossy(), "大鼠闹钟 V3_C1_261224_V1.png");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_seamless_1x1_border_fill_in_9177x5162() {
    use crate::png_fast::{decode_png_rgba, stitch_ten_view_from_files, write_rgba_png};
    let dir = temp_test_dir("seamless_1x1");
    let mut tiles = Vec::new();
    let bg = [240u8, 232, 224, 255];
    for i in 0..10 {
        let mut px = vec![0u8; 64 * 64 * 4];
        for p in px.chunks_exact_mut(4) { p.copy_from_slice(&bg); }
        let tp = dir.join(format!("{:04}.png", i + 1));
        write_rgba_png(&tp, 64, 64, &px, false).unwrap();
        tiles.push(tp);
    }
    let out = dir.join("seamless.png");
    stitch_ten_view_from_files(&tiles, &out, "industrial", false, false).unwrap();
    let (w, h, dec) = decode_png_rgba(&out).unwrap();
    assert_eq!((w, h), (9177, 5162));
    // Check top margin pixel at (x=500, y=20) — outside centered 1835x1835 tile, MUST seamlessly match border bg!
    let top_margin = (20 * 9177 + 500) * 4;
    assert_eq!(&dec[top_margin..top_margin + 4], &bg);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn prop_settings_persists_lan_worker_and_n_hotkey() {
    let mut cfg = AppSettings::default();
    assert!(!cfg.lan_worker_enabled);
    assert_eq!(cfg.hotkeys.get("toggle_n_panel").map(String::as_str), Some("KeyN"));
    cfg.lan_worker_enabled = true;
    cfg.lan_worker_pin = "8899".into();
    cfg.github_repo = "  owner/MeshMate  ".into();
    let raw = serde_json::to_string(&cfg).unwrap();
    let back: AppSettings = serde_json::from_str::<AppSettings>(&raw).unwrap().sanitized();
    assert!(back.lan_worker_enabled);
    assert_eq!(back.lan_worker_pin, "8899");
    assert_eq!(back.github_repo, "owner/MeshMate");
    assert_eq!(back.hotkeys.get("toggle_n_panel").map(String::as_str), Some("KeyN"));
}

#[test]
fn prop_settings_migrates_legacy_meshlite_to_meshmate() {
    let dir = temp_test_dir("settings_migrate");
    let primary = dir.join("MeshMate").join("settings.json");
    let legacy = dir.join("MeshLite").join("settings.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    // Simulate legacy v5.0 MeshLite settings (no github_repo field)
    fs::write(&legacy, r#"{
        "blender_path": "C:\\Blender\\blender.exe",
        "lan_worker_enabled": true,
        "lan_worker_pin": "5151",
        "theme": "dark",
        "hotkeys": { "toggle_ortho": "Numpad5" }
    }"#).unwrap();

    // 1. Primary does not exist -> auto-migrates from legacy MeshLite settings!
    let migrated = load_settings_from_paths(&primary, &legacy);
    assert_eq!(migrated.blender_path, r"C:\Blender\blender.exe");
    assert!(migrated.lan_worker_enabled);
    assert_eq!(migrated.lan_worker_pin, "5151");
    assert_eq!(migrated.theme, "dark");
    assert_eq!(migrated.language, "zh-CN");
    assert_eq!(migrated.ui_mode, "compact");
    assert!(migrated.point_cloud_fx);
    assert_eq!(migrated.point_cloud_style, "adaptive");
    assert_eq!(migrated.point_cloud_speed, "standard");
    assert!(migrated.point_cloud_orbit);
    assert!(migrated.camera_inertia);
    assert!(migrated.zoom_to_mouse);
    assert!(migrated.auto_fade_toolbar);
    assert!(!migrated.show_floor_grid);
    assert!(!migrated.random_part_color);
    assert_eq!(migrated.hotkeys.get("toggle_ortho").map(String::as_str), Some("Numpad5"));
    assert_eq!(migrated.hotkeys.get("toggle_n_panel").map(String::as_str), Some("KeyN"));
    assert_eq!(migrated.hotkeys.get("select_all").map(String::as_str), Some("KeyA"));
    assert_eq!(migrated.hotkeys.get("deselect_all").map(String::as_str), Some("Alt+KeyA"));
    assert_eq!(migrated.hotkeys.get("focus_selected").map(String::as_str), Some("KeyF"));
    assert_eq!(migrated.hotkeys.get("hide_selected").map(String::as_str), Some("KeyH"));
    assert_eq!(migrated.hotkeys.get("unhide_all").map(String::as_str), Some("Alt+KeyH"));
    assert_eq!(migrated.hotkeys.get("isolate_selected").map(String::as_str), Some("F5"));
    assert_eq!(migrated.hotkeys.get("command_palette").map(String::as_str), Some("Ctrl+KeyK"));
    assert_eq!(migrated.hotkeys.get("copy_screenshot").map(String::as_str), Some("Ctrl+Shift+KeyC"));
    assert_eq!(migrated.hotkeys.get("toggle_turntable").map(String::as_str), Some("KeyT"));

    // 2. Once primary MeshMate settings exists -> primary takes precedence!
    fs::create_dir_all(primary.parent().unwrap()).unwrap();
    fs::write(&primary, r#"{ "blender_path": "D:\\NewBlender\\blender.exe", "github_repo": "demo/MeshMate", "ui_mode": "advanced", "show_floor_grid": true }"#).unwrap();
    let loaded = load_settings_from_paths(&primary, &legacy);
    assert_eq!(loaded.blender_path, r"D:\NewBlender\blender.exe");
    assert_eq!(loaded.github_repo, "demo/MeshMate");
    assert_eq!(loaded.ui_mode, "advanced");
    assert!(loaded.show_floor_grid);
    assert!(loaded.point_cloud_orbit);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_build_dibv5_clipboard_buffer_layout() {
    // 2x2 bottom-up RGBA8 image with 4 distinct pixels
    let rgba: Vec<u8> = vec![
        10, 20, 30, 40,     // (x=0, y_bottom=0)
        255, 0, 128, 255,   // (x=1, y_bottom=0)
        1, 2, 3, 4,         // (x=0, y_bottom=1)
        200, 150, 100, 50,  // (x=1, y_bottom=1)
    ];
    let buf = build_dibv5_clipboard_buffer(2, 2, &rgba).expect("valid 2x2 DIBV5 buffer");
    assert_eq!(buf.len(), 124 + 16);

    // BITMAPV5HEADER exact field layout
    assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), 124);         // bV5Size
    assert_eq!(i32::from_le_bytes(buf[4..8].try_into().unwrap()), 2);           // bV5Width
    assert_eq!(i32::from_le_bytes(buf[8..12].try_into().unwrap()), 2);          // bV5Height (positive = bottom-up)
    assert_eq!(u16::from_le_bytes(buf[12..14].try_into().unwrap()), 1);         // bV5Planes
    assert_eq!(u16::from_le_bytes(buf[14..16].try_into().unwrap()), 32);        // bV5BitCount
    assert_eq!(u32::from_le_bytes(buf[16..20].try_into().unwrap()), 3);         // bV5Compression = BI_BITFIELDS
    assert_eq!(u32::from_le_bytes(buf[20..24].try_into().unwrap()), 16);        // bV5SizeImage
    assert_eq!(u32::from_le_bytes(buf[40..44].try_into().unwrap()), 0x00FF0000);// bV5RedMask
    assert_eq!(u32::from_le_bytes(buf[44..48].try_into().unwrap()), 0x0000FF00);// bV5GreenMask
    assert_eq!(u32::from_le_bytes(buf[48..52].try_into().unwrap()), 0x000000FF);// bV5BlueMask
    assert_eq!(u32::from_le_bytes(buf[52..56].try_into().unwrap()), 0xFF000000);// bV5AlphaMask
    assert_eq!(u32::from_le_bytes(buf[56..60].try_into().unwrap()), 0x73524742);// bV5CSType = LCS_sRGB

    // BGRA8 pixel swizzle verification (row order preserved bottom-up)
    assert_eq!(&buf[124..140], &[
        30, 20, 10, 40,
        128, 0, 255, 255,
        3, 2, 1, 4,
        100, 150, 200, 50,
    ]);

    // Invalid inputs rejected cleanly
    assert!(build_dibv5_clipboard_buffer(0, 2, &rgba).is_err());
    assert!(build_dibv5_clipboard_buffer(2, 2, &rgba[..12]).is_err());

    // Bonus: verify in-memory PNG encoder produces valid 2x2 RGBA PNG with top-down flip
    let png = encode_rgba_png_bytes(2, 2, &rgba, true).expect("valid PNG bytes");
    assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 2);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 2);
    assert_eq!(png[25], 6); // 32-bit RGBA
}

#[test]
fn test_blend_viewer_skips_hidden_objects_and_gray_workbench_render() {
    let Some(cli) = collect_blender_candidates().into_iter().find(|p| probe_blender_version(p).valid) else {
        return;
    };
    let dir = temp_test_dir("blend_vis_gray");
    let blend_p = dir.join("vis_hidden_test.blend");
    let mk_py = r#"
import sys, math, bpy
out_path = sys.argv[sys.argv.index("--")+1]
bpy.ops.wm.read_factory_settings(use_empty=True)
sc = bpy.context.scene
sc.render.engine = 'CYCLES'
sc.render.resolution_x = 128; sc.render.resolution_y = 128; sc.render.resolution_percentage = 100
sc.frame_start = 1; sc.frame_end = 2
# Visible small cube (2x2x2)
bpy.ops.mesh.primitive_cube_add(size=2.0, location=(0, 0, 0))
vis_cube = bpy.context.active_object; vis_cube.name = 'VisCube'
# Hidden via eye (hide_set) giant cube (100x100x100)
bpy.ops.mesh.primitive_cube_add(size=100.0, location=(0, 0, 0))
h_eye = bpy.context.active_object; h_eye.name = 'HiddenEye'; h_eye.hide_set(True)
# Hidden via monitor (hide_viewport) giant cube (200x200x200)
bpy.ops.mesh.primitive_cube_add(size=200.0, location=(0, 0, 0))
h_vp = bpy.context.active_object; h_vp.name = 'HiddenVP'; h_vp.hide_viewport = True
# Hidden collection giant cube (300x300x300)
hcol = bpy.data.collections.new('HiddenCol')
sc.collection.children.link(hcol)
bpy.ops.mesh.primitive_cube_add(size=300.0, location=(0, 0, 0))
h_co = bpy.context.active_object; h_co.name = 'HiddenColObj'
sc.collection.objects.unlink(h_co); hcol.objects.link(h_co)
hcol.hide_viewport = True
# Camera C1
c1d = bpy.data.cameras.new('C1'); c1d.type = 'PERSP'
c1 = bpy.data.objects.new('C1', c1d); c1.location = (0, -6, 0); c1.rotation_euler = (math.radians(90), 0, 0)
sc.collection.objects.link(c1); sc.camera = c1
bpy.ops.wm.save_as_mainfile(filepath=out_path)
"#;
    let mk = hidden_cmd(cli.to_string_lossy().as_ref())
        .args(["-b", "--factory-startup", "--python-expr", mk_py, "--"]).arg(&blend_p).output().unwrap();
    assert!(mk.status.success() && blend_p.is_file());

    // 1. 3D Viewer loader MUST skip all 3 hidden cubes -> bbox span MUST be ~2.0 (NOT 100/200/300)!
    let (mesh, _) = viewer_engine::load_mesh_from_file(&blend_p, Some(&cli)).expect("load_mesh_from_file .blend must succeed");
    let sx = mesh.bbox_max[0] - mesh.bbox_min[0];
    let sy = mesh.bbox_max[1] - mesh.bbox_min[1];
    let sz = mesh.bbox_max[2] - mesh.bbox_min[2];
    assert!((sx - 2.0).abs() < 0.05 && (sy - 2.0).abs() < 0.05 && (sz - 2.0).abs() < 0.05,
        "hidden objects leaked into 3D viewer! bbox spans = ({sx}, {sy}, {sz})");

    // 2. Gray Workbench render mode switches CYCLES -> BLENDER_WORKBENCH + MATCAP and renders cleanly!
    let out_dir = dir.join("gray_out");
    let job = BlendRenderJobItem {
        id: "g1".into(), path: blend_p.to_string_lossy().into(), cameras: vec!["C1".into()],
        frames: vec![1, 2], stem_override: Some("gray_test".into()), has_unpacked_external: false,
    };
    let req = BlendRenderRequest {
        blender_path: cli.to_string_lossy().into(), items: vec![job.clone()],
        layout_mode: "industrial".into(), res_mode: "native".into(), same_dir: false,
        custom_output_dir: out_dir.to_string_lossy().into(), safe_desktop: true,
        turbo_cycles: true, persistent_data: None, draw_grid: false, transparent_override: "keep".into(),
        samples_override: None, render_mode: "gray_workbench".into(), matcap_path: None,
        matcap_name: Some("Z-MatCap Gray".into()), target_nodes: vec![], target_pin: None,
    };
    let cancel = AtomicBool::new(false);
    let active = Mutex::new(None);
    let mut saw_workbench = false;
    let res = execute_blend_render_job(&cli, &job, &req, &out_dir, Some(&[(0, 1), (1, 2)]), true, &cancel, &active, |k, p| {
        if k == "live-status" && p.get("message").and_then(|v| v.as_str()).unwrap_or("").contains("BLENDER_WORKBENCH/MATCAP") {
            saw_workbench = true;
        }
    });
    assert!(res.is_ok(), "gray_workbench render failed: {:?}", res.err());
    assert!(saw_workbench, "expected BLENDER_WORKBENCH/MATCAP engine log");
    assert!(out_dir.join("tmp").join("0001.png").is_file() && out_dir.join("tmp").join("0002.png").is_file());
    let _ = fs::remove_dir_all(&dir);
}

// ===== v5.3.2 Formal Invariant & Counterexample Regression Property Tests =====

#[test]
fn prop_binary_ipc_packet_bounds_safety_no_panic() {
    // Counterexample #5: arbitrary truncated / overflowing length prefixes MUST return Err and NEVER panic!
    let mut rng = Rng(0x5320_BEEF);
    let adversarial: Vec<Vec<u8>> = vec![
        vec![],
        vec![1, 2, 3],
        vec![0xFF, 0xFF, 0xFF, 0xFF, b'{', b'}', 0, 0], // u32::MAX meta_len overflow
        vec![0xFC, 0xFF, 0xFF, 0xFF, b'{', b'}', 0, 0], // alignment overflow
        vec![100, 0, 0, 0, b'{', b'}', 0, 0],           // meta_len > raw.len()
        vec![2, 0, 0, 0, b'{', b'}'],                   // aligned data_off (8) > raw.len() (6)!
        vec![2, 0, 0, 0, b'{', b'x', 0, 0],             // invalid JSON
    ];
    for buf in &adversarial {
        assert!(parse_binary_ipc_packet(buf).is_err());
    }
    for _ in 0..500 {
        let len = (rng.next_u64() % 64) as usize;
        let mut buf = vec![0u8; len];
        for b in &mut buf { *b = (rng.next_u64() & 0xFF) as u8; }
        let _ = parse_binary_ipc_packet(&buf); // MUST NEVER PANIC!
    }
    // Valid round-trip check for 0..32 byte payloads & arbitrary metadata lengths
    for pad in 0..16 {
        let meta = format!(r#"{{"pad":"{}"}}"#, "a".repeat(pad));
        let mb = meta.as_bytes();
        let off = (4 + mb.len() + 3) & !3;
        let payload = vec![0xABu8; pad * 3 + 7];
        let mut pkt = vec![0u8; off + payload.len()];
        pkt[0..4].copy_from_slice(&(mb.len() as u32).to_le_bytes());
        pkt[4..4 + mb.len()].copy_from_slice(mb);
        pkt[off..].copy_from_slice(&payload);
        let (parsed, body) = parse_binary_ipc_packet(&pkt).expect("valid IPC packet");
        assert_eq!(parsed.get("pad").and_then(|v| v.as_str()).unwrap().len(), pad);
        assert_eq!(body, payload.as_slice());
    }
}

#[test]
fn prop_viewer_mesh_finite_geometry_and_bvh_deep_tree_safety() {
    // Counterexample #2: NaN / Inf triangles MUST be filtered so bbox is strictly finite (never null in JSON!)
    let bad_only = vec![[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    assert!(viewer_engine::ViewerMesh::from_raw_positions(bad_only, "STL".into(), "bad".into(), 0).is_err());

    let mixed = vec![
        [f32::INFINITY, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 3.0, 4.0],
    ];
    let mesh = viewer_engine::ViewerMesh::from_raw_positions(mixed, "STL".into(), "ok".into(), 100).unwrap();
    assert_eq!(mesh.tri_count(), 1);
    assert!(mesh.bbox_min.iter().chain(mesh.bbox_max.iter()).all(|v| v.is_finite()));
    assert_eq!(mesh.bbox_min, [0.0, 0.0, 0.0]);
    assert_eq!(mesh.bbox_max, [2.0, 3.0, 4.0]);

    // Counterexample #3: 100 exponentially spaced triangles along X (adversarial unbalanced BVH)
    // Depth cap 56 proves traversal stack (size 64) NEVER overflows and EVERY triangle is hit!
    let mut pos = Vec::with_capacity(100 * 3);
    for i in 0..100 {
        let x = (i as f32) * 10.0;
        pos.push([x, -1.0, 0.0]);
        pos.push([x + 1.0, 1.0, 0.0]);
        pos.push([x - 1.0, 1.0, 0.0]);
    }
    let deep_mesh = viewer_engine::ViewerMesh::from_raw_positions(pos, "STL".into(), "deep".into(), 0).unwrap();
    for i in [0, 1, 25, 50, 75, 98, 99] {
        let x = (i as f32) * 10.0;
        let hit = deep_mesh.bvh.pick_ray(&deep_mesh.pos, [x, 0.2, 5.0], [0.0, 0.0, -1.0]);
        assert!(hit.is_some(), "BVH missed triangle {i} in deep tree!");
        assert_eq!(hit.unwrap().2, i as u32);
    }
}

#[test]
fn prop_glb_adversarial_oob_and_cycle_never_panics_or_hangs() {
    // Counterexample #4: malformed GLB with out-of-bounds child index AND cyclic self-parent MUST NOT panic or hang!
    let make_glb = |json_str: &str, bin: &[u8]| -> Vec<u8> {
        let mut jb = json_str.as_bytes().to_vec();
        while jb.len() % 4 != 0 { jb.push(b' '); }
        let mut bb = bin.to_vec();
        while bb.len() % 4 != 0 { bb.push(0); }
        let total = 12 + 8 + jb.len() + 8 + bb.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(jb.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&jb);
        out.extend_from_slice(&(bb.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bb);
        out
    };
    let cyclic_oob_json = r#"{
        "asset":{"version":"2.0"},
        "nodes":[{"children":[0, 1, 9999]}, {"children":[0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}]
    }"#;
    let glb = make_glb(cyclic_oob_json, &[0u8; 36]);
    // Must terminate cleanly (no panic, no infinite loop)
    let _ = viewer_engine::parse_glb_bytes(&glb);
}

#[test]
fn prop_settings_sanitization_idempotence_and_version_sync() {
    // 1. Settings sanitization idempotence: sanitize(sanitize(s)) == sanitize(s)
    let mut dirty = AppSettings {
        mode: "bogus".into(),
        target_value: f64::NAN,
        target_unit: "TB".into(),
        ratio: f64::INFINITY,
        structure: "explode".into(),
        min_part_faces: 999_999,
        min_ratio: -5.0,
        format: "exe".into(),
        theme: "neon".into(),
        viewer_bg: "rainbow".into(),
        language: "xx".into(),
        ui_mode: "ultra".into(),
        point_cloud_style: "space".into(),
        point_cloud_speed: "warp".into(),
        hotkeys: HashMap::new(),
        ..AppSettings::default()
    };
    dirty = dirty.sanitized();
    let again = dirty.clone().sanitized();
    assert_eq!(dirty, again, "AppSettings::sanitized MUST be idempotent");
    assert_eq!(dirty.ui_mode, "compact");
    assert_eq!(dirty.language, "zh-CN");
    assert_eq!(dirty.viewer_bg, "white");
    assert_eq!(dirty.hotkeys.get("isolate_selected").map(String::as_str), Some("F5"));

    // 2. Updater URL guard rejects backslash & dot-dot path traversal
    assert!(updater::validate_download_url(r"https://github.com/iziheng01-oss/MeshMate\evil.exe").is_err());
    assert!(updater::validate_download_url("https://github.com/iziheng01-oss/MeshMate/../../evil.exe").is_err());
    assert!(updater::validate_download_url("https://github.com/iziheng01-oss/MeshMate/releases/download/v5.3.2/MeshMate_5.3.2_x64-setup.exe").is_ok());

    // 3. Cross-file Version Sync Invariant: Cargo.toml == package.json == tauri.conf.json == src/main.js APP_VERSION
    let cargo_ver = env!("CARGO_PKG_VERSION");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let pkg: serde_json::Value = serde_json::from_str(&fs::read_to_string(root.join("package.json")).unwrap()).unwrap();
    let tconf: serde_json::Value = serde_json::from_str(&fs::read_to_string(root.join("src-tauri/tauri.conf.json")).unwrap()).unwrap();
    let main_js = fs::read_to_string(root.join("src/main.js")).unwrap();
    assert_eq!(pkg["version"].as_str(), Some(cargo_ver), "package.json version drift!");
    assert_eq!(tconf["version"].as_str(), Some(cargo_ver), "tauri.conf.json version drift!");
    assert!(main_js.contains(&format!("const APP_VERSION = '{cargo_ver}';")), "src/main.js APP_VERSION drift!");

    // 4. Multi-threaded parallel PNG round-trip matches raw RGBA exactly (including large >262k px parallel path)
    let (w, h) = (600u32, 500u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for i in 0..(w * h) as usize {
        rgba[i * 4] = (i % 251) as u8;
        rgba[i * 4 + 1] = ((i * 7) % 251) as u8;
        rgba[i * 4 + 2] = ((i * 13) % 251) as u8;
        rgba[i * 4 + 3] = 255;
    }
    let png = encode_rgba_png_bytes(w, h, &rgba, false).expect("parallel RGBA PNG encode");
    let dir = temp_test_dir("png_mt_rt");
    let p = dir.join("mt.png");
    fs::write(&p, &png).unwrap();
    let (dw, dh, dec) = png_fast::decode_png_rgba(&p).expect("decode multi-threaded PNG");
    assert_eq!((dw, dh), (w, h));
    assert_eq!(dec, rgba);
    let _ = fs::remove_dir_all(&dir);
}

// ===== v5.3.3 Property Tests: Shading Normals & Bulletproof Explorer Path Resolution =====

#[test]
fn prop_shading_normals_flat_smooth_and_auto_angle_thresholds() {
    // Two adjacent triangles sharing edge (0,0,0)-(1,0,0) with a 60° dihedral angle:
    // Tri 0 lies in XY plane (normal = (0,0,1))
    // Tri 1 tilts 60° toward +Z (normal = (0, -sin(60°), cos(60°)))
    let ang = 60.0_f32.to_radians();
    let pos = vec![
        [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 1.0, 0.0],
        [1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.5, -ang.cos(), -ang.sin()],
    ];
    let n_flat = viewer_engine::ViewerMesh::compute_normals_for_mode(&pos, "flat", 42.0);
    let n_smooth = viewer_engine::ViewerMesh::compute_normals_for_mode(&pos, "smooth", 42.0);
    let n_auto_30 = viewer_engine::ViewerMesh::compute_normals_for_mode(&pos, "auto", 30.0);
    let n_auto_80 = viewer_engine::ViewerMesh::compute_normals_for_mode(&pos, "auto", 80.0);

    // Flat: shared vertex (0,0,0) at index 0 & 4 keeps distinct face normals!
    let dot_flat = n_flat[0][0]*n_flat[4][0] + n_flat[0][1]*n_flat[4][1] + n_flat[0][2]*n_flat[4][2];
    assert!((dot_flat - 0.5).abs() < 1e-3, "flat normals should differ by 60° (cos=0.5), got {dot_flat}");

    // Smooth: shared vertex at index 0 & 4 MUST have identical averaged normal!
    let dot_smooth = n_smooth[0][0]*n_smooth[4][0] + n_smooth[0][1]*n_smooth[4][1] + n_smooth[0][2]*n_smooth[4][2];
    assert!(dot_smooth > 0.9999, "smooth normals must match at shared vertex, got dot={dot_smooth}");

    // Auto 30° (< half-angle 30° crease => wait: dihedral 60° -> angle to average is 30°!):
    // At 20° threshold (< 30°), edge stays sharp; at 80° threshold (> 30°), edge smooths!
    let n_auto_20 = viewer_engine::ViewerMesh::compute_normals_for_mode(&pos, "auto", 20.0);
    let dot_20 = n_auto_20[0][0]*n_auto_20[4][0] + n_auto_20[0][1]*n_auto_20[4][1] + n_auto_20[0][2]*n_auto_20[4][2];
    let dot_80 = n_auto_80[0][0]*n_auto_80[4][0] + n_auto_80[0][1]*n_auto_80[4][1] + n_auto_80[0][2]*n_auto_80[4][2];
    assert!((dot_20 - 0.5).abs() < 1e-3, "auto 20° must split 60° crease, got dot={dot_20}");
    assert!(dot_80 > 0.9999, "auto 80° must smooth 60° crease, got dot={dot_80}");
    assert_eq!(n_auto_30.len(), pos.len());

    // recompute_normals returns exact 12 bytes/vert matching vertex count
    let mut mesh = viewer_engine::ViewerMesh::from_raw_positions(pos.clone(), "STL".into(), "t".into(), 0).unwrap();
    let bytes = mesh.recompute_normals("smooth", 42.0);
    assert_eq!(bytes.len(), pos.len() * 12);
}

#[test]
fn prop_explorer_locate_spaces_commas_unc_and_deleted_parent_fallback() {
    let dir = temp_test_dir("explorer_locate");
    let sub = dir.join("My Folder, V2 中文");
    fs::create_dir_all(&sub).unwrap();
    let f = sub.join("model, part 1 (final).stl");
    fs::write(&f, b"dummy").unwrap();

    // 1. Existing file with spaces, commas, parentheses & Chinese -> select_file=true, fallback=false, no \\?\ prefix!
    let (resolved, is_file, fb) = resolve_explorer_target(&f).expect("resolve file with spaces & commas");
    assert!(is_file && !fb);
    assert!(!resolved.to_string_lossy().starts_with(r"\\?\"));
    assert_eq!(resolved.file_name(), f.file_name());

    // 2. Forward-slash and \\?\ prefixed input normalized cleanly
    let fwd = PathBuf::from(f.to_string_lossy().replace('\\', "/"));
    let (r2, is_f2, fb2) = resolve_explorer_target(&fwd).expect("resolve forward-slash path");
    assert!(is_f2 && !fb2 && r2 == resolved);

    // 3. Deleted file falls back to existing parent directory with fallback_parent=true!
    let missing = sub.join("deleted_output_lite.stl");
    let (r3, is_f3, fb3) = resolve_explorer_target(&missing).expect("fallback to parent dir");
    assert!(!is_f3 && fb3);
    assert_eq!(r3, canonical_clean_path(&sub));

    // 4. Settings shading_mode & auto_smooth_deg sanitization
    let s = AppSettings { shading_mode: "bogus".into(), auto_smooth_deg: f64::NAN, ..AppSettings::default() }.sanitized();
    assert_eq!(s.shading_mode, "auto");
    assert_eq!(s.auto_smooth_deg, 42.0);
    let s2 = AppSettings { shading_mode: "flat".into(), auto_smooth_deg: 250.0, ..AppSettings::default() }.sanitized();
    assert_eq!(s2.shading_mode, "flat");
    assert_eq!(s2.auto_smooth_deg, 180.0);

    let _ = fs::remove_dir_all(&dir);
}
