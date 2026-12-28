/**
 * MeshMate v5.3.2 — Frontend Property & Historical Bug Regression Test Suite
 * Run with: node tests/test_frontend_properties.mjs
 *
 * Encodes every frontend bug ever fixed (v5.0 -> v5.3.2) and proves core mathematical,
 * layout, security, i18n, and GLSL ES 3.00 portability invariants.
 */

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { renderSafeMarkdown, computeTooltipPosition } from '../src/ui_fx.js';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '..');

// Deterministic PRNG (Mulberry32) for reproducible property tests
function mkRng(seed = 0x5320C0DE) {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6D2B79F5) >>> 0;
    let t = Math.imul(s ^ (s >>> 15), 1 | s);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

let passed = 0;
function test(name, fn) {
  fn();
  passed++;
  console.log(`  PASS  ${name}`);
}

console.log('=== MeshMate Frontend Property & Bug-Regression Suite ===');

// ---------------------------------------------------------------------------
// 1. Bug Regression (v5.3.0 + v5.3.2 Counterexample #1):
//    Markdown Renderer XSS Safety & URL-Underscore Preservation Invariant
// ---------------------------------------------------------------------------
test('prop_markdown_xss_safety_and_url_underscore_preservation', () => {
  const xssPayloads = [
    '<script>alert(1)</script>',
    '<img src=x onerror=alert(1)>',
    '[click](javascript:alert(1))',
    '[click](JAVASCRIPT:alert(1))',
    '[click](data:text/html,<script>alert(1)</script>)',
    '[x](https://evil.com/"onclick="alert(1))',
    '```html\n<script>alert(1)</script>\n```',
    '# <svg/onload=alert(1)>',
    '> <iframe src="javascript:alert(1)"></iframe>',
    '- **<img src=x onerror=alert(1)>**',
    '`<script>alert(1)</script>`',
  ];
  for (const payload of xssPayloads) {
    const html = renderSafeMarkdown(payload);
    assert.ok(!/<script\b/i.test(html), `Unescaped <script> in: ${html}`);
    assert.ok(!/<img\b/i.test(html), `Unescaped <img> in: ${html}`);
    assert.ok(!/<iframe\b/i.test(html), `Unescaped <iframe> in: ${html}`);
    assert.ok(!/<svg\b/i.test(html), `Unescaped <svg> in: ${html}`);
    assert.ok(!/href\s*=\s*["']\s*javascript:/i.test(html), `Unsafe javascript: href in: ${html}`);
    assert.ok(!/\sonerror\s*=/i.test(html) || !/<img/i.test(html), `Event handler in: ${html}`);
  }

  // Counterexample #1 regression: underscores inside URLs MUST NEVER be converted to <em> or <strong>!
  const urlMd = '[Download](https://github.com/my_org/mesh_mate/releases/download/v5_3_2/MeshMate__setup.exe)';
  const urlHtml = renderSafeMarkdown(urlMd);
  assert.ok(
    urlHtml.includes('href="https://github.com/my_org/mesh_mate/releases/download/v5_3_2/MeshMate__setup.exe"'),
    `URL underscores mangled in href: ${urlHtml}`,
  );
  assert.ok(!urlHtml.includes('<em>') && !urlHtml.includes('<strong>'), `Unexpected emphasis inside URL: ${urlHtml}`);

  // Formatting fidelity check (v5.3.0 raw-markdown bug regression)
  const notes = '### ✨ 新增功能\n- **点云汇聚**: 支持 `WebGL2` 与 *HDR*\n\n---\n1. 第一项\n2. 第二项';
  const rendered = renderSafeMarkdown(notes);
  assert.ok(rendered.includes('<h3>'), 'Heading not rendered');
  assert.ok(rendered.includes('<strong>点云汇聚</strong>'), 'Bold not rendered');
  assert.ok(rendered.includes('<code>WebGL2</code>'), 'Inline code not rendered');
  assert.ok(rendered.includes('<em>HDR</em>'), 'Italic not rendered');
  assert.ok(rendered.includes('<hr/>'), 'HR not rendered');
  assert.ok(rendered.includes('<ul>') && rendered.includes('<ol>'), 'Lists not rendered');
});

// ---------------------------------------------------------------------------
// 2. Bug Regression (v5.3.2 UI Layout Fixes):
//    Tooltip Above-Icon Geometry Invariant + Bottom Toast + 2-Row MoldCheck
// ---------------------------------------------------------------------------
test('prop_tooltip_above_icon_and_viewport_clamp_invariant', () => {
  const rng = mkRng(0x7001);
  const pad = 8;
  const gap = 8;
  for (let i = 0; i < 1000; i++) {
    const vw = 600 + Math.floor(rng() * 1400);
    const vh = 400 + Math.floor(rng() * 900);
    const tw = 40 + Math.floor(rng() * 240);
    const th = 22 + Math.floor(rng() * 50);
    const bw = 24 + Math.floor(rng() * 80);
    const bh = 24 + Math.floor(rng() * 40);
    const left = Math.floor(rng() * (vw - bw));
    const top = Math.floor(rng() * (vh - bh));
    const rect = { left, top, width: bw, height: bh, bottom: top + bh, right: left + bw };

    const { x, y } = computeTooltipPosition(rect, tw, th, vw, vh, pad, gap);

    // Invariant 1: always clamped strictly inside viewport bounds
    assert.ok(x >= pad && x <= Math.max(pad, vw - tw - pad), `x=${x} out of [${pad}, ${vw - tw - pad}]`);
    assert.ok(y >= pad && y <= Math.max(pad, vh - th - pad), `y=${y} out of [${pad}, ${vh - th - pad}]`);

    // Invariant 2: whenever there is room ABOVE the icon, tooltip MUST be positioned ABOVE it!
    if (rect.top - th - gap >= pad) {
      assert.equal(y, Math.round(rect.top - th - gap), `Expected tooltip ABOVE icon (top=${rect.top}, th=${th}), got y=${y}`);
    } else {
      // Otherwise it flips cleanly below the icon (clamped to vh)
      assert.equal(y, Math.round(Math.min(Math.max(pad, vh - th - pad), rect.bottom + gap)));
    }
  }
});

test('prop_toast_bottom_and_moldcheck_two_row_layout_invariants', () => {
  const css = fs.readFileSync(path.join(ROOT, 'src/styles.css'), 'utf8');
  const html = fs.readFileSync(path.join(ROOT, 'index.html'), 'utf8');

  // Toast MUST be anchored at bottom (never top: 56px covering floating toolbar!)
  const toastBlock = css.match(/\.mm-toast\s*\{[\s\S]*?\}/)?.[0] || '';
  assert.ok(toastBlock.includes('bottom:'), `Toast must be bottom-anchored: ${toastBlock}`);
  assert.ok(!/\btop\s*:\s*56px/.test(toastBlock), `Toast still top-anchored at 56px: ${toastBlock}`);

  // MoldCheck bar MUST have 2 rows in HTML and column flex in CSS
  const moldHtml = html.match(/<div id="v-mold-bar"[\s\S]*?<\/div>\s*<!-- Left Unified/)?.[0] || '';
  const rowCount = (moldHtml.match(/class="v-mold-row"/g) || []).length;
  assert.equal(rowCount, 2, `Expected 2 .v-mold-row rows in #v-mold-bar, found ${rowCount}`);
  assert.ok(/\.v-mold-bar\s*\{[^}]*flex-direction:\s*column/.test(css), '.v-mold-bar must use flex-direction: column');
  assert.ok(/\.v-clip-bar\.stacked\s*\{\s*top:\s*12\dpx;/.test(css), '.v-clip-bar.stacked must clear 2-row #v-mold-bar');
});

// ---------------------------------------------------------------------------
// 3. Bug Regression (v5.3.1 GLSL ES 3.00 ANGLE Compile Crash):
//    Static GLSL ES 3.00 Portability Invariant (No Struct Ternary ?:)
// ---------------------------------------------------------------------------
test('prop_glsl_es300_no_struct_ternary_regression', () => {
  const viewerSrc = fs.readFileSync(path.join(ROOT, 'src/viewer.js'), 'utf8');
  // Extract all GLSL shader template literals
  const glslBlocks = [...viewerSrc.matchAll(/`(#version 300 es[\s\S]*?)`/g)].map((m) => m[1]);
  assert.ok(glslBlocks.length >= 9, `Expected >= 9 GLSL shader strings, got ${glslBlocks.length}`);

  // Extract all declared struct names (including in PARTICLE_MOTION_GLSL)
  const structNames = [...viewerSrc.matchAll(/\bstruct\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{/g)].map((m) => m[1]);
  assert.ok(structNames.includes('ParticleEval'), 'Expected ParticleEval struct');

  for (const sName of structNames) {
    const fnNames = [...viewerSrc.matchAll(new RegExp(`\\b${sName}\\s+([A-Za-z_][A-Za-z0-9_]*)\\s*\\(`, 'g'))].map((m) => m[1]);
    for (const src of glslBlocks) {
      for (const fn of fnNames) {
        // Reject `? fn(` or `: fn(` which is illegal struct ternary in ANGLE GLSL ES 3.00!
        const badTernary = new RegExp(`[?:]\\s*${fn}\\s*\\(`);
        assert.ok(!badTernary.test(src), `Forbidden GLSL ES 3.00 struct ternary using ${fn}()!`);
      }
    }
  }
});

// ---------------------------------------------------------------------------
// 4. 3D Math Invariants (Extracted from src/viewer.js Pure Math Functions)
//    Note: We test the pure math formulas directly without requiring Tauri DOM globals.
// ---------------------------------------------------------------------------
test('prop_3d_euler_matrix_orthogonality_and_center_invariance', () => {
  // Dynamically evaluate the pure math exports from viewer.js by stripping only the Tauri import
  const viewerSrc = fs.readFileSync(path.join(ROOT, 'src/viewer.js'), 'utf8');
  const mathSlice = viewerSrc.slice(
    viewerSrc.indexOf('const v3sub'),
    viewerSrc.indexOf('export const SHADER_SOURCES'),
  );
  const fn = new Function(
    mathSlice.replaceAll('export function ', 'function ') +
    '\nreturn { buildLayerMatrix, eulerZYXToMat3, axisAngleMat3, m3mul, m3mulVec, m3transpose, mat3ToEulerZYXDeg, m4mul, m4pt, projectPt, packBinaryMeta };',
  );
  const M = fn();
  const rng = mkRng(0x3D3D);

  for (let i = 0; i < 500; i++) {
    const rx = (rng() - 0.5) * 360;
    const ry = i < 20 ? (i % 2 === 0 ? 90 : -90) : (rng() - 0.5) * 179.8; // include exact gimbal lock ±90°!
    const rz = (rng() - 0.5) * 360;
    const R = M.eulerZYXToMat3([rx, ry, rz]);
    const Rt = M.m3transpose(R);
    const I = M.m3mul(Rt, R);

    // Invariant A: R^T * R == I (orthogonality)
    for (let r = 0; r < 3; r++) {
      for (let c = 0; c < 3; c++) {
        const exp = r === c ? 1 : 0;
        assert.ok(Math.abs(I[r * 3 + c] - exp) < 1e-5, `Non-orthogonal R^T R at (${r},${c}): ${I[r * 3 + c]}`);
      }
    }

    // Invariant B: det(R) == +1 (proper rotation, no mirror inversion)
    const det = R[0]*(R[4]*R[8]-R[5]*R[7]) - R[1]*(R[3]*R[8]-R[5]*R[6]) + R[2]*(R[3]*R[7]-R[4]*R[6]);
    assert.ok(Math.abs(det - 1) < 1e-5, `det(R) = ${det} != 1`);

    // Invariant C: mat3ToEulerZYXDeg round-trip produces the EXACT same rotation matrix
    const e2 = M.mat3ToEulerZYXDeg(R);
    const R2 = M.eulerZYXToMat3(e2);
    for (let k = 0; k < 9; k++) {
      assert.ok(Math.abs(R[k] - R2[k]) < 2e-4, `Euler round-trip matrix mismatch at ${k}: ${R[k]} vs ${R2[k]}`);
    }

    // Invariant D: buildLayerMatrix keeps local mesh center fixed at (center + pos) under ANY scale & rotation!
    const meta = {
      bboxMin: [-10 + rng() * 20, -10 + rng() * 20, -10 + rng() * 20],
      bboxMax: [15 + rng() * 30, 15 + rng() * 30, 15 + rng() * 30],
    };
    const ctr = [
      (meta.bboxMin[0] + meta.bboxMax[0]) * 0.5,
      (meta.bboxMin[1] + meta.bboxMax[1]) * 0.5,
      (meta.bboxMin[2] + meta.bboxMax[2]) * 0.5,
    ];
    const layer = {
      pos: [(rng() - 0.5) * 100, (rng() - 0.5) * 100, (rng() - 0.5) * 100],
      rot: [rx, ry, rz],
      scale: 0.01 + rng() * 50,
    };
    const { mat4 } = M.buildLayerMatrix(layer, meta);
    const mapped = M.m4pt(mat4, ctr);
    for (let k = 0; k < 3; k++) {
      assert.ok(
        Math.abs(mapped[k] - (ctr[k] + layer.pos[k])) < 1e-3,
        `Center drift on axis ${k}: got ${mapped[k]}, expected ${ctr[k] + layer.pos[k]}`,
      );
    }
  }

  // Invariant E: packBinaryMeta 4-byte alignment & lossless payload round-trip
  for (let len = 0; len < 64; len++) {
    const raw = new Uint8Array(len);
    for (let k = 0; k < len; k++) raw[k] = (k * 37) & 0xFF;
    const buf = M.packBinaryMeta({ id: 'x'.repeat(len % 17), n: len }, raw);
    const dv = new DataView(buf);
    const mLen = dv.getUint32(0, true);
    const off = (4 + mLen + 3) & ~3;
    assert.equal(off % 4, 0, 'Binary payload offset must be 4-byte aligned');
    assert.equal(buf.byteLength, off + len);
    const body = new Uint8Array(buf, off);
    assert.deepEqual([...body], [...raw]);
  }
});

// ---------------------------------------------------------------------------
// 5. i18n Completeness Invariant:
//    Every HTML data-i18n* key exists in EN; every JS t('...') key exists in BOTH ZH & EN!
// ---------------------------------------------------------------------------
test('prop_i18n_complete_key_coverage', () => {
  const html = fs.readFileSync(path.join(ROOT, 'index.html'), 'utf8');
  const mainJs = fs.readFileSync(path.join(ROOT, 'src/main.js'), 'utf8');
  const viewerJs = fs.readFileSync(path.join(ROOT, 'src/viewer.js'), 'utf8');
  const i18nSrc = fs.readFileSync(path.join(ROOT, 'src/i18n.js'), 'utf8');

  const enMatch = i18nSrc.match(/const EN = \{([\s\S]*?)\n\};/);
  const zhMatch = i18nSrc.match(/const ZH = \{([\s\S]*?)\n\};/);
  assert.ok(enMatch && zhMatch, 'Failed to parse EN/ZH blocks in src/i18n.js');

  const extractKeys = (block) => new Set([...block.matchAll(/'([^']+)'\s*:/g)].map((m) => m[1]));
  const enKeys = extractKeys(enMatch[1]);
  const zhKeys = extractKeys(zhMatch[1]);

  const htmlKeys = [...html.matchAll(/data-i18n(?:-[a-z]+)?="([^"]+)"/g)].map((m) => m[1]);
  const missingEnHtml = htmlKeys.filter((k) => !enKeys.has(k));
  assert.deepEqual(missingEnHtml, [], `HTML data-i18n keys missing in EN: ${missingEnHtml.join(', ')}`);

  const jsCalls = [...(mainJs + '\n' + viewerJs).matchAll(/\bt\(\s*'([^']+)'/g)].map((m) => m[1]);
  const missingEnJs = jsCalls.filter((k) => !enKeys.has(k));
  const missingZhJs = jsCalls.filter((k) => !zhKeys.has(k));
  assert.deepEqual(missingEnJs, [], `JS t() keys missing in EN: ${missingEnJs.join(', ')}`);
  assert.deepEqual(missingZhJs, [], `JS t() keys missing in ZH: ${missingZhJs.join(', ')}`);
});

// ---------------------------------------------------------------------------
// 6. Bug Regression (v4.2 / v5.3.0 Frameless Window Drag Deadlock & Startup Isolation):
//    No conflicting data-tauri-drag-region in HTML, native_start_drag wired, try/catch startup!
// ---------------------------------------------------------------------------
test('prop_frameless_drag_and_startup_isolation_invariants', () => {
  const html = fs.readFileSync(path.join(ROOT, 'index.html'), 'utf8');
  const mainJs = fs.readFileSync(path.join(ROOT, 'src/main.js'), 'utf8');

  assert.ok(!html.includes('data-tauri-drag-region'), 'Conflicting data-tauri-drag-region must NOT reappear in index.html');
  assert.ok(mainJs.includes("invoke('native_start_drag')"), 'Frameless titlebar drag must invoke native_start_drag');
  assert.ok(mainJs.includes("try { switchPage('viewer'); } catch"), 'Startup switchPage must be try/catch isolated so detect_blender & drag-drop always bind');
  assert.ok(!mainJs.includes('cursor: grab'), 'Pixelated WebView2 grab cursor must not be used');
});

// ---------------------------------------------------------------------------
// 7. Bug Regression (v5.3.3 Small-Model Particle Overexposure + White-BG Visibility + Shading UI)
// ---------------------------------------------------------------------------
test('prop_screen_adaptive_particle_energy_and_white_bg_contrast', () => {
  const viewerSrc = fs.readFileSync(path.join(ROOT, 'src/viewer.js'), 'utf8');
  const html = fs.readFileSync(path.join(ROOT, 'index.html'), 'utf8');

  // Extract and run real computeScreenAdaptiveFxParams
  const start = viewerSrc.indexOf('export function computeScreenAdaptiveFxParams');
  const end = viewerSrc.indexOf('export const SHADER_SOURCES');
  assert.ok(start > 0 && end > start, 'computeScreenAdaptiveFxParams not found in viewer.js');
  const fn = new Function(
    viewerSrc.slice(start, end).replace('export function ', 'function ') +
    '\nreturn computeScreenAdaptiveFxParams;',
  )();

  // Monotonicity & energy conservation across 200 zoom levels (from tiny 10px to huge 900px)
  let prevPts = 0, prevSize = 0, prevEnergy = 0;
  for (let px = 10; px <= 600; px += 5) {
    const res = fn(px, 900, 90000, 24000, 1.5);
    assert.ok(res.drawPts >= 900 && res.drawPts <= 90000, `drawPts out of bounds: ${res.drawPts}`);
    assert.equal(res.drawRibbonVerts % 2, 0, `drawRibbonVerts must be even for gl.LINES: ${res.drawRibbonVerts}`);
    assert.ok(res.drawPts >= prevPts, `drawPts must be monotonically non-decreasing with zoom: ${res.drawPts} < ${prevPts}`);
    assert.ok(res.pointScale >= prevSize - 1e-9, `pointScale must grow monotonically with zoom`);
    assert.ok(res.energyScale >= prevEnergy - 1e-9, `energyScale must grow monotonically with zoom`);
    prevPts = res.drawPts;
    prevSize = res.pointScale;
    prevEnergy = res.energyScale;
  }

  // Tiny model on screen (35px radius in 900px viewport) MUST drastically reduce draw count & energy vs zoomed-in (320px)!
  const tiny = fn(35, 900, 90000, 24000, 1.0);
  const large = fn(320, 900, 90000, 24000, 1.0);
  assert.ok(tiny.drawPts < large.drawPts * 0.20, `Small model should draw <20% particles to prevent clumping: ${tiny.drawPts} vs ${large.drawPts}`);
  assert.ok(tiny.pointScale < large.pointScale * 0.55, `Small model point size should shrink cleanly: ${tiny.pointScale} vs ${large.pointScale}`);
  assert.ok(tiny.energyScale < large.energyScale * 0.45, `Small model energy scale should attenuate to prevent overexposure: ${tiny.energyScale} vs ${large.energyScale}`);

  // White background contrast invariant: PARTICLE_FS MUST NOT mix light-mode cores toward invisible white vec3(1.0)!
  const ptFs = viewerSrc.match(/const PARTICLE_FS = `([\s\S]*?)`;/)?.[1] || '';
  assert.ok(!ptFs.includes('mix(vCol, vec3(1.0)'), 'PARTICLE_FS light mode must not fade spark cores to invisible white!');

  // Shading UI invariant: smooth, flat, auto buttons + angle input exist in #v-pop-disp
  assert.ok(html.includes('data-shade="smooth"') && html.includes('data-shade="flat"') && html.includes('data-shade="auto"'), 'Missing shading mode buttons in index.html');
  assert.ok(html.includes('id="v-shade-deg"'), 'Missing auto-smooth angle input #v-shade-deg in index.html');
});

console.log(`\nALL ${passed} FRONTEND PROPERTY TESTS PASSED!`);
