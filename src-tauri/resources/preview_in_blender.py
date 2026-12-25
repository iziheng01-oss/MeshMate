"""MeshLite v2 — Blender GUI Preview Loader (supports single file, parts folder, or merged multi-file list)."""
from __future__ import annotations
import sys
from pathlib import Path
import bpy

EXTS = {".stl", ".obj", ".glb", ".gltf", ".fbx", ".ply", ".usd", ".usdc", ".usda", ".usdz", ".abc", ".blend"}

def import_one(path: Path, append_blend: bool = False) -> None:
    ext, p = path.suffix.lower(), str(path)
    if ext == ".blend":
        if append_blend:
            with bpy.data.libraries.load(p, link=False) as (src, dst):
                dst.objects = list(src.objects)
            for o in dst.objects:
                if o is not None: bpy.context.scene.collection.objects.link(o)
        else:
            bpy.ops.wm.open_mainfile(filepath=p, load_ui=False, use_scripts=False)
        return
    ops = {
        ".stl": bpy.ops.wm.stl_import, ".obj": bpy.ops.wm.obj_import, ".ply": bpy.ops.wm.ply_import,
        ".glb": bpy.ops.import_scene.gltf, ".gltf": bpy.ops.import_scene.gltf, ".abc": bpy.ops.wm.alembic_import,
        ".fbx": getattr(bpy.ops.wm, "fbx_import", None) or bpy.ops.import_scene.fbx,
        ".usd": bpy.ops.wm.usd_import, ".usdc": bpy.ops.wm.usd_import, ".usda": bpy.ops.wm.usd_import, ".usdz": bpy.ops.wm.usd_import,
    }
    if ext in ops: ops[ext](filepath=p)

def main() -> None:
    if "--" not in sys.argv: return
    args = [Path(a) for a in sys.argv[sys.argv.index("--") + 1 :] if Path(a).exists()]
    if not args: return
    files: list[Path] = []
    for tgt in args:
        if tgt.is_dir():
            files.extend(f for f in sorted(tgt.iterdir()) if f.is_file() and f.suffix.lower() in EXTS)
        else:
            files.append(tgt)
    if not files: return
    single_blend = len(files) == 1 and files[0].suffix.lower() == ".blend"
    if not single_blend:
        for o in list(bpy.data.objects): bpy.data.objects.remove(o, do_unlink=True)
    for f in files:
        try: import_one(f, append_blend=not single_blend)
        except Exception as e: print(f"Preview skipped {f.name}: {e}")
    for w in bpy.context.window_manager.windows:
        for a in w.screen.areas:
            if a.type != "VIEW_3D": continue
            for sp in a.spaces:
                if sp.type == "VIEW_3D": sp.shading.type, sp.overlay.show_wireframes, sp.overlay.wireframe_opacity = "SOLID", True, 0.35
            for r in a.regions:
                if r.type == "WINDOW":
                    try:
                        with bpy.context.temp_override(window=w, area=a, region=r): bpy.ops.view3d.view_all()
                    except Exception: pass
                    break

if __name__ == "__main__":
    main()
