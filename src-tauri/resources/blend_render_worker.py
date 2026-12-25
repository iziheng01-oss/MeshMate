import json, os, re, sys, time, zipfile
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Optional
import bpy
from mathutils import Matrix, Vector

PREFIX = "@@MESHLITE_JSON@@"
TEMPLATE_MODEL_EXTS = {
    ".stl", ".obj", ".glb", ".gltf", ".fbx", ".ply",
    ".usd", ".usdc", ".usda", ".usdz", ".abc", ".3mf",
}

def emit(obj): print(PREFIX + json.dumps(obj, ensure_ascii=False), flush=True)

def sanitize_name(name: str, fallback: str = "cam") -> str:
    s = re.sub(r'[<>:"/\\|?*\x00-\x1f]+', "_", (name or "").strip()).strip(" .") or fallback
    stem = s.split(".")[0].upper()
    return ("_" + s) if (stem in {"CON", "PRN", "AUX", "NUL"} or re.match(r"^(COM|LPT)[1-9]$", stem)) else s

def _parse_ver_tuple(name: str) -> tuple:
    parts = []
    for seg in re.split(r"[._-]+", name or ""):
        if seg.isdigit():
            parts.append(int(seg))
        else:
            m = re.match(r"(\d+)", seg)
            parts.append(int(m.group(1)) if m else -1)
    return tuple(parts)

def find_latest_startup_blend() -> Optional[Path]:
    """Locate %APPDATA%\\Blender Foundation\\Blender\\<latest_ver>\\config\\startup.blend."""
    candidates = []
    appdata = os.environ.get("APPDATA", "")
    if appdata:
        broot = Path(appdata) / "Blender Foundation" / "Blender"
        if broot.is_dir():
            for d in broot.iterdir():
                if not d.is_dir():
                    continue
                sp = d / "config" / "startup.blend"
                if sp.is_file():
                    candidates.append((_parse_ver_tuple(d.name), sp))
    user_cfg = os.environ.get("BLENDER_USER_CONFIG", "")
    if user_cfg:
        sp = Path(user_cfg) / "startup.blend"
        if sp.is_file():
            candidates.append(((999999,), sp))
    if not candidates:
        return None
    candidates.sort(key=lambda item: item[0], reverse=True)
    return candidates[0][1]

def _resolve_op(mod, name: str):
    if mod is None:
        return None
    try:
        op = getattr(mod, name)
        op.get_rna_type()
        return op
    except Exception:
        return None

def _call_op_safe(op, **kw):
    valid = {p.identifier for p in op.get_rna_type().properties}
    return op(**{k: v for k, v in kw.items() if k in valid})

def _import_3mf_fallback(model_path: Path) -> None:
    """Pure-Python fallback 3MF mesh importer (reads 3D/*.model XML inside the 3MF ZIP)."""
    meshes_created = 0
    with zipfile.ZipFile(str(model_path), "r") as zf:
        model_entries = [n for n in zf.namelist() if n.lower().endswith(".model")]
        if not model_entries:
            raise RuntimeError("3MF 压缩包中未找到 .model 几何文件")
        for entry in model_entries:
            root = ET.fromstring(zf.read(entry))
            obj_meshes = {}
            for elem in root.iter():
                if elem.tag.split("}")[-1] != "object":
                    continue
                oid = elem.attrib.get("id", str(len(obj_meshes) + 1))
                oname = elem.attrib.get("name") or f"{model_path.stem}_{oid}"
                mesh_el = None
                for ch in elem:
                    if ch.tag.split("}")[-1] == "mesh":
                        mesh_el = ch
                        break
                if mesh_el is None:
                    continue
                verts, faces = [], []
                for sub in mesh_el:
                    stag = sub.tag.split("}")[-1]
                    if stag == "vertices":
                        for v in sub:
                            if v.tag.split("}")[-1] == "vertex":
                                verts.append((float(v.attrib["x"]), float(v.attrib["y"]), float(v.attrib["z"])))
                    elif stag == "triangles":
                        for t in sub:
                            if t.tag.split("}")[-1] == "triangle":
                                faces.append((int(t.attrib["v1"]), int(t.attrib["v2"]), int(t.attrib["v3"])))
                if verts and faces:
                    obj_meshes[oid] = (oname, verts, faces)
            # Check optional <build><item objectid="..." transform="..."/>
            build_items = []
            for elem in root.iter():
                if elem.tag.split("}")[-1] == "item" and "objectid" in elem.attrib:
                    build_items.append((elem.attrib["objectid"], elem.attrib.get("transform", "")))
            spawn_list = build_items if build_items else [(oid, "") for oid in obj_meshes.keys()]
            for oid, xform_str in spawn_list:
                if oid not in obj_meshes:
                    continue
                oname, verts, faces = obj_meshes[oid]
                me = bpy.data.meshes.new(oname)
                me.from_pydata(verts, [], faces)
                me.update()
                ob = bpy.data.objects.new(oname, me)
                if xform_str.strip():
                    vals = [float(x) for x in xform_str.strip().split()]
                    if len(vals) == 12:
                        # 3MF 4x3 row-major affine matrix: m00 m01 m02 m10 m11 m12 m20 m21 m22 m30 m31 m32
                        ob.matrix_world = Matrix((
                            (vals[0], vals[3], vals[6], vals[9]),
                            (vals[1], vals[4], vals[7], vals[10]),
                            (vals[2], vals[5], vals[8], vals[11]),
                            (0.0, 0.0, 0.0, 1.0),
                        ))
                bpy.context.scene.collection.objects.link(ob)
                meshes_created += 1
    if meshes_created == 0:
        raise RuntimeError(f"3MF 文件未解析出有效三角网格: {model_path.name}")

def _import_non_blend_model(model_path: Path) -> None:
    ext, p = model_path.suffix.lower(), str(model_path)
    op = None
    if ext == ".stl":
        op = _resolve_op(bpy.ops.wm, "stl_import") or _resolve_op(getattr(bpy.ops, "import_mesh", None), "stl")
    elif ext == ".obj":
        op = _resolve_op(bpy.ops.wm, "obj_import") or _resolve_op(getattr(bpy.ops, "import_scene", None), "obj")
    elif ext == ".ply":
        op = _resolve_op(bpy.ops.wm, "ply_import") or _resolve_op(getattr(bpy.ops, "import_mesh", None), "ply")
    elif ext in (".glb", ".gltf"):
        op = _resolve_op(getattr(bpy.ops, "import_scene", None), "gltf")
    elif ext == ".fbx":
        op = _resolve_op(bpy.ops.wm, "fbx_import") or _resolve_op(getattr(bpy.ops, "import_scene", None), "fbx")
    elif ext == ".abc":
        op = _resolve_op(bpy.ops.wm, "alembic_import")
    elif ext in (".usd", ".usdc", ".usda", ".usdz"):
        op = _resolve_op(bpy.ops.wm, "usd_import")
    elif ext == ".3mf":
        op = _resolve_op(getattr(bpy.ops, "import_mesh", None), "threemf") or _resolve_op(bpy.ops.wm, "threemf_import")
        if op is None:
            _import_3mf_fallback(model_path)
            return
    else:
        raise ValueError(f"不支持的非 .blend 模型格式: {ext}")
    if op is None:
        raise RuntimeError(f"当前 Blender 版本未找到 {ext} 导入算子")
    _call_op_safe(op, filepath=p)

def _compute_meshes_world_bbox(objs):
    """Exact world-space AABB across MESH objects (numpy fast-path with bound_box fallback)."""
    deps = bpy.context.evaluated_depsgraph_get()
    lo = [float("inf")] * 3
    hi = [float("-inf")] * 3
    found = False
    np = None
    try:
        import numpy as _np
        np = _np
    except Exception:
        np = None

    for o in objs:
        if o.type != "MESH" or not o.data or len(o.data.vertices) == 0:
            continue
        eo = None
        try:
            eo = o.evaluated_get(deps)
        except Exception:
            eo = o
        mw = eo.matrix_world
        used_verts = False
        if np is not None and eo.data and 0 < len(eo.data.vertices) <= 2_000_000:
            try:
                nv = len(eo.data.vertices)
                co = np.empty(nv * 3, dtype=np.float64)
                eo.data.vertices.foreach_get("co", co)
                pts = co.reshape((nv, 3))
                mat = np.array(mw, dtype=np.float64)
                wpts = pts @ mat[:3, :3].T + mat[:3, 3]
                mn = wpts.min(axis=0)
                mx = wpts.max(axis=0)
                for k in range(3):
                    if float(mn[k]) < lo[k]: lo[k] = float(mn[k])
                    if float(mx[k]) > hi[k]: hi[k] = float(mx[k])
                found = True
                used_verts = True
            except Exception:
                used_verts = False
        if not used_verts:
            for c in eo.bound_box:
                v = mw @ Vector(c)
                for k in range(3):
                    if v[k] < lo[k]: lo[k] = float(v[k])
                    if v[k] > hi[k]: hi[k] = float(v[k])
                found = True
    return (lo, hi) if found else None

def _prepare_template_model_scene(model_path: Path, startup_p: Path, render_mode: str):
    """Open latest startup.blend, replace placeholder meshes with imported model, fit to template scale in memory."""
    emit({"type": "status", "message": f"正在加载默认模板 {startup_p.parent.parent.name}/startup.blend 并导入 {model_path.name}..."})
    bpy.ops.wm.open_mainfile(filepath=str(startup_p), load_ui=False, use_scripts=False)
    sc = bpy.context.scene
    bpy.context.view_layer.update()

    # 1. Measure visible placeholder MESHes (e.g. Roundcube ~1.98m) & preserve first material
    vis_placeholders = [
        o for o in sc.objects
        if o.type == "MESH" and o.data and len(o.data.vertices) > 0 and o.visible_get() and not o.hide_render
    ]
    target_span = 1.95
    bb_tpl = _compute_meshes_world_bbox(vis_placeholders)
    if bb_tpl is not None:
        lo_t, hi_t = bb_tpl
        sp_t = max(hi_t[0] - lo_t[0], hi_t[1] - lo_t[1], hi_t[2] - lo_t[2])
        if 0.05 <= sp_t <= 50.0:
            target_span = sp_t

    template_mat = None
    for o in vis_placeholders:
        for m in getattr(o.data, "materials", []):
            if m is not None:
                template_mat = m
                try: template_mat.use_fake_user = True
                except Exception: pass
                break
        if template_mat is not None:
            break

    # Remove template placeholder MESH objects while keeping cameras, empties, lights, world & compositor
    for o in [o for o in list(sc.objects) if o.type == "MESH"]:
        bpy.data.objects.remove(o, do_unlink=True)

    # 2. Import non-.blend model using native Blender 5.3 operators
    before_objs = set(bpy.data.objects)
    _import_non_blend_model(model_path)
    imported_objs = [o for o in bpy.data.objects if o not in before_objs]

    # Remove any cameras/lights brought in by FBX/GLB/USD so template studio rig stays intact
    for o in list(imported_objs):
        if o.type in ("CAMERA", "LIGHT"):
            bpy.data.objects.remove(o, do_unlink=True)
            imported_objs.remove(o)

    sc_objs = set(sc.objects)
    for o in imported_objs:
        if o not in sc_objs:
            try: sc.collection.objects.link(o)
            except Exception: pass

    imported_meshes = [o for o in imported_objs if o.type == "MESH" and o.data and len(o.data.vertices) > 0]
    if not imported_meshes:
        raise RuntimeError(f"导入模型未包含有效网格: {model_path.name}")

    # 3. Temporary in-memory centering to (0, 0, 0) & uniform scaling to target_span (never mutates disk file!)
    bpy.context.view_layer.update()
    bb_imp = _compute_meshes_world_bbox(imported_meshes)
    if bb_imp is None:
        raise RuntimeError(f"无法计算导入模型包围盒: {model_path.name}")
    lo, hi = bb_imp
    center = Vector(((lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5, (lo[2] + hi[2]) * 0.5))
    max_dim = max(hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2])
    scale_factor = (target_span / max_dim) if max_dim > 1e-9 else 1.0

    fit_root = bpy.data.objects.new("__MESHLITE_FIT_ROOT__", None)
    fit_root.location = (0.0, 0.0, 0.0)
    fit_root.rotation_euler = (0.0, 0.0, 0.0)
    fit_root.scale = (1.0, 1.0, 1.0)
    sc.collection.objects.link(fit_root)

    imported_set = set(imported_objs)
    top_roots = [o for o in imported_objs if o.parent is None or o.parent not in imported_set]
    for r_obj in top_roots:
        mw = r_obj.matrix_world.copy()
        r_obj.parent = fit_root
        r_obj.matrix_parent_inverse = Matrix.Identity(4)
        r_obj.matrix_basis = mw

    fit_root.scale = (scale_factor, scale_factor, scale_factor)
    fit_root.location = (-center.x * scale_factor, -center.y * scale_factor, -center.z * scale_factor)
    bpy.context.view_layer.update()

    # 4. In scene mode, assign template placeholder material to material-less meshes (e.g. STL/PLY)
    if render_mode == "scene" and template_mat is not None:
        for o in imported_meshes:
            has_mat = any(m is not None for m in o.data.materials)
            if not has_mat:
                o.data.materials.clear()
                o.data.materials.append(template_mat)

    emit({
        "type": "status",
        "message": f"模板适配完成: {model_path.name} 原跨度 {max_dim:.3f} -> {target_span:.3f}m (×{scale_factor:.4g})",
    })

def compute_smart_res(orig_w: int, orig_h: int, cell_w: int = 1835, cell_h: int = 2581):
    """Largest aspect-preserving inscribed resolution inside (cell_w, cell_h) -> ZERO cropping!"""
    if orig_w <= 0 or orig_h <= 0:
        return cell_w, cell_h
    scale = min(cell_w / float(orig_w), cell_h / float(orig_h))
    rw = max(2, min(cell_w, int(round(orig_w * scale))))
    rh = max(2, min(cell_h, int(round(orig_h * scale))))
    # Keep even dimensions when smaller than cell edge (friendly to GPU denoisers/codecs)
    if rw < cell_w and (rw & 1): rw -= 1
    if rh < cell_h and (rh & 1): rh -= 1
    return max(2, rw), max(2, rh)

def inspect_blend(blend_path: str):
    p = Path(blend_path)
    if not p.is_file():
        return emit({"type": "inspect_err", "path": blend_path, "message": "文件不存在"})
    ext = p.suffix.lower()
    is_template_model = (ext != ".blend")
    startup_p = None
    try:
        if is_template_model:
            if ext not in TEMPLATE_MODEL_EXTS:
                return emit({"type": "inspect_err", "path": blend_path, "message": f"不支持的模型格式: {ext}"})
            startup_p = find_latest_startup_blend()
            if startup_p is None:
                return emit({
                    "type": "inspect_err", "path": blend_path,
                    "message": "未找到 Blender 默认模板 startup.blend（请在 Blender 中保存启动文件）",
                })
            bpy.ops.wm.open_mainfile(filepath=str(startup_p), load_ui=False, use_scripts=False)
        else:
            bpy.ops.wm.open_mainfile(filepath=str(p), load_ui=False, use_scripts=False)

        sc = bpy.context.scene
        act = sc.camera
        cams, seen = [], set()
        for o in sc.objects:
            if o.type == "CAMERA" and o.data and o.name not in seen:
                seen.add(o.name)
                cams.append({
                    "name": o.name, "cam_type": str(o.data.type),
                    "lens": round(float(getattr(o.data, "lens", 50.0)), 1),
                    "ortho_scale": round(float(getattr(o.data, "ortho_scale", 6.0)), 3),
                    "is_active": bool(act and act.name == o.name),
                })
        cams.sort(key=lambda c: [int(t) if t.isdigit() else t.lower() for t in re.split(r"(\d+)", c["name"])])
        eng = str(sc.render.engine)
        samples = int(getattr(sc.cycles, "samples", 64)) if eng == "CYCLES" else (
            int(getattr(sc.eevee, "taa_render_samples", 64)) if "EEVEE" in eng else 0
        )
        f0, f1 = int(sc.frame_start), int(sc.frame_end)
        if f0 == 0 and f1 == 10:
            f0 = 1
        if f1 < f0:
            f1 = f0
        unpacked = False if is_template_model else any(
            i.packed_file is None and i.filepath for i in bpy.data.images if i.source == "FILE"
        )
        rw, rh = compute_smart_res(int(sc.render.resolution_x), int(sc.render.resolution_y))
        payload = {
            "type": "inspect_ok", "path": str(p), "name": p.name, "dir": str(p.parent),
            "size_bytes": p.stat().st_size, "cameras": cams,
            "frame_start": f0, "frame_end": f1, "frame_count": f1 - f0 + 1,
            "engine": eng, "res_x": int(sc.render.resolution_x), "res_y": int(sc.render.resolution_y),
            "smart_res_x": rw, "smart_res_y": rh,
            "res_pct": int(sc.render.resolution_percentage), "film_transparent": bool(sc.render.film_transparent),
            "samples": samples, "has_unpacked_external": unpacked,
            "max_bounces": int(getattr(sc.cycles, "max_bounces", 12)) if eng == "CYCLES" else 0,
            "is_template_model": is_template_model,
        }
        if is_template_model and startup_p is not None:
            payload["template_blend"] = str(startup_p)
        emit(payload)
    except Exception as e:
        emit({"type": "inspect_err", "path": blend_path, "message": f"读取工程失败: {e}"})

def pack_copy_blend(src_path: str, dst_path: str):
    try:
        bpy.ops.wm.open_mainfile(filepath=src_path, load_ui=False)
        try: bpy.ops.file.pack_all()
        except Exception: pass
        bpy.ops.wm.save_as_mainfile(filepath=dst_path, copy=True)
        emit({"type": "pack_ok", "path": dst_path})
    except Exception as e:
        emit({"type": "pack_err", "message": f"打包外部资源失败: {e}"})
        sys.exit(1)

def render_manifest(manifest_path: str):
    with open(manifest_path, "r", encoding="utf-8-sig") as f:
        cfg = json.load(f)
    blend_path = cfg["blend_path"]
    cameras = cfg.get("cameras", [])
    raw_slots = cfg.get("frame_slots")
    raw_frames = cfg.get("frames")
    slots = None
    if raw_slots:
        slots = [(int(s[0]), int(s[1])) for s in raw_slots]
    elif raw_frames:
        slots = [(i, int(fr)) for i, fr in enumerate(raw_frames)]
    elif "frame_start" in cfg and "frame_end" in cfg:
        cf0, cf1 = int(cfg["frame_start"]), int(cfg["frame_end"])
        if cf1 < cf0: cf1 = cf0
        slots = [(i, fr) for i, fr in enumerate(range(cf0, cf1 + 1))]
    res_mode = cfg.get("res_mode", "smart_fit")  # smart_fit | fit_1835 | native
    safe_desktop = bool(cfg.get("safe_desktop", True))
    turbo_cycles = bool(cfg.get("turbo_cycles", True))
    persistent_pref = cfg.get("persistent_data", None)  # None = auto by scene weight, bool = explicit
    trans_ov = cfg.get("transparent_override", "keep")
    samples_ov = cfg.get("samples_override", None)
    render_mode = cfg.get("render_mode", "scene")  # scene | gray_workbench
    matcap_path = (cfg.get("matcap_path") or "").strip()
    matcap_name = (cfg.get("matcap_name") or "").strip()
    output_dir = Path(cfg["output_dir"])
    multi_cam = len(cameras) > 1 or bool(cfg.get("multi_cam", False))
    sheet_paths_map = cfg.get("sheet_paths") or {}

    output_dir.mkdir(parents=True, exist_ok=True)
    model_p = Path(blend_path)
    is_template_model = (model_p.suffix.lower() != ".blend")
    if is_template_model:
        if model_p.suffix.lower() not in TEMPLATE_MODEL_EXTS:
            raise ValueError(f"不支持的模型格式: {model_p.suffix}")
        startup_p = find_latest_startup_blend()
        if startup_p is None:
            raise RuntimeError("未找到 Blender 默认模板 startup.blend（请在 Blender 中保存启动文件）")
        _prepare_template_model_scene(model_p, startup_p, render_mode)
    else:
        emit({"type": "status", "message": "正在加载 .blend 工程文件..."})
        bpy.ops.wm.open_mainfile(filepath=str(blend_path), load_ui=False)

    sc = bpy.context.scene
    if not slots:
        sf0, sf1 = int(sc.frame_start), int(sc.frame_end)
        if sf0 == 0 and sf1 == 10: sf0 = 1
        if sf1 < sf0: sf1 = sf0
        slots = [(i, fr) for i, fr in enumerate(range(sf0, sf1 + 1))]
    r = sc.render
    img_set = r.image_settings

    # Blender 5.0+ rule: ALWAYS set media_type before file_format!
    if hasattr(img_set, "media_type"):
        try: img_set.media_type = "IMAGE"
        except Exception: pass
    img_set.file_format = "PNG"
    img_set.color_depth = "8"
    img_set.compression = 15

    if trans_ov == "transparent": r.film_transparent = True
    elif trans_ov == "opaque": r.film_transparent = False
    is_trans = bool(r.film_transparent)
    img_set.color_mode = "RGBA" if is_trans else "RGB"

    # Smart aspect-ratio framing (prevents cropping 1:1 or landscape blends!)
    orig_w, orig_h = int(r.resolution_x), int(r.resolution_y)
    if res_mode == "smart_fit":
        rw, rh = compute_smart_res(orig_w, orig_h, 1835, 2581)
        r.resolution_x, r.resolution_y, r.resolution_percentage = rw, rh, 100
    elif res_mode == "fit_1835":
        r.resolution_x, r.resolution_y, r.resolution_percentage = 1835, 2581, 100
    # native keeps orig_w, orig_h, percentage

    # Blender 5.2+ Cycles Texture Cache (huge VRAM savings on 4K/6K EXR textures!)
    for attr in ("use_texture_cache", "use_auto_generate_texture_cache"):
        if hasattr(r, attr):
            try: setattr(r, attr, True)
            except Exception: pass

    # Smart persistent_data: auto-ON for light/medium scenes (<80MB & <800k polys), OFF for mega scenes to protect 16GB RAM
    file_mb = Path(blend_path).stat().st_size / (1024.0 * 1024.0) if Path(blend_path).is_file() else 0.0
    total_polys = sum(len(o.data.polygons) for o in sc.objects if o.type == "MESH" and o.data)
    use_persist = (file_mb < 80.0 and total_polys < 800_000) if persistent_pref is None else bool(persistent_pref)
    try: r.use_persistent_data = use_persist
    except Exception: pass

    if safe_desktop:
        try:
            r.threads_mode = "FIXED"
            r.threads = max(1, (os.cpu_count() or 4) - 2)
        except Exception: pass
        if r.engine == "CYCLES":
            try:
                sc.cycles.use_auto_tile = True
                if int(getattr(sc.cycles, "tile_size", 2048)) > 512:
                    sc.cycles.tile_size = 512
            except Exception: pass

    # Prefer RTX OPTIX hardware raytracing (2-3x faster than CUDA!) while staying TDR-safe via tile_size=512
    active_backend = "CPU"
    if render_mode == "gray_workbench":
        r.engine = "BLENDER_WORKBENCH"
        active_backend = "MATCAP"
        sh = sc.display.shading
        sh.light = "MATCAP"
        sh.color_type = "SINGLE"
        sh.single_color = (0.8, 0.8, 0.8)
        sh.show_shadows = False
        sh.show_cavity = False
        sh.show_specular_highlight = True
        try: sc.display.render_aa = "8"
        except Exception: pass
        try:
            sc.view_settings.view_transform = "Standard"
            sc.view_settings.look = "None"
            sc.view_settings.exposure = 0.0
        except Exception: pass
        # Strictly render only viewport-visible objects (consistent with 3D viewer!)
        for o in sc.objects:
            if o.type in ("MESH", "CURVE", "SURFACE", "FONT", "META"):
                try: o.hide_render = not o.visible_get()
                except Exception: pass
        # Resolve MatCap: explicit path -> AppData latest Blender matcap dir -> built-in basic_grey.exr
        mc_file = Path(matcap_path) if (matcap_path and Path(matcap_path).is_file()) else None
        if mc_file is None:
            appdata = os.environ.get("APPDATA", "")
            if appdata:
                broot = Path(appdata) / "Blender Foundation" / "Blender"
                if broot.is_dir():
                    vdirs = sorted([d for d in broot.iterdir() if d.is_dir()], key=lambda d: [int(x) if x.isdigit() else 0 for x in d.name.split(".")], reverse=True)
                    for vd in vdirs:
                        mdir = vd / "datafiles" / "studiolights" / "matcap"
                        if not mdir.is_dir(): continue
                        want = (matcap_name or "Z-MatCap Gray").lower()
                        for cand in mdir.iterdir():
                            if cand.is_file() and cand.stem.lower() == want:
                                mc_file = cand
                                break
                        if mc_file: break
        loaded_sl = None
        if mc_file is not None:
            try:
                loaded_sl = bpy.context.preferences.studio_lights.load(str(mc_file), type="MATCAP")
            except Exception:
                loaded_sl = None
        if loaded_sl is not None:
            try: sh.studio_light = loaded_sl.name
            except Exception: pass
            active_backend = f"MATCAP:{mc_file.stem}"
        else:
            # Fallback to matching or basic_grey built-in matcap
            try:
                want_low = (matcap_name or "").lower()
                picked = None
                for sl in bpy.context.preferences.studio_lights:
                    if sl.type == "MATCAP":
                        if want_low and Path(sl.name).stem.lower() == want_low:
                            picked = sl.name; break
                        if not picked and "basic_grey" in sl.name.lower():
                            picked = sl.name
                if picked:
                    sh.studio_light = picked
                    active_backend = f"MATCAP:{Path(picked).stem}"
            except Exception: pass
        # Clean white studio backdrop in Workbench gray mode when not transparent
        if not is_trans and sc.world is not None:
            try:
                sc.world.use_nodes = False
                sc.world.color = (1.0, 1.0, 1.0)
            except Exception: pass
    elif r.engine == "CYCLES" and getattr(sc.cycles, "device", "CPU") == "GPU":
        try:
            prefs = bpy.context.preferences.addons.get("cycles")
            if prefs:
                cp = prefs.preferences
                for backend in ("OPTIX", "CUDA", "HIP", "ONEAPI", "METAL"):
                    try:
                        cp.compute_device_type = backend
                        cp.get_devices()
                        if any(d.type == backend for d in cp.devices):
                            for d in cp.devices: d.use = (d.type == backend)
                            active_backend = backend
                            break
                    except Exception:
                        continue
        except Exception:
            pass

    # Smart Cycles Turbo: clamp pathological bounce counts (e.g. 258 -> 12) + OptiX GPU denoiser!
    if r.engine == "CYCLES" and turbo_cycles:
        c = sc.cycles
        try:
            if int(c.max_bounces) > 12: c.max_bounces = 12
            if int(c.diffuse_bounces) > 4: c.diffuse_bounces = 4
            if int(c.glossy_bounces) > 4: c.glossy_bounces = 4
            if int(c.transmission_bounces) > 12: c.transmission_bounces = 12
            if int(c.transparent_max_bounces) > 8: c.transparent_max_bounces = 8
            if int(c.volume_bounces) > 2: c.volume_bounces = 2
            c.use_adaptive_sampling = True
            if float(c.adaptive_threshold) < 0.03: c.adaptive_threshold = 0.03
            if active_backend == "OPTIX" and c.use_denoising:
                try: c.denoiser = "OPTIX"
                except Exception: pass
        except Exception:
            pass

    if samples_ov is not None and int(samples_ov) > 0:
        sp = int(samples_ov)
        if r.engine == "CYCLES": sc.cycles.samples = sp
        elif "EEVEE" in r.engine: sc.eevee.taa_render_samples = sp

    emit({
        "type": "status",
        "message": f"引擎 {r.engine}/{active_backend} · 分辨率 {r.resolution_x}×{r.resolution_y} (原 {orig_w}×{orig_h}) · 持久缓存 {'开' if use_persist else '关'}",
    })

    for ci, cam_name in enumerate(cameras):
        cam_obj = bpy.data.objects.get(cam_name)
        if not cam_obj or cam_obj.type != "CAMERA":
            emit({"type": "cam_err", "camera": cam_name, "message": f"未找到摄像机 {cam_name}"})
            continue
        sc.camera = cam_obj
        safe_cam = sanitize_name(cam_name, f"cam{ci + 1}")
        # User naming spec: single cam -> tmp/0001.png; multi cam -> tmp/<cam>/0001.png
        tiles_dir = (output_dir / "tmp" / safe_cam) if multi_cam else (output_dir / "tmp")
        tiles_dir.mkdir(parents=True, exist_ok=True)
        sheet_path = Path(sheet_paths_map.get(cam_name) or (output_dir / f"{sanitize_name(Path(blend_path).stem, 'render')}_{safe_cam}.png"))
        emit({"type": "cam_start", "camera": cam_name, "cam_index": ci, "total_cams": len(cameras), "total_frames": len(slots), "transparent": is_trans})

        tile_paths, frame_times = [], []
        for local_i, (slot_i, fr) in enumerate(slots):
            t0 = time.perf_counter()
            emit({"type": "frame_start", "camera": cam_name, "cam_index": ci, "total_cams": len(cameras), "frame": fr, "slot_index": slot_i, "tile_index": local_i, "total_frames": len(slots)})
            sc.frame_set(fr)
            tile_file = tiles_dir / f"{slot_i + 1:04d}.png"
            before_mt = tile_file.stat().st_mtime_ns if tile_file.is_file() else None
            r.filepath = str(tile_file)
            st_res = bpy.ops.render.render(write_still=True)
            if st_res != {"FINISHED"} or not tile_file.is_file() or tile_file.stat().st_size == 0:
                raise RuntimeError(f"第 {fr} 帧未成功写入 {tile_file}")
            if before_mt is not None and tile_file.stat().st_mtime_ns == before_mt:
                raise RuntimeError(f"第 {fr} 帧未刷新旧文件 {tile_file}")
            dt = time.perf_counter() - t0
            frame_times.append(dt)
            rem_frames = (len(slots) - local_i - 1) + (len(cameras) - ci - 1) * len(slots)
            eta_sec = round((sum(frame_times) / len(frame_times)) * rem_frames, 1)
            ms = round(dt * 1000.0, 1)
            tile_paths.append({"slot": slot_i, "path": str(tile_file)})
            emit({
                "type": "frame_done", "camera": cam_name, "cam_index": ci, "total_cams": len(cameras),
                "frame": fr, "slot_index": slot_i, "tile_index": local_i, "total_frames": len(slots),
                "tile_path": str(tile_file), "elapsed_ms": ms, "eta_sec": eta_sec,
            })

        emit({
            "type": "cam_done", "camera": cam_name, "cam_index": ci, "total_cams": len(cameras),
            "tiles_dir": str(tiles_dir), "sheet_path": str(sheet_path), "tile_paths": tile_paths, "transparent": is_trans,
        })
    emit({"type": "done"})

def main():
    if "--" not in sys.argv: return
    args = sys.argv[sys.argv.index("--") + 1:]
    if not args: return
    if args[0] == "--inspect":
        for p in args[1:]: inspect_blend(p)
    elif args[0] == "--pack-copy" and len(args) >= 3:
        pack_copy_blend(args[1], args[2])
    elif args[0] == "--render-manifest" and len(args) >= 2:
        try: render_manifest(args[1])
        except Exception as e:
            emit({"type": "error", "message": f"Blender 渲染异常: {e}"})
            sys.exit(1)

if __name__ == "__main__":
    main()
