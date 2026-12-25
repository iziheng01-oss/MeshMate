/**
 * MeshLite v5.0 — Ultra-Fast Multi-Layer WebGL2 3D Viewer
 * - Multi-model scene layers & Collections with linked group transforms (Move / Rotate / Uniform Scale / Duplicate / Reset)
 * - Global 80-step Undo / Redo (Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z) with GC-safe GPU/Rust asset retention
 * - Instant ResizeObserver redraw (zero window-resize stretching)
 * - Background modes: White (default), Transparent RGBA, Black, Blue, Slate
 * - 4x MSAA Offscreen FBO streaming for 9177x5162 Ten-View (Ortho + 50mm Perspective) & Single-Shot PNG
 * - Blender Turntable Z-Up Navigation + G/R/S Modal Transforms + MoldCheck Pro + BVH Click-to-Measure
 */
import { invoke } from '@tauri-apps/api/core';

const STEP_EXTS = new Set(['stp', 'step', 'igs', 'iges', 'brep']);
const ISO_PITCH = Math.atan(1 / Math.SQRT2); // ~35.2644° true isometric elevation
const CARDINAL_VIEWS = [
  { name: 'front',  yaw: 0,            pitch: 0,       dir: [0, -1, 0] },
  { name: 'back',   yaw: Math.PI,      pitch: 0,       dir: [0, 1, 0] },
  { name: 'right',  yaw: Math.PI / 2,  pitch: 0,       dir: [1, 0, 0] },
  { name: 'left',   yaw: -Math.PI / 2, pitch: 0,       dir: [-1, 0, 0] },
  { name: 'top',    yaw: 0,            pitch: 1.565,   dir: [0, 0, 1] },
  { name: 'bottom', yaw: 0,            pitch: -1.565,  dir: [0, 0, -1] },
];
const ISO_VIEWS = {
  iso_tfr: { yaw: Math.PI / 4,      pitch: ISO_PITCH },
  iso_tfl: { yaw: -Math.PI / 4,     pitch: ISO_PITCH },
  iso_tbr: { yaw: 3 * Math.PI / 4,  pitch: ISO_PITCH },
  iso_tbl: { yaw: -3 * Math.PI / 4, pitch: ISO_PITCH },
  iso_bfr: { yaw: Math.PI / 4,      pitch: -ISO_PITCH },
  iso_bfl: { yaw: -Math.PI / 4,     pitch: -ISO_PITCH },
  iso_bbr: { yaw: 3 * Math.PI / 4,  pitch: -ISO_PITCH },
  iso_bbl: { yaw: -3 * Math.PI / 4, pitch: -ISO_PITCH },
};

function distPtToSeg2D(px, py, ax, ay, bx, by) {
  const vx = bx - ax, vy = by - ay, len2 = vx * vx + vy * vy;
  if (len2 < 1e-6) return Math.hypot(px - ax, py - ay);
  const t = Math.max(0, Math.min(1, ((px - ax) * vx + (py - ay) * vy) / len2));
  return Math.hypot(px - (ax + vx * t), py - (ay + vy * t));
}

const MESH_VS = `#version 300 es
precision highp float;
layout(location=0) in vec3 aPos;
layout(location=1) in vec3 aNrm;
uniform mat4 uMVP;
uniform mat3 uWorldNrm;
uniform mat3 uViewNrm;
uniform vec2 uRevealZ;
out vec3 vWorldNrm;
out vec3 vViewNrm;
out vec3 vBary;
out float vLocalH;
out vec3 vLocalP;
flat out int vTriId;
void main() {
  gl_Position = uMVP * vec4(aPos, 1.0);
  vWorldNrm = normalize(uWorldNrm * aNrm);
  vViewNrm = normalize(uViewNrm * vWorldNrm);
  int c = gl_VertexID % 3;
  vBary = c == 0 ? vec3(1.0, 0.0, 0.0) : (c == 1 ? vec3(0.0, 1.0, 0.0) : vec3(0.0, 0.0, 1.0));
  vTriId = gl_VertexID / 3;
  vLocalH = 1.0 - clamp((aPos.z - uRevealZ.x) / max(uRevealZ.y, 1e-4), 0.0, 1.0);
  vLocalP = aPos;
}`;

const MESH_FS = `#version 300 es
precision highp float;
in vec3 vWorldNrm;
in vec3 vViewNrm;
in vec3 vBary;
in float vLocalH;
in vec3 vLocalP;
flat in int vTriId;
uniform sampler2D uMatCap;
uniform sampler2D uMoldTex;
uniform int uMode;        // 0=matcap, 1=matcap+wire, 2=wire, 3=moldcheck, 4=moldcheck+wire
uniform vec3 uPullDir;
uniform float uSinDraft;
uniform int uHasShadow;
uniform float uDarkBg;
uniform float uRevealT;   // < 0.0 disables reveal, 0.0..1.0 animates wave-front crystallization
uniform float uRevealDark;
out vec4 fragColor;
void main() {
  float revealGlow = 0.0;
  if (uRevealT >= 0.0) {
    float ripple = 0.016 * sin(vLocalP.x * 0.45 + vLocalH * 18.0) + 0.012 * sin(vLocalP.y * 0.63 + vLocalP.z * 0.33);
    float resolve = 0.24 + 0.50 * vLocalH + ripple;
    float done = smoothstep(resolve - 0.055, resolve + 0.065, uRevealT);
    float dither = fract(sin(dot(gl_FragCoord.xy, vec2(12.9898, 78.233))) * 43758.5453);
    if (done < 0.015 || (done < 0.985 && dither > done)) discard;
    revealGlow = exp(-pow((uRevealT - resolve) / 0.052, 2.0)) * (1.0 - smoothstep(0.86, 1.0, uRevealT));
  }

  vec3 vn = normalize(vViewNrm);
  if (!gl_FrontFacing) vn = -vn;
  vec2 mcUV = clamp(vn.xy * 0.49 + 0.5, 0.005, 0.995);
  vec3 col = texture(uMatCap, mcUV).rgb;

  if (uMode == 3 || uMode == 4) {
    vec3 wn = normalize(vWorldNrm);
    if (!gl_FrontFacing) wn = -wn;
    float dp = dot(wn, uPullDir);
    vec3 cFront = vec3(0.66, 0.60, 0.86);
    vec3 cZero  = vec3(0.96, 0.66, 0.24);
    vec3 cBack  = vec3(0.14, 0.48, 0.94);
    vec3 cTrap  = vec3(0.96, 0.08, 0.12);
    vec3 base = abs(dp) <= uSinDraft ? cZero : (dp < 0.0 ? cFront : cBack);
    if (uHasShadow == 1) {
      int code = int(texelFetch(uMoldTex, ivec2(vTriId & 2047, vTriId >> 11), 0).r * 255.0 + 0.5);
      if (code == 3) base = cTrap;
    }
    float shade = 0.52 + 0.48 * clamp(vn.z * 0.8 + 0.25, 0.0, 1.0);
    float rim = pow(1.0 - max(vn.z, 0.0), 2.5) * 0.14;
    col = base * shade + vec3(rim);
  } else if (uMode == 2) {
    col = uDarkBg > 0.5 ? vec3(0.16, 0.19, 0.24) : vec3(0.92, 0.94, 0.97);
  }

  if (uMode == 1 || uMode == 2 || uMode == 4) {
    vec3 fw = fwidth(vBary);
    vec3 a3 = smoothstep(vec3(0.0), fw * 1.15, vBary);
    float edge = 1.0 - min(min(a3.x, a3.y), a3.z);
    vec3 wCol = (uMode == 2 && uDarkBg > 0.5) ? vec3(0.68, 0.82, 1.0) : vec3(0.10, 0.13, 0.18);
    float alpha = uMode == 2 ? 0.86 : 0.34;
    col = mix(col, wCol, edge * alpha);
  }

  if (revealGlow > 0.005) {
    float fres = pow(1.0 - max(abs(vn.z), 0.0), 1.8);
    vec3 rimCol = uRevealDark > 0.5 ? vec3(0.45, 0.84, 1.0) : vec3(0.26, 0.44, 0.96);
    col = mix(col, rimCol, clamp(revealGlow * (0.36 + 0.48 * fres), 0.0, 0.85));
  }
  fragColor = vec4(col, 1.0);
}`;

const PARTICLE_VS = `#version 300 es
precision highp float;
layout(location=0) in vec4 aPosH;    // xyz = local surface pt, w = h in [0..1] (0=top, 1=bottom)
layout(location=1) in vec4 aSeeds;   // deterministic random seeds s0..s3 in [0..1)
uniform mat4 uMVP;
uniform float uT;
uniform float uRadius;
uniform float uPointScale;
uniform float uDarkMode;
uniform float uTrailFade;
out vec3 vCol;
out float vAlpha;
void main() {
  float h = aPosH.w;
  float s0 = aSeeds.x, s1 = aSeeds.y, s2 = aSeeds.z, s3 = aSeeds.w;
  float s4 = fract(s0 * 17.31 + s2 * 31.73);
  float s5 = fract(s1 * 23.17 + s3 * 41.59);
  float s6 = fract(s2 * 13.97 + s0 * 53.21);

  float phase = 6.2831853 * s1;
  float band = floor(s0 * 3.0);
  float stream = 2.0943951 * band + 13.0 * h + 0.8 * sin(h * 8.1) + 0.49 * (s2 - 0.5);
  float th = mix(stream, phase, smoothstep(0.69, 0.79, s3));
  float isLocal = step(s4, 0.67);
  float rad = (0.20 + 0.30 * pow(s1, 1.7)) * uRadius;
  float scatter = mix(rad, (0.008 + 0.22 * pow(s2, 2.8)) * uRadius, isLocal);

  float ripple = 0.016 * sin(aPosH.x * 0.45 + h * 18.0) + 0.012 * sin(aPosH.y * 0.63 + aPosH.z * 0.33);
  float resolve = 0.24 + 0.50 * h + ripple;
  float when = resolve + 0.08 * (s3 - 0.5);
  float tails = pow(s5, 8.0) * 0.16;
  float arrival = min(when + 0.11, mix(0.24 + 0.36 * h + 0.16 * s1, 0.08 + 0.22 * h + 0.14 * s1, isLocal) + tails);

  float w = clamp((arrival - uT) / 0.50, 0.0, 1.0);
  float delay = w * w * (1.6 - 0.6 * w);
  float introSpread = (1.0 - smoothstep(-0.08, 0.32, uT)) * mix(0.03, 0.26 * (0.08 + 0.92 * s2 * s2), isLocal) * uRadius;
  float amp = delay * scatter + introSpread;
  float yawbias = sin(h * 10.0 + s6 * 14.0) * 0.14;
  float theta = th + delay * 3.3 - uT * 5.5 + yawbias;
  float zoff = mix(0.14 * sin(2.0 * theta + 6.0 * h) + 0.16 * (s2 - 0.5), (s0 - 0.5) * 1.45, isLocal);
  float drift = (s6 - 0.5) * 0.12 * uRadius;
  vec3 pos = aPosH.xyz + vec3(amp * cos(theta), amp * sin(theta), amp * zoff + delay * drift);

  gl_Position = uMVP * vec4(pos, 1.0);

  float hot = pow(clamp((s5 - 0.955) / 0.045, 0.0, 1.0), 2.0);
  float giant = pow(clamp((s6 - 0.992) / 0.008, 0.0, 1.0), 2.0);
  float power = exp(-pow((uT - resolve) / 0.052, 2.0));
  float glitter = 0.68 + 0.32 * pow(sin(phase + uT * (17.0 + 48.0 * s4)), 4.0);
  float fadeOut = 1.0 - smoothstep(when - 0.005, when + 0.125, uT);
  float fadeIn = smoothstep(-0.02, 0.06, uT);

  if (uDarkMode > 0.5) {
    // Luminous celestial nebula (cyan / sapphire / warm gold / hot spark cores) on dark / night bg
    vec3 cBlue = mix(vec3(0.14, 0.44, 0.96), vec3(0.45, 0.88, 1.0), s0);
    vec3 cWarm = mix(vec3(1.0, 0.46, 0.16), vec3(1.0, 0.92, 0.68), s1);
    vec3 tint = mix(cBlue, cWarm, smoothstep(0.32, 0.88, s2));
    tint = mix(tint, vec3(1.0, 0.82, 0.46), hot * 0.8 + power * 0.35);
    vCol = tint * (0.95 + power * 0.95 + hot * 0.85);
    vAlpha = clamp((0.28 + 0.68 * pow(s4, 1.4) + hot * 0.45) * glitter * fadeOut * fadeIn * uTrailFade, 0.0, 1.0);
  } else {
    // Crisp high-contrast sapphire / indigo / cyan / amber sparks adapted for pure white / light canvas
    vec3 cIndigo = mix(vec3(0.14, 0.28, 0.88), vec3(0.02, 0.56, 0.84), s0);
    vec3 cViolet = mix(vec3(0.38, 0.24, 0.86), vec3(0.06, 0.66, 0.78), s1);
    vec3 cGold   = mix(vec3(0.92, 0.46, 0.06), vec3(0.96, 0.64, 0.12), s0);
    vec3 tint = mix(cIndigo, cViolet, smoothstep(0.25, 0.75, s2));
    tint = mix(tint, cGold, smoothstep(0.76, 0.96, s3) * 0.85 + hot * 0.8);
    vCol = mix(tint, vec3(0.08, 0.32, 0.94), power * 0.35);
    vAlpha = clamp((0.36 + 0.58 * pow(s4, 1.2) + hot * 0.4 + power * 0.35) * glitter * fadeOut * fadeIn * uTrailFade, 0.0, 0.96);
  }

  float baseSz = (1.65 + 2.75 * pow(s6, 2.6) + hot * 3.4 + giant * 5.2) * (1.0 + power * 0.45);
  gl_PointSize = clamp(baseSz * uPointScale, 1.25, 16.0);
  if (vAlpha < 0.008) gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
}`;

const PARTICLE_FS = `#version 300 es
precision highp float;
in vec3 vCol;
in float vAlpha;
uniform float uDarkMode;
out vec4 fragColor;
void main() {
  vec2 d = gl_PointCoord * 2.0 - 1.0;
  float r2 = dot(d, d);
  if (r2 > 1.0) discard;
  float halo = exp(-r2 * 4.2);
  float core = exp(-r2 * 14.0);
  float mask = clamp(halo * 0.68 + core * 0.65, 0.0, 1.0);
  vec3 c = uDarkMode > 0.5 ? (vCol * (0.85 + core * 0.85)) : mix(vCol, vec3(1.0), core * 0.28);
  fragColor = vec4(c, vAlpha * mask);
}`;

const LINE_VS = `#version 300 es
precision highp float;
layout(location=0) in vec3 aPos;
layout(location=1) in vec3 aCol;
uniform mat4 uMVP;
out vec3 vCol;
void main() { gl_Position = uMVP * vec4(aPos, 1.0); vCol = aCol; }`;

const LINE_FS = `#version 300 es
precision highp float;
in vec3 vCol;
out vec4 fragColor;
void main() { fragColor = vec4(vCol, 1.0); }`;

// Minimal Z-Up Vec3 / Mat4 math
const v3sub = (a, b) => [a[0]-b[0], a[1]-b[1], a[2]-b[2]];
const v3add = (a, b) => [a[0]+b[0], a[1]+b[1], a[2]+b[2]];
const v3mul = (a, s) => [a[0]*s, a[1]*s, a[2]*s];
const v3dot = (a, b) => a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
const v3cross = (a, b) => [a[1]*b[2]-a[2]*b[1], a[2]*b[0]-a[0]*b[2], a[0]*b[1]-a[1]*b[0]];
const v3len = (a) => Math.hypot(a[0], a[1], a[2]);
const v3norm = (a) => { const l = v3len(a) || 1; return [a[0]/l, a[1]/l, a[2]/l]; };

function m4mul(a, b) {
  const o = new Float32Array(16);
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++)
    o[c*4+r] = a[r]*b[c*4] + a[4+r]*b[c*4+1] + a[8+r]*b[c*4+2] + a[12+r]*b[c*4+3];
  return o;
}
function m4pt(m, p) {
  return [m[0]*p[0]+m[4]*p[1]+m[8]*p[2]+m[12], m[1]*p[0]+m[5]*p[1]+m[9]*p[2]+m[13], m[2]*p[0]+m[6]*p[1]+m[10]*p[2]+m[14]];
}
function m4lookAt(eye, tgt, up) {
  const f = v3norm(v3sub(tgt, eye));
  let s = v3cross(f, up);
  if (v3len(s) < 1e-5) s = v3cross(f, [0, 1, 0]);
  s = v3norm(s);
  const u = v3cross(s, f);
  return new Float32Array([
    s[0], u[0], -f[0], 0, s[1], u[1], -f[1], 0, s[2], u[2], -f[2], 0,
    -v3dot(s, eye), -v3dot(u, eye), v3dot(f, eye), 1,
  ]);
}
function m4persp(fovRad, aspect, near, far) {
  const f = 1 / Math.tan(fovRad / 2), nf = 1 / (near - far);
  return new Float32Array([f/aspect,0,0,0, 0,f,0,0, 0,0,(far+near)*nf,-1, 0,0,2*far*near*nf,0]);
}
function m4ortho(halfH, aspect, near, far) {
  const r = halfH * aspect, t = halfH, nf = 1 / (near - far);
  return new Float32Array([1/r,0,0,0, 0,1/t,0,0, 0,0,2*nf,0, 0,0,(far+near)*nf,1]);
}

/** Build column-major TRS model matrix around local mesh center (so scale & rotation pivot cleanly at center!). */
function buildLayerMatrix(layer, meta) {
  const c = [(meta.bboxMin[0]+meta.bboxMax[0])*0.5, (meta.bboxMin[1]+meta.bboxMax[1])*0.5, (meta.bboxMin[2]+meta.bboxMax[2])*0.5];
  const s = layer.scale;
  const rx = layer.rot[0] * Math.PI / 180, ry = layer.rot[1] * Math.PI / 180, rz = layer.rot[2] * Math.PI / 180;
  const cx = Math.cos(rx), sx = Math.sin(rx), cy = Math.cos(ry), sy = Math.sin(ry), cz = Math.cos(rz), sz = Math.sin(rz);
  // ZYX Euler rotation matrix
  const r00 = cz*cy, r01 = cz*sy*sx - sz*cx, r02 = cz*sy*cx + sz*sx;
  const r10 = sz*cy, r11 = sz*sy*sx + cz*cx, r12 = sz*sy*cx - cz*sx;
  const r20 = -sy,   r21 = cy*sx,            r22 = cy*cx;
  const m00 = r00*s, m01 = r01*s, m02 = r02*s;
  const m10 = r10*s, m11 = r11*s, m12 = r12*s;
  const m20 = r20*s, m21 = r21*s, m22 = r22*s;
  // Translate = c + pos - R*S*c  (keeps center fixed when scaling/rotating!)
  const tx = c[0] + layer.pos[0] - (m00*c[0] + m01*c[1] + m02*c[2]);
  const ty = c[1] + layer.pos[1] - (m10*c[0] + m11*c[1] + m12*c[2]);
  const tz = c[2] + layer.pos[2] - (m20*c[0] + m21*c[1] + m22*c[2]);
  return {
    mat4: new Float32Array([m00,m10,m20,0, m01,m11,m21,0, m02,m12,m22,0, tx,ty,tz,1]),
    rot3: new Float32Array([r00,r10,r20, r01,r11,r21, r02,r12,r22]),
  };
}

/** Row-major 3x3 rotation matrix helpers for exact Collection group transforms. */
function eulerZYXToMat3(rotDeg) {
  const rx = rotDeg[0] * Math.PI / 180, ry = rotDeg[1] * Math.PI / 180, rz = rotDeg[2] * Math.PI / 180;
  const cx = Math.cos(rx), sx = Math.sin(rx), cy = Math.cos(ry), sy = Math.sin(ry), cz = Math.cos(rz), sz = Math.sin(rz);
  return [
    cz*cy, cz*sy*sx - sz*cx, cz*sy*cx + sz*sx,
    sz*cy, sz*sy*sx + cz*cx, sz*sy*cx - cz*sx,
    -sy,   cy*sx,            cy*cx,
  ];
}
function axisAngleMat3(axisIdx, deg) {
  const a = deg * Math.PI / 180, c = Math.cos(a), s = Math.sin(a);
  if (axisIdx === 0) return [1, 0, 0,  0, c, -s,  0, s, c];
  if (axisIdx === 1) return [c, 0, s,  0, 1, 0,  -s, 0, c];
  return [c, -s, 0,  s, c, 0,  0, 0, 1];
}
function m3mul(a, b) {
  return [
    a[0]*b[0]+a[1]*b[3]+a[2]*b[6], a[0]*b[1]+a[1]*b[4]+a[2]*b[7], a[0]*b[2]+a[1]*b[5]+a[2]*b[8],
    a[3]*b[0]+a[4]*b[3]+a[5]*b[6], a[3]*b[1]+a[4]*b[4]+a[5]*b[7], a[3]*b[2]+a[4]*b[5]+a[5]*b[8],
    a[6]*b[0]+a[7]*b[3]+a[8]*b[6], a[6]*b[1]+a[7]*b[4]+a[8]*b[7], a[6]*b[2]+a[7]*b[5]+a[8]*b[8],
  ];
}
function m3mulVec(m, v) {
  return [
    m[0]*v[0] + m[1]*v[1] + m[2]*v[2],
    m[3]*v[0] + m[4]*v[1] + m[5]*v[2],
    m[6]*v[0] + m[7]*v[1] + m[8]*v[2],
  ];
}
function m3transpose(m) {
  return [m[0], m[3], m[6], m[1], m[4], m[7], m[2], m[5], m[8]];
}
function mat3ToEulerZYXDeg(m) {
  const r20 = Math.max(-1, Math.min(1, m[6]));
  const ry = Math.asin(-r20);
  let rx, rz;
  if (Math.abs(r20) < 0.999999) {
    rx = Math.atan2(m[7], m[8]);
    rz = Math.atan2(m[3], m[0]);
  } else {
    rx = 0;
    rz = Math.atan2(-m[1], m[4]);
  }
  const k = 180 / Math.PI;
  const clean = (v) => { const r = Math.round(v * 1000) / 1000; return Object.is(r, -0) ? 0 : r; };
  return [clean(rx * k), clean(ry * k), clean(rz * k)];
}

function projectPt(mvp, p, w, h) {
  const x = mvp[0]*p[0]+mvp[4]*p[1]+mvp[8]*p[2]+mvp[12];
  const y = mvp[1]*p[0]+mvp[5]*p[1]+mvp[9]*p[2]+mvp[13];
  const z = mvp[2]*p[0]+mvp[6]*p[1]+mvp[10]*p[2]+mvp[14];
  const cw = mvp[3]*p[0]+mvp[7]*p[1]+mvp[11]*p[2]+mvp[15];
  if (cw <= 1e-5) return null;
  return { x: (x/cw*0.5 + 0.5) * w, y: (0.5 - y/cw*0.5) * h, z: z/cw };
}

function packBinaryMeta(metaObj, rawUint8) {
  const mb = new TextEncoder().encode(JSON.stringify(metaObj));
  const off = (4 + mb.length + 3) & ~3;
  const out = new Uint8Array(off + rawUint8.byteLength);
  new DataView(out.buffer).setUint32(0, mb.length, true);
  out.set(mb, 4);
  out.set(rawUint8, off);
  return out.buffer;
}

const BG_MAP = {
  white:       { rgba: [1, 1, 1, 1],       dark: false },
  transparent: { rgba: [0, 0, 0, 0],       dark: false },
  black:       { rgba: [0.04, 0.05, 0.07, 1], dark: true },
  blue:        { rgba: [0.73, 0.85, 0.98, 1], dark: false },
  slate:       { rgba: [0.11, 0.13, 0.17, 1], dark: true },
};

let occtPromise = null;
async function loadOcctLazy() {
  if (!occtPromise) {
    occtPromise = new Promise((resolve, reject) => {
      if (window.occtimportjs) return resolve(window.occtimportjs({ locateFile: () => '/occt/occt-import-js.wasm' }));
      const sc = document.createElement('script');
      sc.src = '/occt/occt-import-js.js';
      sc.onload = () => window.occtimportjs({ locateFile: () => '/occt/occt-import-js.wasm' }).then(resolve, reject);
      sc.onerror = () => reject(new Error('无法加载 OpenCASCADE WASM 模块'));
      document.head.appendChild(sc);
    });
  }
  return occtPromise;
}

export class Viewer3D {
  constructor(canvas, hudEl, callbacks = {}) {
    this.canvas = canvas;
    this.hud = hudEl;
    this.cb = callbacks;
    this.gl = canvas.getContext('webgl2', { antialias: true, alpha: true, premultipliedAlpha: false, preserveDrawingBuffer: false });
    if (!this.gl) throw new Error('WebView2 未启用 WebGL2');

    this.assets = new Map(); // assetId -> { vao, vbo, meta, vertexCount, moldTex, shadowReady }
    this.layers = [];        // [{ id, assetId, name, path, visible, pos:[0,0,0], rot:[0,0,0], scale:1, collectionId:null }]
    this.collections = [];   // [{ id, name, expanded: true }]
    this.selectedLayerId = null;
    this.selectedLayerIds = new Set();
    this.selectedCollectionId = null;
    this.comparePair = null; // { origLayerId, decLayerId, showing: 'orig' | 'dec' }
    this._seq = 1;
    this._undoStack = [];
    this._redoStack = [];
    this._maxHistory = 80;

    this.displayMode = 'matcap';
    this.bgMode = 'white'; // DEFAULT PURE WHITE!
    this.moldActive = false;
    this.moldWire = false;
    this.pullDir = [0, 1, 0];
    this.draftDeg = 1.5;
    this.shadowUndercut = false;
    this.showBbox = true;
    this.unitScale = 1.0;
    this.unitLabel = 'mm';
    this.measureMode = false;
    this.pendingPt = null;
    this.measurements = [];
    this.modalOp = null; // { kind:'grab'|'rotate'|'scale', axis:null|'x'|'y'|'z', startX, startY, orig:{pos,rot,scale}, layerId }
    this.activeTool = 'select'; // 'select' | 'move' | 'rotate' | 'scale' | 'transform'
    this.gizmoHover = null;     // handle id e.g. 'move_x', 'rot_z', 'scale_uniform'
    this.gizmoDrag = null;
    this._gizmoCache = null;
    this._autoOrthoSaved = null; // Blender Auto-Perspective memory when Alt-snapping to cardinal view

    this.cam = { target: [0,0,0], yaw: -Math.PI / 4, pitch: ISO_PITCH, dist: 120, ortho: false };
    this.glide = null;
    this.drag = null;
    this.dirty = true;

    // Point-Cloud Assembly Reveal FX settings & per-layer animation states
    this.pointCloudEnabled = true;
    this.pointCloudStyle = 'adaptive'; // 'adaptive' | 'night'
    this.pointCloudSpeed = 'standard'; // 'fast' | 'standard' | 'cinematic'
    this.layerReveal = new Map();      // layerId -> { t0, dur, kind: 'load'|'replace'|'duplicate' }

    this._initGL();
    this._bindInput();
    // Instant ResizeObserver fix: ZERO stretching when maximizing or resizing window!
    this._ro = new ResizeObserver(() => {
      if (this.resize()) this.render();
    });
    this._ro.observe(this.canvas);
    window.addEventListener('resize', () => { if (this.resize()) this.render(); });
    this._loop();
  }

  _compile(vsSrc, fsSrc) {
    const gl = this.gl;
    const mk = (t, s) => {
      const sh = gl.createShader(t); gl.shaderSource(sh, s); gl.compileShader(sh);
      if (!gl.getShaderParameter(sh, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(sh));
      return sh;
    };
    const p = gl.createProgram();
    gl.attachShader(p, mk(gl.VERTEX_SHADER, vsSrc));
    gl.attachShader(p, mk(gl.FRAGMENT_SHADER, fsSrc));
    gl.linkProgram(p);
    return p;
  }

  _initGL() {
    const gl = this.gl;
    this.meshProg = this._compile(MESH_VS, MESH_FS);
    this.lineProg = this._compile(LINE_VS, LINE_FS);
    this.ptProg = this._compile(PARTICLE_VS, PARTICLE_FS);
    this.uM = Object.fromEntries(['uMVP','uWorldNrm','uViewNrm','uMatCap','uMoldTex','uMode','uPullDir','uSinDraft','uHasShadow','uDarkBg','uRevealZ','uRevealT','uRevealDark'].map((n) => [n, gl.getUniformLocation(this.meshProg, n)]));
    this.uL = { uMVP: gl.getUniformLocation(this.lineProg, 'uMVP') };
    this.uP = Object.fromEntries(['uMVP','uT','uRadius','uPointScale','uDarkMode','uTrailFade'].map((n) => [n, gl.getUniformLocation(this.ptProg, n)]));

    this.lineVao = gl.createVertexArray();
    this.lineVbo = gl.createBuffer();
    gl.bindVertexArray(this.lineVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.lineVbo);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 24, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 24, 12);
    gl.bindVertexArray(null);

    this.gizmoTriVao = gl.createVertexArray();
    this.gizmoTriVbo = gl.createBuffer();
    gl.bindVertexArray(this.gizmoTriVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.gizmoTriVbo);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 24, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 24, 12);
    gl.bindVertexArray(null);

    this.matcapTex = gl.createTexture();
    this._uploadProceduralClayMatCap();
    this.dummyMoldTex = this._makeR8Tex(new Uint8Array([0]), 1, 1);
  }

  _makeR8Tex(data, w, h) {
    const gl = this.gl, t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8, w, h, 0, gl.RED, gl.UNSIGNED_BYTE, data);
    return t;
  }

  _uploadProceduralClayMatCap() {
    const gl = this.gl, sz = 128, data = new Uint8Array(sz * sz * 4);
    for (let y = 0; y < sz; y++) for (let x = 0; x < sz; x++) {
      const nx = (x / (sz - 1)) * 2 - 1, ny = 1 - (y / (sz - 1)) * 2;
      const r2 = nx*nx + ny*ny, nz = r2 < 1 ? Math.sqrt(1 - r2) : 0;
      const l1 = Math.max(0, nx * -0.35 + ny * 0.55 + nz * 0.76);
      const spec = Math.pow(Math.max(0, nx * -0.22 + ny * 0.42 + nz * 0.88), 22) * 0.16;
      const g = Math.min(255, Math.round((0.22 + 0.58 * l1 + spec) * 255));
      const idx = (y * sz + x) * 4;
      data[idx] = g; data[idx+1] = g; data[idx+2] = g; data[idx+3] = 255;
    }
    gl.bindTexture(gl.TEXTURE_2D, this.matcapTex);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, sz, sz, 0, gl.RGBA, gl.UNSIGNED_BYTE, data);
    this.dirty = true;
  }

  setMatCapDataUrl(dataUrl) {
    if (!dataUrl) { this._uploadProceduralClayMatCap(); return; }
    const img = new Image();
    img.onload = () => {
      const gl = this.gl;
      gl.bindTexture(gl.TEXTURE_2D, this.matcapTex);
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img);
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      this.dirty = true;
    };
    img.src = dataUrl;
  }

  setBgMode(mode) {
    this.bgMode = BG_MAP[mode] ? mode : 'white';
    this.dirty = true;
  }

  setPointCloudOptions({ enabled, style, speed } = {}) {
    if (typeof enabled === 'boolean') this.pointCloudEnabled = enabled;
    if (style === 'adaptive' || style === 'night') this.pointCloudStyle = style;
    if (['fast', 'standard', 'cinematic'].includes(speed)) this.pointCloudSpeed = speed;
    if (!this.pointCloudEnabled && this.layerReveal.size > 0) {
      this.layerReveal.clear();
      this.dirty = true;
    }
  }

  _triggerLayerReveal(layerId, kind = 'load') {
    if (!this.pointCloudEnabled || !layerId) return;
    const durMap = {
      fast:      { load: 720,  replace: 720,  duplicate: 520 },
      standard:  { load: 1200, replace: 1200, duplicate: 760 },
      cinematic: { load: 1900, replace: 1900, duplicate: 1120 },
    };
    const preset = durMap[this.pointCloudSpeed] || durMap.standard;
    const dur = preset[kind] || preset.load;
    this.layerReveal.set(layerId, { t0: performance.now(), dur, kind });
    this.dirty = true;
  }

  /** Deterministically sample 18k..42k surface points (barycentric on low-poly, uniform stride on high-poly) for instant GPU particle reveal. */
  _buildParticleBuffer(floats, meta) {
    const gl = this.gl;
    const triCount = Math.max(1, meta.triCount | 0);
    const targetPts = Math.min(42000, Math.max(16000, Math.min(triCount * 3, 38000)));
    const data = new Float32Array(targetPts * 8);
    const zMin = meta.bboxMin[2], zSpan = Math.max(1e-4, meta.bboxMax[2] - zMin);
    let seed = (triCount * 2654435761) >>> 0;
    const rand = () => {
      seed = (seed + 0x6D2B79F5) >>> 0;
      let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
    const stride = triCount / targetPts;
    for (let i = 0; i < targetPts; i++) {
      const triIdx = Math.min(triCount - 1, Math.floor((i + rand() * 0.99) * stride));
      const base = triIdx * 18; // 3 verts * 6 floats (pos + nrm)
      let r1 = rand(), r2 = rand();
      if (r1 + r2 > 1.0) { r1 = 1.0 - r1; r2 = 1.0 - r2; }
      const r0 = 1.0 - r1 - r2;
      const px = floats[base] * r0 + floats[base + 6] * r1 + floats[base + 12] * r2;
      const py = floats[base + 1] * r0 + floats[base + 7] * r1 + floats[base + 13] * r2;
      const pz = floats[base + 2] * r0 + floats[base + 8] * r1 + floats[base + 14] * r2;
      const h = 1.0 - Math.max(0, Math.min(1, (pz - zMin) / zSpan));
      const o = i * 8;
      data[o] = px; data[o + 1] = py; data[o + 2] = pz; data[o + 3] = h;
      data[o + 4] = rand(); data[o + 5] = rand(); data[o + 6] = rand(); data[o + 7] = rand();
    }
    const ptVao = gl.createVertexArray(), ptVbo = gl.createBuffer();
    gl.bindVertexArray(ptVao);
    gl.bindBuffer(gl.ARRAY_BUFFER, ptVbo);
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 32, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 4, gl.FLOAT, false, 32, 16);
    gl.bindVertexArray(null);
    return { ptVao, ptVbo, ptCount: targetPts };
  }

  _uploadPackedAsset(assetId, arrayBuf) {
    const dv = new DataView(arrayBuf);
    const metaLen = dv.getUint32(0, true);
    const meta = JSON.parse(new TextDecoder().decode(new Uint8Array(arrayBuf, 4, metaLen)));
    const dataOff = (4 + metaLen + 3) & ~3;
    const floats = new Float32Array(arrayBuf, dataOff);

    const gl = this.gl;
    if (this.assets.has(assetId)) {
      const old = this.assets.get(assetId);
      gl.deleteBuffer(old.vbo); gl.deleteVertexArray(old.vao);
      if (old.ptVbo) gl.deleteBuffer(old.ptVbo);
      if (old.ptVao) gl.deleteVertexArray(old.ptVao);
      if (old.moldTex) gl.deleteTexture(old.moldTex);
    }
    const vao = gl.createVertexArray(), vbo = gl.createBuffer();
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
    gl.bufferData(gl.ARRAY_BUFFER, floats, gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 24, 0);
    gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 24, 12);
    gl.bindVertexArray(null);

    const { ptVao, ptVbo, ptCount } = this._buildParticleBuffer(floats, meta);
    const radius = Math.max(1e-3, Math.hypot(
      meta.bboxMax[0] - meta.bboxMin[0],
      meta.bboxMax[1] - meta.bboxMin[1],
      meta.bboxMax[2] - meta.bboxMin[2],
    ) * 0.5);
    this.assets.set(assetId, { vao, vbo, ptVao, ptVbo, ptCount, radius, meta, vertexCount: meta.triCount * 3, moldTex: null, shadowReady: false });
    return meta;
  }

  async _loadAssetFromDisk(path, blenderPath) {
    const assetId = `asset_${this._seq++}`;
    const ext = path.split('.').pop()?.toLowerCase() || '';
    let meta;
    if (STEP_EXTS.has(ext)) {
      const rawBuf = await invoke('read_file_binary', { path });
      const occt = await loadOcctLazy();
      const fn = (ext === 'igs' || ext === 'iges') ? occt.ReadIgesFile : (ext === 'brep' ? occt.ReadBrepFile : occt.ReadStepFile);
      const res = fn(new Uint8Array(rawBuf), null);
      if (!res?.success || !res.meshes?.length) throw new Error('OpenCASCADE 无法解析此 CAD 文件');
      let totalFloats = 0;
      for (const m of res.meshes) totalFloats += (m.index?.array ? m.index.array.length : m.attributes.position.array.length / 3) * 3;
      const flatPos = new Float32Array(totalFloats);
      let w = 0;
      for (const m of res.meshes) {
        const pa = m.attributes.position.array, idx = m.index?.array;
        if (idx) { for (let i = 0; i < idx.length; i++) { const v = idx[i]*3; flatPos[w++]=pa[v]; flatPos[w++]=pa[v+1]; flatPos[w++]=pa[v+2]; } }
        else { flatPos.set(pa, w); w += pa.length; }
      }
      const fname = path.split(/[\\/]/).pop() || 'cad_model';
      const packed = packBinaryMeta({ assetId, name: fname, format: ext.toUpperCase(), fileBytes: rawBuf.byteLength }, new Uint8Array(flatPos.buffer));
      const resp = await invoke('register_viewer_raw_mesh', packed);
      meta = this._uploadPackedAsset(assetId, resp);
    } else {
      const resp = await invoke('load_viewer_mesh', { assetId, path, blenderPath: blenderPath || '' });
      meta = this._uploadPackedAsset(assetId, resp);
    }
    return { assetId, meta };
  }

  // ===== Global Undo / Redo & Safe Asset GC =====

  _captureSnapshot(label = '') {
    return {
      label,
      layers: this.layers.map((l) => ({
        id: l.id,
        assetId: l.assetId,
        name: l.name,
        path: l.path,
        visible: l.visible,
        pos: [...l.pos],
        rot: [...l.rot],
        scale: l.scale,
        collectionId: l.collectionId ?? null,
      })),
      collections: this.collections.map((c) => ({
        id: c.id,
        name: c.name,
        expanded: !!c.expanded,
      })),
      selectedLayerId: this.selectedLayerId,
      selectedLayerIds: [...this.selectedLayerIds],
      selectedCollectionId: this.selectedCollectionId,
      comparePair: this.comparePair ? { ...this.comparePair } : null,
      measurements: this.measurements.map((m) => ({ a: [...m.a], b: [...m.b] })),
      pendingPt: this.pendingPt ? [...this.pendingPt] : null,
    };
  }

  _notifyHistoryChange() {
    this.cb.onHistoryChange?.({ canUndo: this.canUndo(), canRedo: this.canRedo() });
  }

  _gcUnusedAssets() {
    const referenced = new Set();
    for (const l of this.layers) referenced.add(l.assetId);
    for (const snap of this._undoStack) {
      for (const l of snap.layers) referenced.add(l.assetId);
    }
    for (const snap of this._redoStack) {
      for (const l of snap.layers) referenced.add(l.assetId);
    }
    const gl = this.gl;
    for (const [id, a] of [...this.assets.entries()]) {
      if (!referenced.has(id)) {
        gl.deleteBuffer(a.vbo);
        gl.deleteVertexArray(a.vao);
        if (a.ptVbo) gl.deleteBuffer(a.ptVbo);
        if (a.ptVao) gl.deleteVertexArray(a.ptVao);
        if (a.moldTex) gl.deleteTexture(a.moldTex);
        this.assets.delete(id);
        invoke('remove_viewer_asset', { assetId: id }).catch(() => {});
      }
    }
  }

  _commitUndoSnapshot(snap, label = '') {
    if (!snap) return;
    if (label && !snap.label) snap.label = label;
    this._undoStack.push(snap);
    while (this._undoStack.length > this._maxHistory) this._undoStack.shift();
    if (this._redoStack.length > 0) this._redoStack = [];
    this._gcUnusedAssets();
    this._notifyHistoryChange();
  }

  pushUndo(label = '') {
    this._commitUndoSnapshot(this._captureSnapshot(label));
  }

  canUndo() { return this._undoStack.length > 0; }
  canRedo() { return this._redoStack.length > 0; }

  _applySnapshot(snap) {
    if (this.modalOp) {
      this.modalOp = null;
      this.cb.onModalOpChange?.(null);
    }
    if (this.gizmoDrag) {
      this.gizmoDrag = null;
      this._updateCursor();
    }
    this.layers = snap.layers.map((l) => ({
      id: l.id,
      assetId: l.assetId,
      name: l.name,
      path: l.path,
      visible: l.visible,
      pos: [...l.pos],
      rot: [...l.rot],
      scale: l.scale,
      collectionId: l.collectionId ?? null,
    }));
    this.collections = snap.collections.map((c) => ({
      id: c.id,
      name: c.name,
      expanded: !!c.expanded,
    }));
    this.selectedLayerId = snap.selectedLayerId;
    this.selectedCollectionId = snap.selectedCollectionId;
    const aliveIds = new Set(this.layers.map((l) => l.id));
    const snapSelIds = Array.isArray(snap.selectedLayerIds)
      ? snap.selectedLayerIds.filter((id) => aliveIds.has(id))
      : [];
    this.selectedLayerIds = new Set(snapSelIds);
    if (this.selectedLayerId && aliveIds.has(this.selectedLayerId) && !this.selectedLayerIds.has(this.selectedLayerId)) {
      this.selectedLayerIds.add(this.selectedLayerId);
    }
    if (!this.selectedLayerId && this.selectedLayerIds.size > 0) {
      const rem = [...this.selectedLayerIds];
      this.selectedLayerId = rem[rem.length - 1];
    }
    this.comparePair = snap.comparePair ? { ...snap.comparePair } : null;
    this.measurements = snap.measurements.map((m) => ({ a: [...m.a], b: [...m.b] }));
    this.pendingPt = snap.pendingPt ? [...snap.pendingPt] : null;
    this.dirty = true;
    if (this.moldActive && this.shadowUndercut && this.getSelectedLayer()) this.refreshMoldCheck();
    this.cb.onMeasureChange?.(this.measurements);
    this.cb.onSceneChange?.();
    this.cb.onTransformChange?.();
    this._notifyHistoryChange();
  }

  undo() {
    if (!this._undoStack.length) return false;
    const prev = this._undoStack.pop();
    const cur = this._captureSnapshot(prev.label || '');
    this._redoStack.push(cur);
    while (this._redoStack.length > this._maxHistory) this._redoStack.shift();
    this._applySnapshot(prev);
    return true;
  }

  redo() {
    if (!this._redoStack.length) return false;
    const next = this._redoStack.pop();
    const cur = this._captureSnapshot(next.label || '');
    this._undoStack.push(cur);
    while (this._undoStack.length > this._maxHistory) this._undoStack.shift();
    this._applySnapshot(next);
    return true;
  }

  undoMeasure() {
    return this.undo();
  }

  clearMeasurements() {
    if (!this.measurements.length && !this.pendingPt) return false;
    this.pushUndo('清除测距');
    this.measurements = [];
    this.pendingPt = null;
    this.dirty = true;
    this.cb.onMeasureChange?.(this.measurements);
    return true;
  }

  // ===== Scene, Layers & Collections =====

  _pruneEmptyCollections() {
    const used = new Set();
    for (const l of this.layers) if (l.collectionId) used.add(l.collectionId);
    this.collections = this.collections.filter((c) => used.has(c.id));
    if (this.selectedCollectionId && !this.collections.some((c) => c.id === this.selectedCollectionId)) {
      this.selectedCollectionId = null;
    }
  }

  clearScene({ recordUndo = true } = {}) {
    const hasContent = this.layers.length > 0 || this.collections.length > 0 || this.measurements.length > 0 || !!this.pendingPt;
    if (recordUndo && hasContent) this.pushUndo('全部删除');
    this.layers = [];
    this.collections = [];
    this.layerReveal.clear();
    this.selectedLayerId = null;
    this.selectedLayerIds.clear();
    this.selectedCollectionId = null;
    this.comparePair = null;
    this.measurements = [];
    this.pendingPt = null;
    if (this.modalOp) { this.modalOp = null; this.cb.onModalOpChange?.(null); }
    this.gizmoDrag = null;
    this._gcUnusedAssets();
    this.dirty = true;
    this.cb.onMeasureChange?.(this.measurements);
    this.cb.onSceneChange?.();
  }

  async addModel(path, blenderPath, { replace = false, fit = true, visible = true, label = null, recordUndo = true, animateReveal = true } = {}) {
    const { assetId, meta } = await this._loadAssetFromDisk(path, blenderPath);
    const hasContent = this.layers.length > 0 || this.collections.length > 0 || this.measurements.length > 0 || !!this.pendingPt;
    const prevSnap = (recordUndo && hasContent) ? this._captureSnapshot(replace ? '替换模型' : '追加模型') : null;
    if (replace) {
      this.layers = [];
      this.collections = [];
      this.layerReveal.clear();
      this.selectedLayerId = null;
      this.selectedLayerIds.clear();
      this.selectedCollectionId = null;
      this.comparePair = null;
      this.measurements = [];
      this.pendingPt = null;
      if (this.modalOp) { this.modalOp = null; this.cb.onModalOpChange?.(null); }
      this.gizmoDrag = null;
    }
    const id = `layer_${this._seq++}`;
    const layer = {
      id, assetId, name: label || meta.name, path, visible,
      pos: [0, 0, 0], rot: [0, 0, 0], scale: 1.0,
      collectionId: null,
    };
    this.layers.push(layer);
    this.selectedLayerId = id;
    this.selectedLayerIds = new Set([id]);
    this.selectedCollectionId = null;
    if (prevSnap) this._commitUndoSnapshot(prevSnap);
    if (replace) {
      if (!prevSnap) this._gcUnusedAssets();
      this.cb.onMeasureChange?.(this.measurements);
    }
    if (fit) this.fitView(false);
    if (animateReveal && visible) this._triggerLayerReveal(id, replace ? 'replace' : 'load');
    if (this.moldActive && this.shadowUndercut) this.refreshMoldCheck();
    this.dirty = true;
    this.cb.onSceneChange?.();
    return { layer, meta };
  }

  async openComparePair(origPath, decPath, blenderPath) {
    this.clearScene({ recordUndo: this.layers.length > 0 });
    const { layer: l1, meta: m1 } = await this.addModel(origPath, blenderPath, { replace: false, fit: true, visible: false, label: `[原模] ${origPath.split(/[\\/]/).pop()}`, recordUndo: false, animateReveal: false });
    const { layer: l2, meta: m2 } = await this.addModel(decPath, blenderPath, { replace: false, fit: false, visible: true, label: `[精简后] ${decPath.split(/[\\/]/).pop()}`, recordUndo: false, animateReveal: true });
    this.comparePair = { origLayerId: l1.id, decLayerId: l2.id, showing: 'dec' };
    this.selectedLayerId = l2.id;
    this.selectedLayerIds = new Set([l2.id]);
    this.selectedCollectionId = null;
    this.dirty = true;
    this.cb.onSceneChange?.();
    return { origMeta: m1, decMeta: m2 };
  }

  switchCompare(which) {
    if (!this.comparePair) return false;
    this.comparePair.showing = which;
    for (const l of this.layers) {
      if (l.id === this.comparePair.origLayerId) l.visible = which === 'orig';
      if (l.id === this.comparePair.decLayerId) l.visible = which === 'dec';
    }
    this.selectedLayerId = which === 'orig' ? this.comparePair.origLayerId : this.comparePair.decLayerId;
    this.selectedLayerIds = this.selectedLayerId ? new Set([this.selectedLayerId]) : new Set();
    this.selectedCollectionId = null;
    if (this.moldActive && this.shadowUndercut) this.refreshMoldCheck();
    this.dirty = true;
    this.cb.onSceneChange?.();
    return true;
  }

  getSelectedLayer() {
    const direct = this.layers.find((l) => l.id === this.selectedLayerId);
    if (direct) return direct;
    if (this.selectedCollectionId) {
      const inCol = this.layers.find((l) => l.collectionId === this.selectedCollectionId);
      if (inCol) return inCol;
    }
    if (this.selectedLayerIds.size > 0) {
      const inSel = this.layers.find((l) => this.selectedLayerIds.has(l.id));
      if (inSel) return inSel;
    }
    return this.layers.find((l) => l.visible) || this.layers[0] || null;
  }

  getSelectedLayerIds() {
    if (this.selectedLayerIds.size > 0) {
      const valid = this.layers.filter((l) => this.selectedLayerIds.has(l.id)).map((l) => l.id);
      if (valid.length > 0) return valid;
    }
    const sel = this.getSelectedLayer();
    return sel ? [sel.id] : [];
  }

  isLayerSelected(layerId) {
    if (!layerId) return false;
    if (this.selectedLayerIds.size > 0) {
      return this.selectedLayerIds.has(layerId) && this.layers.some((l) => l.id === layerId);
    }
    const sel = this.getSelectedLayer();
    return !!sel && sel.id === layerId;
  }

  getVisibleLayers() { return this.layers.filter((l) => l.visible && this.assets.has(l.assetId)); }

  createCollection(layerIds, name = null) {
    const idSet = new Set(Array.isArray(layerIds) ? layerIds : []);
    const targets = this.layers.filter((l) => idSet.has(l.id));
    if (targets.length < 2) return null;
    this.pushUndo('合并集合');
    let colName = typeof name === 'string' ? name.trim() : '';
    if (!colName) {
      let n = this.collections.length + 1;
      while (this.collections.some((c) => c.name === `集合 ${n}`)) n++;
      colName = `集合 ${n}`;
    }
    const col = { id: `col_${this._seq++}`, name: colName, expanded: true };
    this.collections.push(col);
    for (const l of targets) l.collectionId = col.id;
    this._pruneEmptyCollections();
    this.selectedCollectionId = col.id;
    this.selectedLayerId = targets[0].id;
    this.selectedLayerIds = new Set([targets[0].id]);
    this.dirty = true;
    this.cb.onSceneChange?.();
    return col;
  }

  dissolveCollection(colId) {
    const idx = this.collections.findIndex((c) => c.id === colId);
    if (idx < 0) return false;
    this.pushUndo('解散集合');
    for (const l of this.layers) {
      if (l.collectionId === colId) l.collectionId = null;
    }
    this.collections.splice(idx, 1);
    if (this.selectedCollectionId === colId) this.selectedCollectionId = null;
    this.dirty = true;
    this.cb.onSceneChange?.();
    return true;
  }

  toggleCollectionExpanded(colId) {
    const col = this.collections.find((c) => c.id === colId);
    if (!col) return false;
    col.expanded = !col.expanded;
    this.cb.onSceneChange?.();
    return col.expanded;
  }

  toggleCollectionVisible(colId) {
    const col = this.collections.find((c) => c.id === colId);
    if (!col) return false;
    const members = this.layers.filter((l) => l.collectionId === colId);
    if (!members.length) return false;
    this.pushUndo('切换集合可见性');
    const nextVis = !members.some((l) => l.visible);
    for (const l of members) l.visible = nextVis;
    this.dirty = true;
    this.cb.onSceneChange?.();
    return nextVis;
  }

  selectCollection(colId) {
    const col = this.collections.find((c) => c.id === colId);
    if (!col) return false;
    const first = this.layers.find((l) => l.collectionId === colId);
    this.selectedCollectionId = colId;
    if (first) {
      this.selectedLayerId = first.id;
      this.selectedLayerIds = new Set([first.id]);
    } else {
      this.selectedLayerIds.clear();
    }
    this.dirty = true;
    this.cb.onSceneChange?.();
    return true;
  }

  getActiveLayerGroup() {
    if (this.selectedCollectionId && this.collections.some((c) => c.id === this.selectedCollectionId)) {
      const members = this.layers.filter((l) => l.collectionId === this.selectedCollectionId && this.assets.has(l.assetId));
      if (members.length > 0) return members;
    }
    if (this.selectedLayerIds.size >= 2) {
      const multi = this.layers.filter((l) => this.selectedLayerIds.has(l.id) && this.assets.has(l.assetId));
      if (multi.length > 0) return multi;
    }
    const sel = this.getSelectedLayer();
    return (sel && this.assets.has(sel.assetId)) ? [sel] : [];
  }

  /** 0ms Zero-VRAM Duplicate (shares GPU VAO + Rust BVH!). */
  duplicateLayer(layerId = this.selectedLayerId, startGrab = false) {
    const src = this.layers.find((l) => l.id === layerId) || this.getSelectedLayer();
    if (!src) return null;
    this.pushUndo('复制图层');
    const meta = this.assets.get(src.assetId)?.meta;
    const offset = startGrab ? 0 : (meta ? (meta.bboxMax[0] - meta.bboxMin[0]) * src.scale * 0.25 : 10);
    const dup = {
      id: `layer_${this._seq++}`,
      assetId: src.assetId,
      name: `${src.name} 副本`,
      path: src.path,
      visible: true,
      pos: [src.pos[0] + offset, src.pos[1], src.pos[2]],
      rot: [...src.rot],
      scale: src.scale,
      collectionId: null,
    };
    this.layers.push(dup);
    this.selectedLayerId = dup.id;
    this.selectedLayerIds = new Set([dup.id]);
    this.selectedCollectionId = null;
    this._triggerLayerReveal(dup.id, 'duplicate');
    this.dirty = true;
    this.cb.onSceneChange?.();
    if (startGrab) this.beginModalTransform('grab');
    return dup;
  }

  removeLayer(layerId) {
    const idx = this.layers.findIndex((l) => l.id === layerId);
    if (idx < 0) return;
    this.pushUndo('删除图层');
    const [removed] = this.layers.splice(idx, 1);
    this._pruneEmptyCollections();
    this.selectedLayerIds.delete(layerId);
    const aliveIds = new Set(this.layers.map((l) => l.id));
    for (const id of [...this.selectedLayerIds]) {
      if (!aliveIds.has(id)) this.selectedLayerIds.delete(id);
    }
    if (this.selectedLayerId === layerId) {
      if (this.selectedLayerIds.size > 0) {
        const remaining = [...this.selectedLayerIds];
        this.selectedLayerId = remaining[remaining.length - 1];
        this.selectedCollectionId = null;
      } else {
        const sibling = removed.collectionId ? this.layers.find((l) => l.collectionId === removed.collectionId) : null;
        const next = sibling || this.layers[0] || null;
        this.selectedLayerId = next?.id || null;
        this.selectedLayerIds = next ? new Set([next.id]) : new Set();
        this.selectedCollectionId = (next?.collectionId && this.collections.some((c) => c.id === next.collectionId)) ? next.collectionId : null;
      }
    } else if (this.selectedLayerId && this.selectedLayerIds.size === 0 && aliveIds.has(this.selectedLayerId)) {
      this.selectedLayerIds.add(this.selectedLayerId);
    }
    if (this.comparePair && (this.comparePair.origLayerId === layerId || this.comparePair.decLayerId === layerId)) this.comparePair = null;
    this._gcUnusedAssets();
    this.dirty = true;
    this.cb.onSceneChange?.();
  }

  toggleLayerVisible(layerId) {
    const l = this.layers.find((x) => x.id === layerId);
    if (!l) return;
    this.pushUndo(l.visible ? '隐藏图层' : '显示图层');
    l.visible = !l.visible;
    this.dirty = true;
    this.cb.onSceneChange?.();
  }

  selectLayer(layerId, { additive = false } = {}) {
    const l = this.layers.find((x) => x.id === layerId);
    if (!l) return;
    if (!additive) {
      this.selectedLayerIds.clear();
      this.selectedLayerIds.add(layerId);
      this.selectedLayerId = layerId;
      this.selectedCollectionId = (l.collectionId && this.collections.some((c) => c.id === l.collectionId)) ? l.collectionId : null;
    } else {
      const aliveIds = new Set(this.layers.map((x) => x.id));
      for (const id of [...this.selectedLayerIds]) {
        if (!aliveIds.has(id)) this.selectedLayerIds.delete(id);
      }
      if (this.selectedCollectionId && this.collections.some((c) => c.id === this.selectedCollectionId)) {
        for (const m of this.layers) {
          if (m.collectionId === this.selectedCollectionId) this.selectedLayerIds.add(m.id);
        }
      } else if (this.selectedLayerIds.size === 0 && this.selectedLayerId && aliveIds.has(this.selectedLayerId)) {
        this.selectedLayerIds.add(this.selectedLayerId);
      }
      this.selectedCollectionId = null;
      if (this.selectedLayerIds.has(layerId) && this.selectedLayerIds.size > 1) {
        this.selectedLayerIds.delete(layerId);
        const remaining = [...this.selectedLayerIds];
        this.selectedLayerId = remaining[remaining.length - 1] || null;
      } else {
        this.selectedLayerIds.add(layerId);
        this.selectedLayerId = layerId;
      }
    }
    this.dirty = true;
    this.cb.onSceneChange?.();
  }

  getLayerWorldBbox(layer) {
    const meta = this.assets.get(layer.assetId)?.meta;
    if (!meta) return null;
    const { mat4 } = buildLayerMatrix(layer, meta);
    const [x0,y0,z0] = meta.bboxMin, [x1,y1,z1] = meta.bboxMax;
    const mn = [Infinity, Infinity, Infinity], mx = [-Infinity, -Infinity, -Infinity];
    for (const x of [x0, x1]) for (const y of [y0, y1]) for (const z of [z0, z1]) {
      const p = m4pt(mat4, [x, y, z]);
      for (let k = 0; k < 3; k++) { if (p[k] < mn[k]) mn[k] = p[k]; if (p[k] > mx[k]) mx[k] = p[k]; }
    }
    return { min: mn, max: mx };
  }

  _computeBboxForLayers(layers) {
    if (!layers || !layers.length) return null;
    const mn = [Infinity, Infinity, Infinity], mx = [-Infinity, -Infinity, -Infinity];
    for (const l of layers) {
      const b = this.getLayerWorldBbox(l);
      if (!b) continue;
      for (let k = 0; k < 3; k++) { if (b.min[k] < mn[k]) mn[k] = b.min[k]; if (b.max[k] > mx[k]) mx[k] = b.max[k]; }
    }
    return Number.isFinite(mn[0]) ? { min: mn, max: mx } : null;
  }

  getSceneWorldBbox() {
    return this._computeBboxForLayers(this.getVisibleLayers());
  }

  /** True when 2+ models are Shift-selected WITHOUT being merged into a Collection. */
  isActiveMultiIndependent() {
    if (this.selectedCollectionId && this.collections.some((c) => c.id === this.selectedCollectionId)) return false;
    return this.getSelectedLayerIds().length >= 2;
  }

  /**
   * Returns bounding boxes to draw in 3D viewport & HUD:
   * - Active merged Collection -> 1 combined bbox for the whole collection
   * - Unmerged Shift multi-select -> EACH selected visible model's OWN independent bbox (never combined!)
   * - Single layer -> 1 bbox for that layer
   */
  getActiveDisplayBboxes() {
    if (this.selectedCollectionId && this.collections.some((c) => c.id === this.selectedCollectionId)) {
      const members = this.layers.filter((l) => l.collectionId === this.selectedCollectionId && l.visible && this.assets.has(l.assetId));
      const b = this._computeBboxForLayers(members);
      return b ? [{ layer: null, bbox: b }] : [];
    }
    const selIds = this.getSelectedLayerIds();
    if (selIds.length >= 2) {
      const out = [];
      for (const id of selIds) {
        const l = this.layers.find((x) => x.id === id);
        if (!l || !l.visible || !this.assets.has(l.assetId)) continue;
        const b = this.getLayerWorldBbox(l);
        if (b) out.push({ layer: l, bbox: b });
      }
      return out;
    }
    const sel = this.getSelectedLayer();
    if (!sel || !sel.visible || !this.assets.has(sel.assetId)) return [];
    const b = this.getLayerWorldBbox(sel);
    return b ? [{ layer: sel, bbox: b }] : [];
  }

  /** Target group for N-panel numeric fields: primary layer in independent multi-select, full collection when in a Collection. */
  getNumericTargetGroup() {
    if (this.isActiveMultiIndependent()) {
      const sel = this.getSelectedLayer();
      return (sel && this.assets.has(sel.assetId)) ? [sel] : [];
    }
    return this.getActiveLayerGroup();
  }

  /** Combined world bbox of active group (used for Gizmo pivot & Collection size). */
  getActiveBbox() {
    const visGroup = this.getActiveLayerGroup().filter((l) => l.visible);
    return this._computeBboxForLayers(visGroup);
  }

  /** Bbox shown in N-panel dimension inputs: primary layer's own bbox in independent multi-select, else active bbox. */
  getPrimaryEditBbox() {
    if (this.isActiveMultiIndependent()) {
      const sel = this.getSelectedLayer();
      return sel ? this.getLayerWorldBbox(sel) : null;
    }
    return this.getActiveBbox();
  }

  // ===== Group Transform Helpers & Active Transform API =====

  _getLayerLocalCenter(layer) {
    const meta = this.assets.get(layer.assetId)?.meta;
    if (!meta) return [0, 0, 0];
    return [
      (meta.bboxMin[0] + meta.bboxMax[0]) * 0.5,
      (meta.bboxMin[1] + meta.bboxMax[1]) * 0.5,
      (meta.bboxMin[2] + meta.bboxMax[2]) * 0.5,
    ];
  }

  _getActiveGroupPivot(group) {
    const b = this.getActiveBbox() || this._computeBboxForLayers(group);
    if (!b) return [0, 0, 0];
    return [(b.min[0] + b.max[0]) * 0.5, (b.min[1] + b.max[1]) * 0.5, (b.min[2] + b.max[2]) * 0.5];
  }

  _captureGroupOrigs(group) {
    return group.map((l) => ({
      id: l.id,
      pos: [...l.pos],
      rot: [...l.rot],
      scale: l.scale,
      center: this._getLayerLocalCenter(l),
    }));
  }

  _applyGroupMoveFromOrigs(origs, deltaVec) {
    for (const item of origs) {
      const l = this.layers.find((x) => x.id === item.id);
      if (!l) continue;
      l.pos = v3add(item.pos, deltaVec);
    }
  }

  _applyGroupScaleFromOrigs(origs, pivot, rawFactor) {
    if (!origs.length || !(rawFactor > 0)) return;
    let minF = 0, maxF = Infinity;
    for (const item of origs) {
      const s0 = Math.max(1e-6, item.scale);
      minF = Math.max(minF, 0.0001 / s0);
      maxF = Math.min(maxF, 10000 / s0);
    }
    const factor = Math.max(minF, Math.min(maxF, rawFactor));
    for (const item of origs) {
      const l = this.layers.find((x) => x.id === item.id);
      if (!l) continue;
      if (origs.length > 1) {
        const p0 = v3add(item.center, item.pos);
        const pNew = v3add(pivot, v3mul(v3sub(p0, pivot), factor));
        l.pos = v3sub(pNew, item.center);
      }
      l.scale = Math.max(0.0001, Math.min(10000, item.scale * factor));
    }
  }

  _applyGroupRotationFromOrigs(origs, pivot, rotMat3) {
    for (const item of origs) {
      const l = this.layers.find((x) => x.id === item.id);
      if (!l) continue;
      const p0 = v3add(item.center, item.pos);
      const pNew = v3add(pivot, m3mulVec(rotMat3, v3sub(p0, pivot)));
      l.pos = v3sub(pNew, item.center);
      const rNew = m3mul(rotMat3, eulerZYXToMat3(item.rot));
      l.rot = mat3ToEulerZYXDeg(rNew);
    }
  }

  /** Set target X/Y/Z size in current display unit -> strictly uniform proportional scale on active layer/collection! */
  setProportionalDimension(axis, targetUnitVal) {
    const group = this.getNumericTargetGroup();
    if (!group.length || !(targetUnitVal > 0)) return;
    const b = this._computeBboxForLayers(group);
    if (!b) return;
    const curSpan = (b.max[axis] - b.min[axis]) * this.unitScale;
    if (curSpan <= 1e-6) return;
    const factor = targetUnitVal / curSpan;
    if (Math.abs(factor - 1) < 1e-7) return;
    this.pushUndo('修改尺寸');
    const pivot = [(b.min[0] + b.max[0]) * 0.5, (b.min[1] + b.max[1]) * 0.5, (b.min[2] + b.max[2]) * 0.5];
    this._applyGroupScaleFromOrigs(this._captureGroupOrigs(group), pivot, factor);
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  setActiveScale(val, recordUndo = true) {
    const v = Number(val);
    if (!(v > 0)) return;
    const clamped = Math.max(0.0001, Math.min(10000, v));
    const group = this.getNumericTargetGroup();
    if (!group.length) return;
    const ref = this.getSelectedLayer() || group[0];
    if (Math.abs(ref.scale - clamped) < 1e-7) return;
    if (recordUndo) this.pushUndo('设置缩放');
    if (group.length === 1) {
      ref.scale = clamped;
    } else {
      const factor = clamped / Math.max(1e-6, ref.scale);
      const pivot = this._getActiveGroupPivot(group);
      this._applyGroupScaleFromOrigs(this._captureGroupOrigs(group), pivot, factor);
    }
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  multiplyActiveScale(mul, recordUndo = true) {
    const m = Number(mul);
    if (!(m > 0) || Math.abs(m - 1) < 1e-9) return;
    const group = this.getNumericTargetGroup();
    if (!group.length) return;
    if (recordUndo) this.pushUndo('倍率缩放');
    const pivot = this._getActiveGroupPivot(group);
    this._applyGroupScaleFromOrigs(this._captureGroupOrigs(group), pivot, m);
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  setActivePosAxis(axis, val, recordUndo = true) {
    const ai = Number(axis);
    if (ai < 0 || ai > 2) return;
    const v = Number(val) || 0;
    const group = this.getNumericTargetGroup();
    if (!group.length) return;
    const ref = this.getSelectedLayer() || group[0];
    const delta = v - ref.pos[ai];
    if (Math.abs(delta) < 1e-7) return;
    if (recordUndo) this.pushUndo('修改位置');
    for (const l of group) l.pos[ai] = l === ref ? v : (l.pos[ai] + delta);
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  setActiveRotAxis(axis, val, recordUndo = true) {
    const ai = Number(axis);
    if (ai < 0 || ai > 2) return;
    const v = Number(val) || 0;
    const group = this.getNumericTargetGroup();
    if (!group.length) return;
    const ref = this.getSelectedLayer() || group[0];
    const delta = v - ref.rot[ai];
    if (Math.abs(delta) < 1e-6) return;
    if (recordUndo) this.pushUndo('修改旋转');
    if (group.length === 1) {
      ref.rot[ai] = v;
    } else {
      const pivot = this._getActiveGroupPivot(group);
      this._applyGroupRotationFromOrigs(this._captureGroupOrigs(group), pivot, axisAngleMat3(ai, delta));
    }
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  rotateActive90(axis, recordUndo = true) {
    const ai = Number(axis);
    if (ai < 0 || ai > 2) return;
    const group = this.getNumericTargetGroup();
    if (!group.length) return;
    if (recordUndo) this.pushUndo('旋转 90°');
    if (group.length === 1) {
      const l = group[0];
      l.rot[ai] = Math.round(((l.rot[ai] + 90) % 360) * 1000) / 1000;
    } else {
      const pivot = this._getActiveGroupPivot(group);
      this._applyGroupRotationFromOrigs(this._captureGroupOrigs(group), pivot, axisAngleMat3(ai, 90));
    }
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  setGroupPosition(pos, recordUndo = true) {
    if (!Array.isArray(pos) || pos.length < 3) return;
    const group = this.getActiveLayerGroup();
    if (!group.length) return;
    const ref = this.getSelectedLayer() || group[0];
    const target = [Number(pos[0]) || 0, Number(pos[1]) || 0, Number(pos[2]) || 0];
    const delta = v3sub(target, ref.pos);
    if (Math.abs(delta[0]) < 1e-7 && Math.abs(delta[1]) < 1e-7 && Math.abs(delta[2]) < 1e-7) return;
    if (recordUndo) this.pushUndo('设置位置');
    for (const l of group) l.pos = l === ref ? [...target] : v3add(l.pos, delta);
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  setGroupRotation(rot, recordUndo = true) {
    if (!Array.isArray(rot) || rot.length < 3) return;
    const group = this.getActiveLayerGroup();
    if (!group.length) return;
    const ref = this.getSelectedLayer() || group[0];
    const target = [Number(rot[0]) || 0, Number(rot[1]) || 0, Number(rot[2]) || 0];
    if (Math.abs(target[0] - ref.rot[0]) < 1e-6 && Math.abs(target[1] - ref.rot[1]) < 1e-6 && Math.abs(target[2] - ref.rot[2]) < 1e-6) return;
    if (recordUndo) this.pushUndo('设置旋转');
    if (group.length === 1) {
      ref.rot = [...target];
    } else {
      const pivot = this._getActiveGroupPivot(group);
      const rDelta = m3mul(eulerZYXToMat3(target), m3transpose(eulerZYXToMat3(ref.rot)));
      this._applyGroupRotationFromOrigs(this._captureGroupOrigs(group), pivot, rDelta);
    }
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  setGroupScale(scale, recordUndo = true) {
    this.setActiveScale(scale, recordUndo);
  }

  resetTransform(kind = 'all') {
    const group = this.getActiveLayerGroup();
    if (!group.length) return;
    const doPos = kind === 'all' || kind === 'pos';
    const doRot = kind === 'all' || kind === 'rot';
    const doScale = kind === 'all' || kind === 'scale';
    const changed = group.some((l) =>
      (doPos && (l.pos[0] !== 0 || l.pos[1] !== 0 || l.pos[2] !== 0)) ||
      (doRot && (l.rot[0] !== 0 || l.rot[1] !== 0 || l.rot[2] !== 0)) ||
      (doScale && l.scale !== 1.0)
    );
    if (!changed) return;
    this.pushUndo('变换归零');
    for (const l of group) {
      if (doPos) l.pos = [0, 0, 0];
      if (doRot) l.rot = [0, 0, 0];
      if (doScale) l.scale = 1.0;
    }
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  dropToGround() {
    const group = this.getActiveLayerGroup();
    if (!group.length) return;
    const b = this.getActiveBbox() || this._computeBboxForLayers(group);
    if (!b || Math.abs(b.min[2]) < 1e-7) return;
    this.pushUndo('模型贴地');
    const dz = -b.min[2];
    for (const l of group) l.pos[2] += dz;
    this.dirty = true;
    this.cb.onTransformChange?.();
  }

  beginModalTransform(kind) {
    const group = this.getActiveLayerGroup();
    if (!group.length) return;
    const origs = this._captureGroupOrigs(group);
    const pivot = this._getActiveGroupPivot(group);
    this.modalOp = {
      kind, axis: null, startX: null, startY: null,
      orig: { pos: [...origs[0].pos], rot: [...origs[0].rot], scale: origs[0].scale },
      origs, pivot,
      layerId: origs[0].id,
      startSnapshot: this._captureSnapshot(kind === 'grab' ? '移动' : kind === 'rotate' ? '旋转' : '缩放'),
      moved: false,
    };
    this.cb.onModalOpChange?.(this.modalOp);
  }

  setModalAxis(axis) {
    if (!this.modalOp) return;
    this.modalOp.axis = this.modalOp.axis === axis ? null : axis;
    this.cb.onModalOpChange?.(this.modalOp);
  }

  commitModalTransform() {
    if (!this.modalOp) return;
    const op = this.modalOp;
    this.modalOp = null;
    if (op.moved && op.startSnapshot) {
      this._commitUndoSnapshot(op.startSnapshot);
    }
    this.cb.onModalOpChange?.(null);
    this.cb.onTransformChange?.();
  }

  cancelModalTransform() {
    if (!this.modalOp) return;
    for (const item of (this.modalOp.origs || [])) {
      const l = this.layers.find((x) => x.id === item.id);
      if (l) { l.pos = [...item.pos]; l.rot = [...item.rot]; l.scale = item.scale; }
    }
    this.modalOp = null;
    this.dirty = true;
    this.cb.onModalOpChange?.(null);
    this.cb.onTransformChange?.();
  }

  getLayerTransformInputs(selectedOnly = false) {
    const list = selectedOnly ? this.getActiveLayerGroup().filter((l) => l.visible) : this.getVisibleLayers();
    return list.map((l) => ({
      asset_id: l.assetId,
      model_mat: Array.from(buildLayerMatrix(l, this.assets.get(l.assetId).meta).mat4),
    }));
  }

  async refreshMoldCheck() {
    const l = this.getSelectedLayer();
    if (!l) return null;
    const asset = this.assets.get(l.assetId);
    if (!asset) return null;
    // Transform world pullDir into layer's local space using inverse rotation (transpose of rot3!)
    const { rot3 } = buildLayerMatrix(l, asset.meta);
    const p = v3norm(this.pullDir);
    const localPull = [
      rot3[0]*p[0] + rot3[1]*p[1] + rot3[2]*p[2],
      rot3[3]*p[0] + rot3[4]*p[1] + rot3[5]*p[2],
      rot3[6]*p[0] + rot3[7]*p[1] + rot3[8]*p[2],
    ];
    const buf = await invoke('run_viewer_moldcheck', {
      assetId: l.assetId, pullDir: localPull, draftDeg: this.draftDeg, shadowUndercut: this.shadowUndercut,
    });
    const dv = new DataView(buf);
    const mLen = dv.getUint32(0, true);
    const stats = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 4, mLen)));
    const flags = new Uint8Array(buf, 4 + mLen);
    const w = 2048, h = Math.max(1, Math.ceil(flags.length / w));
    const padded = new Uint8Array(w * h);
    padded.set(flags);
    if (asset.moldTex) this.gl.deleteTexture(asset.moldTex);
    asset.moldTex = this._makeR8Tex(padded, w, h);
    asset.shadowReady = this.shadowUndercut;
    this.dirty = true;
    this.cb.onMoldStats?.(stats);
    return stats;
  }

  setActiveTool(tool) {
    const valid = ['select', 'move', 'rotate', 'scale', 'transform'];
    this.activeTool = valid.includes(tool) ? tool : 'select';
    this.gizmoHover = null;
    this.gizmoDrag = null;
    this._updateCursor();
    this.dirty = true;
    this.cb.onToolChange?.(this.activeTool);
  }

  toggleOrtho() {
    this.cam.ortho = !this.cam.ortho;
    this._autoOrthoSaved = null;
    this.dirty = true;
    return this.cam.ortho;
  }

  cancelDrag() {
    if (this.gizmoDrag?.moved && this.gizmoDrag.startSnapshot) {
      this._commitUndoSnapshot(this.gizmoDrag.startSnapshot);
    }
    this.drag = null;
    this.gizmoDrag = null;
    this._updateCursor();
  }

  _updateCursor() {
    const c = this.canvas;
    if (this.measureMode) c.style.cursor = 'crosshair';
    else if (this.gizmoDrag || this.modalOp) c.style.cursor = 'move';
    else if (this.gizmoHover) c.style.cursor = 'pointer';
    else c.style.cursor = 'default';
  }

  fitView(animate = true) {
    const b = this.getSceneWorldBbox();
    if (!b) return;
    const center = [(b.min[0]+b.max[0])*0.5, (b.min[1]+b.max[1])*0.5, (b.min[2]+b.max[2])*0.5];
    const diag = Math.max(1e-3, Math.hypot(b.max[0]-b.min[0], b.max[1]-b.min[1], b.max[2]-b.min[2]));
    // Default & Home view = 顶前左三维视图 (Top-Front-Left ISO)
    this._glideTo({ target: center, yaw: -Math.PI / 4, pitch: ISO_PITCH, dist: diag * 1.42 }, animate);
  }

  setStandardView(preset, autoOrtho = false) {
    const b = this.getSceneWorldBbox();
    const target = b ? [(b.min[0]+b.max[0])*0.5, (b.min[1]+b.max[1])*0.5, (b.min[2]+b.max[2])*0.5] : this.cam.target;
    const views = {
      top: { yaw: 0, pitch: 1.565 }, bottom: { yaw: 0, pitch: -1.565 },
      front: { yaw: 0, pitch: 0 }, back: { yaw: Math.PI, pitch: 0 },
      right: { yaw: Math.PI / 2, pitch: 0 }, left: { yaw: -Math.PI / 2, pitch: 0 },
      iso: ISO_VIEWS.iso_tfl,
      ...ISO_VIEWS,
    };
    if (preset === 'home') {
      if (this._autoOrthoSaved !== null) { this.cam.ortho = this._autoOrthoSaved; this._autoOrthoSaved = null; }
      return this.fitView(true);
    }
    const v = views[preset];
    if (v) {
      if (autoOrtho && ['top', 'bottom', 'front', 'back', 'right', 'left'].includes(preset)) {
        if (this._autoOrthoSaved === null) this._autoOrthoSaved = this.cam.ortho;
        this.cam.ortho = true;
      } else if (preset.startsWith('iso')) {
        if (this._autoOrthoSaved !== null) { this.cam.ortho = this._autoOrthoSaved; this._autoOrthoSaved = null; }
      }
      this._glideTo({ target, yaw: v.yaw, pitch: v.pitch, dist: this.cam.dist }, true);
    }
  }

  _snapNearestCardinal(flickVec = null) {
    const eye = this._eyePos();
    const curDir = v3norm(v3sub(eye, this.cam.target));
    let targetDir = curDir;
    if (flickVec) {
      // Blender Alt+MMB directional flick: bias current camera direction along screen drag axis!
      const fwd = v3norm(v3sub(this.cam.target, eye));
      let right = v3cross(fwd, [0, 0, 1]);
      if (v3len(right) < 1e-4) right = v3cross(fwd, [0, 1, 0]);
      right = v3norm(right);
      const up = v3norm(v3cross(right, fwd));
      // Dragging mouse right rotates camera left (shows left side -> eye moves along -right); dragging down moves eye up!
      targetDir = v3norm(v3add(v3add(curDir, v3mul(right, -flickVec[0] * 1.45)), v3mul(up, flickVec[1] * 1.45)));
    }
    let best = CARDINAL_VIEWS[0], bestDot = -2;
    for (const cv of CARDINAL_VIEWS) {
      const d = v3dot(targetDir, cv.dir);
      if (d > bestDot) { bestDot = d; best = cv; }
    }
    this.setStandardView(best.name, true);
  }

  setPullFromCamera() {
    const eye = this._eyePos();
    this.pullDir = v3norm(v3sub(eye, this.cam.target));
    this.dirty = true;
    if (this.moldActive) this.refreshMoldCheck();
    return this.pullDir;
  }

  _glideTo(dst, animate) {
    if (!animate) { Object.assign(this.cam, dst); this.glide = null; this.dirty = true; return; }
    this.glide = { t0: performance.now(), dur: 240, from: { target: [...this.cam.target], yaw: this.cam.yaw, pitch: this.cam.pitch, dist: this.cam.dist }, to: dst };
    this.dirty = true;
  }

  _eyePos(cam = this.cam) {
    const cp = Math.cos(cam.pitch);
    return [
      cam.target[0] + cam.dist * cp * Math.sin(cam.yaw),
      cam.target[1] - cam.dist * cp * Math.cos(cam.yaw),
      cam.target[2] + cam.dist * Math.sin(cam.pitch),
    ];
  }

  _buildCamMats(cam, w, h, fovDeg = 40, upVec = [0, 0, 1]) {
    const aspect = w / Math.max(1, h);
    const eye = this._eyePos(cam);
    const view = m4lookAt(eye, cam.target, upVec);
    const near = Math.max(0.01, cam.dist * 0.005);
    const far = Math.max(1000, cam.dist * 30);
    const proj = cam.ortho
      ? m4ortho(cam.halfH ?? (cam.dist * Math.tan(fovDeg * 0.5 * Math.PI / 180)), aspect, -far, far)
      : m4persp(fovDeg * Math.PI / 180, aspect, near, far);
    const vp = m4mul(proj, view);
    const viewNrm = new Float32Array([view[0],view[1],view[2], view[4],view[5],view[6], view[8],view[9],view[10]]);
    return { eye, view, proj, vp, viewNrm };
  }

  _screenRay(clientX, clientY) {
    const rect = this.canvas.getBoundingClientRect();
    const nx = ((clientX - rect.left) / rect.width) * 2 - 1;
    const ny = 1 - ((clientY - rect.top) / rect.height) * 2;
    const aspect = rect.width / Math.max(1, rect.height);
    const eye = this._eyePos();
    const fwd = v3norm(v3sub(this.cam.target, eye));
    let right = v3cross(fwd, [0, 0, 1]);
    if (v3len(right) < 1e-5) right = v3cross(fwd, [0, 1, 0]);
    right = v3norm(right);
    const up = v3cross(right, fwd);
    const tanH = Math.tan(20 * Math.PI / 180);
    if (this.cam.ortho) {
      const hh = this.cam.dist * tanH;
      return { orig: v3add(v3add(eye, v3mul(right, nx * hh * aspect)), v3mul(up, ny * hh)), dir: fwd };
    }
    return { orig: eye, dir: v3norm(v3add(v3add(fwd, v3mul(right, nx * tanH * aspect)), v3mul(up, ny * tanH))) };
  }

  _getGizmoPivotAndSize() {
    if (this.activeTool === 'select' || this.measureMode) return null;
    const group = this.getActiveLayerGroup();
    if (!group.length || !group.some((l) => l.visible)) return null;
    const b = this.getActiveBbox();
    if (!b) return null;
    const ctr = [(b.min[0]+b.max[0])*0.5, (b.min[1]+b.max[1])*0.5, (b.min[2]+b.max[2])*0.5];
    // Constant comfortable screen-space size (~18% of viewport height) just like Blender Gizmos!
    const dist = this.cam.ortho ? this.cam.dist : Math.max(1e-3, v3len(v3sub(this._eyePos(), ctr)));
    const size = dist * 0.145;
    return { layer: this.getSelectedLayer() || group[0], layers: group, ctr, size };
  }

  _hitTestGizmo(clientX, clientY) {
    const g = this._getGizmoPivotAndSize();
    if (!g) return null;
    const rect = this.canvas.getBoundingClientRect();
    const mx = clientX - rect.left, my = clientY - rect.top;
    const { vp } = this._buildCamMats(this.cam, rect.width, rect.height, 40);
    const p0 = projectPt(vp, g.ctr, rect.width, rect.height);
    if (!p0) return null;

    const axes = [[1,0,0,'x'], [0,1,0,'y'], [0,0,1,'z']];
    const mode = this.activeTool;
    let best = null, bestD = 12;

    const check = (id, d) => { if (d < bestD) { bestD = d; best = id; } };

    // 1. Center handle (uniform scale or free move)
    const dCtr = Math.hypot(mx - p0.x, my - p0.y);
    if (mode === 'scale' && dCtr < 15) return 'scale_uniform';
    if ((mode === 'move' || mode === 'transform') && dCtr < 13) return 'move_free';

    // 2. Move / Scale axis shafts
    const doMove = mode === 'move' || mode === 'transform';
    const doScale = mode === 'scale' || mode === 'transform';
    const doRot = mode === 'rotate' || mode === 'transform';

    if (doMove) {
      const len = mode === 'transform' ? g.size * 1.12 : g.size;
      const startFrac = mode === 'transform' ? 0.65 : 0.12;
      for (const [ax, ay, az, tag] of axes) {
        const pa = projectPt(vp, [g.ctr[0]+ax*len*startFrac, g.ctr[1]+ay*len*startFrac, g.ctr[2]+az*len*startFrac], rect.width, rect.height);
        const pb = projectPt(vp, [g.ctr[0]+ax*len, g.ctr[1]+ay*len, g.ctr[2]+az*len], rect.width, rect.height);
        if (pa && pb) check(`move_${tag}`, distPtToSeg2D(mx, my, pa.x, pa.y, pb.x, pb.y));
      }
    }

    if (doScale) {
      const len = mode === 'transform' ? g.size * 0.62 : g.size * 0.92;
      for (const [ax, ay, az, tag] of axes) {
        const pa = projectPt(vp, [g.ctr[0]+ax*len*0.16, g.ctr[1]+ay*len*0.16, g.ctr[2]+az*len*0.16], rect.width, rect.height);
        const pb = projectPt(vp, [g.ctr[0]+ax*len, g.ctr[1]+ay*len, g.ctr[2]+az*len], rect.width, rect.height);
        if (pa && pb) check(`scale_${tag}`, distPtToSeg2D(mx, my, pa.x, pa.y, pb.x, pb.y));
      }
    }

    if (doRot) {
      const rad = mode === 'transform' ? g.size * 0.84 : g.size * 0.92;
      const ringDefs = [
        { id: 'rot_x', u: [0,1,0], v: [0,0,1] },
        { id: 'rot_y', u: [1,0,0], v: [0,0,1] },
        { id: 'rot_z', u: [1,0,0], v: [0,1,0] },
      ];
      const segs = 40;
      for (const rd of ringDefs) {
        let prev = null;
        for (let i = 0; i <= segs; i++) {
          const a = (i / segs) * Math.PI * 2, ca = Math.cos(a), sa = Math.sin(a);
          const pt = [
            g.ctr[0] + (rd.u[0]*ca + rd.v[0]*sa) * rad,
            g.ctr[1] + (rd.u[1]*ca + rd.v[1]*sa) * rad,
            g.ctr[2] + (rd.u[2]*ca + rd.v[2]*sa) * rad,
          ];
          const sp = projectPt(vp, pt, rect.width, rect.height);
          if (prev && sp) check(rd.id, distPtToSeg2D(mx, my, prev.x, prev.y, sp.x, sp.y));
          prev = sp;
        }
      }
    }
    return best;
  }

  _bindInput() {
    const c = this.canvas;
    c.addEventListener('contextmenu', (e) => e.preventDefault());
    c.addEventListener('mousedown', async (e) => {
      if (this.modalOp) {
        if (e.button === 0) this.commitModalTransform();
        else if (e.button === 2) this.cancelModalTransform();
        e.preventDefault();
        return;
      }
      this.glide = null;

      // 1. Measure mode point picking
      if (this.measureMode && e.button === 0 && !e.altKey) {
        const inputs = this.getLayerTransformInputs(false);
        if (!inputs.length) return;
        const { orig, dir } = this._screenRay(e.clientX, e.clientY);
        const res = await invoke('pick_scene_point', { layers: inputs, origin: orig, dir });
        if (!res?.point) return;
        if (!this.pendingPt) {
          this.pushUndo('测距选点');
          this.pendingPt = res.point;
          this.cb.onMeasureChange?.(this.measurements);
        } else {
          this.pushUndo('添加测距');
          this.measurements.push({ a: this.pendingPt, b: res.point });
          this.pendingPt = null;
          this.cb.onMeasureChange?.(this.measurements);
        }
        this.dirty = true;
        return;
      }
      if (this.measureMode && e.button === 2) {
        if (this.pendingPt) {
          this.pushUndo('取消测距点');
          this.pendingPt = null;
          this.dirty = true;
          this.cb.onMeasureChange?.(this.measurements);
        }
        return;
      }

      // 2. Left-click on 3D Gizmo handle -> start direct Blender Gizmo transform!
      if (e.button === 0 && !e.altKey && !e.shiftKey && this.activeTool !== 'select') {
        const hit = this._hitTestGizmo(e.clientX, e.clientY);
        const g = hit ? this._getGizmoPivotAndSize() : null;
        if (hit && g) {
          const rect = c.getBoundingClientRect();
          const { vp } = this._buildCamMats(this.cam, rect.width, rect.height, 40);
          const p0 = projectPt(vp, g.ctr, rect.width, rect.height);
          let axisDir2D = [1, 0], worldPerPx = this.cam.dist * 0.0018;
          const axIdx = hit.endsWith('_x') ? 0 : hit.endsWith('_y') ? 1 : hit.endsWith('_z') ? 2 : -1;
          if (axIdx >= 0 && p0) {
            const unit = [axIdx === 0 ? 1 : 0, axIdx === 1 ? 1 : 0, axIdx === 2 ? 1 : 0];
            const p1 = projectPt(vp, [g.ctr[0]+unit[0]*g.size, g.ctr[1]+unit[1]*g.size, g.ctr[2]+unit[2]*g.size], rect.width, rect.height);
            if (p1) {
              const vx = p1.x - p0.x, vy = p1.y - p0.y, pxLen = Math.hypot(vx, vy);
              if (pxLen > 4) { axisDir2D = [vx / pxLen, vy / pxLen]; worldPerPx = g.size / pxLen; }
            }
          }
          const startAng = p0 ? Math.atan2(e.clientY - rect.top - p0.y, e.clientX - rect.left - p0.x) : 0;
          const startRad = p0 ? Math.max(12, Math.hypot(e.clientX - rect.left - p0.x, e.clientY - rect.top - p0.y)) : 40;
          const origs = this._captureGroupOrigs(g.layers);
          const undoLabel = hit.startsWith('move') ? '移动' : hit.startsWith('rot') ? '旋转' : '缩放';
          this.gizmoDrag = {
            handle: hit, layerId: g.layer.id, axIdx,
            startX: e.clientX, startY: e.clientY,
            pivot: [...g.ctr],
            pivotScreen: p0 ? [p0.x, p0.y] : [rect.width * 0.5, rect.height * 0.5],
            axisDir2D, worldPerPx, startAng, startRad,
            orig: { pos: [...g.layer.pos], rot: [...g.layer.rot], scale: g.layer.scale },
            origs,
            startSnapshot: this._captureSnapshot(undoLabel),
            moved: false,
          };
          this.gizmoHover = hit;
          this._updateCursor();
          this.dirty = true;
          e.preventDefault();
          return;
        }
      }

      // 3. Blender Navigation:
      //    - Shift+MMB or RMB = Pan
      //    - Ctrl+MMB = Smooth Zoom
      //    - Alt+MMB (or Alt+LMB) = Blender Alt-Snap view!
      //    - MMB = Orbit (auto-restores perspective if snapped)
      //    - LMB = Click to pick layer, or drag empty canvas to orbit (friendly fallback)
      const isPan = (e.button === 1 && e.shiftKey) || (e.button === 2 && !this.measureMode);
      const isZoom = e.button === 1 && e.ctrlKey && !e.shiftKey;
      const isAltSnap = (e.button === 1 || e.button === 0) && e.altKey;
      const isOrbit = (e.button === 1 && !e.shiftKey && !e.ctrlKey && !e.altKey) || (e.button === 0 && !e.altKey);

      if (isZoom) {
        this.drag = { mode: 'zoom', x: e.clientX, y: e.clientY, startX: e.clientX, startY: e.clientY, moved: false };
        e.preventDefault();
      } else if (isAltSnap) {
        this.drag = { mode: 'altsnap', x: e.clientX, y: e.clientY, startX: e.clientX, startY: e.clientY, moved: false, snapped: false };
        e.preventDefault();
      } else if (isPan) {
        this.drag = { mode: 'pan', x: e.clientX, y: e.clientY, startX: e.clientX, startY: e.clientY, moved: false };
        e.preventDefault();
      } else if (isOrbit) {
        this.drag = { mode: 'orbit', x: e.clientX, y: e.clientY, startX: e.clientX, startY: e.clientY, moved: false, isLmb: e.button === 0, shiftKey: !!e.shiftKey };
        e.preventDefault();
      }
    });

    window.addEventListener('mousemove', (e) => {
      if (this.modalOp) {
        if (this.modalOp.startX === null) { this.modalOp.startX = e.clientX; this.modalOp.startY = e.clientY; return; }
        const dx = e.clientX - this.modalOp.startX, dy = e.clientY - this.modalOp.startY;
        const { kind, axis, origs, pivot } = this.modalOp;
        if (!origs || !origs.length) return;
        if (dx !== 0 || dy !== 0) this.modalOp.moved = true;
        if (kind === 'scale') {
          const factor = Math.max(0.01, 1 + (dx - dy) * 0.005);
          this._applyGroupScaleFromOrigs(origs, pivot, factor);
        } else if (kind === 'rotate') {
          let deg = dx * 0.45;
          if (e.ctrlKey) deg = Math.round(deg / 5) * 5;
          const ai = axis === 'x' ? 0 : axis === 'y' ? 1 : 2;
          if (origs.length === 1) {
            const l = this.layers.find((x) => x.id === origs[0].id);
            if (l) {
              l.rot = [...origs[0].rot];
              l.rot[ai] = Math.round((origs[0].rot[ai] + deg) * 10) / 10;
            }
          } else {
            this._applyGroupRotationFromOrigs(origs, pivot, axisAngleMat3(ai, deg));
          }
        } else if (kind === 'grab') {
          const f = this.cam.dist * 0.0018;
          let deltaVec;
          if (axis) {
            const ai = axis === 'x' ? 0 : axis === 'y' ? 1 : 2;
            let delta = (ai === 2 ? -dy : dx) * f;
            if (e.ctrlKey) delta = Math.round(delta);
            deltaVec = [ai === 0 ? delta : 0, ai === 1 ? delta : 0, ai === 2 ? delta : 0];
          } else {
            const eye = this._eyePos(), fwd = v3norm(v3sub(this.cam.target, eye));
            let right = v3cross(fwd, [0, 0, 1]); if (v3len(right) < 1e-5) right = v3cross(fwd, [0, 1, 0]);
            right = v3norm(right); const up = v3cross(right, fwd);
            deltaVec = v3add(v3mul(right, dx * f), v3mul(up, -dy * f));
          }
          this._applyGroupMoveFromOrigs(origs, deltaVec);
        }
        this.dirty = true;
        this.cb.onTransformChange?.();
        return;
      }

      if (this.gizmoDrag) {
        const gd = this.gizmoDrag;
        const origs = gd.origs;
        if (!origs || !origs.length) return;
        const dx = e.clientX - gd.startX, dy = e.clientY - gd.startY;
        if (Math.hypot(dx, dy) > 1) gd.moved = true;
        if (gd.handle === 'move_free') {
          const eye = this._eyePos(), fwd = v3norm(v3sub(this.cam.target, eye));
          let right = v3cross(fwd, [0, 0, 1]); if (v3len(right) < 1e-5) right = v3cross(fwd, [0, 1, 0]);
          right = v3norm(right); const up = v3cross(right, fwd);
          const f = this.cam.dist * 0.0016;
          this._applyGroupMoveFromOrigs(origs, v3add(v3mul(right, dx * f), v3mul(up, -dy * f)));
        } else if (gd.handle.startsWith('move_')) {
          const projPx = dx * gd.axisDir2D[0] + dy * gd.axisDir2D[1];
          let delta = projPx * gd.worldPerPx;
          if (e.ctrlKey) delta = Math.round(delta);
          const deltaVec = [gd.axIdx === 0 ? delta : 0, gd.axIdx === 1 ? delta : 0, gd.axIdx === 2 ? delta : 0];
          this._applyGroupMoveFromOrigs(origs, deltaVec);
        } else if (gd.handle.startsWith('rot_')) {
          const rect = c.getBoundingClientRect();
          const ang = Math.atan2(e.clientY - rect.top - gd.pivotScreen[1], e.clientX - rect.left - gd.pivotScreen[0]);
          let diff = ang - gd.startAng;
          while (diff > Math.PI) diff -= Math.PI * 2;
          while (diff < -Math.PI) diff += Math.PI * 2;
          // Determine sign from camera view dot axis so rotation visually follows mouse direction!
          const eye = this._eyePos(), viewDir = v3norm(v3sub(eye, this.cam.target));
          const axVec = [gd.axIdx === 0 ? 1 : 0, gd.axIdx === 1 ? 1 : 0, gd.axIdx === 2 ? 1 : 0];
          const sign = v3dot(viewDir, axVec) >= 0 ? -1 : 1;
          let deg = diff * (180 / Math.PI) * sign;
          if (e.ctrlKey) deg = Math.round(deg / 5) * 5;
          if (origs.length === 1) {
            const l = this.layers.find((x) => x.id === origs[0].id);
            if (l) {
              l.rot = [...origs[0].rot];
              l.rot[gd.axIdx] = Math.round((origs[0].rot[gd.axIdx] + deg) * 10) / 10;
            }
          } else {
            this._applyGroupRotationFromOrigs(origs, gd.pivot, axisAngleMat3(gd.axIdx, deg));
          }
        } else if (gd.handle.startsWith('scale_')) {
          // Always strictly uniform proportional scaling (3 axes linked!)
          const rect = c.getBoundingClientRect();
          let factor;
          if (gd.handle === 'scale_uniform') {
            const curRad = Math.hypot(e.clientX - rect.left - gd.pivotScreen[0], e.clientY - rect.top - gd.pivotScreen[1]);
            factor = Math.max(0.02, curRad / gd.startRad);
          } else {
            const projPx = dx * gd.axisDir2D[0] + dy * gd.axisDir2D[1];
            factor = Math.max(0.02, 1 + projPx / 120);
          }
          if (e.ctrlKey) factor = Math.max(0.1, Math.round(factor * 10) / 10);
          this._applyGroupScaleFromOrigs(origs, gd.pivot, factor);
        }
        this.dirty = true;
        this.cb.onTransformChange?.();
        return;
      }

      if (!this.drag) {
        // Hover highlight for 3D Gizmo when idle
        if (this.activeTool !== 'select' && !this.measureMode && e.target === c) {
          const hit = this._hitTestGizmo(e.clientX, e.clientY);
          if (hit !== this.gizmoHover) { this.gizmoHover = hit; this._updateCursor(); this.dirty = true; }
        } else if (this.gizmoHover) {
          this.gizmoHover = null; this._updateCursor(); this.dirty = true;
        }
        return;
      }

      const dx = e.clientX - this.drag.x, dy = e.clientY - this.drag.y;
      const totD = Math.hypot(e.clientX - this.drag.startX, e.clientY - this.drag.startY);
      if (totD > 4) this.drag.moved = true;
      this.drag.x = e.clientX; this.drag.y = e.clientY;

      if (this.drag.mode === 'zoom') {
        this.cam.dist = Math.max(0.1, Math.min(1e6, this.cam.dist * Math.exp(dy * 0.008)));
      } else if (this.drag.mode === 'altsnap') {
        if (!this.drag.snapped && totD >= 26) {
          this.drag.snapped = true;
          const fx = (e.clientX - this.drag.startX) / totD;
          const fy = (e.clientY - this.drag.startY) / totD;
          this._snapNearestCardinal([fx, fy]);
        }
      } else if (this.drag.mode === 'orbit') {
        if (e.altKey) {
          // Pressing Alt mid-orbit switches to Blender Alt-snap!
          this.cam.yaw -= dx * 0.0075;
          this.cam.pitch = Math.max(-1.565, Math.min(1.565, this.cam.pitch + dy * 0.0075));
          this.drag.snapOnUp = true;
        } else {
          if (this._autoOrthoSaved !== null && this.drag.moved) {
            this.cam.ortho = this._autoOrthoSaved;
            this._autoOrthoSaved = null;
          }
          this.cam.yaw -= dx * 0.0075;
          this.cam.pitch = Math.max(-1.565, Math.min(1.565, this.cam.pitch + dy * 0.0075));
        }
      } else if (this.drag.mode === 'pan') {
        const eye = this._eyePos(), fwd = v3norm(v3sub(this.cam.target, eye));
        let right = v3cross(fwd, [0, 0, 1]); if (v3len(right) < 1e-5) right = v3cross(fwd, [0, 1, 0]);
        right = v3norm(right); const up = v3cross(right, fwd);
        const factor = this.cam.dist * 0.0014;
        this.cam.target = v3add(v3add(this.cam.target, v3mul(right, -dx * factor)), v3mul(up, dy * factor));
      }
      this.dirty = true;
    });

    window.addEventListener('mouseup', async (e) => {
      if (this.gizmoDrag) {
        const gd = this.gizmoDrag;
        this.gizmoDrag = null;
        if (gd.moved && gd.startSnapshot) {
          this._commitUndoSnapshot(gd.startSnapshot);
        }
        this._updateCursor();
        this.dirty = true;
        this.cb.onTransformChange?.();
        return;
      }
      const d = this.drag;
      this.drag = null;
      if (!d) return;
      if (d.mode === 'altsnap' && !d.snapped) {
        this._snapNearestCardinal(null);
      } else if (d.snapOnUp) {
        this._snapNearestCardinal(null);
      } else if (d.isLmb && !d.moved && !this.measureMode && this.layers.length > 0 && e.target === c) {
        // Blender left-click in viewport -> ray-pick & select clicked layer (Shift+Click = additive multi-select)!
        const additive = !!(e.shiftKey || d.shiftKey);
        const vis = this.getVisibleLayers();
        if (vis.length > 0) {
          const inputs = this.getLayerTransformInputs(false);
          const { orig, dir } = this._screenRay(e.clientX, e.clientY);
          const res = await invoke('pick_scene_point', { layers: inputs, origin: orig, dir }).catch(() => null);
          if (res && typeof res.layerIndex === 'number' && vis[res.layerIndex]) {
            this.selectLayer(vis[res.layerIndex].id, { additive });
          }
        }
      }
    });

    window.addEventListener('blur', () => this.cancelDrag());
    document.addEventListener('visibilitychange', () => { if (document.hidden) this.cancelDrag(); });

    c.addEventListener('wheel', (e) => {
      e.preventDefault(); this.glide = null;
      this.cam.dist = Math.max(0.1, Math.min(1e6, this.cam.dist * Math.exp(e.deltaY * 0.0011)));
      this.dirty = true;
    }, { passive: false });
  }

  resize() {
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const rect = this.canvas.getBoundingClientRect();
    const w = Math.max(1, Math.round(rect.width * dpr)), h = Math.max(1, Math.round(rect.height * dpr));
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w; this.canvas.height = h;
      this.gl.viewport(0, 0, w, h);
      this.dirty = true;
      return true;
    }
    return false;
  }

  _drawSceneCore(vp, viewNrm, includeOverlays) {
    const gl = this.gl;
    const bg = BG_MAP[this.bgMode] || BG_MAP.white;
    const vis = this.getVisibleLayers();

    // Evaluate active point-cloud reveal progress per layer (skipped during offscreen export!)
    const now = performance.now();
    const activeReveals = [];
    let nightBlend = 0.0;
    if (includeOverlays && this.pointCloudEnabled && this.layerReveal.size > 0) {
      for (const [lid, rv] of [...this.layerReveal.entries()]) {
        const t = (now - rv.t0) / Math.max(100, rv.dur);
        if (t >= 1.0) {
          this.layerReveal.delete(lid);
        } else {
          const l = vis.find((x) => x.id === lid);
          if (l) {
            activeReveals.push({ layer: l, t: Math.max(0, t), kind: rv.kind });
            if (this.pointCloudStyle === 'night' && rv.kind !== 'duplicate') {
              const u = Math.max(0, Math.min(1, (t - 0.74) / 0.26));
              const smoothFade = u * u * (3 - 2 * u);
              nightBlend = Math.max(nightBlend, 1.0 - smoothFade);
            }
          }
        }
      }
    }

    const rBg = bg.rgba[0] * (1 - nightBlend) + 0.012 * nightBlend;
    const gBg = bg.rgba[1] * (1 - nightBlend) + 0.022 * nightBlend;
    const bBg = bg.rgba[2] * (1 - nightBlend) + 0.058 * nightBlend;
    const aBg = bg.rgba[3] * (1 - nightBlend) + 1.0 * nightBlend;
    const darkForFx = bg.dark || nightBlend > 0.35;

    gl.clearColor(rBg, gBg, bBg, aBg);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.enable(gl.DEPTH_TEST);
    gl.depthMask(true);
    gl.disable(gl.BLEND);

    if (!vis.length) return;

    const revealByLayer = new Map(activeReveals.map((r) => [r.layer.id, r]));
    const modeInt = this.moldActive
      ? (this.moldWire ? 4 : 3)
      : (this.displayMode === 'matcap_wire' ? 1 : this.displayMode === 'wire' ? 2 : 0);

    gl.useProgram(this.meshProg);
    gl.uniformMatrix3fv(this.uM.uViewNrm, false, viewNrm);
    gl.uniform1i(this.uM.uMode, modeInt);
    gl.uniform3fv(this.uM.uPullDir, v3norm(this.pullDir));
    gl.uniform1f(this.uM.uSinDraft, Math.sin(this.draftDeg * Math.PI / 180));
    gl.uniform1f(this.uM.uDarkBg, darkForFx ? 1.0 : 0.0);
    gl.uniform1f(this.uM.uRevealDark, darkForFx ? 1.0 : 0.0);
    gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, this.matcapTex); gl.uniform1i(this.uM.uMatCap, 0);

    for (const l of vis) {
      const asset = this.assets.get(l.assetId);
      const { mat4, rot3 } = buildLayerMatrix(l, asset.meta);
      const mvp = m4mul(vp, mat4);
      const rv = revealByLayer.get(l.id);
      gl.uniformMatrix4fv(this.uM.uMVP, false, mvp);
      gl.uniformMatrix3fv(this.uM.uWorldNrm, false, rot3);
      gl.uniform2f(this.uM.uRevealZ, asset.meta.bboxMin[2], Math.max(1e-4, asset.meta.bboxMax[2] - asset.meta.bboxMin[2]));
      gl.uniform1f(this.uM.uRevealT, rv ? rv.t : -1.0);
      const hasSh = (this.moldActive && this.shadowUndercut && asset.shadowReady && asset.moldTex) ? 1 : 0;
      gl.uniform1i(this.uM.uHasShadow, hasSh);
      gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, hasSh ? asset.moldTex : this.dummyMoldTex); gl.uniform1i(this.uM.uMoldTex, 1);
      gl.bindVertexArray(asset.vao);
      gl.drawArrays(gl.TRIANGLES, 0, asset.vertexCount);
    }
    gl.bindVertexArray(null);

    // Draw swirling luminous point-cloud assembly reveal for animating layers
    if (activeReveals.length > 0) {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      gl.useProgram(this.ptProg);
      gl.enable(gl.BLEND);
      gl.depthMask(false);
      if (darkForFx) gl.blendFunc(gl.SRC_ALPHA, gl.ONE);
      else gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
      gl.uniform1f(this.uP.uDarkMode, darkForFx ? 1.0 : 0.0);

      for (const rv of activeReveals) {
        const asset = this.assets.get(rv.layer.assetId);
        if (!asset?.ptVao) continue;
        const { mat4 } = buildLayerMatrix(rv.layer, asset.meta);
        const mvp = m4mul(vp, mat4);
        gl.uniformMatrix4fv(this.uP.uMVP, false, mvp);
        gl.uniform1f(this.uP.uRadius, asset.radius);
        gl.bindVertexArray(asset.ptVao);

        // Orbital motion-trail echoes (3 fast lagged passes while particles swirl rapidly)
        if (rv.t < 0.80) {
          const trails = [
            { dt: -0.042, fade: 0.24, sc: 0.68 },
            { dt: -0.026, fade: 0.36, sc: 0.78 },
            { dt: -0.012, fade: 0.52, sc: 0.88 },
          ];
          const trailCnt = Math.min(asset.ptCount, 14000);
          for (const tr of trails) {
            const tt = Math.max(0.0, rv.t + tr.dt);
            gl.uniform1f(this.uP.uT, tt);
            gl.uniform1f(this.uP.uPointScale, dpr * tr.sc);
            gl.uniform1f(this.uP.uTrailFade, tr.fade);
            gl.drawArrays(gl.POINTS, 0, trailCnt);
          }
        }
        // Main crisp particle cloud
        gl.uniform1f(this.uP.uT, rv.t);
        gl.uniform1f(this.uP.uPointScale, dpr);
        gl.uniform1f(this.uP.uTrailFade, 1.0);
        gl.drawArrays(gl.POINTS, 0, asset.ptCount);
      }
      gl.bindVertexArray(null);
      gl.depthMask(true);
      gl.disable(gl.BLEND);
    }

    if (!includeOverlays) return;
    const bboxes = this.getActiveDisplayBboxes();
    const activeBbox = this.getActiveBbox();
    const lines = this._buildOverlayLines(bboxes, activeBbox);
    if (lines.length > 0) {
      gl.useProgram(this.lineProg);
      gl.uniformMatrix4fv(this.uL.uMVP, false, vp);
      gl.bindVertexArray(this.lineVao);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.lineVbo);
      gl.bufferData(gl.ARRAY_BUFFER, lines, gl.DYNAMIC_DRAW);
      gl.drawArrays(gl.LINES, 0, lines.length / 6);
      gl.bindVertexArray(null);
    }

    this._drawGizmo(vp);
  }

  _drawGizmo(vp) {
    const g = this._getGizmoPivotAndSize();
    if (!g) return;
    const gl = this.gl;
    const { ctr, size } = g;
    const mode = this.activeTool;
    const activeId = this.gizmoDrag?.handle || this.gizmoHover;
    const lVerts = [], tVerts = [];
    const pushL = (a, b, col) => lVerts.push(a[0],a[1],a[2],col[0],col[1],col[2], b[0],b[1],b[2],col[0],col[1],col[2]);
    const pushT = (a, b, c, col) => tVerts.push(a[0],a[1],a[2],col[0],col[1],col[2], b[0],b[1],b[2],col[0],col[1],col[2], c[0],c[1],c[2],col[0],col[1],col[2]);

    const axDefs = [
      { tag: 'x', d: [1,0,0], u: [0,1,0], v: [0,0,1], col: [0.94, 0.27, 0.27] },
      { tag: 'y', d: [0,1,0], u: [0,0,1], v: [1,0,0], col: [0.16, 0.78, 0.36] },
      { tag: 'z', d: [0,0,1], u: [1,0,0], v: [0,1,0], col: [0.22, 0.52, 0.98] },
    ];
    const hi = (id, base) => activeId === id ? [1.0, 0.92, 0.25] : base;

    const pushCone = (basePt, dir, u, v, h, r, col) => {
      const tip = v3add(basePt, v3mul(dir, h));
      const segs = 12;
      for (let i = 0; i < segs; i++) {
        const a0 = (i / segs) * Math.PI * 2, a1 = ((i + 1) / segs) * Math.PI * 2;
        const p0 = v3add(basePt, v3add(v3mul(u, Math.cos(a0)*r), v3mul(v, Math.sin(a0)*r)));
        const p1 = v3add(basePt, v3add(v3mul(u, Math.cos(a1)*r), v3mul(v, Math.sin(a1)*r)));
        pushT(tip, p0, p1, col);
        pushT(basePt, p1, p0, col);
      }
    };
    const pushCube = (center, r, col) => {
      const [cx, cy, cz] = center;
      const p = [[cx-r,cy-r,cz-r],[cx+r,cy-r,cz-r],[cx+r,cy+r,cz-r],[cx-r,cy+r,cz-r],[cx-r,cy-r,cz+r],[cx+r,cy-r,cz+r],[cx+r,cy+r,cz+r],[cx-r,cy+r,cz+r]];
      const f = [[0,2,1],[0,3,2],[4,5,6],[4,6,7],[0,1,5],[0,5,4],[2,3,7],[2,7,6],[1,2,6],[1,6,5],[0,4,7],[0,7,3]];
      for (const [a,b,c] of f) pushT(p[a], p[b], p[c], col);
    };
    const pushRing = (u, v, r, col, segs = 48) => {
      for (let i = 0; i < segs; i++) {
        const a0 = (i / segs) * Math.PI * 2, a1 = ((i + 1) / segs) * Math.PI * 2;
        const p0 = v3add(ctr, v3add(v3mul(u, Math.cos(a0)*r), v3mul(v, Math.sin(a0)*r)));
        const p1 = v3add(ctr, v3add(v3mul(u, Math.cos(a1)*r), v3mul(v, Math.sin(a1)*r)));
        pushL(p0, p1, col);
      }
    };

    // Camera-facing basis for center circle
    const eye = this._eyePos(), fwd = v3norm(v3sub(this.cam.target, eye));
    let camR = v3cross(fwd, [0, 0, 1]); if (v3len(camR) < 1e-4) camR = v3cross(fwd, [0, 1, 0]);
    camR = v3norm(camR); const camU = v3norm(v3cross(camR, fwd));

    const doMove = mode === 'move' || mode === 'transform';
    const doScale = mode === 'scale' || mode === 'transform';
    const doRot = mode === 'rotate' || mode === 'transform';

    if (doMove) {
      const len = mode === 'transform' ? size * 1.12 : size;
      const s0 = mode === 'transform' ? 0.65 : 0.14;
      for (const ax of axDefs) {
        const col = hi(`move_${ax.tag}`, ax.col);
        const start = v3add(ctr, v3mul(ax.d, len * s0));
        const shaftEnd = v3add(ctr, v3mul(ax.d, len * 0.86));
        pushL(start, shaftEnd, col);
        pushCone(shaftEnd, ax.d, ax.u, ax.v, len * 0.22, size * 0.065, col);
      }
      pushRing(camR, camU, size * 0.14, hi('move_free', [0.95, 0.96, 1.0]), 28);
    }

    if (doScale) {
      const len = mode === 'transform' ? size * 0.62 : size * 0.92;
      for (const ax of axDefs) {
        const col = hi(`scale_${ax.tag}`, ax.col);
        const start = v3add(ctr, v3mul(ax.d, len * 0.18));
        const end = v3add(ctr, v3mul(ax.d, len));
        pushL(start, end, col);
        pushCube(end, size * 0.052, col);
      }
      if (mode === 'scale') {
        pushRing(camR, camU, size * 0.18, hi('scale_uniform', [0.96, 0.96, 1.0]), 32);
      }
    }

    if (doRot) {
      const rad = mode === 'transform' ? size * 0.84 : size * 0.92;
      for (const ax of axDefs) {
        pushRing(ax.u, ax.v, rad, hi(`rot_${ax.tag}`, ax.col), 48);
      }
    }

    gl.clear(gl.DEPTH_BUFFER_BIT);
    gl.useProgram(this.lineProg);
    gl.uniformMatrix4fv(this.uL.uMVP, false, vp);
    if (lVerts.length > 0) {
      gl.bindVertexArray(this.lineVao);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.lineVbo);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(lVerts), gl.DYNAMIC_DRAW);
      gl.drawArrays(gl.LINES, 0, lVerts.length / 6);
    }
    if (tVerts.length > 0) {
      gl.bindVertexArray(this.gizmoTriVao);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.gizmoTriVbo);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(tVerts), gl.DYNAMIC_DRAW);
      gl.drawArrays(gl.TRIANGLES, 0, tVerts.length / 6);
    }
    gl.bindVertexArray(null);
  }

  _buildOverlayLines(bboxes, activeBbox = null) {
    const verts = [];
    const pushSeg = (a, b, col) => verts.push(a[0],a[1],a[2],col[0],col[1],col[2], b[0],b[1],b[2],col[0],col[1],col[2]);
    if (this.showBbox && Array.isArray(bboxes) && bboxes.length > 0) {
      const gold = [0.92, 0.68, 0.04];
      const edges = [[0,1],[1,2],[2,3],[3,0],[4,5],[5,6],[6,7],[7,4],[0,4],[1,5],[2,6],[3,7]];
      for (const entry of bboxes) {
        const b = entry?.bbox;
        if (!b) continue;
        const [x0,y0,z0] = b.min, [x1,y1,z1] = b.max;
        const p = [[x0,y0,z0],[x1,y0,z0],[x1,y1,z0],[x0,y1,z0],[x0,y0,z1],[x1,y0,z1],[x1,y1,z1],[x0,y1,z1]];
        for (const [i,j] of edges) pushSeg(p[i], p[j], gold);
      }
    }
    const mb = activeBbox || bboxes?.[0]?.bbox;
    if (this.moldActive && mb) {
      const ctr = [(mb.min[0]+mb.max[0])*0.5, (mb.min[1]+mb.max[1])*0.5, (mb.min[2]+mb.max[2])*0.5];
      const diag = Math.hypot(mb.max[0]-mb.min[0], mb.max[1]-mb.min[1], mb.max[2]-mb.min[2]);
      const d = v3norm(this.pullDir), start = v3add(ctr, v3mul(d, diag*0.55)), tip = v3add(ctr, v3mul(d, diag*0.92));
      const cyan = [0.06, 0.68, 0.94];
      pushSeg(start, tip, cyan);
      let s1 = v3cross(d, [0,0,1]); if (v3len(s1) < 1e-4) s1 = v3cross(d, [0,1,0]);
      s1 = v3norm(s1); const s2 = v3cross(d, s1), base = v3sub(tip, v3mul(d, diag*0.09)), hr = diag*0.045;
      for (const o of [v3mul(s1,hr), v3mul(s1,-hr), v3mul(s2,hr), v3mul(s2,-hr)]) pushSeg(tip, v3add(base, o), cyan);
    }
    for (const m of this.measurements) pushSeg(m.a, m.b, [0.02, 0.76, 0.58]);
    return new Float32Array(verts);
  }

  _updateHud(vp) {
    const bboxes = this.getActiveDisplayBboxes();
    if (!bboxes.length && !this.pendingPt && !this.measurements.length) { this.hud.innerHTML = ''; return; }
    const rect = this.canvas.getBoundingClientRect(), cw = rect.width, ch = rect.height;
    let html = '';
    if (this.showBbox && bboxes.length > 0) {
      const u = ` ${this.unitLabel}`;
      for (const entry of bboxes) {
        const b = entry?.bbox;
        if (!b) continue;
        const [x0,y0,z0] = b.min, [x1,y1,z1] = b.max;
        for (const lb of [
          { pt: [(x0+x1)*0.5, y1, z1], txt: `X: ${((x1-x0)*this.unitScale).toFixed(3)}${u}` },
          { pt: [x0, (y0+y1)*0.5, z1], txt: `Y: ${((y1-y0)*this.unitScale).toFixed(3)}${u}` },
          { pt: [x0, y0, (z0+z1)*0.5], txt: `Z: ${((z1-z0)*this.unitScale).toFixed(3)}${u}` },
        ]) {
          const sp = projectPt(vp, lb.pt, cw, ch);
          if (sp && sp.x > -40 && sp.x < cw + 40 && sp.y > -20 && sp.y < ch + 20)
            html += `<div class="magics-dim-tag" style="transform:translate(${sp.x.toFixed(1)}px,${sp.y.toFixed(1)}px) translate(-50%,-50%)">${lb.txt}</div>`;
        }
      }
    }
    if (this.pendingPt) {
      const sp = projectPt(vp, this.pendingPt, cw, ch);
      if (sp) html += `<div class="measure-dot" style="transform:translate(${sp.x.toFixed(1)}px,${sp.y.toFixed(1)}px) translate(-50%,-50%)"></div>`;
    }
    for (const m of this.measurements) {
      const sa = projectPt(vp, m.a, cw, ch), sb = projectPt(vp, m.b, cw, ch);
      const sm = projectPt(vp, [(m.a[0]+m.b[0])*0.5, (m.a[1]+m.b[1])*0.5, (m.a[2]+m.b[2])*0.5], cw, ch);
      if (sa) html += `<div class="measure-dot" style="transform:translate(${sa.x.toFixed(1)}px,${sa.y.toFixed(1)}px) translate(-50%,-50%)"></div>`;
      if (sb) html += `<div class="measure-dot" style="transform:translate(${sb.x.toFixed(1)}px,${sb.y.toFixed(1)}px) translate(-50%,-50%)"></div>`;
      if (sm) {
        const dist = (v3len(v3sub(m.b, m.a)) * this.unitScale).toFixed(3);
        const rx = (Math.abs(m.b[0]-m.a[0]) * this.unitScale).toFixed(2);
        const ry = (Math.abs(m.b[1]-m.a[1]) * this.unitScale).toFixed(2);
        const rz = (Math.abs(m.b[2]-m.a[2]) * this.unitScale).toFixed(2);
        html += `<div class="measure-tag" style="transform:translate(${sm.x.toFixed(1)}px,${sm.y.toFixed(1)}px) translate(-50%,-50%)"><b>${dist} ${this.unitLabel}</b><span>ΔX ${rx} · ΔY ${ry} · ΔZ ${rz}</span></div>`;
      }
    }
    this.hud.innerHTML = html;
  }

  render() {
    this.resize();
    const gl = this.gl;
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    const { vp, viewNrm } = this._buildCamMats(this.cam, this.canvas.width, this.canvas.height, 40);
    this._drawSceneCore(vp, viewNrm, true);
    this._updateHud(vp);
  }

  /** Render any offscreen view with 4x MSAA FBO and return raw RGBA Uint8Array (bottom-up). */
  _renderOffscreenMsaa(w, h, camSpec, fovDeg, upVec) {
    const gl = this.gl;
    const samples = Math.min(4, gl.getParameter(gl.MAX_SAMPLES) || 4);
    const msFbo = gl.createFramebuffer(), msColor = gl.createRenderbuffer(), msDepth = gl.createRenderbuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, msFbo);
    gl.bindRenderbuffer(gl.RENDERBUFFER, msColor);
    gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, gl.RGBA8, w, h);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, msColor);
    gl.bindRenderbuffer(gl.RENDERBUFFER, msDepth);
    gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, gl.DEPTH_COMPONENT24, w, h);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, msDepth);

    const resFbo = gl.createFramebuffer(), resColor = gl.createRenderbuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, resFbo);
    gl.bindRenderbuffer(gl.RENDERBUFFER, resColor);
    gl.renderbufferStorage(gl.RENDERBUFFER, gl.RGBA8, w, h);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, resColor);

    gl.bindFramebuffer(gl.FRAMEBUFFER, msFbo);
    gl.viewport(0, 0, w, h);
    const { vp, viewNrm } = this._buildCamMats(camSpec, w, h, fovDeg, upVec);
    this._drawSceneCore(vp, viewNrm, false);

    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, msFbo);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, resFbo);
    gl.blitFramebuffer(0, 0, w, h, 0, 0, w, h, gl.COLOR_BUFFER_BIT, gl.NEAREST);

    gl.bindFramebuffer(gl.FRAMEBUFFER, resFbo);
    const pixels = new Uint8Array(w * h * 4);
    gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, pixels);

    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.deleteFramebuffer(msFbo); gl.deleteRenderbuffer(msColor); gl.deleteRenderbuffer(msDepth);
    gl.deleteFramebuffer(resFbo); gl.deleteRenderbuffer(resColor);
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    this.dirty = true;
    return pixels;
  }

  async exportCurrentShot(savePath, scaleMul = 2) {
    const w = Math.min(3840, Math.max(1280, Math.round(this.canvas.clientWidth * scaleMul)));
    const h = Math.min(2160, Math.max(720, Math.round(this.canvas.clientHeight * scaleMul)));
    const pixels = this._renderOffscreenMsaa(w, h, this.cam, 40, [0, 0, 1]);
    return invoke('save_single_png', packBinaryMeta({ path: savePath, width: w, height: h }, pixels));
  }

  /**
   * Ultra-Fast 9177x5162 Ten-View Export (Ortho OR 50mm Full-Frame Perspective):
   * Row 1: 1(0°) 2(CW 45°) 3(90°) 4(135°) 9(Top)
   * Row 2: 5(180°) 6(225°) 7(270°) 8(315°) 10(Bottom)
   * Streams each 4x MSAA tile to Rust -> parallel 10 individual PNGs + stitched 9177x5162 PNG!
   */
  async exportTenViews(savePath, { perspective50mm = false, saveTiles = true, drawGrid = false, tilesDirOverride = null, numericTileNames = false, onStep = null } = {}) {
    const bbox = this.getSceneWorldBbox();
    if (!bbox) throw new Error('请先加载可见的 3D 模型');
    const sheetW = 9177, sheetH = 5162;
    const colW = [1835, 1835, 1835, 1835, 1837];
    const colX = [0, 1835, 3670, 5505, 7340];
    const rowH = 2581;

    const ctr = [(bbox.min[0]+bbox.max[0])*0.5, (bbox.min[1]+bbox.max[1])*0.5, (bbox.min[2]+bbox.max[2])*0.5];
    const radius = Math.max(1e-3, Math.hypot(bbox.max[0]-bbox.min[0], bbox.max[1]-bbox.min[1], bbox.max[2]-bbox.min[2]) * 0.5);
    const padR = radius * 1.06;

    // 50mm Blender Full-Frame (36mm sensor fit AUTO on longer edge -> 39.598° vertical FOV on portrait 1835x2581 tile)
    const vFovDeg = 2 * Math.atan(36 / (2 * 50)) * 180 / Math.PI;
    const aspect = colW[0] / rowH; // 0.711
    const hFovRad = 2 * Math.atan(Math.tan(vFovDeg * 0.5 * Math.PI / 180) * aspect);
    const dist50 = padR / Math.sin(Math.min(vFovDeg * Math.PI / 180, hFovRad) * 0.5);
    const orthoHalfH = padR / Math.min(1, aspect);

    const deg = (d) => d * Math.PI / 180;
    const tiles = [
      // Row 1: 1, 2, 3, 4, 9(Top)
      { col:0, row:0, num:'0001', name:'01_正面0度',       yaw: deg(0),    pitch: 0,           up:[0,0,1] },
      { col:1, row:0, num:'0002', name:'02_顺时针45度',    yaw: deg(-45),  pitch: 0,           up:[0,0,1] },
      { col:2, row:0, num:'0003', name:'03_顺时针90度',    yaw: deg(-90),  pitch: 0,           up:[0,0,1] },
      { col:3, row:0, num:'0004', name:'04_顺时针135度',   yaw: deg(-135), pitch: 0,           up:[0,0,1] },
      { col:4, row:0, num:'0009', name:'09_顶视图',        yaw: 0,         pitch: deg(89.95),  up:[0,1,0] },
      // Row 2: 5, 6, 7, 8, 10(Bottom)
      { col:0, row:1, num:'0005', name:'05_顺时针180度',   yaw: deg(-180), pitch: 0,           up:[0,0,1] },
      { col:1, row:1, num:'0006', name:'06_顺时针225度',   yaw: deg(-225), pitch: 0,           up:[0,0,1] },
      { col:2, row:1, num:'0007', name:'07_顺时针270度',   yaw: deg(-270), pitch: 0,           up:[0,0,1] },
      { col:3, row:1, num:'0008', name:'08_顺时针315度',   yaw: deg(-315), pitch: 0,           up:[0,0,1] },
      { col:4, row:1, num:'0010', name:'10_底视图',        yaw: 0,         pitch: deg(-89.95), up:[0,-1,0] },
    ];

    await invoke('begin_ten_view_export', { sheetW, sheetH, savePath, saveTiles, drawGrid, tilesDirOverride });
    for (let i = 0; i < tiles.length; i++) {
      const t = tiles[i];
      onStep?.(i + 1, tiles.length, t.name);
      const tw = colW[t.col], th = rowH;
      const camSpec = {
        target: ctr, yaw: t.yaw, pitch: t.pitch,
        dist: perspective50mm ? dist50 : padR * 4.0,
        ortho: !perspective50mm,
        halfH: orthoHalfH,
      };
      const pixels = this._renderOffscreenMsaa(tw, th, camSpec, perspective50mm ? vFovDeg : 40, t.up);
      const tileName = numericTileNames ? t.num : t.name;
      const packed = packBinaryMeta({ x: colX[t.col], y: t.row * rowH, w: tw, h: th, tileName }, pixels);
      await invoke('push_ten_view_tile', packed);
    }
    return invoke('finish_ten_view_export');
  }

  _loop() {
    requestAnimationFrame(() => this._loop());
    if (this.glide) {
      const t = Math.min(1, (performance.now() - this.glide.t0) / this.glide.dur);
      const e = 1 - Math.pow(1 - t, 3);
      const { from, to } = this.glide;
      this.cam.target = from.target.map((v, i) => v + (to.target[i] - v) * e);
      const dy = ((to.yaw - from.yaw + Math.PI * 3) % (Math.PI * 2)) - Math.PI;
      this.cam.yaw = from.yaw + dy * e;
      this.cam.pitch = from.pitch + (to.pitch - from.pitch) * e;
      this.cam.dist = from.dist + (to.dist - from.dist) * e;
      if (t >= 1) this.glide = null;
      this.dirty = true;
    }
    if (this.layerReveal.size > 0) this.dirty = true;
    if (this.dirty) {
      this.dirty = false;
      this.render();
    }
  }
}
