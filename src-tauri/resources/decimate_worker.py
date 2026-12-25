"""MeshLite v2 — Persistent Blender Headless White-Mesh & Auto-Decimation Worker."""
from __future__ import annotations
import argparse, json, os, re, shutil, sys, tempfile, traceback
from pathlib import Path
from typing import Dict, List, Optional, Tuple

JSON_PREFIX = "@@MESHLITE_JSON@@"
FORMATS = {
    "stl": ".stl", "obj": ".obj", "glb": ".glb", "gltf": ".gltf", "fbx": ".fbx",
    "ply": ".ply", "usd": ".usd", "usdc": ".usdc", "usda": ".usda", "usdz": ".usdz",
    "abc": ".abc", "blend": ".blend",
}
EXT_TO_FMT = {v: k for k, v in FORMATS.items()}
WIN_RESERVED = {"CON", "PRN", "AUX", "NUL", *{f"COM{i}" for i in range(1, 10)}, *{f"LPT{i}" for i in range(1, 10)}}
_ITEM_ID: Optional[str] = None


def emit(p: dict) -> None:
    if _ITEM_ID is not None and "item_id" not in p:
        p = {**p, "item_id": _ITEM_ID}
    sys.stdout.write(JSON_PREFIX + json.dumps(p, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def emit_progress(pct: int, stage: str, msg: str) -> None:
    emit({"type": "progress", "percent": max(0, min(100, int(pct))), "stage": stage, "message": msg})


def format_bytes_short(n: int) -> str:
    if n >= 1 << 30: return f"{n / (1 << 30):.2f}".rstrip("0").rstrip(".") + "GB"
    if n >= 1 << 20:
        v = n / (1 << 20)
        return f"{v:.1f}MB" if v < 10 else f"{round(v)}MB"
    return f"{round(n / 1024)}KB" if n >= 1024 else f"{n}B"


def sanitize_filename(name: str, fallback: str = "part") -> str:
    s = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "_", name).strip(" .")
    if not s: return fallback
    return ("_" + s) if s.split(".")[0].upper() in WIN_RESERVED else s


def build_unique_part_names(names: List[str]) -> Dict[str, str]:
    taken, out = set(), {}
    for i, orig in enumerate(names, 1):
        b = sanitize_filename(orig, f"part_{i}")
        cand, k = b, 2
        while cand.lower() in taken:
            cand, k = f"{b}_{k}", k + 1
        taken.add(cand.lower())
        out[orig] = cand
    return out


def is_same_or_ancestor(cand: Path, target: Path) -> bool:
    try:
        c, t = cand.resolve(), target.resolve()
        return c == t or c in t.parents
    except Exception:
        cs, ts = str(cand).lower().rstrip("\\/"), str(target).lower().rstrip("\\/")
        return cs == ts or ts.startswith(cs + os.sep)


def resolve_final_output_path(
    input_path: Path, output_dir: Path, fmt: str, suffix_tpl: str,
    structure: str, final_bytes: int, actual_ratio: float,
    all_inputs: Optional[List[Path]] = None, stem_override: Optional[str] = None,
) -> Path:
    r_tag = f"r{actual_ratio:.2f}".rstrip("0").rstrip(".")
    raw = suffix_tpl.replace("{size}", format_bytes_short(final_bytes)).replace("{ratio}", r_tag)
    sfx = sanitize_filename(raw, "") if raw else ""
    base_stem = (stem_override or "").strip() or input_path.stem
    stem, ext = sanitize_filename(base_stem, "model"), FORMATS[fmt]
    guards = all_inputs if all_inputs else [input_path]
    collides = lambda p: any(is_same_or_ancestor(p, g) for g in guards)
    if structure == "parts":
        base = f"{stem}{sfx}" if sfx else f"{stem}_parts"
        cand = output_dir / base
        if not collides(cand) and not (cand.exists() and cand.is_file()): return cand
        for i in range(1, 10000):
            alt = output_dir / f"{base}_parts_{i}"
            if not collides(alt) and not alt.exists(): return alt
        raise RuntimeError("无法分配安全的分部件输出目录")
    cand = output_dir / f"{stem}{sfx}{ext}"
    if not collides(cand): return cand
    for i in range(1, 10000):
        alt = output_dir / f"{stem}{sfx}_{i}{ext}"
        if not collides(alt) and not alt.exists(): return alt
    raise RuntimeError("无法分配安全的输出文件路径")


def compute_next_ratio(lo_r: float, lo_s: int, hi_r: float, hi_s: int, cur_r: float, cur_s: int, target: int, min_r: float) -> float:
    if hi_s > lo_s and lo_s > 0:
        sec = lo_r + (target - lo_s) * (hi_r - lo_r) / (hi_s - lo_s)
        sec = lo_r + (sec - lo_r) * 0.985
        m = 0.15 * (hi_r - lo_r)
        nxt = max(lo_r + m, min(hi_r - m, sec))
    elif cur_s > target:
        nxt = max(min_r, min(hi_r * 0.85, cur_r * (target / max(1, cur_s)) * 0.92))
    else:
        nxt = (lo_r + hi_r) * 0.5
    return max(min_r, min(0.995, nxt))


def estimate_stl_ratio(target: int, fixed_t: int, dec_t: int, n_parts: int, min_r: float) -> float:
    budget = (target - 84 * max(1, n_parts)) / 50.0
    return min_r if (dec_t <= 0 or budget <= fixed_t) else max(min_r, min(0.99, ((budget - fixed_t) / dec_t) * 0.985))


def call_op_safe(op, **kw):
    valid = {p.identifier for p in op.get_rna_type().properties}
    return op(**{k: v for k, v in kw.items() if k in valid})


def import_single_into_scene(path: Path, append_blend: bool = False) -> None:
    import bpy
    ext, p = path.suffix.lower(), str(path)
    if ext == ".blend":
        if append_blend:
            with bpy.data.libraries.load(p, link=False) as (src, dst):
                dst.objects = list(src.objects)
            for o in dst.objects:
                if o is not None:
                    bpy.context.scene.collection.objects.link(o)
        else:
            bpy.ops.wm.open_mainfile(filepath=p, load_ui=False, use_scripts=False)
        return
    ops = {
        ".stl": getattr(bpy.ops.wm, "stl_import", None) or bpy.ops.import_mesh.stl,
        ".obj": getattr(bpy.ops.wm, "obj_import", None) or bpy.ops.import_scene.obj,
        ".glb": bpy.ops.import_scene.gltf, ".gltf": bpy.ops.import_scene.gltf,
        ".fbx": getattr(bpy.ops.wm, "fbx_import", None) or bpy.ops.import_scene.fbx,
        ".ply": getattr(bpy.ops.wm, "ply_import", None) or bpy.ops.import_mesh.ply,
        ".usd": bpy.ops.wm.usd_import, ".usdc": bpy.ops.wm.usd_import,
        ".usda": bpy.ops.wm.usd_import, ".usdz": bpy.ops.wm.usd_import, ".abc": bpy.ops.wm.alembic_import,
    }
    if ext not in ops: raise ValueError(f"不支持的输入格式: {ext}")
    call_op_safe(ops[ext], filepath=p)


def import_models(paths: List[Path]) -> None:
    import bpy
    if len(paths) == 1:
        if paths[0].suffix.lower() != ".blend":
            bpy.ops.wm.read_factory_settings(use_empty=True)
        import_single_into_scene(paths[0], append_blend=False)
        return
    bpy.ops.wm.read_factory_settings(use_empty=True)
    for p in paths:
        import_single_into_scene(p, append_blend=True)


def clean_mesh(mesh, weld: bool) -> None:
    import bmesh
    mesh.materials.clear()
    while len(mesh.uv_layers): mesh.uv_layers.remove(mesh.uv_layers[0])
    while len(getattr(mesh, "color_attributes", [])): mesh.color_attributes.remove(mesh.color_attributes[0])
    keep = {"position", ".edge_verts", ".corner_vert", ".corner_edge", ".hide_vert", ".hide_edge", ".hide_poly"}
    for n in [a.name for a in getattr(mesh, "attributes", []) if a.name not in keep and not a.name.startswith(".")]:
        try: mesh.attributes.remove(mesh.attributes[n])
        except Exception: pass
    bm = bmesh.new()
    try:
        bm.from_mesh(mesh)
        if weld and len(bm.verts): bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=1e-6)
        lv = [v for v in bm.verts if not v.link_faces]
        if lv: bmesh.ops.delete(bm, geom=lv, context="VERTS")
        le = [e for e in bm.edges if not e.link_faces]
        if le: bmesh.ops.delete(bm, geom=le, context="EDGES")
        bm.to_mesh(mesh); mesh.update()
    finally:
        bm.free()


def bake_white_meshes(structure: str) -> list:
    import bpy
    deps, baked = bpy.context.evaluated_depsgraph_get(), []
    for o in list(bpy.context.scene.objects):
        if o.type not in {"MESH", "CURVE", "SURFACE", "FONT", "META"} or (o.hide_viewport and o.hide_render): continue
        try:
            m = bpy.data.meshes.new_from_object(o.evaluated_get(deps), preserve_all_data_layers=False, depsgraph=deps)
            if not m or not len(m.polygons):
                if m: bpy.data.meshes.remove(m)
                continue
            m.transform(o.matrix_world.copy()); clean_mesh(m, weld=True)
            if not len(m.polygons): bpy.data.meshes.remove(m); continue
            m.name = f"Clean_{sanitize_filename(o.name)}"; baked.append((o.name, m))
        except Exception as exc:
            emit({"type": "log", "message": f"跳过物体 {o.name}: {exc}"})
    if not baked: raise RuntimeError("模型中未检测到有效的三维网格几何体。")
    for coll in (bpy.data.objects, bpy.data.actions, bpy.data.images, bpy.data.materials, bpy.data.armatures):
        for it in list(coll): coll.remove(it, do_unlink=True)
    root = bpy.context.scene.collection
    for c in list(root.children): root.children.unlink(c)
    objs = [bpy.data.objects.new(n, m) for n, m in baked]
    for o in objs: root.objects.link(o)
    try: bpy.data.orphans_purge(do_local_ids=True, do_linked_ids=True, do_recursive=True)
    except Exception: pass
    if structure == "join":
        if len(objs) > 1:
            bpy.ops.object.select_all(action="DESELECT")
            for o in objs: o.select_set(True)
            bpy.context.view_layer.objects.active = objs[0]; bpy.ops.object.join()
            objs = [bpy.context.view_layer.objects.active]
        objs[0].name = "MeshLite_Model"; clean_mesh(objs[0].data, weld=False)
    return objs


def count_geom(objs: list) -> Tuple[int, int]:
    p = t = 0
    for o in objs: o.data.calc_loop_triangles(); p += len(o.data.polygons); t += len(o.data.loop_triangles)
    return p, t


def apply_decimate(objs: list, snaps: dict, ratio: float, structure: str, min_part: int) -> Tuple[int, int]:
    import bpy
    r = max(0.0005, min(1.0, float(ratio)))
    for o in objs:
        old, fresh = o.data, snaps[o.name].copy(); o.data = fresh
        if old and old.users == 0: bpy.data.meshes.remove(old)
        o.modifiers.clear()
        if r >= 0.9999 or (structure == "parts" and len(fresh.polygons) < min_part): continue
        mod = o.modifiers.new("MeshLite_Decimate", "DECIMATE")
        mod.decimate_type, mod.ratio, mod.use_collapse_triangulate = "COLLAPSE", r, False
        deps = bpy.context.evaluated_depsgraph_get()
        dm = bpy.data.meshes.new_from_object(o.evaluated_get(deps), preserve_all_data_layers=False, depsgraph=deps)
        o.modifiers.clear()
        if dm and len(dm.polygons):
            clean_mesh(dm, weld=False); prev, o.data = o.data, dm
            if prev and prev.users == 0: bpy.data.meshes.remove(prev)
        elif dm: bpy.data.meshes.remove(dm)
    return count_geom(objs)


def export_one(out_path: Path, fmt: str, sel: bool) -> None:
    import bpy
    out_path.parent.mkdir(parents=True, exist_ok=True); p = str(out_path)
    if fmt == "blend":
        bpy.data.libraries.write(p, set(bpy.context.selected_objects if sel else bpy.context.scene.objects), compress=True); return
    if fmt in ("glb", "gltf"):
        ef = "GLB" if fmt == "glb" else "GLTF_EMBEDDED"
        try:
            if ef not in {i.identifier for i in bpy.ops.export_scene.gltf.get_rna_type().properties["export_format"].enum_items}:
                ef = "GLB" if fmt == "glb" else "GLTF_SEPARATE"
        except Exception: pass
        call_op_safe(bpy.ops.export_scene.gltf, filepath=p, export_format=ef, use_selection=sel, export_materials="NONE",
                     export_texcoords=False, export_normals=True, export_vertex_color="NONE", export_animations=False,
                     export_skins=False, export_morph=False, export_lights=False, export_cameras=False, export_apply=True)
        return
    tbl = {
        "stl": (bpy.ops.wm.stl_export, dict(ascii_format=False, export_selected_objects=sel, apply_modifiers=True)),
        "obj": (bpy.ops.wm.obj_export, dict(export_selected_objects=sel, export_materials=False, export_uv=False, export_colors=False, export_normals=True, apply_modifiers=True)),
        "fbx": (bpy.ops.export_scene.fbx, dict(use_selection=sel, object_types={"MESH"}, bake_anim=False, embed_textures=False, use_mesh_modifiers=True, colors_type="NONE", use_custom_props=False)),
        "ply": (bpy.ops.wm.ply_export, dict(ascii_format=False, export_selected_objects=sel, export_uv=False, export_normals=True, export_colors="NONE", apply_modifiers=True)),
        "abc": (bpy.ops.wm.alembic_export, dict(selected=sel, start=1, end=1, uvs=False, packuv=False, vcolors=False, export_custom_properties=False, as_background_job=False)),
    }
    if fmt in ("usd", "usdc", "usda", "usdz"):
        call_op_safe(bpy.ops.wm.usd_export, filepath=p, selected_objects_only=sel, export_materials=False, export_uvmaps=False,
                     export_mesh_colors=False, export_animation=False, export_armatures=False, export_shapekeys=False,
                     export_lights=False, export_cameras=False, export_meshes=True)
    elif fmt in tbl:
        call_op_safe(tbl[fmt][0], filepath=p, **tbl[fmt][1])
    else: raise ValueError(f"不支持的导出格式: {fmt}")


def dir_bytes(p: Path) -> int:
    return p.stat().st_size if p.is_file() else sum((Path(r) / f).stat().st_size for r, _, fs in os.walk(p) for f in fs)


def export_trial(objs: list, tdir: Path, fmt: str, structure: str, pnames: Dict[str, str], stem: str) -> Tuple[Path, int]:
    import bpy
    shutil.rmtree(tdir, ignore_errors=True); tdir.mkdir(parents=True, exist_ok=True); ext = FORMATS[fmt]
    if structure == "join":
        bpy.ops.object.select_all(action="DESELECT")
        for o in objs: o.select_set(True)
        bpy.context.view_layer.objects.active = objs[0]
        out = tdir / f"{stem}{ext}"; export_one(out, fmt, True)
        return out, dir_bytes(tdir)
    for o in objs:
        bpy.ops.object.select_all(action="DESELECT"); o.select_set(True); bpy.context.view_layer.objects.active = o
        export_one(tdir / f"{pnames[o.name]}{ext}", fmt, True)
    return tdir, dir_bytes(tdir)


def move_file(src: Path, dst: Path) -> None:
    if dst.exists(): dst.unlink()
    try: os.replace(src, dst)
    except OSError: shutil.copy2(src, dst)


def finalize_move(wdir: Path, wart: Path, final_path: Path, structure: str) -> None:
    final_path.parent.mkdir(parents=True, exist_ok=True)
    if structure == "parts":
        if final_path.exists(): shutil.rmtree(final_path)
        try: os.replace(wdir, final_path)
        except OSError: shutil.copytree(wdir, final_path)
        return
    scs = [p for p in wdir.iterdir() if p.is_file() and p != wart]
    move_file(wart, final_path)
    for sc in scs: move_file(sc, final_path.parent / sc.name)


def run_job(cfg: dict) -> dict:
    import bpy
    raw_paths = cfg.get("paths") or [cfg["input"]]
    inputs = [Path(p).resolve() for p in raw_paths]
    for p in inputs:
        if not p.is_file(): raise FileNotFoundError(f"输入文件不存在: {p}")
        if p.suffix.lower() not in EXT_TO_FMT: raise ValueError(f"不支持的输入格式: {p.suffix}")
    in_path = inputs[0]
    in_bytes = sum(p.stat().st_size for p in inputs)
    in_fmts = {EXT_TO_FMT[p.suffix.lower()] for p in inputs}
    in_fmt = next(iter(in_fmts)) if len(in_fmts) == 1 else "stl"
    out_fmt = in_fmt if cfg["format"] == "same" else cfg["format"].lower().lstrip(".")
    if out_fmt not in FORMATS: raise ValueError(f"不支持的导出格式: {cfg['format']}")
    out_dir = Path(cfg["output_dir"]).resolve() if cfg.get("output_dir") else in_path.parent
    is_merged = len(inputs) > 1
    structure = "join" if is_merged else cfg["structure"]
    min_r, min_part = max(0.001, min(0.5, float(cfg["min_ratio"]))), max(0, int(cfg["min_part_faces"]))
    merged_name = (cfg.get("merged_name") or "").strip() if is_merged else ""
    stem_override = merged_name or (f"{in_path.stem}_merged" if is_merged else None)
    stem = sanitize_filename(stem_override or in_path.stem, "model")

    emit_progress(8, "importing", f"正在导入合并组 ({len(inputs)} 个模型)..." if is_merged else f"正在导入模型: {in_path.name}")
    import_models(inputs)
    emit_progress(22, "cleaning", "正在清洗为纯白模..."); objs = bake_white_meshes(structure)
    orig_f, orig_t = count_geom(objs); pnames = build_unique_part_names([o.name for o in objs])
    emit({"type": "log", "message": f"清洗完成: {len(objs)} 个网格 | {orig_f:,} 面 ({orig_t:,} 三角面)"})
    snaps, tmp = {o.name: o.data.copy() for o in objs}, Path(tempfile.mkdtemp(prefix="meshlite_"))
    try:
        iters, note, ar, ff, ft, wdir, wart, wb = 0, "", 1.0, orig_f, orig_t, None, None, 0
        if cfg["mode"] == "ratio":
            ar = max(0.0005, min(1.0, float(cfg["ratio"])))
            emit_progress(55, "decimating", f"按比率 {ar:.3f} 执行精简...")
            ff, ft = apply_decimate(objs, snaps, ar, structure, min_part)
            wdir = tmp / "ratio_out"; wart, wb = export_trial(objs, wdir, out_fmt, structure, pnames, stem); iters = 1
        else:
            target = int(cfg["target_bytes"])
            if target <= 0: raise ValueError("目标文件大小必须大于 0。")
            base_dir, base_art = tmp / "trial_0", None
            if out_fmt == "stl":
                base_b = 84 * len(objs) + 50 * orig_t
            else:
                emit_progress(35, "baseline", f"正在测算纯白模 {out_fmt.upper()} 基准大小...")
                base_art, base_b = export_trial(objs, base_dir, out_fmt, structure, pnames, stem); iters = 1
            emit({"type": "log", "message": f"基准白模大小 = {format_bytes_short(base_b)} ({base_b:,} B)"})
            if base_b <= target:
                if base_art is None: base_art, base_b = export_trial(objs, base_dir, out_fmt, structure, pnames, stem); iters = 1
                wdir, wart, wb, note = base_dir, base_art, base_b, "清洗白模后已小于目标大小，无需减面"
            else:
                lo_r, lo_s, hi_r, hi_s = 0.0, 0, 1.0, base_b
                best_ok, over = None, (1.0, base_b, orig_f, orig_t, base_dir, base_art)
                if out_fmt == "stl":
                    fixed_t = sum(len(o.data.loop_triangles) for o in objs if structure == "parts" and len(o.data.polygons) < min_part)
                    nr = estimate_stl_ratio(target, fixed_t, orig_t - fixed_t, len(objs), min_r)
                else:
                    nr = max(min_r, min(0.99, (target / max(1, base_b)) * 0.95))
                low_ok, tried_floor, tol = int(target * 0.92), False, min(0.002, min_r * 0.5)
                for ri in range(1, 6):
                    emit_progress(40 + ri * 8, "iterating", f"自动逼近第 {ri}/5 轮 (比率 {nr:.4f})...")
                    fc, tr = apply_decimate(objs, snaps, nr, structure, min_part)
                    td = tmp / f"trial_{ri}"; art, tb = export_trial(objs, td, out_fmt, structure, pnames, stem); iters += 1
                    emit({"type": "log", "message": f"第 {ri} 轮 (比率 {nr:.4f}): {format_bytes_short(tb)} ({tb:,} B), {fc:,} 面"})
                    if tb <= target:
                        if best_ok is None or tb > best_ok[1]: best_ok = (nr, tb, fc, tr, td, art)
                        if nr > lo_r: lo_r, lo_s = nr, tb
                        if tb >= low_ok: break
                    else:
                        if over[5] is None or tb < over[1]: over = (nr, tb, fc, tr, td, art)
                        if nr < hi_r: hi_r, hi_s = nr, tb
                        if nr <= min_r + 1e-6: tried_floor = True; break
                    if hi_r - lo_r < tol: break
                    nr = compute_next_ratio(lo_r, lo_s, hi_r, hi_s, nr, tb, target, min_r)
                if best_ok is None and not tried_floor:
                    fc, tr = apply_decimate(objs, snaps, min_r, structure, min_part)
                    td = tmp / "trial_min"; art, tb = export_trial(objs, td, out_fmt, structure, pnames, stem); iters += 1
                    if tb <= target: best_ok = (min_r, tb, fc, tr, td, art)
                    elif over[5] is None or tb < over[1]: over = (min_r, tb, fc, tr, td, art)
                if best_ok: ar, wb, ff, ft, wdir, wart = best_ok
                else:
                    ar, wb, ff, ft, wdir, wart = over
                    if wart is None: wart, wb = export_trial(objs, wdir, out_fmt, structure, pnames, stem)
                    note = f"已达最小安全比率({min_r})，无法继续压至目标大小"

        emit_progress(94, "saving", "正在写入最终导出文件...")
        fp = resolve_final_output_path(in_path, out_dir, out_fmt, cfg["suffix"], structure, wb, ar, all_inputs=inputs, stem_override=stem_override)
        finalize_move(wdir, wart, fp, structure)
        emit_progress(100, "done", "精简完成")
        return {
            "type": "result", "ok": True, "input_path": str(in_path), "output_path": str(fp),
            "is_dir": structure == "parts", "format": out_fmt.upper(), "input_bytes": in_bytes,
            "output_bytes": wb, "orig_faces": orig_f, "final_faces": ff, "orig_tris": orig_t, "final_tris": ft,
            "actual_ratio": round(ar, 4), "saved_percent": round(((in_bytes - wb) / in_bytes) * 100.0, 2) if in_bytes else 0.0,
            "iterations": iters, "part_count": len(objs), "note": note,
        }
    finally:
        for s in snaps.values():
            try:
                if s.users == 0: bpy.data.meshes.remove(s)
            except Exception: pass
        shutil.rmtree(tmp, ignore_errors=True)


def main() -> None:
    global _ITEM_ID
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    p = argparse.ArgumentParser()
    for k, d in [("--manifest", ""), ("--input", ""), ("--output-dir", ""), ("--format", "stl"), ("--suffix", "_lite"), ("--mode", "size"), ("--structure", "join")]:
        p.add_argument(k, default=d)
    p.add_argument("--target-bytes", type=int, default=50 * 1024 * 1024)
    p.add_argument("--ratio", type=float, default=0.5)
    p.add_argument("--min-part-faces", type=int, default=200)
    p.add_argument("--min-ratio", type=float, default=0.005)
    args = p.parse_args(argv)
    if args.manifest:
        m = json.loads(Path(args.manifest).read_text(encoding="utf-8-sig"))
        for it in m["items"]:
            _ITEM_ID = it["id"]
            emit({"type": "item-start", "index": it["index"], "total": it["total"], "path": it["path"]})
            item_cfg = {**m, "input": it["path"]}
            for k in ("paths", "merged_name", "mode", "target_bytes", "structure"):
                if it.get(k) is not None:
                    item_cfg[k] = it[k]
            try: emit(run_job(item_cfg))
            except Exception as exc: emit({"type": "error", "ok": False, "message": str(exc), "traceback": traceback.format_exc()})
    else:
        try: emit(run_job(vars(args)))
        except Exception as exc: emit({"type": "error", "ok": False, "message": str(exc), "traceback": traceback.format_exc()}); sys.exit(1)


if __name__ == "__main__":
    main()
