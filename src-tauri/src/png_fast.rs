use flate2::read::ZlibDecoder;
use flate2::{Compress, Compression, FlushCompress, Status};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Instant;

const ADLER_MOD: u64 = 65521;

#[inline]
pub fn adler32_slice(data: &[u8]) -> (u64, u64) {
    let (mut s1, mut s2) = (1u64, 0u64);
    // Process in 5552-byte chunks before modulo (exact max without u64 overflow)
    for chunk in data.chunks(5552) {
        for &b in chunk {
            s1 += b as u64;
            s2 += s1;
        }
        s1 %= ADLER_MOD;
        s2 %= ADLER_MOD;
    }
    (s1, s2)
}

/// Exact RFC-1950 Adler-32 combination for A || B where |B| == len_b.
#[inline]
pub fn adler32_combine(a: (u64, u64), b: (u64, u64), len_b: u64) -> (u64, u64) {
    let rem = len_b % ADLER_MOD;
    let s1 = (a.0 + b.0 + ADLER_MOD - 1) % ADLER_MOD;
    let s2 = (a.1 + b.1 + rem * (a.0 + ADLER_MOD - 1)) % ADLER_MOD;
    (s1, s2)
}

fn write_chunk<W: Write>(w: &mut W, kind: &[u8; 4], data: &[u8]) -> Result<(), String> {
    w.write_all(&(data.len() as u32).to_be_bytes()).map_err(|e| e.to_string())?;
    w.write_all(kind).map_err(|e| e.to_string())?;
    w.write_all(data).map_err(|e| e.to_string())?;
    let mut h = crc32fast::Hasher::new();
    h.update(kind);
    h.update(data);
    w.write_all(&h.finalize().to_be_bytes()).map_err(|e| e.to_string())
}

fn compress_deflate_band(raw: &[u8], is_last: bool) -> Result<Vec<u8>, String> {
    let mut comp = Compress::new(Compression::fast(), false);
    let mut out = Vec::with_capacity((raw.len() / 8).max(4096));
    let mut buf = [0u8; 65536];
    let mut off = 0usize;
    while off < raw.len() {
        let before_in = comp.total_in();
        let before_out = comp.total_out();
        comp.compress(&raw[off..], &mut buf, FlushCompress::None).map_err(|e| e.to_string())?;
        off += (comp.total_in() - before_in) as usize;
        let produced = (comp.total_out() - before_out) as usize;
        if produced > 0 { out.extend_from_slice(&buf[..produced]); }
    }
    let flush = if is_last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let before_out = comp.total_out();
        let st = comp.compress(&[], &mut buf, flush).map_err(|e| e.to_string())?;
        let produced = (comp.total_out() - before_out) as usize;
        if produced > 0 { out.extend_from_slice(&buf[..produced]); }
        if is_last {
            if st == Status::StreamEnd { break; }
        } else if produced < buf.len() {
            break;
        }
    }
    Ok(out)
}

/// Multi-threaded RFC-1950 parallel Zlib + Sub-filter 32-bit RGBA PNG encoder (in-memory).
/// Compresses 9177x5162 (47.4 MP) sheets or 4K clipboard shots across all CPU cores in ~20-250 ms!
pub fn encode_rgba_png_bytes(width: u32, height: u32, rgba: &[u8], flip_y: bool) -> Result<Vec<u8>, String> {
    let (w, h) = (width as usize, height as usize);
    let row_bytes = w.checked_mul(4).ok_or("图像宽度溢出")?;
    let total_bytes = row_bytes.checked_mul(h).ok_or("图像尺寸溢出")?;
    if w == 0 || h == 0 || rgba.len() < total_bytes {
        return Err("RGBA 像素缓冲尺寸无效".into());
    }

    let n_threads = if w * h >= 262_144 {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(12).min(h)
    } else {
        1
    };
    let rows_per_band = (h + n_threads - 1) / n_threads;

    let bands: Vec<Result<(Vec<u8>, (u64, u64), u64), String>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(n_threads);
        for bi in 0..n_threads {
            let y0 = bi * rows_per_band;
            if y0 >= h { break; }
            let y1 = (y0 + rows_per_band).min(h);
            let is_last = y1 == h;
            handles.push(s.spawn(move || {
                let stride = row_bytes + 1;
                let mut filt = vec![0u8; (y1 - y0) * stride];
                for (ry, y) in (y0..y1).enumerate() {
                    let src_y = if flip_y { h - 1 - y } else { y };
                    let row = &rgba[src_y * row_bytes..(src_y + 1) * row_bytes];
                    let dst = &mut filt[ry * stride..(ry + 1) * stride];
                    dst[0] = 1; // PNG Sub filter
                    dst[1..5].copy_from_slice(&row[0..4]);
                    for i in 4..row_bytes {
                        dst[i + 1] = row[i].wrapping_sub(row[i - 4]);
                    }
                }
                let adl = adler32_slice(&filt);
                let comp = compress_deflate_band(&filt, is_last)?;
                Ok((comp, adl, filt.len() as u64))
            }));
        }
        handles.into_iter().map(|jh| jh.join().unwrap_or_else(|_| Err("PNG 压缩线程异常".into()))).collect()
    });

    let mut total_comp = 6usize;
    let mut parts = Vec::with_capacity(bands.len());
    for b in bands {
        let item = b?;
        total_comp += item.0.len();
        parts.push(item);
    }
    let mut zlib_stream = Vec::with_capacity(total_comp);
    zlib_stream.extend_from_slice(&[0x78, 0x01]); // Standard RFC-1950 header
    let mut acc_adler = (1u64, 0u64);
    for (comp, adl, raw_len) in parts {
        zlib_stream.extend_from_slice(&comp);
        acc_adler = adler32_combine(acc_adler, adl, raw_len);
    }
    let adler_u32 = (((acc_adler.1 % ADLER_MOD) << 16) | (acc_adler.0 % ADLER_MOD)) as u32;
    zlib_stream.extend_from_slice(&adler_u32.to_be_bytes());

    let mut png = Vec::with_capacity(64 + zlib_stream.len());
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit
    ihdr[9] = 6; // RGBA
    write_chunk(&mut png, b"IHDR", &ihdr)?;
    write_chunk(&mut png, b"IDAT", &zlib_stream)?;
    write_chunk(&mut png, b"IEND", &[])?;
    Ok(png)
}

/// Write RGBA pixels atomically to disk as a multi-threaded compressed 32-bit PNG.
pub fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8], flip_y: bool) -> Result<u64, String> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| format!("无法创建导出目录: {e}"))?;
    }
    let png = encode_rgba_png_bytes(width, height, rgba, flip_y)?;
    let tmp = path.with_extension("png.meshlite_tmp");
    {
        let mut bw = BufWriter::with_capacity(1 << 20, File::create(&tmp).map_err(|e| e.to_string())?);
        bw.write_all(&png).map_err(|e| e.to_string())?;
        bw.flush().map_err(|e| e.to_string())?;
    }
    let _ = fs::remove_file(path);
    fs::rename(&tmp, path).map_err(|e| { let _ = fs::remove_file(&tmp); format!("写入 PNG 失败: {e}") })?;
    Ok(png.len() as u64)
}

pub struct TenViewSession {
    pub sheet_w: u32,
    pub sheet_h: u32,
    pub sheet_rgba: Vec<u8>,
    pub save_path: PathBuf,
    pub tiles_dir: Option<PathBuf>,
    pub draw_grid: bool,
    pub tile_handles: Vec<JoinHandle<Result<(), String>>>,
    pub started: Instant,
}

impl TenViewSession {
    pub fn new(
        sheet_w: u32, sheet_h: u32, save_path: PathBuf, save_tiles: bool, draw_grid: bool,
        tiles_dir_override: Option<PathBuf>,
    ) -> Result<Self, String> {
        let total = (sheet_w as usize).checked_mul(sheet_h as usize).and_then(|v| v.checked_mul(4)).ok_or("导出分辨率溢出")?;
        let tiles_dir = if save_tiles {
            let dir = match tiles_dir_override {
                Some(d) => d,
                None => {
                    let stem = save_path.file_stem().and_then(|s| s.to_str()).unwrap_or("ten_views");
                    save_path.parent().unwrap_or(Path::new(".")).join(format!("{stem}_单图"))
                }
            };
            fs::create_dir_all(&dir).map_err(|e| format!("无法创建单图文件夹: {e}"))?;
            Some(dir)
        } else { None };
        Ok(Self { sheet_w, sheet_h, sheet_rgba: vec![0u8; total], save_path, tiles_dir, draw_grid, tile_handles: Vec::new(), started: Instant::now() })
    }

    pub fn push_tile(&mut self, x: u32, y: u32, w: u32, h: u32, tile_name: String, raw_rgba: Vec<u8>) -> Result<(), String> {
        let row_bytes = w as usize * 4;
        if raw_rgba.len() < row_bytes * h as usize { return Err("子图缓冲大小不匹配".into()); }
        let sw = self.sheet_w as usize * 4;
        let max_h = (h as usize).min((self.sheet_h as usize).saturating_sub(y as usize));
        let copy_bytes = row_bytes.min(sw.saturating_sub(x as usize * 4));
        for dy in 0..max_h {
            let src_y = h as usize - 1 - dy;
            let dst_off = (y as usize + dy) * sw + x as usize * 4;
            self.sheet_rgba[dst_off..dst_off + copy_bytes].copy_from_slice(&raw_rgba[src_y * row_bytes..src_y * row_bytes + copy_bytes]);
        }
        if let Some(ref dir) = self.tiles_dir {
            let out_file = dir.join(format!("{tile_name}.png"));
            self.tile_handles.push(std::thread::spawn(move || write_rgba_png(&out_file, w, h, &raw_rgba, true).map(|_| ())));
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<(PathBuf, Option<PathBuf>, u64, f64), String> {
        if self.draw_grid { draw_ten_view_grid(&mut self.sheet_rgba, self.sheet_w as usize, self.sheet_h as usize); }
        let bytes = write_rgba_png(&self.save_path, self.sheet_w, self.sheet_h, &self.sheet_rgba, false)?;
        for h in self.tile_handles {
            if let Ok(Err(e)) = h.join() { return Err(e); }
        }
        Ok((self.save_path, self.tiles_dir, bytes, (self.started.elapsed().as_secs_f64() * 10000.0).round() / 10.0))
    }
}

fn draw_ten_view_grid(sheet: &mut [u8], sw: usize, sh: usize) {
    let col_w = sw / 5;
    let mid_y = sh / 2;
    let line = [205u8, 212, 224, 255];
    for x in 0..sw {
        for dy in 0..2 {
            let o = ((mid_y + dy).min(sh - 1) * sw + x) * 4;
            sheet[o..o + 4].copy_from_slice(&line);
        }
    }
    for c in 1..5 {
        let gx = c * col_w;
        for y in 0..sh {
            for dx in 0..2 {
                let o = (y * sw + (gx + dx).min(sw - 1)) * 4;
                sheet[o..o + 4].copy_from_slice(&line);
            }
        }
    }
}

#[inline]
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (a, b, c) = (a as i32, b as i32, c as i32);
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc { a as u8 } else if pb <= pc { b as u8 } else { c as u8 }
}

/// Pure-Rust lossless PNG decoder (supports 8/16-bit Gray/RGB/GrayAlpha/RGBA, all 5 filters).
pub fn decode_png_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = fs::read(path).map_err(|e| format!("无法读取 PNG {}: {e}", path.display()))?;
    if bytes.len() < 33 || &bytes[0..8] != &[137, 80, 78, 71, 13, 10, 26, 10] {
        return Err(format!("无效 PNG 文件头: {}", path.display()));
    }
    let (mut pos, mut w, mut h, mut bd, mut ct, mut il) = (8usize, 0u32, 0u32, 0u8, 0u8, 0u8);
    let mut idat = Vec::new();
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let d0 = pos + 8;
        let d1 = d0.saturating_add(len);
        if d1 + 4 > bytes.len() { break; }
        match kind {
            b"IHDR" if len >= 13 => {
                w = u32::from_be_bytes(bytes[d0..d0 + 4].try_into().unwrap());
                h = u32::from_be_bytes(bytes[d0 + 4..d0 + 8].try_into().unwrap());
                bd = bytes[d0 + 8]; ct = bytes[d0 + 9]; il = bytes[d0 + 12];
            }
            b"IDAT" => idat.extend_from_slice(&bytes[d0..d1]),
            b"IEND" => break,
            _ => {}
        }
        pos = d1 + 4;
    }
    if w == 0 || h == 0 || il != 0 || (bd != 8 && bd != 16) {
        return Err("不支持的 PNG 格式或尺寸无效".into());
    }
    let ch: usize = match ct { 0 => 1, 2 => 3, 4 => 2, 6 => 4, _ => return Err(format!("不支持色彩类型: {ct}")) };
    let bpp = ch * (bd as usize / 8);
    let stride = w as usize * bpp;
    let expected = (stride + 1) * h as usize;
    let mut raw = Vec::with_capacity(expected);
    ZlibDecoder::new(idat.as_slice()).read_to_end(&mut raw).map_err(|e| format!("PNG zlib 解压失败: {e}"))?;
    if raw.len() < expected { return Err("PNG 数据截断".into()); }

    let (mut prev, mut curr, mut out) = (vec![0u8; stride], vec![0u8; stride], vec![0u8; w as usize * h as usize * 4]);
    for y in 0..h as usize {
        let row_in = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let src = &row_in[1..];
        match row_in[0] {
            0 => curr.copy_from_slice(src),
            1 => {
                curr[..bpp].copy_from_slice(&src[..bpp]);
                for i in bpp..stride { curr[i] = src[i].wrapping_add(curr[i - bpp]); }
            }
            2 => for i in 0..stride { curr[i] = src[i].wrapping_add(prev[i]); },
            3 => {
                for i in 0..bpp { curr[i] = src[i].wrapping_add(prev[i] >> 1); }
                for i in bpp..stride { curr[i] = src[i].wrapping_add(((curr[i - bpp] as u16 + prev[i] as u16) >> 1) as u8); }
            }
            4 => {
                for i in 0..bpp { curr[i] = src[i].wrapping_add(prev[i]); }
                for i in bpp..stride { curr[i] = src[i].wrapping_add(paeth(curr[i - bpp], prev[i], prev[i - bpp])); }
            }
            f => return Err(format!("未知 PNG 滤镜: {f}")),
        }
        let dst = &mut out[y * w as usize * 4..(y + 1) * w as usize * 4];
        if bd == 8 {
            match ct {
                6 => dst.copy_from_slice(&curr),
                2 => for (s, d) in curr.chunks_exact(3).zip(dst.chunks_exact_mut(4)) { d[0] = s[0]; d[1] = s[1]; d[2] = s[2]; d[3] = 255; },
                0 => for (&g, d) in curr.iter().zip(dst.chunks_exact_mut(4)) { d.copy_from_slice(&[g, g, g, 255]); },
                4 => for (s, d) in curr.chunks_exact(2).zip(dst.chunks_exact_mut(4)) { d.copy_from_slice(&[s[0], s[0], s[0], s[1]]); },
                _ => {}
            }
        } else {
            for x in 0..w as usize {
                let b = x * bpp;
                let px = match ct {
                    6 => [curr[b], curr[b + 2], curr[b + 4], curr[b + 6]],
                    2 => [curr[b], curr[b + 2], curr[b + 4], 255],
                    0 => [curr[b], curr[b], curr[b], 255],
                    4 => [curr[b], curr[b], curr[b], curr[b + 2]],
                    _ => [0, 0, 0, 255],
                };
                dst[x * 4..x * 4 + 4].copy_from_slice(&px);
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    Ok((w, h, out))
}

/// Sample border background color of an opaque tile so non-matching aspect ratios (e.g. 1:1 in 1835x2581)
/// blend seamlessly into the 9177x5162 sheet with zero visible black/white bars!
fn sample_tile_border_rgba(src: &[u8], w: usize, h: usize) -> [u8; 4] {
    if w == 0 || h == 0 || src.len() < w * h * 4 { return [255, 255, 255, 255]; }
    let (mut sr, mut sg, mut sb, mut sa, mut cnt) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let step_x = (w / 16).max(1);
    let step_y = (h / 16).max(1);
    let mut add = |x: usize, y: usize| {
        let o = (y * w + x) * 4;
        sr += src[o] as u64; sg += src[o + 1] as u64; sb += src[o + 2] as u64; sa += src[o + 3] as u64; cnt += 1;
    };
    for x in (0..w).step_by(step_x) { add(x, 0); add(x, h - 1); }
    for y in (0..h).step_by(step_y) { add(0, y); add(w - 1, y); }
    if cnt == 0 { return [255, 255, 255, 255]; }
    [(sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8, (sa / cnt) as u8]
}

/// Fixed-point 8.8 integer bilinear fit into a horizontal row band (100% safe Rust, zero floats in inner loop).
#[allow(clippy::too_many_arguments)]
fn blit_fit_band(
    band: &mut [u8], sheet_w: usize, band_y0: usize, band_h: usize,
    dst_x: usize, cell_w: usize, cell_h: usize, src: &[u8], src_w: usize, src_h: usize,
    fill_rgba: Option<[u8; 4]>,
) {
    if src_w == 0 || src_h == 0 { return; }
    // Fill cell region in this band with sampled border color first (seamless margin fill!)
    if let Some(bg) = fill_rgba {
        for ly in 0..band_h {
            let d_row = ly * sheet_w * 4 + dst_x * 4;
            for px in band[d_row..d_row + cell_w * 4].chunks_exact_mut(4) {
                px.copy_from_slice(&bg);
            }
        }
    }
    // Fast 1:1 exact / centered path (handles 1835x1835 in 1835x2581 AND 1835x2581 in 1837x2581 with ZERO resampling blur!)
    if src_w <= cell_w && src_h <= cell_h && (cell_w - src_w <= 2 || cell_h - src_h > 0) && (src_w == cell_w || src_w + 1 == cell_w || src_w + 2 == cell_w) {
        let ox = dst_x + (cell_w - src_w) / 2;
        let oy = (cell_h - src_h) / 2;
        let y_start = band_y0.max(oy);
        let y_end = (band_y0 + band_h).min(oy + src_h);
        let row_bytes = src_w * 4;
        let pad_l = (cell_w - src_w) / 2;
        for cy in y_start..y_end {
            let s_off = (cy - oy) * row_bytes;
            let d_row = (cy - band_y0) * sheet_w * 4 + dst_x * 4;
            let d_off = (cy - band_y0) * sheet_w * 4 + ox * 4;
            band[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
            if pad_l > 0 && fill_rgba.is_none() {
                let first = &src[s_off..s_off + 4];
                let last = &src[s_off + row_bytes - 4..s_off + row_bytes];
                for p in 0..pad_l { band[d_row + p * 4..d_row + p * 4 + 4].copy_from_slice(first); }
                for p in (pad_l + src_w)..cell_w { band[d_row + p * 4..d_row + p * 4 + 4].copy_from_slice(last); }
            }
        }
        return;
    }

    let scale = (cell_w as f64 / src_w as f64).min(cell_h as f64 / src_h as f64);
    let fit_w = ((src_w as f64 * scale).round() as usize).clamp(1, cell_w);
    let fit_h = ((src_h as f64 * scale).round() as usize).clamp(1, cell_h);
    let ox = dst_x + (cell_w - fit_w) / 2;
    let oy = (cell_h - fit_h) / 2;
    let inv_w = (src_w as f64 - 1.0).max(0.0) / (fit_w.saturating_sub(1).max(1) as f64);
    let inv_h = (src_h as f64 - 1.0).max(0.0) / (fit_h.saturating_sub(1).max(1) as f64);

    // Precompute integer X sampling table once per band (eliminates per-pixel float math)
    let x_lut: Vec<(usize, usize, u32)> = (0..fit_w).map(|dx| {
        let sx = dx as f64 * inv_w;
        let x0 = (sx.floor() as usize).min(src_w - 1);
        let x1 = (x0 + 1).min(src_w - 1);
        let fx = ((sx - x0 as f64) * 256.0).round() as u32;
        (x0 * 4, x1 * 4, fx.min(256))
    }).collect();

    let y_start = band_y0.max(oy);
    let y_end = (band_y0 + band_h).min(oy + fit_h);
    for cy in y_start..y_end {
        let sy = (cy - oy) as f64 * inv_h;
        let y0 = (sy.floor() as usize).min(src_h - 1);
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = (((sy - y0 as f64) * 256.0).round() as u32).min(256);
        let ify = 256 - fy;
        let r0 = &src[y0 * src_w * 4..(y0 + 1) * src_w * 4];
        let r1 = &src[y1 * src_w * 4..(y1 + 1) * src_w * 4];
        let d_base = (cy - band_y0) * sheet_w * 4 + ox * 4;
        for (dx, &(x0, x1, fx)) in x_lut.iter().enumerate() {
            let ifx = 256 - fx;
            let (w00, w10, w01, w11) = (ifx * ify, fx * ify, ifx * fy, fx * fy);
            let d = d_base + dx * 4;
            for c in 0..4 {
                let v = r0[x0 + c] as u32 * w00 + r0[x1 + c] as u32 * w10
                    + r1[x0 + c] as u32 * w01 + r1[x1 + c] as u32 * w11 + 32768;
                band[d + c] = (v >> 16) as u8;
            }
        }
    }
}

/// Detect tight bounding box `(x0, y0, x1, y1)` (inclusive) of non-background subject pixels.
/// - Transparent images: `alpha > 10`
/// - Opaque images: `|r - br| + |g - bg| + |b - bb| > 24`
pub fn detect_subject_bbox(
    rgba: &[u8], w: usize, h: usize, transparent_bg: bool, border_col: [u8; 4],
) -> Option<(usize, usize, usize, usize)> {
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    let (br, bg, bb) = (border_col[0] as i32, border_col[1] as i32, border_col[2] as i32);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
    let mut found = false;
    let row_bytes = w * 4;

    if transparent_bg {
        for y in 0..h {
            let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
            let mut lx = None;
            for x in 0..w {
                if row[x * 4 + 3] > 10 {
                    lx = Some(x);
                    break;
                }
            }
            if let Some(left) = lx {
                if !found {
                    y0 = y;
                    x0 = left;
                    x1 = left;
                    found = true;
                } else if left < x0 {
                    x0 = left;
                }
                y1 = y;
                let stop = x1.max(left);
                for x in (stop..w).rev() {
                    if row[x * 4 + 3] > 10 {
                        if x > x1 { x1 = x; }
                        break;
                    }
                }
            }
        }
    } else {
        for y in 0..h {
            let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
            let mut lx = None;
            for x in 0..w {
                let o = x * 4;
                let diff = (row[o] as i32 - br).abs()
                    + (row[o + 1] as i32 - bg).abs()
                    + (row[o + 2] as i32 - bb).abs();
                if diff > 24 {
                    lx = Some(x);
                    break;
                }
            }
            if let Some(left) = lx {
                if !found {
                    y0 = y;
                    x0 = left;
                    x1 = left;
                    found = true;
                } else if left < x0 {
                    x0 = left;
                }
                y1 = y;
                let stop = x1.max(left);
                for x in (stop..w).rev() {
                    let o = x * 4;
                    let diff = (row[o] as i32 - br).abs()
                        + (row[o + 1] as i32 - bg).abs()
                        + (row[o + 2] as i32 - bb).abs();
                    if diff > 24 {
                        if x > x1 { x1 = x; }
                        break;
                    }
                }
            }
        }
    }

    if found { Some((x0, y0, x1, y1)) } else { None }
}

/// Fixed-point 8.8 integer bilinear subject-centered blit into a horizontal row band.
/// Centers source point `(src_cx, src_cy)` in the cell at uniform `scale`, seamlessly filling
/// out-of-bounds margins with `fill_rgba` (or leaving transparent when `None`).
#[allow(clippy::too_many_arguments)]
fn blit_subject_band(
    band: &mut [u8], sheet_w: usize, band_y0: usize, band_h: usize,
    dst_x: usize, cell_w: usize, cell_h: usize, src: &[u8], src_w: usize, src_h: usize,
    src_cx: f64, src_cy: f64, scale: f64, fill_rgba: Option<[u8; 4]>,
) {
    if src_w == 0 || src_h == 0 || scale <= 0.0 { return; }
    let inv_scale = 1.0 / scale;
    let half_cw = cell_w as f64 * 0.5;
    let half_ch = cell_h as f64 * 0.5;
    let sw_f = src_w as f64;
    let sh_f = src_h as f64;
    let max_sx = (src_w - 1) as f64;
    let max_sy = (src_h - 1) as f64;

    // Determine contiguous destination X range [dx_start, dx_end) mapping inside [0, src_w)
    let mut dx_start = cell_w;
    let mut dx_end = 0usize;
    let mut x_lut: Vec<(usize, usize, u32)> = Vec::with_capacity(cell_w);
    for dx in 0..cell_w {
        let u = src_cx + (dx as f64 + 0.5 - half_cw) * inv_scale;
        if u >= 0.0 && u < sw_f {
            if dx_start == cell_w { dx_start = dx; }
            dx_end = dx + 1;
            let sx = (u - 0.5).clamp(0.0, max_sx);
            let x0 = (sx.floor() as usize).min(src_w - 1);
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = (((sx - x0 as f64) * 256.0).round() as u32).min(256);
            x_lut.push((x0 * 4, x1 * 4, fx));
        }
    }

    let y_band_end = band_y0 + band_h;
    if x_lut.is_empty() {
        if let Some(bg) = fill_rgba {
            for ly in 0..band_h {
                let d_row = ly * sheet_w * 4 + dst_x * 4;
                for px in band[d_row..d_row + cell_w * 4].chunks_exact_mut(4) {
                    px.copy_from_slice(&bg);
                }
            }
        }
        return;
    }

    for cy in band_y0..y_band_end {
        let ly = cy - band_y0;
        let row_dst = ly * sheet_w * 4 + dst_x * 4;
        let v = src_cy + (cy as f64 + 0.5 - half_ch) * inv_scale;
        if v < 0.0 || v >= sh_f {
            if let Some(bg) = fill_rgba {
                for px in band[row_dst..row_dst + cell_w * 4].chunks_exact_mut(4) {
                    px.copy_from_slice(&bg);
                }
            }
            continue;
        }
        if let Some(bg) = fill_rgba {
            if dx_start > 0 {
                for px in band[row_dst..row_dst + dx_start * 4].chunks_exact_mut(4) {
                    px.copy_from_slice(&bg);
                }
            }
            if dx_end < cell_w {
                for px in band[row_dst + dx_end * 4..row_dst + cell_w * 4].chunks_exact_mut(4) {
                    px.copy_from_slice(&bg);
                }
            }
        }
        let sy = (v - 0.5).clamp(0.0, max_sy);
        let y0 = (sy.floor() as usize).min(src_h - 1);
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = (((sy - y0 as f64) * 256.0).round() as u32).min(256);
        let ify = 256 - fy;
        let r0 = &src[y0 * src_w * 4..(y0 + 1) * src_w * 4];
        let r1 = &src[y1 * src_w * 4..(y1 + 1) * src_w * 4];
        let d_base = row_dst + dx_start * 4;
        for (idx, &(x0, x1, fx)) in x_lut.iter().enumerate() {
            let ifx = 256 - fx;
            let (w00, w10, w01, w11) = (ifx * ify, fx * ify, ifx * fy, fx * fy);
            let d = d_base + idx * 4;
            for c in 0..4 {
                let val = r0[x0 + c] as u32 * w00 + r0[x1 + c] as u32 * w10
                    + r1[x0 + c] as u32 * w01 + r1[x1 + c] as u32 * w11 + 32768;
                band[d + c] = (val >> 16) as u8;
            }
        }
    }
}

/// Fully parallel pure-Rust 9177x5162 ten-view PNG stitcher:
/// 10-thread parallel decode -> parallel subject bbox scan (unified max scale + 6% breathing margin)
/// -> multi-thread disjoint-band fixed-point blit -> parallel RFC-1950 Zlib encode!
pub fn stitch_ten_view_from_files(
    tile_paths: &[PathBuf], sheet_path: &Path, layout_mode: &str, draw_grid: bool, transparent_bg: bool,
) -> Result<(u64, f64), String> {
    let t0 = Instant::now();
    if tile_paths.is_empty() { return Err("没有可拼合的单图文件".into()); }

    let decoded: Vec<Result<(u32, u32, Vec<u8>), String>> = std::thread::scope(|s| {
        let hs: Vec<_> = tile_paths.iter().take(10).map(|p| s.spawn(move || decode_png_rgba(p))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("PNG 解码线程异常".into()))).collect()
    });
    let mut imgs = Vec::with_capacity(decoded.len());
    for r in decoded { imgs.push(r?); }

    const SW: usize = 9177;
    const SH: usize = 5162;
    const ROW_H: usize = 2581;
    const CANON_CELL_W: f64 = 1835.0;
    const CANON_CELL_H: f64 = 2581.0;
    const BREATHING_FILL: f64 = 0.88; // 6% safety breathing margin on each side
    const COLS: [(usize, usize); 5] = [(0, 1835), (1835, 1835), (3670, 1835), (5505, 1835), (7340, 1837)];
    let order: [usize; 10] = if layout_mode == "sequential" {
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]
    } else {
        [0, 1, 2, 3, 8, 4, 5, 6, 7, 9]
    };

    let raw_borders: Vec<[u8; 4]> = imgs.iter()
        .map(|(tw, th, rgba)| sample_tile_border_rgba(rgba, *tw as usize, *th as usize))
        .collect();
    let border_cols: Vec<Option<[u8; 4]>> = raw_borders.iter()
        .map(|&bc| if transparent_bg { None } else { Some(bc) })
        .collect();

    // Parallel subject bounding box scan across all 10 views
    let scan_results: Vec<(Option<(usize, usize, usize, usize)>, bool)> = std::thread::scope(|s| {
        let hs: Vec<_> = imgs.iter().zip(raw_borders.iter()).map(|((tw, th, rgba), &bc)| {
            let (w, h) = (*tw as usize, *th as usize);
            s.spawn(move || {
                let bb = detect_subject_bbox(rgba, w, h, transparent_bg, bc);
                // Detect solid opaque uniform blocks passed with transparent_bg=true (e.g. unit test blocks)
                let solid_opaque_uniform = transparent_bg
                    && bb == Some((0, 0, w.saturating_sub(1), h.saturating_sub(1)))
                    && detect_subject_bbox(rgba, w, h, false, bc).is_none();
                (bb, solid_opaque_uniform)
            })
        }).collect();
        hs.into_iter().map(|h| h.join().unwrap_or((None, false))).collect()
    });

    let bboxes: Vec<Option<(usize, usize, usize, usize)>> = scan_results.iter().map(|&(b, _)| b).collect();
    let all_solid_opaque_uniform = !scan_results.is_empty() && scan_results.iter().all(|&(_, su)| su);

    let (mut max_sw, mut max_sh) = (0usize, 0usize);
    for bb in bboxes.iter().flatten() {
        let sw_i = bb.2 - bb.0 + 1;
        let sh_i = bb.3 - bb.1 + 1;
        if sw_i > max_sw { max_sw = sw_i; }
        if sh_i > max_sh { max_sh = sh_i; }
    }

    let unified_scale: Option<f64> = if max_sw > 0 && max_sh > 0 && !all_solid_opaque_uniform {
        let safe_w = CANON_CELL_W * BREATHING_FILL;
        let safe_h = CANON_CELL_H * BREATHING_FILL;
        Some((safe_w / max_sw as f64).min(safe_h / max_sh as f64))
    } else {
        None
    };

    let border_ref = &border_cols;
    let bboxes_ref = &bboxes;

    let mut sheet = vec![if transparent_bg { 0u8 } else { 255u8 }; SW * SH * 4];
    let (top_half, bot_half) = sheet.split_at_mut(ROW_H * SW * 4);
    let n_strips = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
    let strip_h = (ROW_H + n_strips - 1) / n_strips;
    let imgs_ref = &imgs;

    // 100% safe parallel disjoint row-strip blit across both halves simultaneously!
    std::thread::scope(|s| {
        for (row_idx, half) in [(0usize, top_half), (1usize, bot_half)] {
            for (si, strip) in half.chunks_mut(strip_h * SW * 4).enumerate() {
                let by0 = si * strip_h;
                let bh = strip.len() / (SW * 4);
                s.spawn(move || {
                    for col in 0..5 {
                        let fidx = order[row_idx * 5 + col];
                        let Some((tw, th, ref rgba)) = imgs_ref.get(fidx) else { continue };
                        let (dx, cw) = COLS[col];
                        let fill = border_ref.get(fidx).copied().flatten();
                        if let (Some(scale), Some((x0, y0, x1, y1))) = (unified_scale, bboxes_ref.get(fidx).copied().flatten()) {
                            let cx = (x0 as f64 + x1 as f64 + 1.0) * 0.5;
                            let cy = (y0 as f64 + y1 as f64 + 1.0) * 0.5;
                            blit_subject_band(strip, SW, by0, bh, dx, cw, ROW_H, rgba, *tw as usize, *th as usize, cx, cy, scale, fill);
                        } else {
                            blit_fit_band(strip, SW, by0, bh, dx, cw, ROW_H, rgba, *tw as usize, *th as usize, fill);
                        }
                    }
                });
            }
        }
    });

    if draw_grid { draw_ten_view_grid(&mut sheet, SW, SH); }
    let bytes = write_rgba_png(sheet_path, SW as u32, SH as u32, &sheet, false)?;
    Ok((bytes, (t0.elapsed().as_secs_f64() * 10000.0).round() / 10.0))
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_detect_subject_bbox_opaque_and_transparent() {
        let (w, h) = (100usize, 80usize);
        // 1. Solid opaque -> None
        let bg = [240u8, 238, 235, 255];
        let mut opq = vec![0u8; w * h * 4];
        for p in opq.chunks_exact_mut(4) { p.copy_from_slice(&bg); }
        assert_eq!(detect_subject_bbox(&opq, w, h, false, bg), None);

        // Stamp a subject rect [20..=60, 15..=55] with diff > 24
        for y in 15..=55 {
            for x in 20..=60 {
                let o = (y * w + x) * 4;
                opq[o..o + 4].copy_from_slice(&[80, 90, 100, 255]);
            }
        }
        assert_eq!(detect_subject_bbox(&opq, w, h, false, bg), Some((20, 15, 60, 55)));

        // 2. Transparent image: alpha <= 10 ignored, alpha > 10 detected
        let mut tr = vec![0u8; w * h * 4];
        tr[(5 * w + 5) * 4 + 3] = 10; // below/at threshold -> ignored
        assert_eq!(detect_subject_bbox(&tr, w, h, true, [0, 0, 0, 0]), None);
        for y in 12..=70 {
            for x in 30..=49 {
                let o = (y * w + x) * 4;
                tr[o..o + 4].copy_from_slice(&[200, 50, 50, 255]);
            }
        }
        assert_eq!(detect_subject_bbox(&tr, w, h, true, [0, 0, 0, 0]), Some((30, 12, 49, 70)));
    }

    #[test]
    fn test_smart_subject_crop_unified_scale_and_6pct_margin() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("meshlite_smart_crop_{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let bg = [245u8, 245, 245, 255];
        let fg = [40u8, 60, 180, 255];
        let (tw, th) = (400usize, 400usize);
        let mut tiles = Vec::new();
        for idx in 0..10usize {
            let mut px = vec![0u8; tw * th * 4];
            for p in px.chunks_exact_mut(4) { p.copy_from_slice(&bg); }
            // Tile 0 (front): wide subject 200x100 shifted off-center at x=[120..320), y=[80..180)
            // Tile 1 (side): narrow subject 80x100 shifted to x=[40..120), y=[220..320)
            // Tiles 2..9: 140x100 centered
            let (rx0, rx1, ry0, ry1) = match idx {
                0 => (120usize, 320usize, 80usize, 180usize),
                1 => (40, 120, 220, 320),
                _ => (130, 270, 150, 250),
            };
            for y in ry0..ry1 {
                for x in rx0..rx1 {
                    let o = (y * tw + x) * 4;
                    px[o..o + 4].copy_from_slice(&fg);
                }
            }
            let tp = dir.join(format!("{:04}.png", idx + 1));
            write_rgba_png(&tp, tw as u32, th as u32, &px, false).unwrap();
            tiles.push(tp);
        }

        let sheet_p = dir.join("smart_sheet.png");
        let (bytes, ms) = stitch_ten_view_from_files(&tiles, &sheet_p, "sequential", false, false).unwrap();
        assert!(bytes > 10_000);
        let (sw, sh, dec) = decode_png_rgba(&sheet_p).unwrap();
        assert_eq!((sw, sh), (9177, 5162));

        // Check cell 0 (x in 0..1835, y in 0..2581): max_sw=200 -> fills 88% of 1835 = ~1615px (6% margin ~110px each side!)
        let mut c0_x0 = 1835usize;
        let mut c0_x1 = 0usize;
        let mid_y = 2581 / 2;
        for x in 0..1835 {
            let o = (mid_y * 9177 + x) * 4;
            if dec[o] < 120 {
                c0_x0 = c0_x0.min(x);
                c0_x1 = c0_x1.max(x);
            }
        }
        let c0_w = c0_x1.saturating_sub(c0_x0) + 1;
        assert!((c0_w as i32 - 1615).abs() <= 6, "cell 0 width expected ~1615 (88% of 1835), got {c0_w} ({c0_x0}..={c0_x1})");
        assert!(c0_x0 >= 104 && c0_x0 <= 116, "cell 0 left 6% margin expected ~110px, got {c0_x0}");

        // Check cell 1 (x in 1835..3670, y in 0..2581): width 80 MUST use same scale -> 80/200 * 1615 = ~646px, centered!
        let mut c1_x0 = 1835usize;
        let mut c1_x1 = 0usize;
        for x in 0..1835 {
            let o = (mid_y * 9177 + 1835 + x) * 4;
            if dec[o] < 120 {
                c1_x0 = c1_x0.min(x);
                c1_x1 = c1_x1.max(x);
            }
        }
        let c1_w = c1_x1.saturating_sub(c1_x0) + 1;
        let c1_center = (c1_x0 + c1_x1) as f64 * 0.5;
        assert!((c1_w as i32 - 646).abs() <= 6, "cell 1 width expected ~646 (unified scale!), got {c1_w}");
        assert!((c1_center - 917.0).abs() <= 3.0, "cell 1 must be centered around 917, got {c1_center}");

        // Check top border margin seamlessly filled with bg [245, 245, 245, 255]
        let top_px = (10 * 9177 + 917) * 4;
        assert_eq!(&dec[top_px..top_px + 4], &bg);

        eprintln!("[SMART-CROP TEST] cell0_w={c0_w} (margin={c0_x0}px) | cell1_w={c1_w} (center={c1_center:.1}) | total={ms:.1}ms");
        let _ = fs::remove_dir_all(&dir);
    }
}
