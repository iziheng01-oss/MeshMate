"""MeshLite v2 — Property-based tests & v1 counterexample regression suite."""
from __future__ import annotations

import importlib.util
import random
import sys
import tempfile
from pathlib import Path

V2_WORKER = Path(r"d:\AIProjects\plugin\mesh-lite-v2\src-tauri\resources\decimate_worker.py")
V1_WORKER = Path(r"d:\AIProjects\plugin\mesh-lite\src-tauri\resources\decimate_worker.py")


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


w2 = load_module("worker_v2", V2_WORKER)


def test_prop_sanitize_and_windows_reserved():
    rng = random.Random(2026)
    reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM9", "LPT1", "LPT9", "aux.stl", "  con . "]
    for r in reserved:
        out = w2.sanitize_filename(r, "part")
        assert out.split(".")[0].upper() not in w2.WIN_RESERVED, f"leaked reserved: {r} -> {out}"
    alphabet = 'abcXYZ019 _-.<>:"/\\|?*CONAUX'
    for _ in range(500):
        s = "".join(rng.choice(alphabet) for _ in range(rng.randint(0, 32)))
        out = w2.sanitize_filename(s, "fallback")
        assert out
        assert not out.endswith((" ", "."))
        assert not any(c in '<>:"/\\|?*' or ord(c) < 32 for c in out)
        assert out.split(".")[0].upper() not in w2.WIN_RESERVED


def test_prop_unique_part_names_case_insensitive():
    rng = random.Random(2027)
    pool = ["Head", "head", "HEAD", "Aux", "CON", "part:1", "part/1", "  ", "Body.001"]
    for _ in range(200):
        names = [f"{rng.choice(pool)}_{i}" if rng.random() < 0.3 else rng.choice(pool) for i in range(rng.randint(1, 25))]
        uniq_in = list(dict.fromkeys(names))
        mapping = w2.build_unique_part_names(uniq_in)
        assert len(mapping) == len(uniq_in)
        lowered = [v.lower() for v in mapping.values()]
        assert len(lowered) == len(set(lowered)), f"case-insensitive collision: {mapping}"
        for v in mapping.values():
            assert v.split(".")[0].upper() not in w2.WIN_RESERVED


def test_prop_never_overwrite_or_delete_input():
    rng = random.Random(2028)
    with tempfile.TemporaryDirectory(prefix="meshlite_py_prop_") as td:
        root = Path(td)
        # Adversarial Counterexample 1c: input inside folder whose name equals parts output dir!
        nested_dir = root / "a_1MB"
        nested_dir.mkdir()
        nested_input = nested_dir / "a.stl"
        nested_input.write_bytes(b"source-data")
        out_parts = w2.resolve_final_output_path(
            input_path=nested_input, output_dir=root, fmt="stl",
            suffix_tpl="_{size}", structure="parts", final_bytes=1024 * 1024, actual_ratio=0.5,
        )
        assert not w2.is_same_or_ancestor(out_parts, nested_input), f"would rmtree input parent: {out_parts}"

        # 300 random join & parts resolution tests
        suffixes = ["", "_lite", "{size}", "{ratio}", "_{size}", "CON", "  ", "a/b"]
        for i in range(300):
            inp = root / f"m_{i}.stl"
            inp.write_bytes(b"x")
            st = "parts" if i % 2 else "join"
            sfx = rng.choice(suffixes)
            out = w2.resolve_final_output_path(
                input_path=inp, output_dir=root, fmt=rng.choice(["stl", "obj", "glb", "gltf"]),
                suffix_tpl=sfx, structure=st, final_bytes=rng.randint(100, 10**8), actual_ratio=rng.uniform(0.005, 1.0),
            )
            assert not w2.is_same_or_ancestor(out, inp), f"collision: {out} vs {inp}"


def test_prop_secant_convergence_monotonic_and_noisy():
    rng = random.Random(2029)
    for case in range(300):
        base = rng.randint(500_000, 500_000_000)
        target = rng.randint(50_000, base - 1)
        min_r = rng.choice([0.001, 0.005, 0.01, 0.05])
        power = rng.uniform(0.7, 1.5)
        fixed_overhead = rng.randint(84, min(target // 2, 100_000))
        noisy = (case % 3 == 0)

        def size_fn(r: float) -> int:
            s = fixed_overhead + int((base - fixed_overhead) * (r ** power))
            if noisy:
                # Non-monotonic compression jitter (like zstd .blend / .glb)
                s = max(fixed_overhead, int(s * (1.0 + 0.03 * ((hash((case, round(r, 4))) % 100) / 50.0 - 1.0))))
            return s

        lo_r, lo_s, hi_r, hi_s = 0.0, 0, 1.0, base
        nr = max(min_r, min(0.99, (target / max(1, base)) * 0.95))
        best_ok = None
        tried_floor = False
        tol = min(0.002, min_r * 0.5)
        rounds = 0
        for _ in range(5):
            rounds += 1
            assert min_r - 1e-9 <= nr <= 0.995 + 1e-9
            tb = size_fn(nr)
            if tb <= target:
                if best_ok is None or tb > best_ok[1]:
                    best_ok = (nr, tb)
                if nr > lo_r:
                    lo_r, lo_s = nr, tb
                if tb >= int(target * 0.92):
                    break
            else:
                if nr < hi_r:
                    hi_r, hi_s = nr, tb
                if nr <= min_r + 1e-6:
                    tried_floor = True
                    break
            if hi_r - lo_r < tol:
                break
            nr = w2.compute_next_ratio(lo_r, lo_s, hi_r, hi_s, nr, tb, target, min_r)

        if best_ok is None and not tried_floor:
            rounds += 1
            tb = size_fn(min_r)
            if tb <= target:
                best_ok = (min_r, tb)

        assert rounds <= 6
        if size_fn(min_r) <= target:
            assert best_ok is not None, f"failed to find feasible solution on case {case}"
            assert best_ok[1] <= target


def test_prop_estimate_stl_ratio_bounds():
    rng = random.Random(2030)
    for _ in range(300):
        n_parts = rng.randint(1, 30)
        fixed_t = rng.randint(0, 5000)
        dec_t = rng.randint(0, 500_000)
        target = rng.randint(10, 200_000_000)
        min_r = rng.uniform(0.001, 0.2)
        r = w2.estimate_stl_ratio(target, fixed_t, dec_t, n_parts, min_r)
        assert min_r <= r <= 0.99


def test_verify_v1_counterexamples_fixed_in_v2():
    """Confirm v1.0.0 actually exhibits the documented counterexamples and v2 fixes them."""
    v1_src = V1_WORKER.read_text(encoding="utf-8")
    # Counterexample 1d: v1 sanitize_filename does NOT protect CON/AUX
    assert "WIN_RESERVED" not in v1_src
    # Counterexample 2c: v1 ratio mode clamped user ratio by min_ratio
    assert "max(min_ratio, min(1.0, float(args.ratio)))" in v1_src
    # Counterexample 5: v1 CLI default was still 10MB instead of 50MB
    assert "10 * 1024 * 1024" in v1_src

    v2_src = V2_WORKER.read_text(encoding="utf-8")
    assert "WIN_RESERVED" in v2_src
    assert "50 * 1024 * 1024" in v2_src
    assert "max(0.0005, min(1.0, float(cfg[\"ratio\"])))" in v2_src


def test_prop_merged_output_never_overwrites_any_source():
    rng = random.Random(2031)
    with tempfile.TemporaryDirectory(prefix="meshlite_merged_prop_") as td:
        root = Path(td)
        sources = [root / f"src_{i}.stl" for i in range(4)]
        for s in sources:
            s.write_bytes(b"src")
        for i in range(200):
            stem = f"src_{i % 4}" if i % 2 == 0 else rng.choice(["merged", "CON", "  ", "a/b"])
            sfx = "" if i % 2 == 0 else rng.choice(["", "_lite", "{size}"])
            out = w2.resolve_final_output_path(
                sources[0], root, "stl", sfx, "join", rng.randint(100, 10**7), 0.5,
                all_inputs=sources, stem_override=stem,
            )
            for s in sources:
                assert not w2.is_same_or_ancestor(out, s), f"merged output collided with {s}: {out}"


if __name__ == "__main__":
    tests = [
        test_prop_sanitize_and_windows_reserved,
        test_prop_unique_part_names_case_insensitive,
        test_prop_never_overwrite_or_delete_input,
        test_prop_merged_output_never_overwrites_any_source,
        test_prop_secant_convergence_monotonic_and_noisy,
        test_prop_estimate_stl_ratio_bounds,
        test_verify_v1_counterexamples_fixed_in_v2,
    ]
    for fn in tests:
        fn()
        print(f"PASS {fn.__name__}")
    print(f"ALL {len(tests)} PYTHON PROPERTY TEST SUITES PASSED!")
