use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fs::{self, File};
use std::hash::{BuildHasherDefault, Hasher};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrd};

#[derive(Default)]
struct FxHash(u64);
impl Hasher for FxHash {
    #[inline] fn finish(&self) -> u64 { self.0 }
    #[inline] fn write(&mut self, bytes: &[u8]) {
        for &b in bytes { self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x517cc1b727220a95); }
    }
    #[inline] fn write_u32(&mut self, i: u32) { self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95); }
    #[inline] fn write_i64(&mut self, i: i64) { self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95); }
}
type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHash>>;
type FastSet<K> = HashSet<K, BuildHasherDefault<FxHash>>;

pub const STL_HEADER_BYTES: u64 = 84;
pub const STL_TRI_BYTES: u64 = 50;
const WIN_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Debug, Clone)]
pub struct FastStlOutcome {
    pub output_path: PathBuf,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub orig_faces: usize,
    pub final_faces: usize,
    pub actual_ratio: f64,
    pub saved_percent: f64,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub verts: Vec<[f64; 3]>,
    pub tris: Vec<[u32; 3]>,
}

pub fn sanitize_filename(name: &str, fallback: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || c <= '\x1f' { '_' } else { c })
        .collect::<String>()
        .trim_matches(|c| c == ' ' || c == '.')
        .to_string();
    if s.is_empty() { return fallback.into(); }
    if WIN_RESERVED.contains(&s.split('.').next().unwrap_or(&s).to_ascii_uppercase().as_str()) {
        s.insert(0, '_');
    }
    s
}

pub fn format_bytes_short(n: u64) -> String {
    if n >= 1 << 30 {
        format!("{:.2}", n as f64 / (1u64 << 30) as f64).trim_end_matches('0').trim_end_matches('.').to_string() + "GB"
    } else if n >= 1 << 20 {
        let v = n as f64 / (1u64 << 20) as f64;
        if v < 10.0 { format!("{v:.1}MB") } else { format!("{}MB", v.round() as u64) }
    } else if n >= 1024 {
        format!("{}KB", (n as f64 / 1024.0).round() as u64)
    } else {
        format!("{n}B")
    }
}

pub fn canonical_clean_path(p: &Path) -> PathBuf {
    let abs = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        abs
    }
}

pub fn resolve_output_path(
    input_path: &Path, output_dir: &Path, ext: &str, suffix_tpl: &str, final_bytes: u64, actual_ratio: f64,
) -> PathBuf {
    resolve_output_path_multi(&[input_path.to_path_buf()], None, output_dir, ext, suffix_tpl, final_bytes, actual_ratio)
}

pub fn resolve_output_path_multi(
    inputs: &[PathBuf], stem_override: Option<&str>, output_dir: &Path, ext: &str,
    suffix_tpl: &str, final_bytes: u64, actual_ratio: f64,
) -> PathBuf {
    let r_tag = format!("r{actual_ratio:.2}").trim_end_matches('0').trim_end_matches('.').to_string();
    let raw = suffix_tpl.replace("{size}", &format_bytes_short(final_bytes)).replace("{ratio}", &r_tag);
    let suffix = if raw.is_empty() { String::new() } else { sanitize_filename(&raw, "") };
    let stem = stem_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_filename(s, "merged"))
        .or_else(|| inputs.first()?.file_stem().map(|s| sanitize_filename(&s.to_string_lossy(), "model")))
        .unwrap_or_else(|| "model".into());
    let in_norms: HashSet<String> = inputs.iter().map(|p| canonical_clean_path(p).to_string_lossy().to_lowercase()).collect();
    let cand = output_dir.join(format!("{stem}{suffix}.{ext}"));
    if !in_norms.contains(&canonical_clean_path(&cand).to_string_lossy().to_lowercase()) { return cand; }
    for i in 1u32.. {
        let alt = output_dir.join(format!("{stem}{suffix}_{i}.{ext}"));
        if !in_norms.contains(&canonical_clean_path(&alt).to_string_lossy().to_lowercase()) && !alt.exists() {
            return alt;
        }
    }
    unreachable!()
}

/// Strictly detect and parse one or more Binary STL buffers into a single welded mesh.
pub fn parse_binary_stl(bytes: &[u8]) -> Option<Mesh> {
    parse_binary_stl_slices(&[bytes])
}

pub fn parse_binary_stl_slices(slices: &[&[u8]]) -> Option<Mesh> {
    if slices.is_empty() { return None; }
    let mut total_tris = 0usize;
    for &bytes in slices {
        if bytes.len() < 84 { return None; }
        let tc = u32::from_le_bytes(bytes[80..84].try_into().ok()?) as usize;
        if tc == 0 || 84usize.checked_add(tc.checked_mul(50)?) != Some(bytes.len()) { return None; }
        if bytes[..6].eq_ignore_ascii_case(b"solid ")
            && bytes[84..bytes.len().min(512)].windows(5).any(|w| w.eq_ignore_ascii_case(b"facet"))
        {
            return None;
        }
        total_tris = total_tris.checked_add(tc)?;
    }
    let (mut vmap, mut verts, mut tris, mut seen) = (
        FastMap::with_capacity_and_hasher(total_tris, Default::default()), Vec::with_capacity(total_tris / 2 + 16),
        Vec::with_capacity(total_tris), FastSet::with_capacity_and_hasher(total_tris, Default::default()),
    );
    for &bytes in slices {
        let tri_count = u32::from_le_bytes(bytes[80..84].try_into().ok()?) as usize;
        let rf = |o: usize| -> Option<f64> {
            let v = f32::from_le_bytes(bytes[o..o + 4].try_into().ok()?) as f64;
            v.is_finite().then_some(v)
        };
        for t in 0..tri_count {
            let b = 96 + t * 50;
            let mut idx = [0u32; 3];
            for k in 0..3 {
                let p = [rf(b + k * 12)?, rf(b + k * 12 + 4)?, rf(b + k * 12 + 8)?];
                let key = ((p[0] * 1e6).round() as i64, (p[1] * 1e6).round() as i64, (p[2] * 1e6).round() as i64);
                idx[k] = *vmap.entry(key).or_insert_with(|| { let id = verts.len() as u32; verts.push(p); id });
            }
            if idx[0] == idx[1] || idx[1] == idx[2] || idx[2] == idx[0] { continue; }
            let mut canon = idx;
            canon.sort_unstable();
            if seen.insert(canon) { tris.push(idx); }
        }
    }
    (!tris.is_empty()).then_some(Mesh { verts, tris })
}

pub fn write_binary_stl(path: &Path, mesh: &Mesh) -> Result<u64, String> {
    if let Some(p) = path.parent() { fs::create_dir_all(p).map_err(|e| format!("无法创建输出目录: {e}"))?; }
    let tmp = path.with_extension("stl.meshlite_tmp");
    {
        let mut w = BufWriter::with_capacity(1 << 18, File::create(&tmp).map_err(|e| e.to_string())?);
        let mut hdr = [0u8; 80];
        hdr[..29].copy_from_slice(b"MeshLite v2.0 pure white mesh");
        w.write_all(&hdr).and_then(|_| w.write_all(&(mesh.tris.len() as u32).to_le_bytes())).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 50];
        for &[a, b, c] in &mesh.tris {
            let (pa, pb, pc) = (mesh.verts[a as usize], mesh.verts[b as usize], mesh.verts[c as usize]);
            let n = tri_normal(pa, pb, pc);
            for (s, v) in [n[0], n[1], n[2], pa[0], pa[1], pa[2], pb[0], pb[1], pb[2], pc[0], pc[1], pc[2]].iter().enumerate() {
                buf[s * 4..s * 4 + 4].copy_from_slice(&(*v as f32).to_le_bytes());
            }
            buf[48] = 0; buf[49] = 0;
            w.write_all(&buf).map_err(|e| e.to_string())?;
        }
        w.flush().map_err(|e| e.to_string())?;
    }
    let _ = fs::remove_file(path);
    fs::rename(&tmp, path).map_err(|e| { let _ = fs::remove_file(&tmp); format!("写入输出文件失败: {e}") })?;
    Ok(STL_HEADER_BYTES + STL_TRI_BYTES * mesh.tris.len() as u64)
}

#[inline] fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
#[inline] fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
#[inline] fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] { [a[1]*b[2] - a[2]*b[1], a[2]*b[0] - a[0]*b[2], a[0]*b[1] - a[1]*b[0]] }
#[inline] fn tri_normal(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let n = cross3(sub3(b, a), sub3(c, a));
    let l = dot3(n, n).sqrt();
    if l > 1e-18 { [n[0] / l, n[1] / l, n[2] / l] } else { [0.0; 3] }
}

type Q = [f64; 10];
#[inline] fn q_plane(n: [f64; 3], d: f64, w: f64) -> Q {
    let (a, b, c) = (n[0], n[1], n[2]);
    [a*a*w, a*b*w, a*c*w, a*d*w, b*b*w, b*c*w, b*d*w, c*c*w, c*d*w, d*d*w]
}
#[inline] fn q_add(x: Q, y: Q) -> Q { std::array::from_fn(|i| x[i] + y[i]) }
#[inline] fn q_eval(q: &Q, p: [f64; 3]) -> f64 {
    let (x, y, z) = (p[0], p[1], p[2]);
    (q[0]*x*x + 2.0*q[1]*x*y + 2.0*q[2]*x*z + 2.0*q[3]*x + q[4]*y*y + 2.0*q[5]*y*z + 2.0*q[6]*y + q[7]*z*z + 2.0*q[8]*z + q[9]).max(0.0)
}

fn best_pos(q: &Q, pu: [f64; 3], pv: [f64; 3]) -> ([f64; 3], f64) {
    let mid = [(pu[0] + pv[0]) * 0.5, (pu[1] + pv[1]) * 0.5, (pu[2] + pv[2]) * 0.5];
    let (mut bp, mut bc) = (mid, q_eval(q, mid));
    for p in [pu, pv] { let c = q_eval(q, p); if c < bc { bc = c; bp = p; } }
    let (a, b, c, d, e, f, g, h, i) = (q[0], q[1], q[2], q[3], q[4], q[5], q[6], q[7], q[8]);
    let det = a*(e*h - f*f) - b*(b*h - f*c) + c*(b*f - e*c);
    if det.abs() > 1e-12 {
        let opt = [
            (-d*(e*h - f*f) - b*(-g*h + f*i) + c*(-g*f + e*i)) / det,
            (a*(-g*h + f*i) + d*(b*h - f*c) + c*(-b*i + g*c)) / det,
            (a*(-e*i + g*f) - b*(-b*i + g*c) - d*(b*f - e*c)) / det,
        ];
        if opt.iter().all(|v| v.is_finite()) && dot3(sub3(opt, mid), sub3(opt, mid)) <= dot3(sub3(pu, pv), sub3(pu, pv)).max(1e-12) * 4.0 {
            let cost = q_eval(q, opt);
            if cost < bc { return (opt, cost); }
        }
    }
    (bp, bc)
}

#[derive(Clone, Copy)]
struct Cand { cost: f64, u: u32, v: u32, vu: u32, vv: u32 }
impl PartialEq for Cand { fn eq(&self, o: &Self) -> bool { self.cost.to_bits() == o.cost.to_bits() } }
impl Eq for Cand {}
impl PartialOrd for Cand { fn partial_cmp(&self, o: &Self) -> Option<Ordering> { Some(self.cmp(o)) } }
impl Ord for Cand {
    fn cmp(&self, o: &Self) -> Ordering { o.cost.total_cmp(&self.cost).then(o.u.cmp(&self.u)).then(o.v.cmp(&self.v)) }
}

#[inline]
fn find_root(p: &mut [u32], mut x: u32) -> u32 {
    while p[x as usize] != x { p[x as usize] = p[p[x as usize] as usize]; x = p[x as usize]; }
    x
}

pub fn decimate_qem(mesh: &Mesh, target_tris: usize, cancel: &AtomicBool) -> Mesh {
    let p1 = qem_pass(mesh, target_tris, 0.1, cancel);
    if p1.tris.len() > target_tris && !cancel.load(AtomicOrd::Relaxed) { qem_pass(&p1, target_tris, -1.01, cancel) } else { p1 }
}

fn qem_pass(mesh: &Mesh, target_tris: usize, min_dot: f64, cancel: &AtomicBool) -> Mesh {
    let orig = mesh.tris.len();
    if target_tris >= orig || orig <= 1 { return compact_mesh(&mesh.verts, &mesh.tris); }
    let nv = mesh.verts.len();
    let (mut verts, mut tris, mut alive) = (mesh.verts.clone(), mesh.tris.clone(), vec![true; orig]);
    let (mut qs, mut v_tris, mut e_cnt) = (vec![[0.0; 10]; nv], vec![Vec::new(); nv], FastMap::with_capacity_and_hasher(orig * 3 / 2, Default::default()));

    for (ti, &[a, b, c]) in tris.iter().enumerate() {
        let cr = cross3(sub3(verts[b as usize], verts[a as usize]), sub3(verts[c as usize], verts[a as usize]));
        let a2 = dot3(cr, cr).sqrt();
        if a2 > 1e-18 {
            let n = [cr[0] / a2, cr[1] / a2, cr[2] / a2];
            let q = q_plane(n, -dot3(n, verts[a as usize]), a2.max(1e-12));
            for v in [a, b, c] { qs[v as usize] = q_add(qs[v as usize], q); }
        }
        for v in [a, b, c] { v_tris[v as usize].push(ti as u32); }
        for (x, y) in [(a, b), (b, c), (c, a)] { *e_cnt.entry(if x < y { (x, y) } else { (y, x) }).or_insert(0u32) += 1; }
    }
    for (&(u, v), &cnt) in &e_cnt {
        if cnt != 1 { continue; }
        if let Some(&ti) = v_tris[u as usize].iter().find(|&&ti| tris[ti as usize].contains(&v)) {
            let [a, b, c] = tris[ti as usize];
            let ed = sub3(verts[v as usize], verts[u as usize]);
            let bn = cross3(ed, tri_normal(verts[a as usize], verts[b as usize], verts[c as usize]));
            let bl = dot3(bn, bn).sqrt();
            if bl > 1e-18 {
                let n = [bn[0] / bl, bn[1] / bl, bn[2] / bl];
                let bq = q_plane(n, -dot3(n, verts[u as usize]), dot3(ed, ed).sqrt() * 10.0);
                qs[u as usize] = q_add(qs[u as usize], bq);
                qs[v as usize] = q_add(qs[v as usize], bq);
            }
        }
    }

    let (mut parent, mut ver): (Vec<u32>, Vec<u32>) = ((0..nv as u32).collect(), vec![0; nv]);
    let mut heap = BinaryHeap::with_capacity(e_cnt.len());
    for &(u, v) in e_cnt.keys() {
        let (_, cost) = best_pos(&q_add(qs[u as usize], qs[v as usize]), verts[u as usize], verts[v as usize]);
        if cost.is_finite() { heap.push(Cand { cost, u, v, vu: 0, vv: 0 }); }
    }
    let (mut live, mut nbrs, mut steps) = (orig, Vec::with_capacity(32), 0usize);
    while live > target_tris {
        if (steps & 4095) == 0 && cancel.load(AtomicOrd::Relaxed) { break; }
        steps += 1;
        let Some(c) = heap.pop() else { break };
        let (u, v) = (find_root(&mut parent, c.u), find_root(&mut parent, c.v));
        if u == v || ver[u as usize] != c.vu || ver[v as usize] != c.vv { continue; }
        let q_sum = q_add(qs[u as usize], qs[v as usize]);
        let (np, _) = best_pos(&q_sum, verts[u as usize], verts[v as usize]);

        let (mut flip, mut killed) = (false, 0usize);
        'chk: for &vid in &[u, v] {
            for &ti in &v_tris[vid as usize] {
                if !alive[ti as usize] { continue; }
                let [a, b, c] = tris[ti as usize];
                if (a == u || b == u || c == u) && (a == v || b == v || c == v) { if vid == u { killed += 1; } continue; }
                if min_dot > -1.0 {
                    let old_n = tri_normal(verts[a as usize], verts[b as usize], verts[c as usize]);
                    let mv = |x: u32| if x == u || x == v { np } else { verts[x as usize] };
                    if dot3(old_n, tri_normal(mv(a), mv(b), mv(c))) < min_dot { flip = true; break 'chk; }
                }
            }
        }
        if flip || killed >= live { continue; }

        verts[u as usize] = np; qs[u as usize] = q_sum; parent[v as usize] = u;
        ver[u as usize] = ver[u as usize].wrapping_add(1); ver[v as usize] = ver[v as usize].wrapping_add(1);
        let moved = std::mem::take(&mut v_tris[v as usize]);
        v_tris[u as usize].extend(moved);
        nbrs.clear();
        let mut wr = 0;
        for rd in 0..v_tris[u as usize].len() {
            let ti = v_tris[u as usize][rd];
            if !alive[ti as usize] { continue; }
            let t = &mut tris[ti as usize];
            for k in 0..3 { if t[k] == v { t[k] = u; } }
            if t[0] == t[1] || t[1] == t[2] || t[2] == t[0] { alive[ti as usize] = false; live -= 1; }
            else {
                v_tris[u as usize][wr] = ti; wr += 1;
                for &w in t.iter() { if w != u { nbrs.push(w); } }
            }
        }
        v_tris[u as usize].truncate(wr);
        nbrs.sort_unstable(); nbrs.dedup();
        let vu = ver[u as usize];
        for &w in &nbrs {
            let (_, cost) = best_pos(&q_add(qs[u as usize], qs[w as usize]), verts[u as usize], verts[w as usize]);
            if cost.is_finite() { heap.push(Cand { cost, u, v: w, vu, vv: ver[w as usize] }); }
        }
    }
    let kept: Vec<[u32; 3]> = tris.into_iter().enumerate().filter_map(|(i, t)| alive[i].then_some(t)).collect();
    compact_mesh(&verts, &kept)
}

pub fn compact_mesh(verts: &[[f64; 3]], tris: &[[u32; 3]]) -> Mesh {
    let (mut remap, mut ov, mut ot) = (vec![u32::MAX; verts.len()], Vec::with_capacity(verts.len()), Vec::with_capacity(tris.len()));
    for &[a, b, c] in tris {
        if a == b || b == c || c == a { continue; }
        let mut t = [0u32; 3];
        for (k, v) in [a, b, c].into_iter().enumerate() {
            let slot = &mut remap[v as usize];
            if *slot == u32::MAX { *slot = ov.len() as u32; ov.push(verts[v as usize]); }
            t[k] = *slot;
        }
        ot.push(t);
    }
    Mesh { verts: ov, tris: ot }
}

pub fn run_fast_binary_stl(
    input_path: &Path, output_dir: &Path, suffix: &str, mode: &str,
    target_bytes: u64, ratio: f64, min_ratio: f64, cancel: &AtomicBool,
) -> Option<Result<FastStlOutcome, String>> {
    run_fast_binary_stl_multi(&[input_path.to_path_buf()], None, output_dir, suffix, mode, target_bytes, ratio, min_ratio, cancel)
}

pub fn run_fast_binary_stl_multi(
    inputs: &[PathBuf], merged_stem: Option<&str>, output_dir: &Path, suffix: &str, mode: &str,
    target_bytes: u64, ratio: f64, min_ratio: f64, cancel: &AtomicBool,
) -> Option<Result<FastStlOutcome, String>> {
    if inputs.is_empty() { return Some(Err("输入文件列表为空".into())); }
    let mut bufs = Vec::with_capacity(inputs.len());
    for p in inputs {
        match fs::read(p) {
            Ok(b) => bufs.push(b),
            Err(e) => return Some(Err(format!("无法读取输入文件 {}: {e}", p.display()))),
        }
    }
    let input_bytes: u64 = bufs.iter().map(|b| b.len() as u64).sum();
    let slices: Vec<&[u8]> = bufs.iter().map(|b| b.as_slice()).collect();
    let mesh = parse_binary_stl_slices(&slices)?;
    let (orig_faces, min_r) = (mesh.tris.len(), min_ratio.clamp(0.001, 0.5));
    let floor_tris = ((orig_faces as f64) * min_r).ceil().max(1.0) as usize;
    let mut note = String::new();
    let target_tris = if mode == "ratio" {
        ((orig_faces as f64) * ratio.clamp(0.0005, 1.0)).round().max(1.0) as usize
    } else {
        let max_t = if target_bytes >= 134 { ((target_bytes - 84) / 50) as usize } else { 0 };
        if orig_faces <= max_t { note = "清洗白模后已小于目标大小，无需减面".into(); orig_faces }
        else if max_t < floor_tris { note = format!("已达最小安全比率({min_r})，无法继续压至目标大小"); floor_tris }
        else { max_t }
    };
    let final_mesh = if target_tris >= orig_faces { mesh } else { decimate_qem(&mesh, target_tris, cancel) };
    if cancel.load(AtomicOrd::Relaxed) { return Some(Err("已手动停止".into())); }
    let final_faces = final_mesh.tris.len();
    let out_bytes = STL_HEADER_BYTES + STL_TRI_BYTES * final_faces as u64;
    let actual_ratio = (final_faces as f64 / orig_faces.max(1) as f64).min(1.0);
    let out_path = resolve_output_path_multi(inputs, merged_stem, output_dir, "stl", suffix, out_bytes, actual_ratio);
    Some(write_binary_stl(&out_path, &final_mesh).map(|written| FastStlOutcome {
        output_path: out_path, input_bytes, output_bytes: written, orig_faces, final_faces,
        actual_ratio: (actual_ratio * 10000.0).round() / 10000.0,
        saved_percent: if input_bytes > 0 { (((input_bytes as f64 - written as f64) / input_bytes as f64) * 10000.0).round() / 100.0 } else { 0.0 },
        note,
    }))
}
