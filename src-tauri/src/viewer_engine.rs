use crate::stl_fast::{canonical_clean_path, parse_binary_stl};
use flate2::read::DeflateDecoder;
use std::collections::HashMap;
use std::fs;
use std::hash::{BuildHasherDefault, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Default)]
struct FxH(u64);
impl Hasher for FxH {
    #[inline] fn finish(&self) -> u64 { self.0 }
    #[inline] fn write(&mut self, bytes: &[u8]) {
        for &b in bytes { self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x517cc1b727220a95); }
    }
    #[inline] fn write_i64(&mut self, i: i64) { self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517cc1b727220a95); }
}

#[derive(Clone, Copy)]
pub struct BvhNode {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub left_or_first: u32,
    pub count: u32,
}

pub struct FlatBvh {
    pub nodes: Vec<BvhNode>,
    pub tri_indices: Vec<u32>,
}

pub struct ViewerMesh {
    /// Non-indexed flat triangle positions: length = tri_count * 3
    pub pos: Vec<[f32; 3]>,
    /// Per-corner normals (smooth with 42° crease split): length = tri_count * 3
    pub nrm: Vec<[f32; 3]>,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    pub bvh: FlatBvh,
    pub format: String,
    pub file_bytes: u64,
    pub name: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MoldCheckStats {
    pub front_pct: f64,
    pub back_pct: f64,
    pub zero_pct: f64,
    pub trapped_pct: f64,
    pub tri_count: usize,
    pub elapsed_ms: f64,
}

#[inline] fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] { [a[0]-b[0], a[1]-b[1], a[2]-b[2]] }
#[inline] fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] { [a[0]+b[0], a[1]+b[1], a[2]+b[2]] }
#[inline] fn scale(a: [f32; 3], s: f32) -> [f32; 3] { [a[0]*s, a[1]*s, a[2]*s] }
#[inline] fn dot(a: [f32; 3], b: [f32; 3]) -> f32 { a[0]*b[0] + a[1]*b[1] + a[2]*b[2] }
#[inline] fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1]*b[2] - a[2]*b[1], a[2]*b[0] - a[0]*b[2], a[0]*b[1] - a[1]*b[0]]
}
#[inline] fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt();
    if l > 1e-12 { [a[0]/l, a[1]/l, a[2]/l] } else { [0.0, 0.0, 1.0] }
}

impl FlatBvh {
    pub fn build(pos: &[[f32; 3]]) -> Self {
        let n = pos.len() / 3;
        if n == 0 {
            return Self { nodes: Vec::new(), tri_indices: Vec::new() };
        }
        let mut tri_indices: Vec<u32> = (0..n as u32).collect();
        let mut centroids: Vec<[f32; 3]> = Vec::with_capacity(n);
        let mut tri_min: Vec<[f32; 3]> = Vec::with_capacity(n);
        let mut tri_max: Vec<[f32; 3]> = Vec::with_capacity(n);
        for i in 0..n {
            let (a, b, c) = (pos[i*3], pos[i*3+1], pos[i*3+2]);
            let mn = [a[0].min(b[0]).min(c[0]), a[1].min(b[1]).min(c[1]), a[2].min(b[2]).min(c[2])];
            let mx = [a[0].max(b[0]).max(c[0]), a[1].max(b[1]).max(c[1]), a[2].max(b[2]).max(c[2])];
            tri_min.push(mn);
            tri_max.push(mx);
            centroids.push([(mn[0]+mx[0])*0.5, (mn[1]+mx[1])*0.5, (mn[2]+mx[2])*0.5]);
        }
        let mut nodes = Vec::with_capacity(n.min(1 << 20));
        nodes.push(BvhNode { min: [0.0; 3], max: [0.0; 3], left_or_first: 0, count: n as u32 });
        Self::subdivide(0, 0, &mut nodes, &mut tri_indices, &centroids, &tri_min, &tri_max);
        Self { nodes, tri_indices }
    }

    fn subdivide(
        idx: usize, depth: u8, nodes: &mut Vec<BvhNode>, indices: &mut [u32],
        centroids: &[[f32; 3]], tmin: &[[f32; 3]], tmax: &[[f32; 3]],
    ) {
        let first = nodes[idx].left_or_first as usize;
        let count = nodes[idx].count as usize;
        let (mut bmin, mut bmax) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        let (mut cmin, mut cmax) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for &ti in &indices[first..first+count] {
            let (mn, mx, ct) = (tmin[ti as usize], tmax[ti as usize], centroids[ti as usize]);
            for k in 0..3 {
                if mn[k] < bmin[k] { bmin[k] = mn[k]; }
                if mx[k] > bmax[k] { bmax[k] = mx[k]; }
                if ct[k] < cmin[k] { cmin[k] = ct[k]; }
                if ct[k] > cmax[k] { cmax[k] = ct[k]; }
            }
        }
        nodes[idx].min = bmin;
        nodes[idx].max = bmax;
        // Depth cap 56 guarantees traversal stack (size 64) can NEVER overflow or drop subtrees.
        if count <= 6 || depth >= 56 { return; }

        let ext = [cmax[0]-cmin[0], cmax[1]-cmin[1], cmax[2]-cmin[2]];
        let axis = if ext[0] >= ext[1] && ext[0] >= ext[2] { 0 } else if ext[1] >= ext[2] { 1 } else { 2 };
        if ext[axis] <= 1e-7 { return; }

        let mid = count / 2;
        indices[first..first+count].select_nth_unstable_by(mid, |&a, &b| {
            centroids[a as usize][axis].total_cmp(&centroids[b as usize][axis])
        });
        let left_idx = nodes.len();
        nodes.push(BvhNode { min: [0.0; 3], max: [0.0; 3], left_or_first: first as u32, count: mid as u32 });
        nodes.push(BvhNode { min: [0.0; 3], max: [0.0; 3], left_or_first: (first + mid) as u32, count: (count - mid) as u32 });
        nodes[idx].left_or_first = left_idx as u32;
        nodes[idx].count = 0;

        Self::subdivide(left_idx, depth + 1, nodes, indices, centroids, tmin, tmax);
        Self::subdivide(left_idx + 1, depth + 1, nodes, indices, centroids, tmin, tmax);
    }

    #[inline]
    fn hit_aabb(min: [f32; 3], max: [f32; 3], orig: [f32; 3], inv_d: [f32; 3], t_min: f32, t_max: f32) -> f32 {
        let mut lo = t_min;
        let mut hi = t_max;
        for k in 0..3 {
            let t0 = (min[k] - orig[k]) * inv_d[k];
            let t1 = (max[k] - orig[k]) * inv_d[k];
            let (a, b) = if t0 < t1 { (t0, t1) } else { (t1, t0) };
            if a > lo { lo = a; }
            if b < hi { hi = b; }
            if hi < lo { return f32::INFINITY; }
        }
        lo
    }

    #[inline]
    fn hit_tri(p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], orig: [f32; 3], dir: [f32; 3], t_min: f32, t_max: f32) -> Option<f32> {
        let e1 = sub(p1, p0);
        let e2 = sub(p2, p0);
        let h = cross(dir, e2);
        let a = dot(e1, h);
        if a.abs() < 1e-10 { return None; }
        let f = 1.0 / a;
        let s = sub(orig, p0);
        let u = f * dot(s, h);
        if !(0.0..=1.0).contains(&u) { return None; }
        let q = cross(s, e1);
        let v = f * dot(dir, q);
        if v < 0.0 || u + v > 1.0 { return None; }
        let t = f * dot(e2, q);
        (t >= t_min && t <= t_max).then_some(t)
    }

    /// Closest ray hit in < 0.1 ms for click-to-measure picking.
    pub fn pick_ray(&self, pos: &[[f32; 3]], orig: [f32; 3], dir: [f32; 3]) -> Option<(f32, [f32; 3], u32)> {
        if self.nodes.is_empty() { return None; }
        let d = norm(dir);
        let inv = [
            if d[0].abs() > 1e-12 { 1.0 / d[0] } else { 1e12 },
            if d[1].abs() > 1e-12 { 1.0 / d[1] } else { 1e12 },
            if d[2].abs() > 1e-12 { 1.0 / d[2] } else { 1e12 },
        ];
        let mut best_t = f32::INFINITY;
        let mut best_tri = 0u32;
        let mut stack = [0u32; 64];
        let mut sp = 0usize;
        if Self::hit_aabb(self.nodes[0].min, self.nodes[0].max, orig, inv, 1e-6, best_t) < best_t {
            stack[0] = 0; sp = 1;
        }
        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            if node.count > 0 {
                let f = node.left_or_first as usize;
                for &ti in &self.tri_indices[f..f + node.count as usize] {
                    let b = ti as usize * 3;
                    if let Some(t) = Self::hit_tri(pos[b], pos[b+1], pos[b+2], orig, d, 1e-6, best_t) {
                        best_t = t;
                        best_tri = ti;
                    }
                }
            } else {
                let l = node.left_or_first as usize;
                let r = l + 1;
                let dl = Self::hit_aabb(self.nodes[l].min, self.nodes[l].max, orig, inv, 1e-6, best_t);
                let dr = Self::hit_aabb(self.nodes[r].min, self.nodes[r].max, orig, inv, 1e-6, best_t);
                if dl < dr {
                    if dr < best_t && sp < 64 { stack[sp] = r as u32; sp += 1; }
                    if dl < best_t && sp < 64 { stack[sp] = l as u32; sp += 1; }
                } else {
                    if dl < best_t && sp < 64 { stack[sp] = l as u32; sp += 1; }
                    if dr < best_t && sp < 64 { stack[sp] = r as u32; sp += 1; }
                }
            }
        }
        best_t.is_finite().then(|| (best_t, add(orig, scale(d, best_t)), best_tri))
    }

    /// Fast early-exit shadow ray for MoldCheck Pro true undercut detection.
    pub fn any_hit(&self, pos: &[[f32; 3]], orig: [f32; 3], dir: [f32; 3], t_min: f32, skip_tri: u32) -> bool {
        if self.nodes.is_empty() { return false; }
        let inv = [
            if dir[0].abs() > 1e-12 { 1.0 / dir[0] } else { 1e12 },
            if dir[1].abs() > 1e-12 { 1.0 / dir[1] } else { 1e12 },
            if dir[2].abs() > 1e-12 { 1.0 / dir[2] } else { 1e12 },
        ];
        let mut stack = [0u32; 64];
        let mut sp = 0usize;
        if Self::hit_aabb(self.nodes[0].min, self.nodes[0].max, orig, inv, t_min, f32::INFINITY).is_finite() {
            stack[0] = 0; sp = 1;
        }
        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            if node.count > 0 {
                let f = node.left_or_first as usize;
                for &ti in &self.tri_indices[f..f + node.count as usize] {
                    if ti == skip_tri { continue; }
                    let b = ti as usize * 3;
                    if Self::hit_tri(pos[b], pos[b+1], pos[b+2], orig, dir, t_min, f32::INFINITY).is_some() {
                        return true;
                    }
                }
            } else {
                let l = node.left_or_first as usize;
                let r = l + 1;
                if Self::hit_aabb(self.nodes[l].min, self.nodes[l].max, orig, inv, t_min, f32::INFINITY).is_finite() && sp < 64 {
                    stack[sp] = l as u32; sp += 1;
                }
                if Self::hit_aabb(self.nodes[r].min, self.nodes[r].max, orig, inv, t_min, f32::INFINITY).is_finite() && sp < 64 {
                    stack[sp] = r as u32; sp += 1;
                }
            }
        }
        false
    }
}

impl ViewerMesh {
    /// Compute per-corner vertex normals for `"flat"`, `"smooth"`, or `"auto"` (crease angle in degrees).
    pub fn compute_normals_for_mode(pos: &[[f32; 3]], mode: &str, auto_deg: f32) -> Vec<[f32; 3]> {
        let tri_count = pos.len() / 3;
        if tri_count == 0 { return Vec::new(); }
        if mode == "flat" {
            let mut nrm = Vec::with_capacity(pos.len());
            for i in 0..tri_count {
                let fn_ = norm(cross(sub(pos[i*3+1], pos[i*3]), sub(pos[i*3+2], pos[i*3])));
                nrm.push(fn_); nrm.push(fn_); nrm.push(fn_);
            }
            return nrm;
        }
        // Single-pass smooth vertex normal accumulation (1 hash lookup per corner + 1 sqrt per unique vertex!)
        let mut face_nrm = Vec::with_capacity(tri_count);
        let mut vmap: HashMap<(i64, i64, i64), u32, BuildHasherDefault<FxH>> =
            HashMap::with_capacity_and_hasher(tri_count / 2 + 16, Default::default());
        let mut vsums: Vec<[f32; 3]> = Vec::with_capacity(tri_count / 2 + 16);
        let mut corner_vid: Vec<u32> = Vec::with_capacity(pos.len());
        for i in 0..tri_count {
            let (a, b, c) = (pos[i*3], pos[i*3+1], pos[i*3+2]);
            let cr = cross(sub(b, a), sub(c, a));
            face_nrm.push(norm(cr));
            for p in [a, b, c] {
                let key = ((p[0] as f64 * 1e5).round() as i64, (p[1] as f64 * 1e5).round() as i64, (p[2] as f64 * 1e5).round() as i64);
                let vid = *vmap.entry(key).or_insert_with(|| { let id = vsums.len() as u32; vsums.push([0.0; 3]); id });
                let acc = &mut vsums[vid as usize];
                acc[0] += cr[0]; acc[1] += cr[1]; acc[2] += cr[2];
                corner_vid.push(vid);
            }
        }
        for v in &mut vsums { *v = norm(*v); }
        let full_smooth = mode == "smooth";
        let deg = if auto_deg.is_finite() { auto_deg.clamp(0.0, 180.0) } else { 42.0 };
        let cos_crease: f32 = if full_smooth || deg >= 179.99 { -2.0 } else if deg <= 0.01 { 2.0 } else { deg.to_radians().cos() };
        let mut nrm = Vec::with_capacity(pos.len());
        for i in 0..tri_count {
            let fn_ = face_nrm[i];
            for k in 0..3 {
                let vn = vsums[corner_vid[i*3 + k] as usize];
                nrm.push(if dot(vn, fn_) >= cos_crease { vn } else { fn_ });
            }
        }
        nrm
    }

    /// Recompute normals in-place and return packed little-endian Float32 [nx,ny,nz] bytes (12B/vert).
    pub fn recompute_normals(&mut self, mode: &str, auto_deg: f32) -> Vec<u8> {
        self.nrm = Self::compute_normals_for_mode(&self.pos, mode, auto_deg);
        let mut out = Vec::with_capacity(self.nrm.len() * 12);
        let mut rec = [0u8; 12];
        for n in &self.nrm {
            rec[0..4].copy_from_slice(&n[0].to_le_bytes());
            rec[4..8].copy_from_slice(&n[1].to_le_bytes());
            rec[8..12].copy_from_slice(&n[2].to_le_bytes());
            out.extend_from_slice(&rec);
        }
        out
    }

    pub fn from_raw_positions(raw_pos: Vec<[f32; 3]>, format: String, name: String, file_bytes: u64) -> Result<Self, String> {
        // Finite Geometry Invariant: filter out any triangle with NaN/Inf vertices so bbox & BVH are always finite.
        let mut pos = Vec::with_capacity(raw_pos.len());
        let (mut bmin, mut bmax) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for ch in raw_pos.chunks_exact(3) {
            if ch.iter().all(|p| p[0].is_finite() && p[1].is_finite() && p[2].is_finite()) {
                for &p in ch {
                    for k in 0..3 {
                        if p[k] < bmin[k] { bmin[k] = p[k]; }
                        if p[k] > bmax[k] { bmax[k] = p[k]; }
                    }
                    pos.push(p);
                }
            }
        }
        if pos.len() < 3 { return Err("模型不包含有效三角面".into()); }
        let nrm = Self::compute_normals_for_mode(&pos, "auto", 42.0);
        let bvh = FlatBvh::build(&pos);
        Ok(Self { pos, nrm, bbox_min: bmin, bbox_max: bmax, bvh, format, file_bytes, name })
    }

    pub fn tri_count(&self) -> usize { self.pos.len() / 3 }

    /// Pack metadata JSON + aligned interleaved [px,py,pz,nx,ny,nz] Float32 buffer for zero-copy IPC.
    pub fn pack_gpu_response(&self, load_ms: f64) -> Vec<u8> {
        let meta = serde_json::json!({
            "triCount": self.tri_count(),
            "bboxMin": self.bbox_min,
            "bboxMax": self.bbox_max,
            "format": self.format,
            "fileBytes": self.file_bytes,
            "name": self.name,
            "loadMs": (load_ms * 10.0).round() / 10.0,
        }).to_string();
        let meta_bytes = meta.as_bytes();
        let aligned = (4 + meta_bytes.len() + 3) & !3;
        let mut out = Vec::with_capacity(aligned + self.pos.len() * 24);
        out.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(meta_bytes);
        out.resize(aligned, 0);
        let mut rec = [0u8; 24];
        for (p, n) in self.pos.iter().zip(self.nrm.iter()) {
            rec[0..4].copy_from_slice(&p[0].to_le_bytes());
            rec[4..8].copy_from_slice(&p[1].to_le_bytes());
            rec[8..12].copy_from_slice(&p[2].to_le_bytes());
            rec[12..16].copy_from_slice(&n[0].to_le_bytes());
            rec[16..20].copy_from_slice(&n[1].to_le_bytes());
            rec[20..24].copy_from_slice(&n[2].to_le_bytes());
            out.extend_from_slice(&rec);
        }
        out
    }

    /// Parallel Rust BVH MoldCheck Pro analysis (returns per-triangle zone flags + 4-zone area percentages).
    /// Zone codes: 0 = front clear (-Pull), 1 = back clear (+Pull), 2 = zero draft band, 3 = shadow undercut!
    pub fn analyze_moldcheck(&self, pull_dir: [f32; 3], draft_deg: f32, shadow_undercut: bool) -> (MoldCheckStats, Vec<u8>) {
        let t0 = Instant::now();
        let d = norm(pull_dir);
        let neg_d = [-d[0], -d[1], -d[2]];
        let sin_t = draft_deg.clamp(0.0, 45.0).to_radians().sin();
        let diag = sub(self.bbox_max, self.bbox_min);
        let eps = (dot(diag, diag).sqrt() * 2e-4).clamp(1e-4, 0.05);
        let n = self.tri_count();
        let mut flags = vec![0u8; n];
        let nw = std::thread::available_parallelism().map(|v| v.get()).unwrap_or(4).min(n.max(1));
        let chunk = (n + nw - 1) / nw;

        let mut totals = [0.0f64; 4]; // front, back, zero, trapped
        let partials: Vec<[f64; 4]> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(nw);
            for (ci, slice) in flags.chunks_mut(chunk.max(1)).enumerate() {
                let start = ci * chunk.max(1);
                let pos = &self.pos;
                let bvh = &self.bvh;
                handles.push(s.spawn(move || {
                    let mut acc = [0.0f64; 4];
                    for (off, flag_slot) in slice.iter_mut().enumerate() {
                        let ti = start + off;
                        let (a, b, c) = (pos[ti*3], pos[ti*3+1], pos[ti*3+2]);
                        let cr = cross(sub(b, a), sub(c, a));
                        let area = dot(cr, cr).sqrt() as f64 * 0.5;
                        let fn_ = norm(cr);
                        let dp = dot(fn_, d);
                        let code = if dp.abs() <= sin_t {
                            2u8
                        } else if dp < -sin_t {
                            if shadow_undercut {
                                let cen = [(a[0]+b[0]+c[0])/3.0, (a[1]+b[1]+c[1])/3.0, (a[2]+b[2]+c[2])/3.0];
                                let orig = add(cen, scale(fn_, eps));
                                if bvh.any_hit(pos, orig, neg_d, eps, ti as u32) { 3u8 } else { 0u8 }
                            } else { 0u8 }
                        } else if shadow_undercut {
                            let cen = [(a[0]+b[0]+c[0])/3.0, (a[1]+b[1]+c[1])/3.0, (a[2]+b[2]+c[2])/3.0];
                            let orig = add(cen, scale(fn_, eps));
                            if bvh.any_hit(pos, orig, d, eps, ti as u32) { 3u8 } else { 1u8 }
                        } else { 1u8 };
                        *flag_slot = code;
                        acc[code as usize] += area;
                    }
                    acc
                }));
            }
            handles.into_iter().map(|h| h.join().unwrap_or([0.0; 4])).collect()
        });
        for p in partials { for k in 0..4 { totals[k] += p[k]; } }
        let sum = totals.iter().sum::<f64>().max(1e-12);
        let pct = |v: f64| ((v / sum) * 1000.0).round() / 10.0;
        let stats = MoldCheckStats {
            front_pct: pct(totals[0]),
            back_pct: pct(totals[1]),
            zero_pct: pct(totals[2]),
            trapped_pct: pct(totals[3]),
            tri_count: n,
            elapsed_ms: (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0,
        };
        (stats, flags)
    }
}

// ---- Fast Native Format Parsers (Binary/ASCII STL, OBJ, GLB, 3MF) ----

fn parse_ascii_stl(bytes: &[u8]) -> Option<Vec<[f32; 3]>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut pos = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("vertex").or_else(|| t.strip_prefix("VERTEX")) {
            let mut it = rest.split_whitespace();
            let (Ok(x), Ok(y), Ok(z)) = (
                it.next()?.parse::<f32>(), it.next()?.parse::<f32>(), it.next()?.parse::<f32>(),
            ) else { continue };
            if x.is_finite() && y.is_finite() && z.is_finite() { pos.push([x, y, z]); }
        }
    }
    let rem = pos.len() % 3;
    pos.truncate(pos.len() - rem);
    (!pos.is_empty()).then_some(pos)
}

pub fn parse_obj_bytes(bytes: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    let text = String::from_utf8_lossy(bytes);
    let mut verts: Vec<[f32; 3]> = Vec::new();
    let mut pos: Vec<[f32; 3]> = Vec::new();
    let mut face_idx: Vec<usize> = Vec::with_capacity(8);
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("v ") {
            let mut it = rest.split_whitespace();
            if let (Some(sx), Some(sy), Some(sz)) = (it.next(), it.next(), it.next()) {
                if let (Ok(x), Ok(y), Ok(z)) = (sx.parse::<f32>(), sy.parse::<f32>(), sz.parse::<f32>()) {
                    verts.push([x, y, z]);
                }
            }
        } else if let Some(rest) = t.strip_prefix("f ") {
            face_idx.clear();
            for tok in rest.split_whitespace() {
                if let Some(vi_str) = tok.split('/').next() {
                    if let Ok(raw) = vi_str.parse::<isize>() {
                        let idx = if raw > 0 { (raw - 1) as usize } else { verts.len().wrapping_add_signed(raw) };
                        if idx < verts.len() { face_idx.push(idx); }
                    }
                }
            }
            if face_idx.len() >= 3 {
                let p0 = verts[face_idx[0]];
                for k in 1..face_idx.len() - 1 {
                    pos.push(p0);
                    pos.push(verts[face_idx[k]]);
                    pos.push(verts[face_idx[k + 1]]);
                }
            }
        }
    }
    if pos.is_empty() { Err("OBJ 未包含有效三角面".into()) } else { Ok(pos) }
}

fn mat4_mul(a: [f32; 16], b: [f32; 16]) -> [f32; 16] {
    let mut o = [0.0f32; 16];
    for c in 0..4 { for r in 0..4 {
        o[c*4+r] = a[r]*b[c*4] + a[4+r]*b[c*4+1] + a[8+r]*b[c*4+2] + a[12+r]*b[c*4+3];
    }}
    o
}
fn mat4_pt(m: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
    [m[0]*p[0]+m[4]*p[1]+m[8]*p[2]+m[12], m[1]*p[0]+m[5]*p[1]+m[9]*p[2]+m[13], m[2]*p[0]+m[6]*p[1]+m[10]*p[2]+m[14]]
}
fn node_local_mat(node: &serde_json::Value) -> [f32; 16] {
    if let Some(arr) = node.get("matrix").and_then(|v| v.as_array()) {
        if arr.len() == 16 {
            let mut m = [0.0f32; 16];
            for i in 0..16 { m[i] = arr[i].as_f64().unwrap_or(0.0) as f32; }
            return m;
        }
    }
    let t = node.get("translation").and_then(|v| v.as_array()).map(|a| [a[0].as_f64().unwrap_or(0.0) as f32, a[1].as_f64().unwrap_or(0.0) as f32, a[2].as_f64().unwrap_or(0.0) as f32]).unwrap_or([0.0; 3]);
    let s = node.get("scale").and_then(|v| v.as_array()).map(|a| [a[0].as_f64().unwrap_or(1.0) as f32, a[1].as_f64().unwrap_or(1.0) as f32, a[2].as_f64().unwrap_or(1.0) as f32]).unwrap_or([1.0; 3]);
    let q = node.get("rotation").and_then(|v| v.as_array()).map(|a| [a[0].as_f64().unwrap_or(0.0) as f32, a[1].as_f64().unwrap_or(0.0) as f32, a[2].as_f64().unwrap_or(0.0) as f32, a[3].as_f64().unwrap_or(1.0) as f32]).unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    [
        (1.0 - 2.0*(y*y + z*z))*s[0], (2.0*(x*y + z*w))*s[0], (2.0*(x*z - y*w))*s[0], 0.0,
        (2.0*(x*y - z*w))*s[1], (1.0 - 2.0*(x*x + z*z))*s[1], (2.0*(y*z + x*w))*s[1], 0.0,
        (2.0*(x*z + y*w))*s[2], (2.0*(y*z - x*w))*s[2], (1.0 - 2.0*(x*x + y*y))*s[2], 0.0,
        t[0], t[1], t[2], 1.0,
    ]
}

pub fn parse_glb_bytes(bytes: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    if bytes.len() < 20 || &bytes[0..4] != b"glTF" { return Err("无效 GLB 文件头".into()); }
    let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    if 20 + json_len > bytes.len() { return Err("GLB JSON 块截断".into()); }
    let doc: serde_json::Value = serde_json::from_slice(&bytes[20..20 + json_len]).map_err(|e| format!("GLB JSON 解析失败: {e}"))?;
    let bin_off = 20 + json_len;
    let bin = if bin_off + 8 <= bytes.len() && &bytes[bin_off+4..bin_off+8] == b"BIN\0" {
        let blen = u32::from_le_bytes(bytes[bin_off..bin_off+4].try_into().unwrap()) as usize;
        &bytes[bin_off+8 .. (bin_off+8+blen).min(bytes.len())]
    } else { return Err("GLB 缺少 BIN 数据块".into()); };

    let accessors = doc.get("accessors").and_then(|v| v.as_array()).ok_or("GLB 缺少 accessors")?;
    let bvs = doc.get("bufferViews").and_then(|v| v.as_array()).ok_or("GLB 缺少 bufferViews")?;
    let meshes = doc.get("meshes").and_then(|v| v.as_array()).ok_or("GLB 缺少 meshes")?;

    let read_acc = |idx: usize| -> Option<(&[u8], usize, usize, u64)> {
        let acc = accessors.get(idx)?;
        let bv = bvs.get(acc.get("bufferView")?.as_u64()? as usize)?;
        let off = bv.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize
            + acc.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let stride = bv.get("byteStride").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let cnt = acc.get("count")?.as_u64()? as usize;
        let ct = acc.get("componentType")?.as_u64()?;
        Some((bin.get(off..)?, cnt, stride, ct))
    };

    let mut mesh_mats: Vec<(usize, [f32; 16])> = Vec::new();
    let id_mat = [1.0,0.0,0.0,0.0, 0.0,1.0,0.0,0.0, 0.0,0.0,1.0,0.0, 0.0,0.0,0.0,1.0];
    if let Some(nodes) = doc.get("nodes").and_then(|v| v.as_array()) {
        let mut child_set = std::collections::HashSet::new();
        for nd in nodes {
            if let Some(ch) = nd.get("children").and_then(|v| v.as_array()) {
                for c in ch { if let Some(ci) = c.as_u64() { child_set.insert(ci as usize); } }
            }
        }
        let mut stack: Vec<(usize, [f32; 16], u16)> = (0..nodes.len()).filter(|i| !child_set.contains(i)).map(|i| (i, id_mat, 0)).collect();
        let mut visited_count = 0usize;
        let visit_cap = nodes.len().saturating_mul(8).max(64);
        while let Some((ni, pm, depth)) = stack.pop() {
            if ni >= nodes.len() || depth > 128 || visited_count >= visit_cap { continue; }
            visited_count += 1;
            let nd = &nodes[ni];
            let wm = mat4_mul(pm, node_local_mat(nd));
            if let Some(mi) = nd.get("mesh").and_then(|v| v.as_u64()) { mesh_mats.push((mi as usize, wm)); }
            if let Some(ch) = nd.get("children").and_then(|v| v.as_array()) {
                for c in ch {
                    if let Some(ci) = c.as_u64() {
                        if (ci as usize) < nodes.len() { stack.push((ci as usize, wm, depth + 1)); }
                    }
                }
            }
        }
    } else {
        for i in 0..meshes.len() { mesh_mats.push((i, id_mat)); }
    }

    let mut pos = Vec::new();
    for (mi, wm) in mesh_mats {
        let Some(prims) = meshes.get(mi).and_then(|m| m.get("primitives")).and_then(|v| v.as_array()) else { continue };
        for pr in prims {
            if pr.get("mode").and_then(|v| v.as_u64()).unwrap_or(4) != 4 { continue; }
            let Some(pi) = pr.get("attributes").and_then(|a| a.get("POSITION")).and_then(|v| v.as_u64()) else { continue };
            let Some((pbuf, pcnt, pstr, pct)) = read_acc(pi as usize) else { continue };
            if pct != 5126 { continue; }
            let step = if pstr == 0 { 12 } else { pstr };
            let get_p = |k: usize| -> Option<[f32; 3]> {
                let o = k * step;
                let x = f32::from_le_bytes(pbuf.get(o..o+4)?.try_into().ok()?);
                let y = f32::from_le_bytes(pbuf.get(o+4..o+8)?.try_into().ok()?);
                let z = f32::from_le_bytes(pbuf.get(o+8..o+12)?.try_into().ok()?);
                Some(mat4_pt(&wm, [x, y, z]))
            };
            if let Some(ii) = pr.get("indices").and_then(|v| v.as_u64()) {
                if let Some((ibuf, icnt, _, ict)) = read_acc(ii as usize) {
                    let get_i = |k: usize| -> Option<usize> {
                        match ict {
                            5121 => ibuf.get(k).map(|&b| b as usize),
                            5123 => ibuf.get(k*2..k*2+2).map(|s| u16::from_le_bytes(s.try_into().unwrap()) as usize),
                            5125 => ibuf.get(k*4..k*4+4).map(|s| u32::from_le_bytes(s.try_into().unwrap()) as usize),
                            _ => None,
                        }
                    };
                    for t in 0..(icnt / 3) {
                        if let (Some(i0), Some(i1), Some(i2)) = (get_i(t*3), get_i(t*3+1), get_i(t*3+2)) {
                            if let (Some(a), Some(b), Some(c)) = (get_p(i0), get_p(i1), get_p(i2)) {
                                pos.push(a); pos.push(b); pos.push(c);
                            }
                        }
                    }
                }
            } else {
                for t in 0..(pcnt / 3) {
                    if let (Some(a), Some(b), Some(c)) = (get_p(t*3), get_p(t*3+1), get_p(t*3+2)) {
                        pos.push(a); pos.push(b); pos.push(c);
                    }
                }
            }
        }
    }
    if pos.is_empty() { Err("GLB 未包含有效三角面".into()) } else { Ok(pos) }
}

fn read_zip_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    // Locate End of Central Directory (EOCD)
    let search_start = bytes.len().saturating_sub(65557);
    let Some(eocd_pos) = (search_start..=bytes.len().saturating_sub(22)).rev()
        .find(|&i| &bytes[i..i+4] == b"PK\x05\x06") else { return out };
    let cd_size = u32::from_le_bytes(bytes[eocd_pos+12..eocd_pos+16].try_into().unwrap()) as usize;
    let cd_off = u32::from_le_bytes(bytes[eocd_pos+16..eocd_pos+20].try_into().unwrap()) as usize;
    let cd_end = cd_off.saturating_add(cd_size).min(bytes.len());
    let mut p = cd_off;
    while p.saturating_add(46) <= cd_end && &bytes[p..p+4] == b"PK\x01\x02" {
        let method = u16::from_le_bytes(bytes[p+10..p+12].try_into().unwrap());
        let comp_sz = u32::from_le_bytes(bytes[p+20..p+24].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(bytes[p+28..p+30].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(bytes[p+30..p+32].try_into().unwrap()) as usize;
        let cmt_len = u16::from_le_bytes(bytes[p+32..p+34].try_into().unwrap()) as usize;
        let lfh_off = u32::from_le_bytes(bytes[p+42..p+46].try_into().unwrap()) as usize;
        let name = String::from_utf8_lossy(&bytes[p+46 .. p.saturating_add(46 + name_len).min(bytes.len())]).to_string();
        if name.to_ascii_lowercase().ends_with(".model") && lfh_off.saturating_add(30) <= bytes.len() && &bytes[lfh_off..lfh_off+4] == b"PK\x03\x04" {
            let l_n = u16::from_le_bytes(bytes[lfh_off+26..lfh_off+28].try_into().unwrap()) as usize;
            let l_e = u16::from_le_bytes(bytes[lfh_off+28..lfh_off+30].try_into().unwrap()) as usize;
            let d_off = lfh_off.saturating_add(30).saturating_add(l_n).saturating_add(l_e);
            if let Some(d_end) = d_off.checked_add(comp_sz) {
                if d_end <= bytes.len() {
                    let raw = &bytes[d_off..d_end];
                    if method == 0 { out.push((name, raw.to_vec())); }
                    else if method == 8 {
                        let mut dec = Vec::new();
                        if DeflateDecoder::new(raw).read_to_end(&mut dec).is_ok() { out.push((name, dec)); }
                    }
                }
            }
        }
        let step = 46usize.saturating_add(name_len).saturating_add(extra_len).saturating_add(cmt_len);
        p = match p.checked_add(step) { Some(np) => np, None => break };
    }
    out
}

fn xml_attr<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("{key}=\"");
    let i = tag.find(&pat)?;
    let rest = &tag[i + pat.len()..];
    rest.find('"').map(|e| &rest[..e])
}

pub fn parse_3mf_bytes(bytes: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    let entries = read_zip_entries(bytes);
    if entries.is_empty() { return Err("3MF 中未找到 .model 网格数据".into()); }
    let mut pos = Vec::new();
    for (_, data) in entries {
        let xml = String::from_utf8_lossy(&data);
        let mut cur_verts: Vec<[f32; 3]> = Vec::new();
        let mut cursor = 0usize;
        while let Some(lt) = xml[cursor..].find('<') {
            let start = cursor + lt;
            let Some(gt_rel) = xml[start..].find('>') else { break };
            let tag = &xml[start + 1 .. start + gt_rel];
            cursor = start + gt_rel + 1;
            if tag.starts_with("mesh") {
                cur_verts.clear();
            } else if tag.starts_with("vertex ") {
                if let (Some(x), Some(y), Some(z)) = (xml_attr(tag, "x").and_then(|s| s.parse().ok()), xml_attr(tag, "y").and_then(|s| s.parse().ok()), xml_attr(tag, "z").and_then(|s| s.parse().ok())) {
                    cur_verts.push([x, y, z]);
                }
            } else if tag.starts_with("triangle ") {
                if let (Some(a), Some(b), Some(c)) = (xml_attr(tag, "v1").and_then(|s| s.parse::<usize>().ok()), xml_attr(tag, "v2").and_then(|s| s.parse::<usize>().ok()), xml_attr(tag, "v3").and_then(|s| s.parse::<usize>().ok())) {
                    if a < cur_verts.len() && b < cur_verts.len() && c < cur_verts.len() {
                        pos.push(cur_verts[a]); pos.push(cur_verts[b]); pos.push(cur_verts[c]);
                    }
                }
            }
        }
    }
    if pos.is_empty() { Err("3MF 未解析到有效三角面".into()) } else { Ok(pos) }
}

fn convert_via_blender_to_stl(path: &Path, blender_cli: &Path) -> Result<PathBuf, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    let mut h = FxH::default();
    h.write(canonical_clean_path(path).to_string_lossy().as_bytes());
    h.write_i64(meta.len() as i64);
    h.write_i64(mtime as i64);
    let cache_dir = std::env::temp_dir().join("MeshLite_viewer_cache_v4");
    fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let cached = cache_dir.join(format!("{:016x}.stl", h.finish()));
    if cached.is_file() && fs::metadata(&cached).map(|m| m.len() >= 134).unwrap_or(false) {
        return Ok(cached);
    }
    let py = r#"
import sys, bpy
from pathlib import Path
args = sys.argv[sys.argv.index("--")+1:]
inp, outp = Path(args[0]), Path(args[1])
ext, p = inp.suffix.lower(), str(inp)
if ext == ".blend":
    bpy.ops.wm.open_mainfile(filepath=p, load_ui=False, use_scripts=False)
    bpy.ops.object.select_all(action='DESELECT')
    vis = [o for o in bpy.context.scene.objects if o.type == 'MESH' and o.visible_get()]
    if not vis:
        raise RuntimeError("该 .blend 场景中没有可见的网格物体")
    for o in vis:
        o.select_set(True)
    bpy.context.view_layer.objects.active = vis[0]
    bpy.ops.wm.stl_export(filepath=str(outp), ascii_format=False, apply_modifiers=True, export_selected_objects=True)
else:
    bpy.ops.wm.read_factory_settings(use_empty=True)
    ops = {".stl": bpy.ops.wm.stl_import, ".obj": bpy.ops.wm.obj_import, ".ply": bpy.ops.wm.ply_import,
           ".glb": bpy.ops.import_scene.gltf, ".gltf": bpy.ops.import_scene.gltf, ".abc": bpy.ops.wm.alembic_import,
           ".fbx": getattr(bpy.ops.wm, "fbx_import", None) or bpy.ops.import_scene.fbx,
           ".usd": bpy.ops.wm.usd_import, ".usdc": bpy.ops.wm.usd_import, ".usda": bpy.ops.wm.usd_import, ".usdz": bpy.ops.wm.usd_import}
    ops[ext](filepath=p)
    bpy.ops.wm.stl_export(filepath=str(outp), ascii_format=False, apply_modifiers=True)
"#;
    let mut cmd = Command::new(blender_cli);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.args(["-b", "--factory-startup", "--python-expr", py, "--"]).arg(path).arg(&cached)
        .output().map_err(|e| format!("Blender 转换失败: {e}"))?;
    if !out.status.success() || !cached.is_file() {
        return Err(format!("Blender 无法解析此格式: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("未知错误")));
    }
    Ok(cached)
}

fn mesh_to_flat_pos(m: &crate::stl_fast::Mesh) -> Vec<[f32; 3]> {
    let mut v = Vec::with_capacity(m.tris.len() * 3);
    for &[a, b, c] in &m.tris {
        for id in [a, b, c] {
            let p = m.verts[id as usize];
            v.push([p[0] as f32, p[1] as f32, p[2] as f32]);
        }
    }
    v
}

pub fn load_mesh_from_file(path: &Path, blender_cli: Option<&Path>) -> Result<(ViewerMesh, f64), String> {
    let t0 = Instant::now();
    if !path.is_file() { return Err("文件不存在".into()); }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "model".into());
    let file_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    let pos: Vec<[f32; 3]> = match ext.as_str() {
        "stl" => {
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            if let Some(m) = parse_binary_stl(&bytes) { mesh_to_flat_pos(&m) }
            else { parse_ascii_stl(&bytes).ok_or("无法解析 STL 文件")? }
        }
        "obj" => parse_obj_bytes(&fs::read(path).map_err(|e| e.to_string())?)?,
        "glb" => parse_glb_bytes(&fs::read(path).map_err(|e| e.to_string())?)?,
        "3mf" => parse_3mf_bytes(&fs::read(path).map_err(|e| e.to_string())?)?,
        _ => {
            let cli = blender_cli.ok_or_else(|| format!("预览 .{ext} 格式需要配置本机 Blender 路径"))?;
            let stl_path = convert_via_blender_to_stl(path, cli)?;
            let bytes = fs::read(&stl_path).map_err(|e| e.to_string())?;
            let m = parse_binary_stl(&bytes).ok_or("Blender 转换后的网格为空")?;
            mesh_to_flat_pos(&m)
        }
    };
    let mesh = ViewerMesh::from_raw_positions(pos, ext.to_uppercase(), name, file_bytes)?;
    Ok((mesh, t0.elapsed().as_secs_f64() * 1000.0))
}

// ---- Multi-Layer Transform Math, Ray Picking & Pure-Rust Baked Model Export ----

#[derive(Debug, Clone, serde::Deserialize)]
pub struct LayerTransformInput {
    pub asset_id: String,
    pub model_mat: [f32; 16],
}

pub fn mat4_inv(m: &[f32; 16]) -> Option<[f32; 16]> {
    // General 4x4 affine matrix inverse (supports uniform/non-uniform scale + rotation + translation)
    let (a00, a01, a02) = (m[0], m[4], m[8]);
    let (a10, a11, a12) = (m[1], m[5], m[9]);
    let (a20, a21, a22) = (m[2], m[6], m[10]);
    let c00 = a11 * a22 - a12 * a21;
    let c01 = -(a10 * a22 - a12 * a20);
    let c02 = a10 * a21 - a11 * a20;
    let det = a00 * c00 + a01 * c01 + a02 * c02;
    if det.abs() < 1e-12 { return None; }
    let inv_d = 1.0 / det;
    let r00 = c00 * inv_d;
    let r01 = -(a01 * a22 - a02 * a21) * inv_d;
    let r02 = (a01 * a12 - a02 * a11) * inv_d;
    let r10 = c01 * inv_d;
    let r11 = (a00 * a22 - a02 * a20) * inv_d;
    let r12 = -(a00 * a12 - a02 * a10) * inv_d;
    let r20 = c02 * inv_d;
    let r21 = -(a00 * a21 - a01 * a20) * inv_d;
    let r22 = (a00 * a11 - a01 * a10) * inv_d;
    let (tx, ty, tz) = (m[12], m[13], m[14]);
    Some([
        r00, r10, r20, 0.0,
        r01, r11, r21, 0.0,
        r02, r12, r22, 0.0,
        -(r00*tx + r01*ty + r02*tz), -(r10*tx + r11*ty + r12*tz), -(r20*tx + r21*ty + r22*tz), 1.0,
    ])
}

#[inline]
pub fn mat4_dir(m: &[f32; 16], d: [f32; 3]) -> [f32; 3] {
    [m[0]*d[0] + m[4]*d[1] + m[8]*d[2], m[1]*d[0] + m[5]*d[1] + m[9]*d[2], m[2]*d[0] + m[6]*d[1] + m[10]*d[2]]
}

#[inline]
pub fn mat4_det3(m: &[f32; 16]) -> f32 {
    m[0]*(m[5]*m[10] - m[9]*m[6]) - m[4]*(m[1]*m[10] - m[9]*m[2]) + m[8]*(m[1]*m[6] - m[5]*m[2])
}

pub fn pick_scene_layers(
    assets: &HashMap<String, ViewerMesh>, layers: &[LayerTransformInput], orig: [f32; 3], dir: [f32; 3],
) -> Option<([f32; 3], usize)> {
    let wdir = norm(dir);
    let mut best_d2 = f32::INFINITY;
    let mut best_res = None;
    for (li, layer) in layers.iter().enumerate() {
        let Some(mesh) = assets.get(&layer.asset_id) else { continue };
        let Some(inv) = mat4_inv(&layer.model_mat) else { continue };
        let lo = mat4_pt(&inv, orig);
        let ld = norm(mat4_dir(&inv, wdir));
        if let Some((_, lhit, _)) = mesh.bvh.pick_ray(&mesh.pos, lo, ld) {
            let whit = mat4_pt(&layer.model_mat, lhit);
            let diff = sub(whit, orig);
            let t = dot(diff, wdir);
            if t > 0.0 {
                let d2 = dot(diff, diff);
                if d2 < best_d2 { best_d2 = d2; best_res = Some((whit, li)); }
            }
        }
    }
    best_res
}

/// Pure-Rust ultra-fast multi-layer baked model exporter (Binary STL / OBJ / GLB).
pub fn export_baked_scene(
    assets: &HashMap<String, ViewerMesh>, layers: &[LayerTransformInput], out_path: &Path, fmt: &str,
) -> Result<(u64, usize, f64), String> {
    let t0 = Instant::now();
    if layers.is_empty() { return Err("没有可导出的可见图层".into()); }
    if let Some(p) = out_path.parent() { fs::create_dir_all(p).map_err(|e| e.to_string())?; }
    let mut world_pos: Vec<[f32; 3]> = Vec::new();
    for layer in layers {
        let Some(mesh) = assets.get(&layer.asset_id) else { continue };
        let flip = mat4_det3(&layer.model_mat) < 0.0;
        world_pos.reserve(mesh.pos.len());
        for ch in mesh.pos.chunks_exact(3) {
            let a = mat4_pt(&layer.model_mat, ch[0]);
            let b = mat4_pt(&layer.model_mat, ch[1]);
            let c = mat4_pt(&layer.model_mat, ch[2]);
            if flip { world_pos.push(a); world_pos.push(c); world_pos.push(b); }
            else { world_pos.push(a); world_pos.push(b); world_pos.push(c); }
        }
    }
    let tri_count = world_pos.len() / 3;
    if tri_count == 0 { return Err("可见图层不包含有效几何体".into()); }
    let tmp = out_path.with_extension(format!("{fmt}.meshlite_tmp"));
    let written = match fmt {
        "stl" => {
            use std::io::{BufWriter, Write};
            let mut w = BufWriter::with_capacity(1 << 18, fs::File::create(&tmp).map_err(|e| e.to_string())?);
            let mut hdr = [0u8; 80];
            hdr[..29].copy_from_slice(b"MeshLite v3.1 baked white stl");
            w.write_all(&hdr).and_then(|_| w.write_all(&(tri_count as u32).to_le_bytes())).map_err(|e| e.to_string())?;
            let mut buf = [0u8; 50];
            for ch in world_pos.chunks_exact(3) {
                let n = norm(cross(sub(ch[1], ch[0]), sub(ch[2], ch[0])));
                for (s, v) in [n[0],n[1],n[2], ch[0][0],ch[0][1],ch[0][2], ch[1][0],ch[1][1],ch[1][2], ch[2][0],ch[2][1],ch[2][2]].iter().enumerate() {
                    buf[s*4..s*4+4].copy_from_slice(&v.to_le_bytes());
                }
                buf[48] = 0; buf[49] = 0;
                w.write_all(&buf).map_err(|e| e.to_string())?;
            }
            w.flush().map_err(|e| e.to_string())?;
            84 + 50 * tri_count as u64
        }
        "obj" => {
            use std::io::{BufWriter, Write};
            let mut w = BufWriter::with_capacity(1 << 18, fs::File::create(&tmp).map_err(|e| e.to_string())?);
            let mut vmap: HashMap<(i64, i64, i64), u32, BuildHasherDefault<FxH>> =
                HashMap::with_capacity_and_hasher(tri_count, Default::default());
            let mut uniq: Vec<[f32; 3]> = Vec::with_capacity(tri_count / 2 + 16);
            let mut fidx: Vec<[u32; 3]> = Vec::with_capacity(tri_count);
            for ch in world_pos.chunks_exact(3) {
                let mut t = [0u32; 3];
                for (k, &p) in ch.iter().enumerate() {
                    let key = ((p[0] as f64 * 1e6).round() as i64, (p[1] as f64 * 1e6).round() as i64, (p[2] as f64 * 1e6).round() as i64);
                    t[k] = *vmap.entry(key).or_insert_with(|| { uniq.push(p); uniq.len() as u32 });
                }
                fidx.push(t);
            }
            writeln!(w, "# MeshLite v3.1 pure white mesh").map_err(|e| e.to_string())?;
            for p in &uniq { writeln!(w, "v {:.6} {:.6} {:.6}", p[0], p[1], p[2]).map_err(|e| e.to_string())?; }
            for [a, b, c] in &fidx { writeln!(w, "f {a} {b} {c}").map_err(|e| e.to_string())?; }
            w.flush().map_err(|e| e.to_string())?;
            fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0)
        }
        "glb" => {
            use std::io::{BufWriter, Write};
            let (mut mn, mut mx) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
            for p in &world_pos { for k in 0..3 { mn[k] = mn[k].min(p[k]); mx[k] = mx[k].max(p[k]); } }
            let vcnt = world_pos.len();
            let pos_bytes = vcnt * 12;
            let bin_len = pos_bytes * 2; // POSITION + NORMAL
            let json_str = serde_json::json!({
                "asset": { "version": "2.0", "generator": "MeshLite 3.1" },
                "scene": 0, "scenes": [{ "nodes": [0] }], "nodes": [{ "mesh": 0 }],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 } }] }],
                "buffers": [{ "byteLength": bin_len }],
                "bufferViews": [
                    { "buffer": 0, "byteOffset": 0, "byteLength": pos_bytes, "target": 34962 },
                    { "buffer": 0, "byteOffset": pos_bytes, "byteLength": pos_bytes, "target": 34962 }
                ],
                "accessors": [
                    { "bufferView": 0, "componentType": 5126, "count": vcnt, "type": "VEC3", "min": mn, "max": mx },
                    { "bufferView": 1, "componentType": 5126, "count": vcnt, "type": "VEC3" }
                ]
            }).to_string();
            let mut jb = json_str.into_bytes();
            while jb.len() % 4 != 0 { jb.push(b' '); }
            let total_len = 12 + 8 + jb.len() + 8 + bin_len;
            let mut w = BufWriter::with_capacity(1 << 18, fs::File::create(&tmp).map_err(|e| e.to_string())?);
            w.write_all(b"glTF").and_then(|_| w.write_all(&2u32.to_le_bytes())).and_then(|_| w.write_all(&(total_len as u32).to_le_bytes())).map_err(|e| e.to_string())?;
            w.write_all(&(jb.len() as u32).to_le_bytes()).and_then(|_| w.write_all(b"JSON")).and_then(|_| w.write_all(&jb)).map_err(|e| e.to_string())?;
            w.write_all(&(bin_len as u32).to_le_bytes()).and_then(|_| w.write_all(b"BIN\0")).map_err(|e| e.to_string())?;
            for p in &world_pos { for v in p { w.write_all(&v.to_le_bytes()).map_err(|e| e.to_string())?; } }
            for ch in world_pos.chunks_exact(3) {
                let n = norm(cross(sub(ch[1], ch[0]), sub(ch[2], ch[0])));
                for _ in 0..3 { for v in n { w.write_all(&v.to_le_bytes()).map_err(|e| e.to_string())?; } }
            }
            w.flush().map_err(|e| e.to_string())?;
            total_len as u64
        }
        _ => return Err(format!("不支持快速导出格式: {fmt}")),
    };
    let _ = fs::remove_file(out_path);
    fs::rename(&tmp, out_path).map_err(|e| { let _ = fs::remove_file(&tmp); format!("保存模型失败: {e}") })?;
    Ok((written, tri_count, (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0))
}

// ---- User AppData Latest-Version + Built-in Blender MatCap Discovery ----

#[derive(Debug, Clone, serde::Serialize)]
pub struct MatCapEntry {
    pub name: String,
    pub png_path: String,
    pub data_url: String,
    pub source: String, // "user" | "builtin"
}

fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for ch in data.chunks(3) {
        let (b0, b1, b2) = (ch[0] as u32, ch.get(1).copied().unwrap_or(0) as u32, ch.get(2).copied().unwrap_or(0) as u32);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if ch.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if ch.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn parse_ver_tuple(name: &str) -> (u32, u32, u32) {
    let mut parts = name.split('.').filter_map(|p| p.parse::<u32>().ok());
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

fn find_latest_matcap_subdir(base: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<((u32, u32, u32), PathBuf)> = fs::read_dir(base).ok()?
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let dir = e.path().join("datafiles").join("studiolights").join("matcap");
            dir.is_dir().then(|| (parse_ver_tuple(&e.file_name().to_string_lossy()), dir))
        })
        .collect();
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    dirs.into_iter().next().map(|(_, p)| p)
}

/// Find the latest version folder under `%APPDATA%\Blender Foundation\Blender\<ver>\datafiles\studiolights\matcap`.
pub fn find_user_appdata_matcap_dir() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("APPDATA")?).join("Blender Foundation").join("Blender");
    find_latest_matcap_subdir(&base)
}

pub fn find_blender_matcap_dir(cli_exe: &Path) -> Option<PathBuf> {
    find_latest_matcap_subdir(cli_exe.parent()?)
}

fn collect_matcaps_from_dir(
    dir: &Path, source: &str, cli_exe: Option<&Path>, cache_dir: &Path, seen: &mut std::collections::HashSet<String>, out: &mut Vec<MatCapEntry>,
) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_file()).collect();
    files.sort();

    let mut exrs = Vec::new();
    for p in &files {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
        if stem.is_empty() { continue; }
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" => {
                if !seen.insert(stem.to_lowercase()) { continue; }
                let mime = match ext.as_str() { "jpg" | "jpeg" => "image/jpeg", "webp" => "image/webp", _ => "image/png" };
                if let Ok(bytes) = fs::read(p) {
                    out.push(MatCapEntry {
                        name: stem, png_path: p.to_string_lossy().into(),
                        data_url: format!("data:{mime};base64,{}", b64_encode(&bytes)), source: source.into(),
                    });
                }
            }
            "exr" => exrs.push(p.clone()),
            _ => {}
        }
    }

    if !exrs.is_empty() {
        let need_convert = exrs.iter().any(|p| !cache_dir.join(format!("{}.png", p.file_stem().and_then(|s| s.to_str()).unwrap_or(""))).is_file());
        if need_convert {
            if let Some(cli) = cli_exe {
                let py = r#"
import sys, bpy
from pathlib import Path
args = sys.argv[sys.argv.index("--")+1:]
src_dir, dst_dir = Path(args[0]), Path(args[1])
scene = bpy.context.scene
scene.render.image_settings.file_format = 'PNG'
scene.render.image_settings.color_mode = 'RGB'
scene.view_settings.view_transform = 'Standard'
for exr in sorted(src_dir.glob("*.exr")):
    out = dst_dir / (exr.stem + ".png")
    if out.is_file(): continue
    try:
        img = bpy.data.images.load(str(exr), check_existing=False)
        img.scale(256, 256)
        img.save_render(str(out), scene=scene)
        bpy.data.images.remove(img)
    except Exception:
        pass
"#;
                let mut cmd = Command::new(cli);
                #[cfg(target_os = "windows")]
                cmd.creation_flags(CREATE_NO_WINDOW);
                let _ = cmd.args(["-b", "--factory-startup", "--python-expr", py, "--"]).arg(dir).arg(cache_dir).output();
            }
        }
        for p in exrs {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
            if !seen.insert(stem.to_lowercase()) { continue; }
            let png = cache_dir.join(format!("{stem}.png"));
            if let Ok(bytes) = fs::read(&png) {
                out.push(MatCapEntry {
                    name: stem, png_path: png.to_string_lossy().into(),
                    data_url: format!("data:image/png;base64,{}", b64_encode(&bytes)), source: source.into(),
                });
            }
        }
    }
}

pub fn load_blender_matcaps(cli_exe: Option<&Path>) -> Result<Vec<MatCapEntry>, String> {
    let cache_dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("MeshLite")
        .join("matcap_cache_v3");
    let _ = fs::create_dir_all(&cache_dir);

    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    // 1. User AppData latest Blender version matcap folder FIRST (contains Z-MatCap Gray.png!)
    if let Some(user_dir) = find_user_appdata_matcap_dir() {
        collect_matcaps_from_dir(&user_dir, "user", cli_exe, &cache_dir, &mut seen, &mut entries);
    }
    // 2. Blender install directory built-in matcaps as secondary
    if let Some(cli) = cli_exe {
        if let Some(bi_dir) = find_blender_matcap_dir(cli) {
            collect_matcaps_from_dir(&bi_dir, "builtin", Some(cli), &cache_dir, &mut seen, &mut entries);
        }
    }
    // Sort: Z-MatCap Gray first, then other user matcaps, then preferred built-in matcaps
    let preferred_bi = ["basic_grey", "clay_studio", "clay_brown", "hard_surface_grey", "red_wax", "ceramic_dark"];
    entries.sort_by_key(|e| {
        let low = e.name.to_lowercase();
        if low == "z-matcap gray" || low == "z - matcap gray" { (0u8, 0usize) }
        else if e.source == "user" { (1u8, 0usize) }
        else { (2u8, preferred_bi.iter().position(|&k| k == low).unwrap_or(999)) }
    });
    Ok(entries)
}
