import json
import math
import os
import re
import shutil
import sys
import time
from collections import deque
from pathlib import Path

import bpy
from mathutils import Vector

PREFIX = "@@MESHLITE_JSON@@"
TARGET_CHANNELS = ("Base Color", "Roughness", "Normal", "Metallic", "Alpha")
IMAGE_EXTS = {".png", ".jpg", ".jpeg", ".tga", ".bmp", ".tif", ".tiff", ".exr", ".hdr", ".webp"}


def emit(obj):
    print(PREFIX + json.dumps(obj, ensure_ascii=False), flush=True)


def sanitize_name(name: str, fallback: str = "model") -> str:
    s = re.sub(r'[<>:"/\\|?*\x00-\x1f]+', "_", (name or "").strip()).strip(" .") or fallback
    stem = s.split(".")[0].upper()
    if stem in {"CON", "PRN", "AUX", "NUL"} or re.match(r"^(COM|LPT)[1-9]$", stem):
        return "_" + s
    return s


def resolve_non_colliding_dir(parent_dir: Path, base_name: str) -> Path:
    first = parent_dir / base_name
    if not first.exists():
        return first
    for v in range(1, 10000):
        cand = parent_dir / f"{base_name}_V{v}"
        if not cand.exists():
            return cand
    return parent_dir / f"{base_name}_V9999"


def ensure_object_mode():
    try:
        if bpy.context.mode != "OBJECT":
            bpy.ops.object.mode_set(mode="OBJECT")
    except Exception:
        pass


def get_visible_meshes(scene):
    return [o for o in scene.objects if o.type == "MESH" and o.data is not None and o.visible_get()]


def remove_hidden_objects(scene):
    """Remove viewport-hidden objects (preserving active camera for preview if needed)."""
    active_cam = scene.camera
    to_remove = []
    for o in list(scene.objects):
        if o == active_cam:
            continue
        try:
            vis = o.visible_get()
        except Exception:
            vis = False
        if not vis:
            to_remove.append(o)
    for o in to_remove:
        try:
            bpy.data.objects.remove(o, do_unlink=True)
        except Exception:
            try:
                o.hide_render = True
            except Exception:
                pass


def bake_mesh_via_depsgraph(obj):
    depsgraph = bpy.context.evaluated_depsgraph_get()
    eval_obj = obj.evaluated_get(depsgraph)
    new_mesh = bpy.data.meshes.new_from_object(
        eval_obj,
        preserve_all_data_layers=True,
        depsgraph=depsgraph,
    )
    old_mesh = obj.data
    obj.data = new_mesh
    obj.modifiers.clear()
    if old_mesh is not None and old_mesh.users == 0:
        try:
            bpy.data.meshes.remove(old_mesh)
        except Exception:
            pass


def apply_visible_modifiers(visible_meshes) -> int:
    ensure_object_mode()
    applied_count = 0
    vl = bpy.context.view_layer

    for obj in visible_meshes:
        if obj.data is None:
            continue
        # Ensure single-user mesh data before applying modifiers
        if obj.data.users > 1:
            obj.data = obj.data.copy()

        vis_mods = [m.name for m in obj.modifiers if getattr(m, "show_viewport", True)]
        hidden_mods = [m.name for m in obj.modifiers if not getattr(m, "show_viewport", True)]

        if vis_mods:
            has_shape_keys = bool(getattr(obj.data, "shape_keys", None) and obj.data.shape_keys.key_blocks)
            if has_shape_keys:
                bake_mesh_via_depsgraph(obj)
                applied_count += len(vis_mods)
                continue

            try:
                bpy.ops.object.select_all(action="DESELECT")
            except Exception:
                pass
            obj.select_set(True)
            vl.objects.active = obj

            fallback_needed = False
            remaining = len(vis_mods)
            for mod_name in vis_mods:
                if mod_name not in obj.modifiers:
                    remaining -= 1
                    continue
                try:
                    res = bpy.ops.object.modifier_apply(modifier=mod_name)
                    if res == {"FINISHED"}:
                        applied_count += 1
                        remaining -= 1
                    else:
                        fallback_needed = True
                        break
                except Exception:
                    fallback_needed = True
                    break

            if fallback_needed:
                bake_mesh_via_depsgraph(obj)
                applied_count += max(remaining, 0)
                continue

        # Clean up any viewport-hidden modifiers so staged mesh matches preview exactly
        for mod_name in hidden_mods:
            mod = obj.modifiers.get(mod_name)
            if mod is not None:
                try:
                    obj.modifiers.remove(mod)
                except Exception:
                    pass

    vl.update()
    return applied_count


# ---- Smart Custom Node-Group -> Principled BSDF Material Migration ----

CHANNEL_RULES = {
    "Base Color": {
        "preferred_types": ("RGBA",),
        "allowed_types": ("RGBA", "VECTOR"),
        "exact": {
            "base color", "basecolor", "color", "albedo", "diffuse", "diffuse color",
            "基础色", "底色", "固有色", "颜色", "漫反射", "漫反射颜色", "基础颜色", "反照率",
        },
        "keywords": ("基础色", "固有色", "底色", "基础颜色", "base color", "basecolor", "albedo", "diffuse", "颜色", "color"),
    },
    "Roughness": {
        "preferred_types": ("VALUE",),
        "allowed_types": ("VALUE", "RGBA"),
        "exact": {"roughness", "rough", "粗糙度", "粗糙"},
        "keywords": ("粗糙度", "粗糙", "roughness", "rough"),
    },
    "Normal": {
        "preferred_types": ("VECTOR",),
        "allowed_types": ("VECTOR", "RGBA"),
        "exact": {"normal", "normal map", "法向", "法线", "法线贴图", "法向贴图", "凹凸", "bump"},
        "keywords": ("法向", "法线", "normal", "凹凸", "bump"),
    },
    "Metallic": {
        "preferred_types": ("VALUE",),
        "allowed_types": ("VALUE", "RGBA"),
        "exact": {"metallic", "metalness", "metal", "金属度", "金属"},
        "keywords": ("金属度", "金属", "metallic", "metalness", "metal"),
    },
    "Alpha": {
        "preferred_types": ("VALUE",),
        "allowed_types": ("VALUE", "RGBA"),
        "exact": {"alpha", "opacity", "透明", "透明度", "不透明度", "透贴", "透明贴图"},
        "keywords": ("alpha", "opacity", "不透明", "透明"),
    },
}

MODIFIER_WORDS = (
    "strength", "强度", "scale", "缩放", "factor", "系数", "fac", "mix", "混合",
    "contrast", "对比", "invert", "反转", "weight", "权重", "offset", "偏移",
    "gamma", "power", "hue", "色相", "saturation", "饱和", "brightness", "亮度",
    "distance", "距离", "radius", "半径", "tile", "平铺", "uv", "开关", "toggle",
    "enable", "启用", "min", "max", "clamp", "范围",
)


def normalize_socket_name(name: str) -> str:
    return re.sub(r"[\s_\-]+", " ", (name or "").strip().lower()).strip()


def score_group_input_for_channel(sock, channel: str) -> int:
    rule = CHANNEL_RULES[channel]
    stype = getattr(sock, "type", "")
    if stype not in rule["allowed_types"]:
        return -1000
    # For non-color float channels, only allow RGBA input if it is actually linked (e.g. grayscale texture)
    if stype not in rule["preferred_types"] and not sock.is_linked and channel in ("Roughness", "Metallic", "Alpha"):
        return -1000

    norm = normalize_socket_name(sock.name)
    if not norm:
        return -1000

    score = 0
    if norm in rule["exact"]:
        score += 120
    else:
        matched_kw = False
        for kw in rule["keywords"]:
            if kw in norm:
                matched_kw = True
                # Longer/more specific keyword gets slight boost
                score += 60 + min(len(kw), 12)
                break
        if not matched_kw:
            return -1000

    if stype in rule["preferred_types"]:
        score += 35
    if sock.is_linked:
        score += 15
    if any(mw in norm for mw in MODIFIER_WORDS) and norm not in rule["exact"]:
        score -= 80
    return score


def trace_group_output_to_input(group_node, out_socket_name: str):
    """Fallback: trace inside group_node.node_tree from GROUP_OUTPUT back to GROUP_INPUT."""
    gtree = getattr(group_node, "node_tree", None)
    if gtree is None:
        return None
    out_nodes = [n for n in gtree.nodes if n.type == "GROUP_OUTPUT"]
    if not out_nodes:
        return None
    start_sockets = []
    for on in out_nodes:
        s = on.inputs.get(out_socket_name)
        if s is not None and s.is_linked:
            start_sockets.append(s)
    if not start_sockets:
        return None

    visited = set()
    q = deque((s, 0) for s in start_sockets)
    while q:
        sock, depth = q.popleft()
        if depth > 14:
            continue
        for lk in sock.links:
            fn = lk.from_node
            fs = lk.from_socket
            if fn.type == "GROUP_INPUT":
                cand = group_node.inputs.get(fs.name)
                if cand is not None:
                    return cand
                # Fallback by index if duplicate names
                for idx, osock in enumerate(fn.outputs):
                    if osock == fs and idx < len(group_node.inputs):
                        return group_node.inputs[idx]
            key = (fn.as_pointer(), fs.name)
            if key in visited:
                continue
            visited.add(key)
            for inp in fn.inputs:
                if inp.is_linked:
                    q.append((inp, depth + 1))
    return None


def unwrap_reroutes(link):
    """Follow upstream REROUTE nodes; returns (src_node, src_socket, reroute_nodes)."""
    reroutes = []
    cur_link = link
    seen = set()
    while cur_link is not None:
        fn = cur_link.from_node
        if fn is None:
            return None, None, reroutes
        if fn.type == "REROUTE":
            ptr = fn.as_pointer()
            if ptr in seen:
                return None, None, reroutes
            seen.add(ptr)
            reroutes.append(fn)
            if fn.inputs and fn.inputs[0].is_linked:
                cur_link = fn.inputs[0].links[0]
                continue
            return fn, cur_link.from_socket, reroutes
        return fn, cur_link.from_socket, reroutes
    return None, None, reroutes


def copy_socket_default(src_sock, dst_sock) -> bool:
    try:
        val = src_sock.default_value
        dtype = getattr(dst_sock, "type", "")
        if dtype == "RGBA":
            seq = list(val)
            if len(seq) == 3:
                seq.append(1.0)
            elif len(seq) == 1:
                seq = [seq[0], seq[0], seq[0], 1.0]
            if len(seq) >= 4:
                dst_sock.default_value = (float(seq[0]), float(seq[1]), float(seq[2]), float(seq[3]))
                return True
        elif dtype == "VALUE":
            if isinstance(val, (int, float)):
                dst_sock.default_value = float(val)
                return True
            seq = list(val)
            if seq:
                dst_sock.default_value = float(seq[0])
                return True
        elif dtype == "VECTOR":
            seq = list(val)
            if len(seq) >= 3:
                dst_sock.default_value = (float(seq[0]), float(seq[1]), float(seq[2]))
                return True
    except Exception:
        return False
    return False


def collect_node_tree_images(nt, visited_trees=None):
    if nt is None:
        return []
    if visited_trees is None:
        visited_trees = set()
    ptr = nt.as_pointer()
    if ptr in visited_trees:
        return []
    visited_trees.add(ptr)
    imgs = []
    for node in nt.nodes:
        if node.type == "TEX_IMAGE" and getattr(node, "image", None) is not None:
            img = node.image
            if img.source in ("FILE", "GENERATED"):
                imgs.append(img)
        elif node.type == "GROUP" and getattr(node, "node_tree", None) is not None:
            imgs.extend(collect_node_tree_images(node.node_tree, visited_trees))
    return imgs


def migrate_material(mat):
    nt = getattr(mat, "node_tree", None)
    if nt is None:
        return {
            "material": mat.name,
            "removed_groups": [],
            "migrated_channels": [],
            "textures": [],
        }
    if bpy.app.version < (5, 0, 0) and not getattr(mat, "use_nodes", True):
        return {
            "material": mat.name,
            "removed_groups": [],
            "migrated_channels": [],
            "textures": [],
        }

    bsdfs = [n for n in nt.nodes if n.type == "BSDF_PRINCIPLED"]
    # Map group_node -> list of (bsdf, channel, bsdf_in, group_out_socket, direct_link, reroutes)
    group_usages = {}

    for bsdf in bsdfs:
        for ch in TARGET_CHANNELS:
            bsdf_in = bsdf.inputs.get(ch)
            if bsdf_in is None or not bsdf_in.is_linked:
                continue
            direct_link = bsdf_in.links[0]
            src_node, src_sock, reroutes = unwrap_reroutes(direct_link)
            if src_node is not None and src_node.type == "GROUP":
                group_usages.setdefault(src_node, []).append(
                    (bsdf, ch, bsdf_in, src_sock, direct_link, reroutes)
                )

    removed_groups = []
    migrated_channels = []
    candidate_reroutes = []

    for group_node, usages in list(group_usages.items()):
        # Step 1: Match group_node.inputs to canonical channels by name + socket type
        channel_to_gin = {}
        used_gin_ptrs = set()

        scored = []
        for ch in TARGET_CHANNELS:
            for g_in in group_node.inputs:
                sc = score_group_input_for_channel(g_in, ch)
                if sc > 0:
                    scored.append((sc, ch, g_in))
        scored.sort(key=lambda x: x[0], reverse=True)
        for _sc, ch, g_in in scored:
            if ch in channel_to_gin:
                continue
            ptr = g_in.as_pointer()
            if ptr in used_gin_ptrs:
                continue
            channel_to_gin[ch] = g_in
            used_gin_ptrs.add(ptr)

        # Group usages by target bsdf
        bsdfs_for_group = []
        seen_bsdf_ptrs = set()
        connected_map = {}  # (bsdf_ptr, ch) -> (bsdf, bsdf_in, group_out_sock, direct_link, reroutes)
        for bsdf, ch, bsdf_in, out_sock, direct_link, reroutes in usages:
            bptr = bsdf.as_pointer()
            if bptr not in seen_bsdf_ptrs:
                seen_bsdf_ptrs.add(bptr)
                bsdfs_for_group.append(bsdf)
            connected_map[(bptr, ch)] = (bsdf, bsdf_in, out_sock, direct_link, reroutes)
            candidate_reroutes.extend(reroutes)

        # Step 2: For each connected channel without name match, trace inside group node_tree
        for (_bptr, ch), (_bsdf, _bsdf_in, out_sock, _dl, _rr) in connected_map.items():
            if ch not in channel_to_gin and out_sock is not None:
                traced = trace_group_output_to_input(group_node, out_sock.name)
                if traced is not None and traced.as_pointer() not in used_gin_ptrs:
                    channel_to_gin[ch] = traced
                    used_gin_ptrs.add(traced.as_pointer())

        # Step 3: Migrate channels for each connected Principled BSDF
        for bsdf in bsdfs_for_group:
            bptr = bsdf.as_pointer()
            for ch in TARGET_CHANNELS:
                bsdf_in = bsdf.inputs.get(ch)
                if bsdf_in is None:
                    continue
                conn = connected_map.get((bptr, ch))
                g_in = channel_to_gin.get(ch)

                # Only touch channels actually connected from this group OR unlinked BSDF sockets
                # whose matching group input carries an upstream texture/node link.
                if conn is None:
                    if bsdf_in.is_linked or g_in is None or not g_in.is_linked:
                        continue

                # Resolve upstream socket before disconnecting
                upstream_sock = None
                if g_in is not None and g_in.is_linked:
                    upstream_sock = g_in.links[0].from_socket

                # Remove existing link from group (or reroute) to bsdf_in
                if conn is not None:
                    direct_link = conn[3]
                    try:
                        nt.links.remove(direct_link)
                    except Exception:
                        for lk in list(bsdf_in.links):
                            try:
                                nt.links.remove(lk)
                            except Exception:
                                pass

                if upstream_sock is not None:
                    # If Normal channel receives a raw RGBA color socket (e.g. TEX_IMAGE.Color),
                    # insert a ShaderNodeNormalMap so both EEVEE and FBX export bind it cleanly.
                    if ch == "Normal" and getattr(upstream_sock, "type", "") == "RGBA":
                        nm = nt.nodes.new("ShaderNodeNormalMap")
                        nm.location = (
                            (upstream_sock.node.location.x + bsdf.location.x) * 0.5,
                            upstream_sock.node.location.y,
                        )
                        nt.links.new(upstream_sock, nm.inputs["Color"])
                        nt.links.new(nm.outputs["Normal"], bsdf_in)
                    else:
                        nt.links.new(upstream_sock, bsdf_in)
                    if ch not in migrated_channels:
                        migrated_channels.append(ch)
                elif g_in is not None:
                    if copy_socket_default(g_in, bsdf_in):
                        if ch not in migrated_channels:
                            migrated_channels.append(ch)

        gname = group_node.node_tree.name if getattr(group_node, "node_tree", None) else group_node.name
        removed_groups.append(gname)
        try:
            nt.nodes.remove(group_node)
        except Exception:
            pass

    # Clean up orphaned reroute nodes left behind by removed groups
    for rr in candidate_reroutes:
        try:
            if rr.name in nt.nodes:
                has_in = any(s.is_linked for s in rr.inputs)
                has_out = any(s.is_linked for s in rr.outputs)
                if not has_in or not has_out:
                    nt.nodes.remove(rr)
        except Exception:
            pass

    imgs = collect_node_tree_images(nt)
    tex_names = []
    seen_tex = set()
    for img in imgs:
        label = Path(bpy.path.abspath(img.filepath)).name if img.filepath else img.name
        if not label:
            label = img.name
        key = label.lower()
        if key not in seen_tex:
            seen_tex.add(key)
            tex_names.append(label)

    return {
        "material": mat.name,
        "removed_groups": removed_groups,
        "migrated_channels": migrated_channels,
        "textures": tex_names,
    }


def migrate_all_visible_materials(visible_meshes):
    seen_mats = set()
    reports = []
    unique_imgs = {}

    for obj in visible_meshes:
        if obj.data is None:
            continue
        for mat in obj.data.materials:
            if mat is None:
                continue
            ptr = mat.as_pointer()
            if ptr in seen_mats:
                continue
            seen_mats.add(ptr)
            rep = migrate_material(mat)
            reports.append(rep)
            if getattr(mat, "node_tree", None) is not None:
                for img in collect_node_tree_images(mat.node_tree):
                    unique_imgs[img.as_pointer()] = img

    return reports, list(unique_imgs.values())


# ---- EEVEE 1024x1024 Preview Rendering ----

def pick_eevee_engine() -> str:
    try:
        items = [e.identifier for e in bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items]
        for cand in ("BLENDER_EEVEE_NEXT", "BLENDER_EEVEE"):
            if cand in items:
                return cand
    except Exception:
        pass
    return "BLENDER_EEVEE"


def compute_combined_world_bbox(meshes):
    min_v = Vector((float("inf"), float("inf"), float("inf")))
    max_v = Vector((float("-inf"), float("-inf"), float("-inf")))
    any_pt = False
    for obj in meshes:
        mw = obj.matrix_world
        for corner in obj.bound_box:
            wp = mw @ Vector(corner)
            min_v.x = min(min_v.x, wp.x)
            min_v.y = min(min_v.y, wp.y)
            min_v.z = min(min_v.z, wp.z)
            max_v.x = max(max_v.x, wp.x)
            max_v.y = max(max_v.y, wp.y)
            max_v.z = max(max_v.z, wp.z)
            any_pt = True
    if not any_pt:
        return Vector((-1.0, -1.0, -1.0)), Vector((1.0, 1.0, 1.0))
    return min_v, max_v


def setup_studio_camera_and_lights(scene, visible_meshes):
    min_v, max_v = compute_combined_world_bbox(visible_meshes)
    center = (min_v + max_v) * 0.5
    extent = max_v - min_v
    radius = max(extent.length * 0.5, 0.1)

    # Top-front-left 45-degree camera
    cam_data = bpy.data.cameras.new("MeshLite_PreviewCam")
    cam_data.lens = 50.0
    cam_data.sensor_width = 36.0
    fov = 2.0 * math.atan(cam_data.sensor_width / (2.0 * cam_data.lens))
    dist = (radius / max(math.sin(fov * 0.5), 0.15)) * 1.18
    cam_data.clip_start = max(0.001, dist * 0.005)
    cam_data.clip_end = max(1000.0, dist * 12.0)

    cam_dir = Vector((-1.0, -1.0, 0.85)).normalized()
    cam_pos = center + cam_dir * dist

    cam_obj = bpy.data.objects.new("MeshLite_PreviewCam", cam_data)
    scene.collection.objects.link(cam_obj)
    cam_obj.location = cam_pos
    cam_obj.rotation_euler = (center - cam_pos).to_track_quat("-Z", "Y").to_euler()
    scene.camera = cam_obj

    # Soft studio white background
    if scene.world is None:
        scene.world = bpy.data.worlds.new("MeshLite_StudioWorld")
    w = scene.world
    try:
        if getattr(w, "node_tree", None) is None:
            w.use_nodes = True
        bg = next((n for n in w.node_tree.nodes if n.type == "BACKGROUND"), None)
        if bg is None:
            w.node_tree.nodes.clear()
            out = w.node_tree.nodes.new("ShaderNodeOutputWorld")
            bg = w.node_tree.nodes.new("ShaderNodeBackground")
            w.node_tree.links.new(bg.outputs["Background"], out.inputs["Surface"])
        bg.inputs["Color"].default_value = (0.96, 0.97, 0.98, 1.0)
        bg.inputs["Strength"].default_value = 1.6
    except Exception:
        pass

    # Soft three-point studio lights if scene has no visible lights
    has_light = any(o.type == "LIGHT" and o.visible_get() for o in scene.objects)
    if not has_light:
        light_specs = [
            ("MeshLite_KeyLight", Vector((-1.2, -1.0, 1.4)), 45.0, (1.0, 0.99, 0.97)),
            ("MeshLite_FillLight", Vector((1.4, -0.8, 0.6)), 20.0, (0.94, 0.97, 1.0)),
            ("MeshLite_RimLight", Vector((0.6, 1.5, 1.2)), 28.0, (1.0, 1.0, 1.0)),
        ]
        for lname, ldir, base_energy, lcol in light_specs:
            ld = bpy.data.lights.new(lname, type="AREA")
            ld.shape = "DISK"
            ld.size = max(radius * 1.4, 0.5)
            ld.color = lcol
            ld.energy = base_energy * (dist * dist * 0.28)
            lo = bpy.data.objects.new(lname, ld)
            scene.collection.objects.link(lo)
            lpos = center + ldir.normalized() * (dist * 1.3)
            lo.location = lpos
            lo.rotation_euler = (center - lpos).to_track_quat("-Z", "Y").to_euler()


def render_eevee_preview(scene, visible_meshes, preview_png: Path):
    preview_png.parent.mkdir(parents=True, exist_ok=True)
    r = scene.render
    r.engine = pick_eevee_engine()
    r.resolution_x = 1024
    r.resolution_y = 1024
    r.resolution_percentage = 100

    # Keep fast EEVEE preview sample count reasonable
    try:
        if hasattr(scene, "eevee") and hasattr(scene.eevee, "taa_render_samples"):
            scene.eevee.taa_render_samples = min(int(scene.eevee.taa_render_samples), 32) or 24
    except Exception:
        pass

    # Blender 5.x rule: ALWAYS set media_type before file_format!
    img_set = r.image_settings
    if hasattr(img_set, "media_type"):
        try:
            img_set.media_type = "IMAGE"
        except Exception:
            pass
    img_set.file_format = "PNG"
    img_set.color_depth = "8"
    img_set.compression = 15
    img_set.color_mode = "RGBA" if r.film_transparent else "RGB"

    # Prefer existing scene camera; otherwise create standard studio camera + lights
    if scene.camera is None or scene.camera.type != "CAMERA":
        existing_cam = next((o for o in scene.objects if o.type == "CAMERA" and o.visible_get()), None)
        if existing_cam is None:
            existing_cam = next((o for o in scene.objects if o.type == "CAMERA"), None)
        if existing_cam is not None:
            scene.camera = existing_cam
        else:
            setup_studio_camera_and_lights(scene, visible_meshes)

    r.filepath = str(preview_png)
    res = bpy.ops.render.render(write_still=True)
    if res != {"FINISHED"} or not preview_png.is_file() or preview_png.stat().st_size == 0:
        raise RuntimeError(f"EEVEE 预览渲染失败，未生成有效图片: {preview_png}")


# ---- Mode A: Preview & Staging ----

def run_preview(src_blend: str, preview_png: str, staged_blend: str):
    t0 = time.perf_counter()
    src_p = Path(src_blend)
    if not src_p.is_file():
        emit({"type": "error", "message": f"源 .blend 文件不存在: {src_blend}"})
        sys.exit(1)

    preview_p = Path(preview_png)
    staged_p = Path(staged_blend)
    staged_p.parent.mkdir(parents=True, exist_ok=True)
    preview_p.parent.mkdir(parents=True, exist_ok=True)

    # Safe open: NEVER run untrusted scripts, NEVER modify original .blend
    bpy.ops.wm.open_mainfile(filepath=str(src_p), load_ui=False, use_scripts=False)
    scene = bpy.context.scene
    bpy.context.view_layer.update()

    # Remove hidden objects and keep only viewport-visible MESH objects
    remove_hidden_objects(scene)
    visible_meshes = get_visible_meshes(scene)
    if not visible_meshes:
        emit({"type": "error", "message": "场景中没有视口可见的网格物体"})
        sys.exit(1)

    # 1. Apply modifiers on visible MESH objects
    applied_modifiers = apply_visible_modifiers(visible_meshes)

    # 2. Smart custom node-group -> Principled BSDF material migration
    material_reports, unique_imgs = migrate_all_visible_materials(visible_meshes)

    # 3. Save clean staged .blend copy BEFORE temporary preview camera/render tweaks
    bpy.ops.wm.save_as_mainfile(filepath=str(staged_p), copy=True)
    if not staged_p.is_file() or staged_p.stat().st_size == 0:
        raise RuntimeError(f"保存清洗副本失败: {staged_p}")

    # 4. Fast 1024x1024 EEVEE preview render
    render_eevee_preview(scene, visible_meshes, preview_p)

    elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 1)
    emit({
        "type": "preview_ok",
        "preview_png": str(preview_p),
        "staged_blend": str(staged_p),
        "mesh_count": len(visible_meshes),
        "applied_modifiers": applied_modifiers,
        "materials": material_reports,
        "texture_count": len(unique_imgs),
        "elapsed_ms": elapsed_ms,
    })


# ---- Mode B: Export FBX + Cleaned Blend + Textures Bundle ----

def guess_ext_from_magic(data: bytes) -> str:
    if data.startswith(b"\x89PNG\r\n\x1a\n"):
        return ".png"
    if data.startswith(b"\xff\xd8\xff"):
        return ".jpg"
    if data.startswith(b"v/1\x01"):
        return ".exr"
    if data.startswith(b"II*\x00") or data.startswith(b"MM\x00*"):
        return ".tif"
    if data.startswith(b"RIFF") and data[8:12] == b"WEBP":
        return ".webp"
    if data.startswith(b"BM"):
        return ".bmp"
    return ".png"


def export_image_to_textures_dir(img, textures_dir: Path, used_names: set, scene) -> str:
    raw_name = ""
    if img.filepath:
        try:
            raw_name = Path(bpy.path.abspath(img.filepath)).name
        except Exception:
            raw_name = Path(img.filepath).name
    if not raw_name:
        raw_name = img.name or "texture"

    p_raw = Path(raw_name)
    ext = p_raw.suffix.lower()
    base_stem = sanitize_name(p_raw.stem if ext in IMAGE_EXTS else raw_name, "texture")

    packed = getattr(img, "packed_file", None)
    if ext not in IMAGE_EXTS:
        if packed is not None and getattr(packed, "data", None):
            ext = guess_ext_from_magic(bytes(packed.data[:16]))
        else:
            ext = ".png"

    cand_name = f"{base_stem}{ext}"
    idx = 1
    while cand_name.lower() in used_names:
        cand_name = f"{base_stem}_{idx}{ext}"
        idx += 1
    used_names.add(cand_name.lower())
    dst = textures_dir / cand_name

    written = False
    # Priority 1: packed bytes (exact lossless copy)
    if packed is not None and getattr(packed, "data", None):
        try:
            dst.write_bytes(bytes(packed.data))
            written = dst.is_file() and dst.stat().st_size > 0
        except Exception:
            written = False

    # Priority 2: external file on disk
    if not written and img.source == "FILE" and img.filepath:
        try:
            src_file = Path(bpy.path.abspath(img.filepath))
            if src_file.is_file():
                shutil.copy2(src_file, dst)
                written = dst.is_file() and dst.stat().st_size > 0
        except Exception:
            written = False

    # Priority 3: generated / in-memory image buffer
    if not written:
        try:
            img.filepath_raw = str(dst)
            if ext == ".png":
                img.file_format = "PNG"
            elif ext in (".jpg", ".jpeg"):
                img.file_format = "JPEG"
            img.save()
            written = dst.is_file() and dst.stat().st_size > 0
        except Exception:
            written = False

    if not written:
        try:
            img.save_render(str(dst), scene=scene)
            written = dst.is_file() and dst.stat().st_size > 0
        except Exception:
            written = False

    if not written:
        return ""

    # Point image filepath cleanly to textures/<cand_name> and pack cleanly from dst
    try:
        if getattr(img, "packed_file", None) is not None:
            try:
                img.unpack(method="REMOVE")
            except Exception:
                pass
        if img.source == "GENERATED":
            img.source = "FILE"
        img.filepath = str(dst)
        img.filepath_raw = str(dst)
        try:
            img.reload()
        except Exception:
            pass
        if img.packed_file is None:
            try:
                img.pack()
            except Exception:
                pass
    except Exception:
        pass

    return cand_name


def run_export(staged_blend: str, output_parent_dir: str, stem: str):
    staged_p = Path(staged_blend)
    if not staged_p.is_file():
        emit({"type": "error", "message": f"暂存 .blend 文件不存在: {staged_blend}"})
        sys.exit(1)

    parent_dir = Path(output_parent_dir)
    parent_dir.mkdir(parents=True, exist_ok=True)
    safe_stem = sanitize_name(stem, "model")

    bundle_dir = resolve_non_colliding_dir(parent_dir, f"{safe_stem}_FBX")
    textures_dir = bundle_dir / "textures"
    textures_dir.mkdir(parents=True, exist_ok=True)

    bpy.ops.wm.open_mainfile(filepath=str(staged_p), load_ui=False, use_scripts=False)
    scene = bpy.context.scene
    bpy.context.view_layer.update()

    visible_meshes = get_visible_meshes(scene)
    if not visible_meshes:
        emit({"type": "error", "message": "暂存工程中没有可导出的可见网格物体"})
        sys.exit(1)

    # Collect referenced images from visible mesh materials
    seen_img_ptrs = set()
    referenced_imgs = []
    for obj in visible_meshes:
        if obj.data is None:
            continue
        for mat in obj.data.materials:
            if mat is None or getattr(mat, "node_tree", None) is None:
                continue
            for img in collect_node_tree_images(mat.node_tree):
                ptr = img.as_pointer()
                if ptr not in seen_img_ptrs:
                    seen_img_ptrs.add(ptr)
                    referenced_imgs.append(img)

    # Export textures into <bundle_dir>/textures/
    used_names = set()
    texture_files = []
    for img in referenced_imgs:
        fname = export_image_to_textures_dir(img, textures_dir, used_names, scene)
        if fname:
            texture_files.append(fname)

    # Pack all external resources and save cleaned <stem>.blend inside bundle_dir
    try:
        bpy.ops.file.pack_all()
    except Exception:
        pass

    blend_path = bundle_dir / f"{safe_stem}.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(blend_path), copy=True)
    if not blend_path.is_file() or blend_path.stat().st_size == 0:
        raise RuntimeError(f"保存清洗版 .blend 失败: {blend_path}")

    # Select only visible MESH objects and export FBX with embedded textures
    ensure_object_mode()
    try:
        bpy.ops.object.select_all(action="DESELECT")
    except Exception:
        pass
    for obj in visible_meshes:
        obj.select_set(True)
    bpy.context.view_layer.objects.active = visible_meshes[0]

    fbx_path = bundle_dir / f"{safe_stem}.fbx"
    res = bpy.ops.export_scene.fbx(
        filepath=str(fbx_path),
        use_selection=True,
        path_mode="COPY",
        embed_textures=True,
        apply_unit_scale=True,
        mesh_smooth_type="FACE",
        use_mesh_modifiers=True,
    )
    if res != {"FINISHED"} or not fbx_path.is_file() or fbx_path.stat().st_size == 0:
        raise RuntimeError(f"导出 FBX 失败: {fbx_path}")

    emit({
        "type": "export_ok",
        "bundle_dir": str(bundle_dir),
        "fbx_path": str(fbx_path),
        "fbx_bytes": int(fbx_path.stat().st_size),
        "blend_path": str(blend_path),
        "blend_bytes": int(blend_path.stat().st_size),
        "textures_dir": str(textures_dir),
        "texture_files": texture_files,
    })


def main():
    if "--" not in sys.argv:
        return
    args = sys.argv[sys.argv.index("--") + 1:]
    if not args:
        return
    try:
        if args[0] == "--preview" and len(args) >= 4:
            run_preview(args[1], args[2], args[3])
        elif args[0] == "--export" and len(args) >= 4:
            run_export(args[1], args[2], args[3])
        else:
            emit({"type": "error", "message": f"未知参数或参数不足: {args}"})
            sys.exit(1)
    except SystemExit:
        raise
    except Exception as e:
        emit({"type": "error", "message": f"FBX 转换管线异常: {e}"})
        sys.exit(1)


if __name__ == "__main__":
    main()
