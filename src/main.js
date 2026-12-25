import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open, save } from '@tauri-apps/plugin-dialog';
import { Viewer3D } from './viewer.js';
import { setLang, t } from './i18n.js';

const MODEL_EXTS = ['stl', 'obj', 'glb', 'gltf', 'fbx', 'ply', 'usd', 'usdc', 'usda', 'usdz', 'abc', 'blend', '3mf'];
const VIEWER_EXTS = [...MODEL_EXTS, 'stp', 'step', 'igs', 'iges', 'brep'];
const APP_VERSION = '5.2.0';
const $ = (id) => document.getElementById(id);
const rows = new Map();

const DEFAULT_HOTKEYS = {
  toggle_ortho: 'KeyB', grab: 'KeyG', rotate: 'KeyR', scale: 'KeyS', duplicate: 'Shift+KeyD',
  reset_pos: 'Alt+KeyG', reset_rot: 'Alt+KeyR', reset_scale: 'Alt+KeyS',
  measure_undo: 'Ctrl+KeyZ', blink_compare: 'Space',
  view_front: 'Numpad1', view_back: 'Ctrl+Numpad1', view_right: 'Numpad3', view_left: 'Ctrl+Numpad3',
  view_top: 'Numpad7', view_bottom: 'Ctrl+Numpad7', view_home: 'Home', view_iso: 'KeyI', toggle_n_panel: 'KeyN',
};
const HK_KEYS = [
  'toggle_ortho', 'grab', 'rotate', 'scale', 'duplicate', 'reset_pos', 'reset_rot', 'reset_scale',
  'measure_undo', 'blink_compare', 'toggle_n_panel',
  'view_front', 'view_back', 'view_right', 'view_left', 'view_top', 'view_bottom', 'view_home', 'view_iso',
];

const st = {
  page: 'viewer', pinned: false, items: [], selectedId: null, running: false, batchIds: new Set(),
  renderItems: [], renderRunning: false, renderCancelViewer: false, renderSeq: 1,
  checkedLayerIds: new Set(),
  fbx: { sourcePath: '', outDir: '', stem: '', preview: null, exportRes: null, busy: false },
  lanSelf: null, lanPeers: [], selectedNodes: new Set(['local']),
  blender: { path: '', version: '', valid: false }, lastOut: '',
  pendingImport: null, editingTargetId: null, matcapsLoaded: false, matcaps: [], activeMatCap: null,
  recordingHk: null, draftHotkeys: { ...DEFAULT_HOTKEYS }, prevSettingsLang: null,
  updateInfo: null, checkingUpdate: false, installingUpdate: false,
  cfg: {
    blender_path: '', mode: 'size', target_value: 50, target_unit: 'MB', ratio: 0.5, structure: 'join',
    min_part_faces: 200, min_ratio: 0.005, same_dir: true, custom_output_dir: '', format: 'stl', suffix: '_lite',
    theme: 'light', auto_run: false, viewer_bg: 'white',
    language: 'zh-CN', point_cloud_fx: true, point_cloud_style: 'adaptive', point_cloud_speed: 'standard',
    lan_worker_enabled: false, lan_worker_pin: '',
    github_repo: '',
    hotkeys: { ...DEFAULT_HOTKEYS },
  },
};
let viewer = null;
let grayOffscreenViewer = null;

const fmtB = (b) => b == null || Number.isNaN(b) ? '-' : `${b < 0 ? '-' : ''}${Math.abs(b) >= 1024 ** 3 ? (Math.abs(b) / 1024 ** 3).toFixed(2) + ' GB' : Math.abs(b) >= 1024 ** 2 ? (Math.abs(b) / 1024 ** 2).toFixed(2) + ' MB' : Math.abs(b) >= 1024 ? (Math.abs(b) / 1024).toFixed(1) + ' KB' : Math.abs(b) + ' B'}`;
const fmtN = (n) => (n == null ? '-' : Number(n).toLocaleString('en-US'));
const selItem = () => st.items.find((x) => x.id === st.selectedId) || null;
const structVal = () => document.querySelector('input[name="structure"]:checked')?.value || 'join';
const hideCtx = () => $('row-context-menu').classList.add('hidden');
const hideViewerPops = () => ['v-pop-open', 'v-pop-view', 'v-pop-disp', 'v-pop-bg', 'v-pop-export', 'v-pop-save'].forEach((id) => $(id)?.classList.add('hidden'));
const itemPaths = (it) => (it.paths?.length ? it.paths : [it.path]);
const globalTargetLabel = () => $('sel-mode').value === 'ratio'
  ? t('dyn.defaultRatio', { v: (Number($('inp-ratio').value) || 0.5).toFixed(2).replace(/0+$/, '').replace(/\.$/, '') })
  : t('dyn.defaultSize', { v: Number($('inp-target-value').value) || 50, u: $('sel-target-unit').value || 'MB' });
const prettyKey = (c) => (c || '').replace(/Key([A-Z])/g, '$1').replace(/Digit(\d)/g, '$1').replace(/Numpad(\d)/g, 'Num$1');
const eventToCombo = (e) => ['Control', 'Shift', 'Alt', 'Meta'].includes(e.key) ? null : `${e.ctrlKey ? 'Ctrl+' : ''}${e.altKey ? 'Alt+' : ''}${e.shiftKey ? 'Shift+' : ''}${e.code}`;
const getHk = (a) => st.cfg.hotkeys?.[a] || DEFAULT_HOTKEYS[a] || '';
const syncHotkeyLabels = () => document.querySelectorAll('[data-hk]').forEach((el) => (el.textContent = prettyKey(getHk(el.dataset.hk))));
const canItemRustOnly = (it) => (it.isMerged || structVal() === 'join') && ['stl', 'same'].includes($('sel-format').value) && itemPaths(it).every((p) => p.toLowerCase().endsWith('.stl'));
const canRunWithoutBlender = (t) => t.length > 0 && t.every(canItemRustOnly);
const locate = (p) => p && invoke('open_in_explorer', { path: p }).catch((e) => log(String(e), 'err'));

function writeLog(bodyId, statusId, msg, kind = '') {
  const b = $(bodyId), d = document.createElement('div');
  d.className = `log-line ${kind}`.trim();
  d.textContent = `[${new Date().toTimeString().slice(0, 8)}] ${msg}`;
  b.appendChild(d); b.scrollTop = b.scrollHeight;
  $(statusId).textContent = msg;
}
const log = (m, k = '') => writeLog('log-body', 'log-live-status', m, k);
const rLog = (m, k = '') => writeLog('r-log-body', 'r-log-status', m, k);

function setTheme(theme) {
  const t = theme === 'dark' ? 'dark' : 'light';
  document.documentElement.setAttribute('data-theme', t);
  $('btn-theme').textContent = t === 'dark' ? '🌙' : '☀';
  st.cfg.theme = t;
}
function setViewerBg(bg) {
  const m = ['white', 'transparent', 'black', 'blue', 'slate'].includes(bg) ? bg : 'white';
  st.cfg.viewer_bg = m;
  const pv = $('page-viewer');
  pv.classList.remove('bg-white', 'bg-transparent', 'bg-black', 'bg-blue', 'bg-slate');
  pv.classList.add(`bg-${m}`);
  $('v-pop-bg').querySelectorAll('.bg-opt').forEach((b) => b.classList.toggle('active', b.dataset.bg === m));
  viewer?.setBgMode(m);
}
function switchPage(page) {
  st.page = page;
  document.querySelectorAll('.m3-seg-btn').forEach((b) => b.classList.toggle('active', b.dataset.page === page));
  ['viewer', 'decimate', 'render', 'fbx'].forEach((p) => $(`page-${p}`).classList.toggle('active', page === p));
  hideCtx(); hideViewerPops();
  if (page === 'viewer') { ensureViewer(); requestAnimationFrame(() => { if (viewer?.resize()) viewer.render(); }); loadMatCapsOnce(); }
  if (page === 'render') { loadMatCapsOnce(); refreshLanPeers(); scanLanPeersSilent(); }
  if (page === 'fbx') syncFbxUI();
}

function applyLanguage(lang) {
  const normalized = setLang(lang);
  st.cfg.language = normalized;
  if ($('sel-language')) $('sel-language').value = normalized;
  refreshAllLocalizedUI();
}

function refreshAllLocalizedUI() {
  if ($('blender-pill-text')) {
    $('blender-pill-text').textContent = st.blender.valid ? (st.blender.version || t('top.blenderReady')) : t('top.blenderMissing');
  }
  if (st.updateInfo?.has_update && $('update-pill-text')) {
    $('update-pill-text').textContent = t('dyn.updateFoundPill', { ver: formatVerTag(st.updateInfo.latest_version) });
  }
  syncHotkeyLabels();
  syncViewerPanels();
  renderTable();
  renderLanBar();
  updateLanHostInfo();
  renderBlendList();
  syncFbxUI();
  if (!$('modal-settings').classList.contains('hidden')) renderHotkeysEditor();
}

function syncPointCloudOptionsToViewer() {
  viewer?.setPointCloudOptions({
    enabled: st.cfg.point_cloud_fx !== false,
    style: st.cfg.point_cloud_style || 'adaptive',
    speed: st.cfg.point_cloud_speed || 'standard',
  });
}

function syncPcFxSubState() {
  const on = $('chk-pc-fx')?.checked !== false;
  $('pc-fx-sub')?.classList.toggle('disabled', !on);
}

// ===== 3D Viewer =====
function syncToolButtons(tool) {
  document.querySelectorAll('.v-tool-btn[data-tool]').forEach((b) => b.classList.toggle('active', b.dataset.tool === tool));
}
function ensureViewer() {
  if (viewer) return viewer;
  viewer = new Viewer3D($('viewer-canvas'), $('viewer-hud'), {
    onMeasureChange: (l) => { $('v-btn-measure-clear').classList.toggle('hidden', !l.length); $('v-btn-measure-undo').classList.toggle('hidden', !l.length && !viewer?.pendingPt); },
    onMoldStats: (s) => {
      $('v-mold-stats').textContent = t('dyn.moldStats', { f: s.front_pct, b: s.back_pct, z: s.zero_pct })
        + (viewer.shadowUndercut ? t('dyn.moldTrap', { t: s.trapped_pct, ms: s.elapsed_ms }) : '');
    },
    onSceneChange: syncViewerPanels, onTransformChange: syncTransformInputs, onToolChange: syncToolButtons,
    onModalOpChange: (op) => {
      const p = $('v-modal-op-pill');
      if (!op) return p.classList.add('hidden');
      const kLbl = { grab: t('dyn.modalGrab'), rotate: t('dyn.modalRotate'), scale: t('dyn.modalScale') }[op.kind] || op.kind;
      const axLbl = op.axis ? t('dyn.modalLockAxis', { axis: op.axis.toUpperCase() }) : t('dyn.modalPressAxis');
      p.textContent = `${kLbl}${axLbl}${t('dyn.modalConfirm')}`;
      p.classList.remove('hidden');
    },
  });
  viewer.setBgMode(st.cfg.viewer_bg || 'white');
  syncPointCloudOptionsToViewer();
  return viewer;
}

function getGroupableLayerIds() {
  if (st.checkedLayerIds.size >= 2) return [...st.checkedLayerIds];
  const selIds = viewer?.getSelectedLayerIds?.() || [];
  return selIds.length >= 2 ? selIds : [];
}

function syncGroupBtnState() {
  const canGroup = getGroupableLayerIds().length >= 2;
  const btn = $('vl-btn-group');
  if (!btn) return;
  btn.disabled = !canGroup;
  btn.classList.toggle('accent-mini', canGroup);
}

function syncViewerPanels() {
  if (!viewer) return;
  $('viewer-empty').classList.toggle('hidden', viewer.layers.length > 0);
  $('v-compare-group').classList.toggle('hidden', !viewer.comparePair);
  if (viewer.comparePair) {
    $('v-slot-orig').classList.toggle('active', viewer.comparePair.showing === 'orig');
    $('v-slot-dec').classList.toggle('active', viewer.comparePair.showing === 'dec');
  }
  const aliveIds = new Set(viewer.layers.map((l) => l.id));
  for (const id of [...st.checkedLayerIds]) if (!aliveIds.has(id)) st.checkedLayerIds.delete(id);
  const selIds = viewer.getSelectedLayerIds?.() || (viewer.selectedLayerId ? [viewer.selectedLayerId] : []);
  const selIdSet = new Set(selIds);
  syncGroupBtnState();

  const listEl = $('vl-list'); listEl.innerHTML = '';
  const mkLayerRow = (l) => {
    const row = document.createElement('div');
    const inActiveCol = viewer.selectedCollectionId && l.collectionId === viewer.selectedCollectionId;
    const isSel = viewer.isLayerSelected ? viewer.isLayerSelected(l.id) : selIdSet.has(l.id);
    row.className = `vl-item${(isSel || inActiveCol) ? ' active' : ''}${l.visible ? '' : ' hidden-layer'}`;
    row.title = t('dyn.layerTitle');
    row.innerHTML = `<input type="checkbox" class="vl-chk" ${st.checkedLayerIds.has(l.id) ? 'checked' : ''} title="${t('dyn.chkTitle')}" /><button class="vl-eye" title="${t('dyn.eyeTitle')}">${l.visible ? '👁' : '🙈'}</button><span class="vl-name"></span><button class="vl-del" title="${t('dyn.delTitle')}">✕</button>`;
    const nm = row.querySelector('.vl-name'); nm.textContent = l.name; nm.title = l.path || l.name;
    row.querySelector('.vl-chk').onclick = (e) => {
      e.stopPropagation();
      if (e.target.checked) st.checkedLayerIds.add(l.id); else st.checkedLayerIds.delete(l.id);
      syncGroupBtnState();
    };
    row.onclick = (e) => viewer.selectLayer(l.id, { additive: e.shiftKey });
    row.querySelector('.vl-eye').onclick = (e) => { e.stopPropagation(); viewer.toggleLayerVisible(l.id); };
    row.querySelector('.vl-del').onclick = (e) => { e.stopPropagation(); viewer.removeLayer(l.id); };
    return row;
  };

  for (const col of (viewer.collections || [])) {
    const members = viewer.layers.filter((l) => l.collectionId === col.id);
    if (!members.length) continue;
    const allVis = members.some((m) => m.visible);
    const card = document.createElement('div');
    card.className = `vl-col-card${viewer.selectedCollectionId === col.id ? ' active' : ''}`;
    const hd = document.createElement('div');
    hd.className = 'vl-col-head';
    hd.innerHTML = `<button class="vl-eye" data-a="exp" title="${t('dyn.colExpTitle')}">${col.expanded ? '▾' : '▸'}</button><button class="vl-eye" data-a="vis" title="${t('dyn.colVisTitle')}">${allVis ? '👁' : '🙈'}</button><span class="vl-name">📁 ${col.name} (${members.length})</span><button class="vl-mini-btn" data-a="ungroup" title="${t('dyn.colUngroupTitle')}">${t('dyn.colUngroup')}</button>`;
    hd.onclick = () => viewer.selectCollection(col.id);
    hd.querySelector('[data-a="exp"]').onclick = (e) => { e.stopPropagation(); viewer.toggleCollectionExpanded(col.id); };
    hd.querySelector('[data-a="vis"]').onclick = (e) => { e.stopPropagation(); viewer.toggleCollectionVisible(col.id); };
    hd.querySelector('[data-a="ungroup"]').onclick = (e) => { e.stopPropagation(); viewer.dissolveCollection(col.id); };
    card.appendChild(hd);
    if (col.expanded) {
      const ch = document.createElement('div'); ch.className = 'vl-col-children';
      members.forEach((m) => ch.appendChild(mkLayerRow(m)));
      card.appendChild(ch);
    }
    listEl.appendChild(card);
  }
  for (const l of viewer.layers) {
    if (!l.collectionId) listEl.appendChild(mkLayerRow(l));
  }

  const grp = viewer.getActiveLayerGroup?.() || [];
  const sel = viewer.getSelectedLayer();
  $('vl-xform-sec').classList.toggle('hidden', !sel);
  $('vl-n-empty').classList.toggle('hidden', !!sel);
  const colObj = viewer.selectedCollectionId ? (viewer.collections || []).find((c) => c.id === viewer.selectedCollectionId) : null;
  const isMultiSel = viewer.isActiveMultiIndependent?.() ?? (!colObj && selIds.length >= 2);
  $('vl-scope-badge').textContent = colObj ? t('dyn.scopeCol', { n: grp.length }) : isMultiSel ? t('dyn.scopeMulti', { n: selIds.length }) : sel ? t('dyn.scopeSingle') : '';
  syncTransformInputs();
  const m = sel && viewer.assets.get(sel.assetId)?.meta;
  const b = sel && (colObj ? viewer.getActiveBbox?.() : viewer.getLayerWorldBbox?.(sel));
  const dimsStr = b ? [0, 1, 2].map((k) => ((b.max[k] - b.min[k]) * viewer.unitScale).toFixed(2)).join('×') : '';
  const scopeTitle = colObj ? t('dyn.infoCol', { name: colObj.name, n: grp.length }) : sel?.name;
  $('v-info-pill').textContent = isMultiSel
    ? t('dyn.infoMulti', { n: selIds.length })
    : (m && b)
    ? t('dyn.infoSingle', { title: scopeTitle, faces: fmtN(m.triCount), dims: dimsStr, u: viewer.unitLabel, hk: prettyKey(getHk('toggle_ortho')) })
    : t('dyn.infoEmpty', { hk: prettyKey(getHk('toggle_ortho')) });
}

function renderMultiSelectedDims() {
  const box = $('vl-multi-dims');
  if (!box || !viewer) return;
  if (!viewer.isActiveMultiIndependent?.()) {
    box.classList.add('hidden');
    box.innerHTML = '';
    return;
  }
  const selIds = viewer.getSelectedLayerIds();
  const primaryId = viewer.getSelectedLayer()?.id;
  box.classList.remove('hidden');
  box.innerHTML = '';
  const hd = document.createElement('div');
  hd.className = 'vl-multi-dims-head';
  hd.textContent = `${t('vl.multiDimsTitle')} (${selIds.length})`;
  box.appendChild(hd);
  for (const id of selIds) {
    const l = viewer.layers.find((x) => x.id === id);
    if (!l) continue;
    const b = viewer.getLayerWorldBbox(l);
    const dims = b
      ? `X ${((b.max[0] - b.min[0]) * viewer.unitScale).toFixed(2)} · Y ${((b.max[1] - b.min[1]) * viewer.unitScale).toFixed(2)} · Z ${((b.max[2] - b.min[2]) * viewer.unitScale).toFixed(2)} ${viewer.unitLabel}`
      : '-';
    const row = document.createElement('div');
    const isPrim = l.id === primaryId;
    row.className = `vl-multi-dim-row${isPrim ? ' primary' : ''}`;
    row.innerHTML = `<div class="vl-multi-dim-top"><span class="vl-multi-dim-name"></span>${isPrim ? `<span class="vl-multi-dim-tag">${t('dyn.primaryTag')}</span>` : ''}</div><div class="vl-multi-dim-vals">${dims}</div>`;
    row.querySelector('.vl-multi-dim-name').textContent = l.name;
    row.onclick = () => {
      viewer.selectedLayerId = l.id;
      viewer.dirty = true;
      syncViewerPanels();
    };
    box.appendChild(row);
  }
}

function syncTransformInputs() {
  const l = viewer?.getSelectedLayer(); if (!l) return;
  const b = viewer.getPrimaryEditBbox?.() || viewer.getLayerWorldBbox(l);
  const set = (id, v) => { const e = $(id); if (e && document.activeElement !== e) e.value = v; };
  $('vl-unit-lbl').textContent = viewer.unitLabel;
  if (b) ['x', 'y', 'z'].forEach((a, i) => set(`vl-dim-${a}`, ((b.max[i] - b.min[i]) * viewer.unitScale).toFixed(3)));
  set('vl-scale', Number(l.scale).toFixed(4).replace(/\.?0+$/, ''));
  ['x', 'y', 'z'].forEach((a, i) => { set(`vl-pos-${a}`, l.pos[i].toFixed(2)); set(`vl-rot-${a}`, l.rot[i].toFixed(1)); });
  renderMultiSelectedDims();
}

async function loadMatCapsOnce(force = false) {
  if (st.matcapsLoaded && !force) return;
  st.matcapsLoaded = true;
  try {
    const list = await invoke('list_blender_matcaps', { blenderPath: st.blender.path || '' });
    st.matcaps = list;
    const grid = $('v-matcap-grid'); grid.innerHTML = '';
    const rSel = $('r-sel-matcap');
    if (rSel) {
      rSel.innerHTML = '';
      if (!list.length) rSel.innerHTML = '<option value="">内置灰泥（默认）</option>';
      else list.forEach((mc, idx) => {
        const opt = document.createElement('option');
        opt.value = String(idx);
        opt.textContent = `${mc.name}${mc.source === 'user' ? ' (AppData)' : ''}`;
        rSel.appendChild(opt);
      });
    }
    $('v-mc-count').textContent = list.length ? `(${list.length})` : '(内置灰泥)';
    const mk = (title, html, bg, mcObj, idx) => {
      const b = document.createElement('button'); b.className = 'mc-ball'; b.title = title;
      if (html) b.innerHTML = html; else b.style.background = bg;
      b.onclick = () => {
        grid.querySelectorAll('.mc-ball').forEach((x) => x.classList.remove('active'));
        b.classList.add('active');
        st.activeMatCap = mcObj;
        if (rSel && idx >= 0) rSel.value = String(idx);
        viewer?.setMatCapDataUrl(mcObj?.data_url || null);
      };
      grid.appendChild(b); return b;
    };
    mk('默认灰泥 (内置)', '', 'radial-gradient(circle at 35% 30%, #e5e7eb, #6b7280 70%, #374151)', null, -1).classList.add('active');
    let defIdx = -1;
    list.forEach((mc, i) => {
      mk(`${mc.name}${mc.source === 'user' ? ' (AppData 最新版)' : ' (Blender 内置)'}`, `<img src="${mc.data_url}" alt="${mc.name}" />`, '', mc, i);
      if (defIdx < 0 && /^z\s*-\s*matcap gray$/i.test(mc.name)) defIdx = i + 1;
    });
    if (defIdx < 0 && list.length) defIdx = 1;
    if (defIdx > 0) grid.children[defIdx]?.click();
  } catch (e) { log(`读取快照材质失败: ${e}`, 'err'); }
}

const viewerDir = () => viewer?.getSelectedLayer()?.path?.replace(/[\\/][^\\/]+$/, '') || '';
const viewerStem = () => (viewer?.getSelectedLayer()?.name || 'model').replace(/^\[(原模|精简后)\]\s*/, '').replace(/\.[^.]+$/, '').replace(/[<>:"/\\|?*]/g, '_');

async function openIn3DViewer(primaryPath, comparePath = null, replace = true) {
  switchPage('viewer');
  const v = ensureViewer();
  $('v-info-pill').textContent = t('dyn.loadingModel', { name: primaryPath.split(/[\\/]/).pop() });
  try {
    if (comparePath) await v.openComparePair(primaryPath, comparePath, st.blender.path);
    else await v.addModel(primaryPath, st.blender.path, { replace, fit: replace || v.layers.length === 0 });
    if (v.layers.length >= 2) { $('v-layer-panel').classList.remove('hidden'); $('v-btn-layers').classList.add('active'); }
  } catch (e) { $('v-info-pill').textContent = t('dyn.loadFail', { err: e }); log(`3D load failed: ${e}`, 'err'); }
}

async function doSaveSceneModels(selectedOnly = false) {
  const v = ensureViewer(), inputs = v.getLayerTransformInputs(selectedOnly);
  if (!inputs.length) return ($('v-info-pill').textContent = t('dyn.noVisSave'));
  const dir = viewerDir(), stem = viewerStem();
  const out = await save({
    title: t('v.saveScene'), defaultPath: dir ? `${dir}\\${stem}_edited.stl` : `${stem}_edited.stl`,
    filters: [{ name: 'Binary STL', extensions: ['stl'] }, { name: 'Wavefront OBJ', extensions: ['obj'] }, { name: 'GLB (glTF 2.0)', extensions: ['glb'] }],
  });
  if (!out) return;
  $('v-info-pill').textContent = t('dyn.savingScene');
  try {
    const r = await invoke('save_scene_models', { layers: inputs, outputPath: out, format: out.split('.').pop()?.toLowerCase() || 'stl' });
    $('v-info-pill').textContent = t('dyn.savedScene', { faces: fmtN(r.triCount), bytes: fmtB(r.bytes), ms: r.elapsedMs });
    log(`✓ Saved 3D model: ${out} (${fmtB(r.bytes)}, ${r.elapsedMs} ms)`, 'ok');
  } catch (e) { $('v-info-pill').textContent = t('dyn.saveFail', { err: e }); }
}

async function doExportImages(kind) {
  hideViewerPops();
  const v = ensureViewer(); if (!v.getVisibleLayers().length) return ($('v-info-pill').textContent = t('dyn.needVisExport'));
  const dir = viewerDir(), stem = viewerStem(), drawGrid = $('v-exp-grid').checked;
  if (kind === 'single') {
    const out = await save({ title: t('v.expSingle'), defaultPath: dir ? `${dir}\\${stem}_shot.png` : `${stem}_shot.png`, filters: [{ name: 'PNG Image', extensions: ['png'] }] });
    if (!out) return;
    $('v-info-pill').textContent = t('dyn.exportingShot');
    try { const r = await v.exportCurrentShot(out, 2); $('v-info-pill').textContent = t('dyn.exportedShot', { bytes: fmtB(r.bytes), ms: r.elapsedMs }); } catch (e) { $('v-info-pill').textContent = t('dyn.exportFail', { err: e }); }
    return;
  }
  const runTen = async (p50, sfx, fixed = null) => {
    const out = fixed || await save({ title: p50 ? t('v.exp10Persp') : t('v.exp10Ortho'), defaultPath: dir ? `${dir}\\${stem}_${sfx}.png` : `${stem}_${sfx}.png`, filters: [{ name: 'PNG Image', extensions: ['png'] }] });
    if (!out) return null;
    const r = await v.exportTenViews(out, { perspective50mm: p50, saveTiles: true, drawGrid, onStep: (i, tot, n) => ($('v-info-pill').textContent = t('dyn.exportingTen', { mode: p50 ? t('dyn.mode50mm') : t('dyn.modeOrtho'), i, t: tot, name: n })) });
    $('v-info-pill').textContent = t('dyn.exportedTen', { bytes: fmtB(r.bytes), ms: r.elapsedMs });
    return out;
  };
  try {
    if (kind === 'ortho') await runTen(false, '10views_ortho');
    else if (kind === '50mm') await runTen(true, '10views_50mm');
    else { const f = await runTen(false, '10views_ortho'); if (f) await runTen(true, '10views_50mm', f.replace(/\.png$/i, '_50mm.png').replace(/_10views_ortho_50mm\.png$/i, '_10views_50mm.png')); }
  } catch (e) { $('v-info-pill').textContent = t('dyn.exportTenFail', { err: e }); }
}

// ===== Decimation Queue =====
function updatePreview() {
  const s = selItem() || st.items[0], base = s ? (s.isMerged ? (s.mergedName || s.name) : s.name.replace(/\.[^.]+$/, '')) : 'model';
  const fmt = $('sel-format').value, ext = fmt === 'same' ? (s ? (s.ext === 'MIX' ? 'stl' : s.ext.toLowerCase()) : 'fbx') : fmt;
  const sz = s?.customTarget ? `${s.customTarget.value}${s.customTarget.unit}` : `${Number($('inp-target-value').value) || 50}${$('sel-target-unit').value || 'MB'}`;
  const sfx = ($('inp-suffix').value || '').replaceAll('{size}', sz).replaceAll('{ratio}', `r${(Number($('inp-ratio').value) || 0.5).toFixed(2).replace(/0+$/, '').replace(/\.$/, '')}`);
  $('output-name-preview').textContent = (!s?.isMerged && structVal() === 'parts') ? `${sfx ? base + sfx : base + '_parts'}/部件名.${ext}` : `${base}${sfx}.${ext}`;
}
function syncQueueCount() {
  const n = st.items.length, p = st.items.filter((x) => x.status !== 'done').length;
  $('queue-count-label').textContent = !n ? t('dyn.queue0') : !p ? t('dyn.queueAllDone', { n }) : p < n ? t('dyn.queuePending', { n, p }) : t('dyn.queueCount', { n });
}
function syncRow(it) {
  const tr = rows.get(it.id); if (!tr) return;
  tr.classList.toggle('selected', it.id === st.selectedId);
  tr.querySelector('.status-dot').className = `status-dot ${it.status === 'pending' ? '' : it.status}`.trim();
  const c = tr.children, tb = c[2].querySelector('.target-pill');
  c[1].textContent = it.outputBytes != null ? `${fmtB(it.sizeBytes)} → ${fmtB(it.outputBytes)}` : fmtB(it.sizeBytes);
  tb.disabled = st.running; tb.classList.toggle('custom', !!it.customTarget);
  tb.textContent = it.customTarget ? `${it.customTarget.value}${it.customTarget.unit}` : globalTargetLabel();
  c[3].textContent = it.origFaces != null && it.finalFaces != null ? `${fmtN(it.origFaces)} → ${fmtN(it.finalFaces)}` : '-';
  c[4].textContent = it.actualRatio != null ? Number(it.actualRatio).toFixed(2) : '-';
  c[5].innerHTML = it.savedPercent != null ? `<span class="badge-saved ${it.savedPercent < 0 ? 'badge-warn' : ''}">${it.savedPercent >= 0 ? '' : '+'}${Math.abs(it.savedPercent).toFixed(1)}%</span>` : '-';
  c[6].textContent = it.info || (it.status === 'pending' ? t('dyn.waiting') : ''); c[6].title = c[6].textContent;
  c[6].className = it.status === 'error' ? 'info-error' : '';
}
function selectRow(id) { const p = selItem(); st.selectedId = id; if (p && p.id !== id) syncRow(p); if (selItem()) syncRow(selItem()); updateToolbar(); updatePreview(); }
function renderTable() {
  const tb = $('file-tbody'); tb.innerHTML = ''; rows.clear();
  $('empty-state').classList.toggle('hidden', st.items.length > 0);
  syncQueueCount();
  for (const it of st.items) {
    const tr = document.createElement('tr');
    tr.innerHTML = '<td><div class="name-cell"><span class="status-dot"></span><div class="file-name-wrap"><div class="file-name-head"><span class="file-name-main"></span></div><span class="file-name-dir"></span></div></div></td><td></td><td><button type="button" class="target-pill"></button></td><td></td><td></td><td></td><td></td>';
    tr.children[0].title = it.isMerged ? `合并组 (${it.paths.length}):\n${it.paths.join('\n')}` : it.path;
    tr.querySelector('.file-name-main').textContent = it.name;
    if (it.isMerged) { const b = document.createElement('span'); b.className = 'merge-badge'; b.textContent = t('dyn.mergeBadge', { n: it.paths.length }); tr.querySelector('.file-name-head').appendChild(b); }
    tr.querySelector('.file-name-dir').textContent = it.isMerged ? t('dyn.mergeDir', { n: it.paths.length, dir: it.dir }) : it.dir;
    tr.children[2].querySelector('.target-pill').onclick = (e) => { e.stopPropagation(); selectRow(it.id); if (!st.running) openCustomSizeModal(it); };
    tr.onclick = () => selectRow(it.id); tr.ondblclick = () => locate(it.outputPath || it.path);
    tr.oncontextmenu = (e) => {
      e.preventDefault(); selectRow(it.id); const m = $('row-context-menu'), ho = !!it.outputPath;
      $('ctx-view-3d').disabled = !it.path; $('ctx-custom-size').disabled = st.running;
      $('ctx-rerun').disabled = st.running || (it.status !== 'done' && it.status !== 'error');
      $('ctx-locate-src').disabled = !it.path; $('ctx-locate-out').disabled = !ho;
      $('ctx-preview-src').disabled = !it.path || !st.blender.valid; $('ctx-preview-out').disabled = !ho || !st.blender.valid;
      $('ctx-remove').disabled = st.running; m.classList.remove('hidden');
      const r = m.getBoundingClientRect();
      m.style.left = `${Math.max(4, Math.min(e.clientX, window.innerWidth - r.width - 8))}px`;
      m.style.top = `${Math.max(4, Math.min(e.clientY, window.innerHeight - r.height - 8))}px`;
    };
    rows.set(it.id, tr); syncRow(it); tb.appendChild(tr);
  }
  updateToolbar();
}
function updateToolbar() {
  const s = selItem(), has = st.items.length > 0, run = st.items.filter((x) => x.status !== 'done');
  $('btn-remove').disabled = !s || st.running; $('btn-clear').disabled = !has || st.running;
  $('btn-add-files').disabled = $('btn-add-folder').disabled = st.running;
  $('btn-view-3d').disabled = !s; $('btn-preview-blender').disabled = !s || !st.blender.valid; $('btn-open-folder').disabled = !s;
  $('btn-compress').classList.toggle('stop-mode', st.running); $('btn-compress-text').textContent = st.running ? t('dec.stop') : t('dec.start');
  $('btn-compress').disabled = st.running ? false : (!has || (run.length > 0 && !st.blender.valid && !canRunWithoutBlender(run)));
  syncQueueCount();
  st.items.forEach((it) => { const b = rows.get(it.id)?.children[2]?.querySelector('.target-pill'); if (b) b.disabled = st.running; });
}
function setBlender(info) {
  st.blender = info;
  $('btn-blender-status').classList.toggle('ok', info.valid); $('btn-blender-status').classList.toggle('err', !info.valid);
  $('blender-pill-text').textContent = info.valid ? (info.version || t('top.blenderReady')) : t('top.blenderMissing');
  $('btn-blender-status').title = info.valid ? info.path : (info.message || '');
  updateToolbar(); updateRenderFooter(); syncFbxUI();
}
const collectCfg = () => ({
  blender_path: st.blender.path || st.cfg.blender_path || '', mode: $('sel-mode').value,
  target_value: Math.max(0.1, Number($('inp-target-value').value) || 50), target_unit: $('sel-target-unit').value,
  ratio: Math.max(0.01, Math.min(1, Number($('inp-ratio').value) || 0.5)), structure: structVal(),
  min_part_faces: Math.max(0, parseInt($('inp-min-part-faces').value, 10) || 200),
  min_ratio: Math.max(0.001, Math.min(0.2, Number($('inp-min-ratio').value) || 0.005)),
  same_dir: $('chk-same-dir').checked, custom_output_dir: $('inp-output-dir').value.trim(),
  format: $('sel-format').value, suffix: $('inp-suffix').value, theme: st.cfg.theme || 'light',
  auto_run: $('chk-auto-run').checked, viewer_bg: st.cfg.viewer_bg || 'white',
  language: $('sel-language')?.value || st.cfg.language || 'zh-CN',
  point_cloud_fx: $('chk-pc-fx') ? $('chk-pc-fx').checked : (st.cfg.point_cloud_fx !== false),
  point_cloud_style: $('sel-pc-style')?.value || st.cfg.point_cloud_style || 'adaptive',
  point_cloud_speed: $('sel-pc-speed')?.value || st.cfg.point_cloud_speed || 'standard',
  lan_worker_enabled: $('r-chk-lan-host').checked, lan_worker_pin: $('r-inp-host-pin').value.trim(),
  github_repo: ($('inp-github-repo')?.value ?? st.cfg.github_repo ?? '').trim(),
  hotkeys: { ...DEFAULT_HOTKEYS, ...(st.cfg.hotkeys || {}) },
});
let saveTid = null;
const scheduleSave = () => { st.cfg = collectCfg(); updatePreview(); st.items.forEach((it) => { if (!it.customTarget) syncRow(it); }); updateToolbar(); clearTimeout(saveTid); saveTid = setTimeout(() => invoke('save_settings', { settings: st.cfg }).catch(() => {}), 300); };
const syncUI = () => {
  $('panel-mode-size').classList.toggle('hidden', $('sel-mode').value !== 'size');
  $('panel-mode-ratio').classList.toggle('hidden', $('sel-mode').value !== 'ratio');
  $('parts-extra').classList.toggle('hidden', structVal() !== 'parts');
  const same = $('chk-same-dir').checked; $('custom-dir-row').classList.toggle('disabled', same); $('btn-pick-output-dir').disabled = same;
};
const applyCfg = (c) => {
  $('sel-mode').value = c.mode || 'size'; $('inp-target-value').value = c.target_value ?? 50;
  $('sel-target-unit').value = c.target_unit || 'MB'; $('inp-ratio').value = $('rng-ratio').value = Number(c.ratio ?? 0.5).toFixed(2);
  const rad = document.querySelector(`input[name="structure"][value="${c.structure || 'join'}"]`); if (rad) rad.checked = true;
  $('inp-min-part-faces').value = c.min_part_faces ?? 200; $('inp-min-ratio').value = c.min_ratio ?? 0.005;
  $('chk-same-dir').checked = c.same_dir !== false; $('inp-output-dir').value = c.custom_output_dir || '';
  $('sel-format').value = c.format || 'stl'; $('inp-suffix').value = c.suffix ?? '_lite'; $('chk-auto-run').checked = !!c.auto_run;
  $('r-chk-lan-host').checked = !!c.lan_worker_enabled; $('r-inp-host-pin').value = c.lan_worker_pin || '';
  if ($('inp-github-repo')) $('inp-github-repo').value = c.github_repo || '';
  if ($('sel-language')) $('sel-language').value = c.language === 'en' ? 'en' : 'zh-CN';
  if ($('chk-pc-fx')) $('chk-pc-fx').checked = c.point_cloud_fx !== false;
  if ($('sel-pc-style')) $('sel-pc-style').value = c.point_cloud_style === 'night' ? 'night' : 'adaptive';
  if ($('sel-pc-speed')) $('sel-pc-speed').value = ['fast', 'standard', 'cinematic'].includes(c.point_cloud_speed) ? c.point_cloud_speed : 'standard';
  syncPcFxSubState();
  st.cfg.github_repo = c.github_repo || '';
  st.cfg.language = c.language === 'en' ? 'en' : 'zh-CN';
  st.cfg.point_cloud_fx = c.point_cloud_fx !== false;
  st.cfg.point_cloud_style = c.point_cloud_style === 'night' ? 'night' : 'adaptive';
  st.cfg.point_cloud_speed = ['fast', 'standard', 'cinematic'].includes(c.point_cloud_speed) ? c.point_cloud_speed : 'standard';
  st.cfg.hotkeys = { ...DEFAULT_HOTKEYS, ...(c.hotkeys || {}) }; setTheme(c.theme || 'light'); setViewerBg(c.viewer_bg || 'white');
  syncPointCloudOptionsToViewer();
  applyLanguage(st.cfg.language);
  syncHotkeyLabels(); syncUI(); updatePreview();
};
const previewItem = (it, out) => it && st.blender.valid && invoke('open_in_blender', {
  blenderPath: st.blender.path, targetPath: (out && it.outputPath) ? it.outputPath : it.path,
  targetPaths: (!out && it.isMerged) ? itemPaths(it) : null,
}).catch((e) => log(`Blender launch failed: ${e}`, 'err'));

function renderHotkeysEditor() {
  const box = $('hk-list'); box.innerHTML = '';
  for (const act of HK_KEYS) {
    const r = document.createElement('div'); r.className = 'hk-row'; r.innerHTML = `<span>${t(`hk.${act}`)}</span>`;
    const b = document.createElement('button'); b.type = 'button'; b.className = `hk-btn${st.recordingHk === act ? ' recording' : ''}`;
    b.textContent = st.recordingHk === act ? t('dyn.pressKey') : prettyKey(st.draftHotkeys[act] || DEFAULT_HOTKEYS[act]);
    b.onclick = () => { st.recordingHk = st.recordingHk === act ? null : act; renderHotkeysEditor(); };
    r.appendChild(b); box.appendChild(r);
  }
}
async function openSettings() {
  st.prevSettingsLang = st.cfg.language || 'zh-CN';
  $('sel-language').value = st.prevSettingsLang;
  $('chk-pc-fx').checked = st.cfg.point_cloud_fx !== false;
  $('sel-pc-style').value = st.cfg.point_cloud_style || 'adaptive';
  $('sel-pc-speed').value = st.cfg.point_cloud_speed || 'standard';
  syncPcFxSubState();
  $('inp-blender-path').value = st.blender.path || st.cfg.blender_path || ''; $('inp-min-ratio').value = st.cfg.min_ratio ?? 0.005;
  $('inp-github-repo').value = st.cfg.github_repo || '';
  $('settings-cur-version').textContent = `v${APP_VERSION}`;
  $('settings-update-msg').textContent = st.updateInfo?.has_update
    ? t('dyn.updateFoundMsg', { ver: formatVerTag(st.updateInfo.latest_version) })
    : t('dyn.updateAutoMsg');
  $('settings-blender-msg').textContent = st.blender.valid ? `✓ ${st.blender.version}` : (st.blender.message || 'blender.exe');
  $('mcp-snippet-box').textContent = await invoke('get_mcp_config_snippet').catch(() => '');
  st.draftHotkeys = { ...DEFAULT_HOTKEYS, ...(st.cfg.hotkeys || {}) }; st.recordingHk = null; renderHotkeysEditor();
  $('modal-settings').classList.remove('hidden');
}

// ===== Online Auto-Updater (GitHub Releases) =====
const formatVerTag = (v) => {
  const s = String(v || '').trim();
  if (!s) return '';
  return /^v/i.test(s) ? `v${s.slice(1)}` : `v${s}`;
};

function openUpdateModal(info = st.updateInfo) {
  if (!info) return;
  $('upd-cur-ver').textContent = formatVerTag(info.current_version || APP_VERSION);
  $('upd-new-ver').textContent = formatVerTag(info.latest_version);
  $('upd-asset-size').textContent = info.asset_size > 0 ? t('dyn.updateAssetSize', { size: fmtB(info.asset_size) }) : '';
  $('upd-release-title').textContent = info.release_name || `MeshMate ${formatVerTag(info.latest_version)}`;
  $('upd-release-notes').textContent = (info.release_notes || '').trim() || t('dyn.updateNoNotes');
  const hasAsset = Boolean(info.download_url);
  $('upd-status-msg').textContent = hasAsset
    ? t('dyn.updateHasAsset', { repo: info.repo || st.cfg.github_repo || 'GitHub Releases' })
    : t('dyn.updateNoAsset');
  const btn = $('btn-update-install');
  btn.disabled = !hasAsset || st.installingUpdate;
  btn.textContent = st.installingUpdate ? t('dyn.updateDownloading') : hasAsset ? t('upd.install') : t('dyn.updateNoInstallerBtn');
  $('modal-update').classList.remove('hidden');
}

async function checkAppUpdate({ silent = false, repoOverride = null } = {}) {
  if (st.checkingUpdate) return;
  st.checkingUpdate = true;
  const checkBtn = $('btn-check-update');
  const msgEl = $('settings-update-msg');
  if (!silent && checkBtn) { checkBtn.disabled = true; checkBtn.textContent = t('dyn.updateChecking'); }
  if (!silent && msgEl) msgEl.textContent = t('dyn.updateCheckingMsg');
  try {
    const repo = repoOverride !== null ? repoOverride.trim() : null;
    const res = await invoke('check_app_update', { repo: repo || null });
    st.updateInfo = res;
    if (res.repo && !st.cfg.github_repo) {
      st.cfg.github_repo = res.repo;
      if ($('inp-github-repo') && !$('inp-github-repo').value.trim()) $('inp-github-repo').value = res.repo;
    }
    const pill = $('btn-update-pill');
    if (res.has_update) {
      const verTag = formatVerTag(res.latest_version);
      $('update-pill-text').textContent = t('dyn.updateFoundPill', { ver: verTag });
      pill?.classList.remove('hidden');
      if (msgEl) msgEl.textContent = t('dyn.updateFoundMsg', { ver: verTag });
      if (!silent) openUpdateModal(res);
    } else {
      pill?.classList.add('hidden');
      if (!silent && msgEl) msgEl.textContent = t('dyn.updateLatest', { ver: formatVerTag(res.current_version) });
    }
  } catch (e) {
    if (!silent && msgEl) msgEl.textContent = `✗ ${e}`;
  } finally {
    st.checkingUpdate = false;
    if (checkBtn) { checkBtn.disabled = false; checkBtn.textContent = t('set.checkUpdate'); }
  }
}

async function installAppUpdate() {
  const info = st.updateInfo;
  if (!info?.download_url || st.installingUpdate) return;
  st.installingUpdate = true;
  const btn = $('btn-update-install');
  const laterBtn = $('btn-update-later');
  btn.disabled = true;
  btn.textContent = t('dyn.updateDownloading');
  if (laterBtn) laterBtn.disabled = true;
  $('upd-status-msg').textContent = `${t('dyn.updateDownloading')} ${info.asset_name || 'MeshMate-setup.exe'}`;
  try {
    await invoke('install_app_update', {
      downloadUrl: info.download_url,
      assetName: info.asset_name || 'MeshMate-setup.exe',
    });
    $('upd-status-msg').textContent = t('dyn.updateLaunching');
  } catch (e) {
    st.installingUpdate = false;
    btn.disabled = false;
    btn.textContent = t('dyn.updateRetry');
    if (laterBtn) laterBtn.disabled = false;
    $('upd-status-msg').textContent = `✗ ${e}`;
  }
}
function openCustomSizeModal(it) {
  st.editingTargetId = it.id; $('custom-size-title').textContent = `模型：${it.name}${it.isMerged ? `（合并 ${it.paths.length} 个）` : ''}`;
  $('inp-custom-value').value = it.customTarget ? it.customTarget.value : (Number($('inp-target-value').value) || 50);
  $('sel-custom-unit').value = it.customTarget ? it.customTarget.unit : ($('sel-target-unit').value || 'MB');
  $('btn-custom-reset').disabled = !it.customTarget; $('modal-custom-size').classList.remove('hidden'); $('inp-custom-value').focus(); $('inp-custom-value').select();
}
function applyCustomTarget(ct) {
  const it = st.items.find((x) => x.id === st.editingTargetId); $('modal-custom-size').classList.add('hidden'); st.editingTargetId = null; if (!it) return;
  const chg = JSON.stringify(it.customTarget) !== JSON.stringify(ct); it.customTarget = ct;
  if (chg && (it.status === 'done' || it.status === 'error')) Object.assign(it, { status: 'pending', outputBytes: null, origFaces: null, finalFaces: null, actualRatio: null, savedPercent: null, outputPath: null, info: ct ? '专属目标已更新' : '已恢复默认目标' });
  syncRow(it); updateToolbar(); updatePreview();
}
function maybeAutoRun() {
  if (!$('chk-auto-run').checked || st.running) return;
  const r = st.items.filter((x) => x.status !== 'done');
  if (r.length && (st.blender.valid || canRunWithoutBlender(r))) runBatchFor(r);
}
function addSeparateEntries(entries) {
  const seen = new Set(st.items.filter((x) => !x.isMerged).map((x) => x.path.toLowerCase())); let n = 0;
  for (const e of entries) {
    if (seen.has(e.path.toLowerCase())) continue; seen.add(e.path.toLowerCase());
    const id = `${Date.now()}_${Math.random().toString(36).slice(2, 8)}`;
    st.items.push({ id, isMerged: false, paths: [e.path], mergedName: null, path: e.path, name: e.name, dir: e.dir, ext: e.ext, sizeBytes: e.size_bytes, customTarget: null, status: 'pending', outputBytes: null, origFaces: null, finalFaces: null, actualRatio: null, savedPercent: null, outputPath: null, isDir: false, info: '等待中' });
    if (!st.selectedId) st.selectedId = id; n++;
  }
  if (n) log(`已添加 ${n} 个模型`); renderTable(); updatePreview(); if (n) maybeAutoRun();
}
function addMergedGroup(entries, mergedName) {
  const name = (mergedName || '').trim() || `${entries[0].name.replace(/\.[^.]+$/, '')}_merged`;
  const id = `${Date.now()}_${Math.random().toString(36).slice(2, 8)}`;
  st.items.push({ id, isMerged: true, paths: entries.map((e) => e.path), mergedName: name, path: entries[0].path, name, dir: entries[0].dir, ext: entries.every((e) => e.ext.toLowerCase() === 'stl') ? 'STL' : 'MIX', sizeBytes: entries.reduce((a, e) => a + (e.size_bytes || 0), 0), customTarget: null, status: 'pending', outputBytes: null, origFaces: null, finalFaces: null, actualRatio: null, savedPercent: null, outputPath: null, isDir: false, info: '等待中' });
  st.selectedId = id; log(`已创建合并组「${name}」（${entries.length} 个模型）`); renderTable(); updatePreview(); maybeAutoRun();
}
async function addPaths(raw) {
  if (!raw?.length) return;
  if (st.page === 'viewer') {
    const v = ensureViewer(), list = await invoke('inspect_paths', { paths: raw }).catch(() => raw.map((p) => ({ path: p })));
    const targets = list.length ? list.map((x) => x.path) : raw;
    for (let i = 0; i < targets.length; i++) await openIn3DViewer(targets[i], null, v.layers.length === 0 && i === 0);
    return;
  }
  try {
    const list = await invoke('inspect_paths', { paths: raw }); if (!list.length) return log('未检测到受支持的 3D 模型。', 'err');
    if (list.every((e) => ['STP', 'STEP', 'IGS', 'IGES'].includes(e.ext))) return openIn3DViewer(list[0].path, null, true);
    const nonCad = list.filter((e) => !['STP', 'STEP', 'IGS', 'IGES'].includes(e.ext));
    if (nonCad.length >= 2) {
      st.pendingImport = nonCad;
      $('multi-import-desc').textContent = `检测到 ${nonCad.length} 个模型（总计 ${fmtB(nonCad.reduce((a, e) => a + (e.size_bytes || 0), 0))}），是否合并精简？`;
      $('multi-preview-list').textContent = nonCad.slice(0, 5).map((e) => `• ${e.name} (${fmtB(e.size_bytes)})`).join('\n') + (nonCad.length > 5 ? `\n… 其余 ${nonCad.length - 5} 个` : '');
      $('inp-merge-name').value = raw.length === 1 ? (raw[0].replace(/[\\/]+$/, '').split(/[\\/]/).pop() || 'merged') : `${nonCad[0].name.replace(/\.[^.]+$/, '')}_merged`;
      $('modal-multi-import').classList.remove('hidden'); $('inp-merge-name').focus(); $('inp-merge-name').select();
      return;
    }
    addSeparateEntries(nonCad);
  } catch (e) { log(`读取文件路径失败: ${e}`, 'err'); }
}
async function runBatchFor(targets) {
  if (!targets.length) return log('队列中模型均已完成精简');
  if (!st.blender.valid && !canRunWithoutBlender(targets)) return openSettings();
  const c = collectCfg(); if (!c.same_dir && !c.custom_output_dir) return log('请指定自定义输出目录', 'err');
  const defBytes = Math.max(1024, Math.round(c.target_value * (c.target_unit === 'KB' ? 1024 : 1024 * 1024)));
  st.batchIds = new Set(targets.map((x) => x.id));
  targets.forEach((it) => { Object.assign(it, { status: 'pending', outputBytes: null, origFaces: null, finalFaces: null, actualRatio: null, savedPercent: null, outputPath: null, info: '排队中' }); syncRow(it); });
  st.running = true; $('batch-progress-wrap').classList.remove('hidden'); $('batch-progress-fill').style.width = '2%'; $('batch-progress-text').textContent = '0%'; updateToolbar();
  try {
    await invoke('run_batch_decimate', {
      request: { ...c, blender_path: st.blender.path, target_bytes: defBytes, items: targets.map((it) => ({ id: it.id, path: it.path, paths: itemPaths(it), merged_name: it.mergedName || null, custom_target_bytes: it.customTarget ? Math.max(1024, Math.round(it.customTarget.value * (it.customTarget.unit === 'KB' ? 1024 : 1024 * 1024))) : null })) },
    });
  } catch (e) { st.running = false; st.batchIds.clear(); log(`启动批量任务失败: ${e}`, 'err'); updateToolbar(); }
}
function onDecimateEvent({ kind, item_id: id, payload: p }) {
  const it = id ? st.items.find((x) => x.id === id) : null, tot = Math.max(1, st.batchIds.size || st.items.length);
  const done = () => st.items.filter((x) => st.batchIds.has(x.id) && (x.status === 'done' || x.status === 'error')).length;
  const bar = (v) => { $('batch-progress-fill').style.width = `${v}%`; $('batch-progress-text').textContent = `${v}%`; };
  if (kind === 'item-start' && it) { it.status = 'running'; it.info = '处理中...'; syncRow(it); }
  else if (kind === 'item-progress' && it) { it.info = p.message || `${p.percent}%`; syncRow(it); bar(Math.min(99, Math.round(((done() + (p.percent || 0) / 100) / tot) * 100))); $('log-live-status').textContent = `${it.name}: ${it.info}`; }
  else if (kind === 'item-log') log(p.message || '');
  else if (kind === 'item-done' && it) { Object.assign(it, { status: 'done', outputBytes: p.output_bytes, origFaces: p.orig_faces, finalFaces: p.final_faces, actualRatio: p.actual_ratio, savedPercent: p.saved_percent, outputPath: p.output_path, isDir: !!p.is_dir, info: p.note || `完成 (${p.iterations}轮)` }); syncRow(it); updateToolbar(); bar(Math.min(99, Math.round((done() / tot) * 100))); log(`✓ ${it.name} → ${fmtB(it.outputBytes)}`, 'ok'); }
  else if (kind === 'item-error' && it) { it.status = 'error'; it.info = p.message || '失败'; syncRow(it); log(`✗ ${it.name}: ${it.info}`, 'err'); }
  else if (kind === 'batch-complete') {
    st.running = false; st.batchIds.clear(); bar(100); setTimeout(() => { if (!st.running) $('batch-progress-wrap').classList.add('hidden'); }, 1200);
    updateToolbar(); st.lastOut = p.last_output_path || '';
    $('summary-heading').textContent = p.cancelled ? '任务已停止' : p.total_errors > 0 ? `精简完成（${p.total_errors} 项失败）` : '精简完成！';
    $('sum-count').textContent = `${p.total_done + p.total_errors}`; $('sum-in').textContent = fmtB(p.total_input_bytes);
    $('sum-out').textContent = fmtB(p.total_output_bytes); $('sum-saved').textContent = `${fmtB(p.saved_bytes)} (${p.saved_percent}%)`;
    $('btn-summary-open').classList.toggle('hidden', !st.lastOut); $('modal-summary').classList.remove('hidden');
  }
}

// ===== PAGE 3: .blend Camera Render + LAN Distributed Farm =====
async function refreshLanPeers() {
  try {
    st.lanSelf = await invoke('get_lan_status');
    st.lanPeers = await invoke('list_lan_peers');
    // Prune offline selected peers cleanly (keep 'local' fallback if nothing left)
    const aliveIds = new Set(['local', ...st.lanPeers.map((p) => p.node_id)]);
    for (const id of [...st.selectedNodes]) if (!aliveIds.has(id)) st.selectedNodes.delete(id);
    if (!st.selectedNodes.size) st.selectedNodes.add('local');
    renderLanBar();
    updateLanHostInfo();
  } catch {}
}
let lanScanning = false;
async function scanLanPeersSilent(showLog = false) {
  if (lanScanning) return;
  lanScanning = true;
  const btn = $('r-btn-scan-lan');
  if (btn) btn.textContent = t('dyn.scanning');
  try {
    st.lanPeers = await invoke('scan_lan_peers');
    renderLanBar();
    if (showLog) rLog(`✓ 局域网全网段扫描完成，发现 ${st.lanPeers.length} 台在线 MeshMate 节点`, 'ok');
  } catch (e) {
    if (showLog) rLog(`扫描局域网失败: ${e}`, 'err');
  } finally {
    lanScanning = false;
    $('r-btn-scan-lan').textContent = t('r.scanLan');
  }
}
function updateLanHostInfo() {
  if (!st.lanSelf) return;
  const s = st.lanSelf;
  $('r-chk-lan-host').checked = s.enabled;
  const ipList = (s.local_ips || []).join(' / ') || '127.0.0.1';
  $('r-lan-self-info').textContent = s.enabled
    ? t('dyn.lanOnline', { ips: ipList, port: s.tcp_port, gpu: s.gpu_name, auth: s.has_pin ? t('dyn.lanPin') : t('dyn.lanOpen') })
    : t('dyn.lanOffline', { ips: ipList });
}
function renderLanBar() {
  const host = $('r-lan-nodes'); host.innerHTML = '';
  const all = [{ node_id: 'local', hostname: t('dyn.localHost'), gpu_name: st.lanSelf?.gpu_name || 'GPU', busy: false, has_pin: false }, ...st.lanPeers];
  for (const n of all) {
    const active = st.selectedNodes.has(n.node_id);
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `lan-chip${active ? ' active' : ''}${n.busy ? ' busy' : ''}`;
    btn.title = n.node_id === 'local' ? t('dyn.localHost') : `${n.ip}:${n.tcp_port} · ${n.blender_version || 'Blender'}`;
    btn.innerHTML = `<span class="lan-dot"></span><span>${n.hostname}${n.gpu_name ? ` · ${n.gpu_name}` : ''}${n.busy ? ' (busy)' : ''}${n.has_pin ? ' 🔒' : ''}</span>`;
    btn.onclick = () => {
      if (st.renderRunning) return;
      if (st.selectedNodes.has(n.node_id)) { if (st.selectedNodes.size > 1) st.selectedNodes.delete(n.node_id); }
      else st.selectedNodes.add(n.node_id);
      renderLanBar(); updateRenderFooter();
    };
    host.appendChild(btn);
  }
  const needPin = [...st.selectedNodes].some((id) => st.lanPeers.find((p) => p.node_id === id)?.has_pin);
  $('r-inp-target-pin').classList.toggle('hidden', !needPin);
  const cnt = st.selectedNodes.size, onlyLocal = cnt === 1 && st.selectedNodes.has('local');
  $('r-lan-mode-pill').textContent = onlyLocal ? t('dyn.localOnly') : cnt === 1 ? t('dyn.remoteNode', { name: st.lanPeers.find((p) => st.selectedNodes.has(p.node_id))?.hostname || 'Node' }) : t('dyn.multiPc', { n: cnt });
}

function syncRenderModeUI() {
  const mode = $('r-sel-render-mode').value || 'scene';
  const isGray = mode !== 'scene';
  const isViewer = mode === 'gray_viewer';
  $('r-gray-matcap-box').classList.toggle('hidden', !isGray);
  $('r-gray-viewer-opts').classList.toggle('hidden', !isViewer);
  $('r-blend-cam-opts').classList.toggle('hidden', isViewer);
  updateRenderFooter();
}

function updateRenderFooter() {
  const tot = st.renderItems.length, cams = st.renderItems.reduce((a, x) => a + x.selectedCams.length, 0);
  const mode = $('r-sel-render-mode')?.value || 'scene';
  const isViewer = mode === 'gray_viewer';
  const onlyRemote = !isViewer && ![...st.selectedNodes].includes('local');
  $('r-empty-state').classList.toggle('hidden', tot > 0);
  $('r-btn-clear').disabled = st.renderRunning || !tot;
  const b = $('r-btn-start');
  b.disabled = !st.renderRunning && (!tot || (!isViewer && !cams) || (!onlyRemote && !st.blender.valid));
  b.classList.toggle('danger', st.renderRunning);
  const nCnt = st.selectedNodes.size;
  const modeTag = mode === 'gray_workbench' ? ' [Clay]' : mode === 'gray_viewer' ? ' [WebGL2]' : '';
  $('r-btn-start-txt').textContent = st.renderRunning
    ? t('dyn.rStop')
    : isViewer ? t('dyn.rStartViewer', { n: tot })
    : nCnt > 1 ? t('dyn.rStartMulti', { n: nCnt, tag: modeTag, cams })
    : t('dyn.rStartSingle', { tag: modeTag, cams });
  $('r-footer-info').textContent = !tot
    ? t('dyn.rFooter0')
    : t('dyn.rFooter', { n: tot, detail: isViewer ? t('dyn.rFooterViewer') : t('dyn.rFooterCams', { cams, target: $('r-lan-mode-pill').textContent }) });
}

function renderBlendList() {
  const host = $('r-list'); host.innerHTML = '';
  for (const it of st.renderItems) {
    const card = document.createElement('div'); card.className = `r-card ${it.status}`;
    const eng = it.engine === 'CYCLES' ? 'Cycles' : (it.engine?.includes('EEVEE') ? 'EEVEE' : (it.engine || 'Blender'));
    const fCnt = Math.max(1, (it.frameEnd ?? (it.frameStart + 9)) - it.frameStart + 1);
    card.innerHTML = `<div class="r-card-top"><div class="r-card-title"><span class="r-card-name" title="${it.path}">${it.name}</span>${it.isTemplateModel ? `<span class="merge-badge">${t('dyn.rTemplateBadge')}</span>` : ''}</div>
      <div class="r-card-meta"><span class="r-badge">${eng}</span><span class="r-badge">${it.resX}×${it.resY} → ${it.smartResX || it.resX}×${it.smartResY || it.resY}</span>${it.samples ? `<span class="r-badge">${it.samples} spp</span>` : ''}${it.maxBounces > 12 ? `<span class="r-badge">B:${it.maxBounces}</span>` : ''}<button class="vl-mini-btn r-send-dec">${t('dyn.rSendDec')}</button><button class="r-rm-btn" ${st.renderRunning ? 'disabled' : ''}>×</button></div></div>
      <div class="r-card-dir">${it.dir}</div>`;
    card.querySelector('.r-rm-btn').onclick = () => { if (!st.renderRunning) { st.renderItems = st.renderItems.filter((x) => x.id !== it.id); renderBlendList(); } };
    card.querySelector('.r-send-dec').onclick = async () => { switchPage('decimate'); await addPaths([it.path]); };

    const row = document.createElement('div'); row.className = 'r-card-row';
    const cl = document.createElement('div'); cl.className = 'r-cam-list';
    if (!it.cameras.length) cl.innerHTML = `<span class="r-card-dir">${t('dyn.rNoCam')}</span>`;
    else it.cameras.forEach((cam) => {
      const ck = it.selectedCams.includes(cam.name), ortho = cam.cam_type === 'ORTHO';
      const lb = document.createElement('label'); lb.className = `r-cam-chip${ck ? ' checked' : ''}`;
      lb.innerHTML = `<input type="checkbox" ${ck ? 'checked' : ''} ${st.renderRunning ? 'disabled' : ''} /><span>${cam.name}</span><span class="r-cam-tag${ortho ? ' ortho' : ''}">${ortho ? t('dyn.rOrtho') : cam.cam_type === 'PANO' ? t('dyn.rPano') : t('dyn.rPersp', { lens: cam.lens })}</span>`;
      lb.querySelector('input').onchange = (e) => {
        if (e.target.checked) { if (!it.selectedCams.includes(cam.name)) it.selectedCams.push(cam.name); }
        else it.selectedCams = it.selectedCams.filter((n) => n !== cam.name);
        lb.classList.toggle('checked', e.target.checked); updateRenderFooter();
      };
      cl.appendChild(lb);
    });
    row.appendChild(cl);
    const fb = document.createElement('div'); fb.className = 'r-frame-box';
    fb.innerHTML = `<span>${t('dyn.rFrames')}</span><input class="r-f0" type="number" value="${it.frameStart}" ${st.renderRunning ? 'disabled' : ''} /><span>~</span><input class="r-f1" type="number" value="${it.frameEnd ?? (it.frameStart + 9)}" ${st.renderRunning ? 'disabled' : ''} /><span class="r-fend">${fCnt === 10 ? t('dyn.rFrameStitch', { n: fCnt }) : t('dyn.rFrameSingle', { n: fCnt })}</span>`;
    const syncF = () => {
      const f0 = parseInt(fb.querySelector('.r-f0').value, 10) || 1;
      let f1 = parseInt(fb.querySelector('.r-f1').value, 10);
      if (!Number.isFinite(f1) || f1 < f0) { f1 = f0; fb.querySelector('.r-f1').value = f1; }
      it.frameStart = f0; it.frameEnd = f1;
      const n = f1 - f0 + 1;
      fb.querySelector('.r-fend').textContent = n === 10 ? t('dyn.rFrameStitch', { n }) : t('dyn.rFrameSingle', { n });
    };
    fb.querySelector('.r-f0').onchange = fb.querySelector('.r-f1').onchange = syncF;
    row.appendChild(fb); card.appendChild(row);

    if (it.progressText || it.status === 'running' || it.status === 'error') {
      const pw = document.createElement('div'); pw.className = 'r-prog-wrap';
      pw.innerHTML = `<div class="r-prog-bar"><div class="r-prog-fill" style="width:${Math.min(100, Math.max(0, it.progress))}%"></div></div><div class="r-prog-txt"><span>${it.progressText || ''}</span><span>${Math.round(it.progress)}%</span></div>`;
      card.appendChild(pw);
    }
    if (it.outputs?.length) {
      const outs = document.createElement('div'); outs.className = 'r-outputs';
      for (const o of it.outputs) {
        const ch = document.createElement('div'); ch.className = 'r-out-chip';
        const isOnlyTiles = o.tiles_only || !o.sheet_path;
        ch.innerHTML = isOnlyTiles
          ? `<span>✓ ${o.camera}${o.remote_host ? ` [${o.remote_host}]` : ''} ${t('dyn.rOnlyTiles', { n: o.frame_count || '' })}</span><button class="r-out-link" data-a="d">${t('dyn.rTilesDir')}</button>`
          : `<span>✓ ${o.camera}${o.remote_host ? ` [${o.remote_host}]` : ''} (${fmtB(o.bytes)} · ${o.stitch_ms}ms)</span><button class="r-out-link" data-a="v">${t('dyn.rViewSheet')}</button><button class="r-out-link" data-a="d">${t('dyn.rTilesDir')}</button>`;
        const vb = ch.querySelector('[data-a="v"]');
        if (vb) vb.onclick = () => invoke('open_file_default', { path: o.sheet_path }).catch((e) => rLog(String(e), 'err'));
        ch.querySelector('[data-a="d"]').onclick = () => invoke('open_in_explorer', { path: o.tiles_dir }).catch((e) => rLog(String(e), 'err'));
        outs.appendChild(ch);
      }
      card.appendChild(outs);
    }
    host.appendChild(card);
  }
  updateRenderFooter();
}

async function addBlendRenderPaths(paths) {
  if (!paths?.length) return;
  if (!st.blender.valid) { rLog('请先在设置中配置 blender.exe', 'err'); return openSettings(); }
  const seen = new Set(st.renderItems.map((x) => x.path.toLowerCase()));
  const allowed = new Set(MODEL_EXTS);
  const targets = paths.filter((p) => {
    const ext = p.split('.').pop()?.toLowerCase() || '';
    return allowed.has(ext) && !seen.has(p.toLowerCase());
  });
  if (!targets.length) return rLog('请拖入未添加的 .blend 或 3D 模型文件');
  rLog(`正在探测 ${targets.length} 个工程 / 模型（非 .blend 自动匹配最新版 startup.blend 模板）...`);
  try {
    const res = await invoke('inspect_blend_files', { blenderPath: st.blender.path, paths: targets });
    for (const r of res) {
      if (r.type === 'inspect_err') { rLog(`${r.path}: ${r.message}`, 'err'); continue; }
      const cams = r.cameras || [];
      const f0 = Number.isFinite(r.frame_start) ? r.frame_start : 1;
      const f1 = Number.isFinite(r.frame_end) && r.frame_end >= f0 ? r.frame_end : f0 + 9;
      st.renderItems.push({
        id: `rb_${st.renderSeq++}`, path: r.path, name: r.name, dir: r.dir, cameras: cams,
        selectedCams: cams.map((c) => c.name), frameStart: f0, frameEnd: f1,
        engine: r.engine || 'CYCLES', resX: r.res_x || 1835, resY: r.res_y || 2581,
        smartResX: r.smart_res_x || r.res_x || 1835, smartResY: r.smart_res_y || r.res_y || 2581,
        samples: r.samples || 0, maxBounces: r.max_bounces || 0,
        hasUnpacked: !!r.has_unpacked_external, isTemplateModel: !!r.is_template_model,
        status: 'idle', progress: 0, progressText: '', outputs: [],
      });
      rLog(`已加载 ${r.name}${r.is_template_model ? ' [启动模板]' : ''}：${cams.length} 机位 · 帧 ${f0}~${f1} (${f1 - f0 + 1}张)`, 'ok');
    }
    renderBlendList();
  } catch (e) { rLog(`探测工程失败: ${e}`, 'err'); }
}

function getSelectedRenderMatCap() {
  const sel = $('r-sel-matcap');
  if (sel && sel.value !== '' && st.matcaps[Number(sel.value)]) return st.matcaps[Number(sel.value)];
  return st.activeMatCap || st.matcaps[0] || null;
}

function ensureGrayOffscreenViewer() {
  if (grayOffscreenViewer) return grayOffscreenViewer;
  const c = document.createElement('canvas');
  c.width = 64; c.height = 64;
  c.style.cssText = 'position:fixed;left:-9999px;top:-9999px;width:64px;height:64px;pointer-events:none;opacity:0;';
  const hud = document.createElement('div');
  document.body.appendChild(c);
  grayOffscreenViewer = new Viewer3D(c, hud, {});
  grayOffscreenViewer.setPointCloudOptions({ enabled: false });
  return grayOffscreenViewer;
}

async function runGrayViewerRender(jobs) {
  st.renderRunning = true;
  st.renderCancelViewer = false;
  jobs.forEach((j) => Object.assign(j, { status: 'running', progress: 3, progressText: '准备 3D 查看器直出灰模...', outputs: [] }));
  renderBlendList();
  const gv = ensureGrayOffscreenViewer();
  const mc = getSelectedRenderMatCap();
  const proj = $('r-sel-gv-proj').value || 'ortho';
  const bg = $('r-sel-gv-bg').value || 'white';
  const drawGrid = $('r-chk-grid').checked;
  const sameDir = $('r-chk-same-dir').checked;
  const customDir = $('r-inp-out-dir').value.trim();

  gv.setBgMode(bg);
  if (mc?.data_url) {
    await new Promise((res) => {
      const img = new Image();
      img.onload = () => { gv.setMatCapDataUrl(mc.data_url); setTimeout(res, 30); };
      img.onerror = () => res();
      img.src = mc.data_url;
    });
  } else {
    gv.setMatCapDataUrl(null);
  }

  let totalSheets = 0, totalErrs = 0;
  const passes = proj === 'both'
    ? [{ p50: false, tag: '灰模正交' }, { p50: true, tag: '灰模50mm' }]
    : [{ p50: proj === '50mm', tag: '' }];

  for (const job of jobs) {
    if (st.renderCancelViewer) break;
    try {
      job.progress = 12; job.progressText = '正在提取 .blend 视口可见网格...'; renderBlendList();
      rLog(`[${job.name}] 正在提取视口可见物体（自动跳过隐藏物体）...`);
      await gv.addModel(job.path, st.blender.path, { replace: true, fit: true, animateReveal: false });
      for (let pi = 0; pi < passes.length; pi++) {
        if (st.renderCancelViewer) break;
        const pass = passes[pi];
        const paths = await invoke('resolve_blend_output_paths', {
          blendPath: job.path, sameDir, customOutputDir: customDir, suffixTag: pass.tag || null,
        });
        const label = pass.p50 ? '灰模 50mm透视' : '灰模 正交';
        const r = await gv.exportTenViews(paths.sheetPath, {
          perspective50mm: pass.p50, saveTiles: true, drawGrid,
          tilesDirOverride: paths.tilesDir, numericTileNames: true,
          onStep: (i, t, n) => {
            job.progress = Math.min(95, 18 + ((pi + i / t) / passes.length) * 78);
            job.progressText = `WebGL2 ${label} [${i}/${t}] ${n}...`;
            $('r-log-status').textContent = `[${job.name}] ${job.progressText}`;
            renderBlendList();
          },
        });
        totalSheets++;
        const rec = { camera: label, sheet_path: r.sheetPath, tiles_dir: r.tilesDir || paths.tilesDir, bytes: r.bytes, stitch_ms: r.elapsedMs };
        job.outputs.push(rec);
        rLog(`✓ [${job.name}] ${label} 9177×5162 完成 (${fmtB(r.bytes)} · 总耗时 ${r.elapsedMs} ms)`, 'ok');
      }
      gv.clearScene();
      if (!st.renderCancelViewer) {
        job.status = 'done'; job.progress = 100; job.progressText = `完成 ${job.outputs.length} 组灰模十视图`;
      }
    } catch (e) {
      totalErrs++;
      job.status = 'error'; job.progressText = `✗ ${e}`;
      rLog(`✗ [${job.name}] 3D直出灰模失败: ${e}`, 'err');
    }
    renderBlendList();
  }
  st.renderRunning = false;
  rLog(st.renderCancelViewer ? '灰模直出已停止' : `✓ 灰模直出完成：导出 ${totalSheets} 张 9177×5162 十视图${totalErrs ? `（失败 ${totalErrs}）` : ''}`, st.renderCancelViewer || totalErrs ? 'err' : 'ok');
  renderBlendList();
}

async function startOrStopBlendRender() {
  const mode = $('r-sel-render-mode').value || 'scene';
  if (st.renderRunning) {
    st.renderCancelViewer = true;
    rLog('正在停止渲染...');
    return invoke('cancel_blend_render').catch((e) => rLog(String(e), 'err'));
  }
  if (mode === 'gray_viewer') {
    const jobs = [...st.renderItems];
    if (!jobs.length) return;
    return runGrayViewerRender(jobs);
  }
  const jobs = st.renderItems.filter((x) => x.selectedCams.length > 0); if (!jobs.length) return;
  jobs.forEach((j) => Object.assign(j, { status: 'running', progress: 2, progressText: '正在分发任务...', outputs: [], curCamLabel: '', curFrameLabel: '' }));
  st.renderRunning = true; renderBlendList();
  const sp = parseInt($('r-inp-samples').value, 10);
  const mc = mode === 'gray_workbench' ? getSelectedRenderMatCap() : null;
  try {
    await invoke('start_blend_render', {
      req: {
        blender_path: st.blender.path,
        items: jobs.map((j) => {
          const f0 = j.frameStart || 1, f1 = Math.max(f0, j.frameEnd ?? (f0 + 9));
          return { id: j.id, path: j.path, cameras: [...j.selectedCams], frames: Array.from({ length: f1 - f0 + 1 }, (_, k) => f0 + k), has_unpacked_external: j.hasUnpacked };
        }),
        layout_mode: $('r-sel-layout').value || 'industrial', res_mode: $('r-sel-res').value || 'smart_fit',
        same_dir: $('r-chk-same-dir').checked, custom_output_dir: $('r-inp-out-dir').value.trim(),
        safe_desktop: $('r-chk-safe-desktop').checked, turbo_cycles: $('r-chk-turbo').checked,
        persistent_data: null, draw_grid: $('r-chk-grid').checked,
        transparent_override: $('r-sel-trans').value || 'keep', samples_override: Number.isFinite(sp) && sp > 0 ? sp : null,
        render_mode: mode, matcap_path: mc?.png_path || null, matcap_name: mc?.name || null,
        target_nodes: [...st.selectedNodes], target_pin: $('r-inp-target-pin').value.trim() || null,
      },
    });
  } catch (e) { st.renderRunning = false; rLog(`启动渲染失败: ${e}`, 'err'); renderBlendList(); }
}

function onBlendRenderEvent({ kind, item_id: id, payload: p }) {
  if (kind === 'lan-worker-progress') {
    const b = $('lan-worker-banner');
    if (!p?.active) {
      $('lwb-fill').style.width = '100%'; $('lwb-pct').textContent = '100%';
      $('lwb-msg').textContent = p?.message || '已完成';
      setTimeout(() => b.classList.add('hidden'), 3500);
      rLog(`✓ [局域网代渲] 已完成 ${p?.sender_host || ''} 的 ${p?.blend_name || ''}`, 'ok');
    } else {
      b.classList.remove('hidden');
      $('lwb-title').textContent = `正在为 ${p.sender_host || '局域网主机'} 渲染 ${p.blend_name || ''}`;
      $('lwb-msg').textContent = p.message || '';
      const pct = Math.min(100, Math.max(0, Math.round(p.percent || 0)));
      $('lwb-fill').style.width = `${pct}%`; $('lwb-pct').textContent = `${pct}%`;
    }
    return;
  }
  const it = id ? st.renderItems.find((x) => x.id === id) : null;
  if (kind === 'item-start' && it) { it.status = 'running'; it.progress = 4; it.progressText = p.remote ? `已连接 ${p.remote}...` : `正在加载 ${it.name}...`; }
  else if (kind === 'cam-start' && it) { it.curCamLabel = `${p.camera} (${p.cam_index + 1}/${p.total_cams})`; it.progressText = `相机 ${it.curCamLabel} 开始渲染...`; rLog(`[${it.name}] 相机 ${p.camera} 开渲`); }
  else if (kind === 'frame-start' && it) { it.curFrameLabel = `F${p.frame}`; it.progressText = `相机 ${it.curCamLabel || p.camera} · 帧 F${p.frame} 渲染中...`; }
  else if (kind === 'live-status' && it) { it.progressText = `${it.curCamLabel ? `${it.curCamLabel} · ` : ''}${p.message || ''}`; $('r-log-status').textContent = `[${it.name}] ${it.progressText}`; }
  else if (kind === 'frame-done' && it) {
    const done = p.global_done || ((p.cam_index || 0) * (p.total_frames || 10) + (p.tile_index || 0) + 1);
    const tot = p.global_total || Math.max(1, (p.total_cams || 1) * (p.total_frames || 10));
    it.progress = Math.min(96, (done / tot) * 95);
    const eta = p.eta_sec > 0.5 ? ` · 预计剩 ${Math.round(p.eta_sec)}s` : '';
    it.progressText = `${p.node_name ? `[${p.node_name}] ` : ''}${p.camera} F${p.frame} 完成 (${done}/${tot} · ${(p.elapsed_ms / 1000).toFixed(1)}s${eta})`;
    rLog(`[${it.name}] ${it.progressText}`);
  } else if (kind === 'cam-stitching' && it) { it.progressText = `相机 ${p.camera} 10 帧已齐，Rust 并行拼合 9177×5162...`; }
  else if (kind === 'cam-stitched' && it) {
    it.outputs.push(p);
    rLog(p.tiles_only ? `✓ [${it.name}] ${p.camera} 已导出 ${p.frame_count || ''} 张单图（非10帧暂不拼图）` : `✓ [${it.name}] ${p.camera} 十视图 (${fmtB(p.bytes)} · 拼图 ${p.stitch_ms} ms)`, 'ok');
  }
  else if (kind === 'cam-error' && it) rLog(`✗ [${it.name}] ${p.camera}: ${p.message}`, 'err');
  else if (kind === 'item-done' && it) { it.status = 'done'; it.progress = 100; it.progressText = `完成 ${it.outputs.length} 组十视图`; }
  else if (kind === 'item-error' && it) { it.status = 'error'; it.progressText = `✗ ${p.message}`; rLog(`✗ [${it.name}] ${p.message}`, 'err'); }
  else if (kind === 'batch-complete') {
    st.renderRunning = false;
    rLog(p.cancelled ? '渲染已停止' : `✓ 完成：导出 ${p.total_sheets} 张 9177×5162 十视图${p.total_errors ? `（失败 ${p.total_errors}）` : ''}`, p.cancelled || p.total_errors ? 'err' : 'ok');
  }
  renderBlendList();
}

// ===== PAGE 4: Material Migration & FBX Bundle Exporter =====
function syncFbxUI() {
  const f = st.fbx;
  $('fbx-src-name').textContent = f.sourcePath ? f.sourcePath.split(/[\\/]/).pop() : t('dyn.fbxUnselected');
  $('fbx-src-name').title = f.sourcePath || '';
  if (!f.sourcePath) {
    $('fbx-footer-status').textContent = t('dyn.fbxNoFile');
    if (!f.preview && !f.busy) $('fbx-mat-list').innerHTML = `<div class="helper-note">${t('dyn.fbxDefaultHint')}</div>`;
  }
  if (f.outDir) $('fbx-inp-out-dir').value = f.outDir;
  $('fbx-btn-clear').disabled = f.busy || !f.sourcePath;
  $('fbx-btn-preview').disabled = f.busy || !f.sourcePath || !st.blender.valid;
  $('fbx-btn-export').disabled = f.busy || !f.preview?.staged_blend || !st.blender.valid;
  $('fbx-loading').classList.toggle('hidden', !f.busy);
  $('fbx-empty').classList.toggle('hidden', !!f.preview || f.busy);
  $('fbx-preview-wrap').classList.toggle('hidden', !f.preview);
  $('fbx-result-box').classList.toggle('hidden', !f.exportRes);
}

function setFbxSource(path) {
  if (!path || !path.toLowerCase().endsWith('.blend')) return;
  const dir = path.replace(/[\\/][^\\/]+$/, '');
  const stem = path.split(/[\\/]/).pop().replace(/\.blend$/i, '');
  st.fbx = { sourcePath: path, outDir: dir, stem, preview: null, exportRes: null, busy: false };
  $('fbx-inp-out-dir').value = dir;
  $('fbx-mat-list').innerHTML = `<div class="helper-note">${t('dyn.fbxLoadedHint')}</div>`;
  $('fbx-footer-status').textContent = t('dyn.fbxReady', { stem });
  syncFbxUI();
}

async function runFbxPreview() {
  const f = st.fbx;
  if (!f.sourcePath || f.busy) return;
  if (!st.blender.valid) return openSettings();
  f.busy = true; f.exportRes = null;
  $('fbx-loading-txt').textContent = t('dyn.fbxLoadingPrev');
  $('fbx-footer-status').textContent = t('dyn.fbxLoadingPrev');
  syncFbxUI();
  try {
    const r = await invoke('preview_blend_for_fbx', { blenderPath: st.blender.path, blendPath: f.sourcePath });
    f.preview = r;
    if (!f.outDir && r.default_output_dir) f.outDir = r.default_output_dir;
    if (!f.stem && r.default_stem) f.stem = r.default_stem;
    $('fbx-preview-img').src = r.preview_data_url;
    $('fbx-preview-badges').innerHTML = `<span class="r-badge">可见网格 ${r.mesh_count} 个</span><span class="r-badge">已应用修改器 ${r.applied_modifiers} 个</span><span class="r-badge">贴图 ${r.texture_count} 张</span><span class="r-badge">预览 ${Math.round(r.elapsed_ms)} ms</span>`;
    const ml = $('fbx-mat-list'); ml.innerHTML = '';
    if (!r.materials?.length) {
      ml.innerHTML = '<div class="helper-note">未发现需要迁移的前置自定义节点组（原有原理化 BSDF 与修改器已处理就绪）。</div>';
    } else {
      for (const m of r.materials) {
        const c = document.createElement('div'); c.className = 'fbx-mat-card';
        const rem = m.removed_groups?.length ? `已删节点组：${m.removed_groups.join(', ')}` : '原生原理化 BSDF';
        const ch = m.migrated_channels?.length ? `已迁移：${m.migrated_channels.join(' · ')}` : '';
        const tx = m.textures?.length ? `贴图：${m.textures.join(', ')}` : '';
        c.innerHTML = `<div class="fbx-mat-name">${m.material}</div><div class="fbx-mat-sub">${[rem, ch, tx].filter(Boolean).join('<br/>')}</div>`;
        ml.appendChild(c);
      }
    }
    $('fbx-footer-status').textContent = `✓ 预览已就绪（${r.mesh_count} 网格 · 应用 ${r.applied_modifiers} 修改器），确认无误后点击「2. 确认导出 FBX 套件」`;
  } catch (e) {
    $('fbx-footer-status').textContent = `✗ 预览失败：${e}`;
  } finally {
    f.busy = false;
    syncFbxUI();
  }
}

async function runFbxConfirmExport() {
  const f = st.fbx;
  if (!f.preview?.staged_blend || f.busy) return;
  f.busy = true;
  $('fbx-loading-txt').textContent = '正在导出内嵌贴图 FBX、打包内嵌 BLEND 与 textures/ 贴图集...';
  $('fbx-footer-status').textContent = '正在打包导出 FBX 套件...';
  syncFbxUI();
  try {
    const outDir = $('fbx-inp-out-dir').value.trim() || f.outDir || f.preview.default_output_dir;
    const r = await invoke('confirm_export_fbx_bundle', {
      blenderPath: st.blender.path, stagedBlend: f.preview.staged_blend,
      outputParentDir: outDir, stem: f.stem || f.preview.default_stem || 'export',
    });
    f.exportRes = r;
    $('fbx-res-meta').innerHTML = `目录：${r.bundle_dir}<br/>FBX：${fmtB(r.fbx_bytes)}（已内嵌贴图）<br/>BLEND：${fmtB(r.blend_bytes)}（已打包贴图）<br/>textures/：${r.texture_files?.length || 0} 张贴图`;
    $('fbx-footer-status').textContent = `✓ 已导出 FBX 套件至 ${r.bundle_dir}`;
  } catch (e) {
    $('fbx-footer-status').textContent = `✗ 导出失败：${e}`;
  } finally {
    f.busy = false;
    syncFbxUI();
  }
}

function initResizableLayerPanel() {
  const panel = $('v-layer-panel'), layersPane = $('vl-layers-pane'), splitter = $('vl-h-splitter');
  const bindDrag = (el, onMove) => {
    if (!el) return;
    el.addEventListener('mousedown', (e) => {
      if (e.button !== 0) return;
      e.preventDefault(); e.stopPropagation();
      const r = panel.getBoundingClientRect(), lh = layersPane.getBoundingClientRect().height;
      const sx = e.clientX, sy = e.clientY;
      const mv = (ev) => onMove(ev.clientX - sx, ev.clientY - sy, r, lh);
      const up = () => { window.removeEventListener('mousemove', mv); window.removeEventListener('mouseup', up); };
      window.addEventListener('mousemove', mv);
      window.addEventListener('mouseup', up);
    });
  };
  bindDrag($('vl-resize-e'), (dx, _, r) => { panel.style.width = `${Math.max(224, Math.min(560, r.width + dx))}px`; });
  bindDrag($('vl-resize-s'), (_, dy, r) => { panel.style.height = `${Math.max(220, Math.min(window.innerHeight - 90, r.height + dy))}px`; });
  bindDrag($('vl-resize-se'), (dx, dy, r) => {
    panel.style.width = `${Math.max(224, Math.min(560, r.width + dx))}px`;
    panel.style.height = `${Math.max(220, Math.min(window.innerHeight - 90, r.height + dy))}px`;
  });
  bindDrag(splitter, (_, dy, r, lh) => {
    layersPane.style.flex = `0 0 ${Math.max(76, Math.min(r.height - 90, lh + dy))}px`;
  });
}

// ===== Unified Event Binding =====
function bindAllEvents() {
  const win = getCurrentWindow();
  // Rock-solid frameless titlebar drag & double-click maximize (eliminates Windows WebView2 drag-region freeze!)
  document.querySelector('.app-bar').addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
    if (e.target.closest('button, input, select, a, .m3-seg, .win-controls, .m3-pill-status, .m3-update-pill')) return;
    e.preventDefault();
    viewer?.cancelDrag?.();
    if (e.detail === 2) win.toggleMaximize().catch(() => {});
    else if (e.detail === 1) win.startDragging().catch(() => {});
  });
  $('win-pin').onclick = async () => { st.pinned = !st.pinned; await win.setAlwaysOnTop(st.pinned).catch(() => {}); $('win-pin').classList.toggle('active', st.pinned); };
  $('win-min').onclick = () => win.minimize().catch(() => {});
  $('win-max').onclick = () => win.toggleMaximize().catch(() => {});
  $('win-close').onclick = () => win.close().catch(() => {});
  ['viewer', 'decimate', 'render', 'fbx'].forEach((p) => ($(`nav-${p}`).onclick = () => switchPage(p)));
  $('btn-theme').onclick = () => { setTheme(st.cfg.theme === 'dark' ? 'light' : 'dark'); scheduleSave(); };
  $('chk-auto-run').onchange = scheduleSave;

  // Viewer toolbar & panels
  const togglePop = (id) => (e) => { e.stopPropagation(); const h = $(id).classList.contains('hidden'); hideViewerPops(); if (h) $(id).classList.remove('hidden'); };
  [['v-btn-open-menu', 'v-pop-open'], ['v-btn-view', 'v-pop-view'], ['v-btn-bg', 'v-pop-bg'], ['v-btn-export-img', 'v-pop-export'], ['v-btn-save-menu', 'v-pop-save']].forEach(([b, p]) => ($(b).onclick = togglePop(p)));
  $('v-btn-disp').onclick = (e) => { togglePop('v-pop-disp')(e); loadMatCapsOnce(); };
  $('v-act-open-replace').onclick = async () => { hideViewerPops(); const s = await open({ title: '打开 3D / CAD 模型', filters: [{ name: '3D / CAD', extensions: VIEWER_EXTS }] }); if (s) openIn3DViewer(s, null, true); };
  $('v-act-add-models').onclick = $('vl-btn-add').onclick = async () => { hideViewerPops(); const s = await open({ multiple: true, title: '追加模型', filters: [{ name: '3D / CAD', extensions: VIEWER_EXTS }] }); if (s) for (const p of (Array.isArray(s) ? s : [s])) await openIn3DViewer(p, null, false); };
  $('v-act-save-scene').onclick = $('v-save-visible').onclick = () => { hideViewerPops(); doSaveSceneModels(false); };
  $('v-save-selected').onclick = () => { hideViewerPops(); doSaveSceneModels(true); };
  $('v-act-send-queue').onclick = async () => {
    hideViewerPops(); const l = viewer?.getSelectedLayer(); if (!l) return;
    const ext = (l.path || '').split('.').pop()?.toLowerCase() || '';
    const qp = (!l.path || ['stp', 'step', 'igs', 'iges', 'brep', '3mf'].includes(ext)) ? await invoke('export_viewer_mesh_to_temp_stl', { assetId: l.assetId }) : l.path;
    switchPage('decimate'); await addPaths([qp]);
  };
  $('v-act-send-render').onclick = async () => {
    hideViewerPops(); const l = viewer?.getSelectedLayer(); if (!l) return ($('v-info-pill').textContent = '请先加载模型再发送到渲染页');
    const ext = (l.path || '').split('.').pop()?.toLowerCase() || '';
    const rp = (!l.path || ['stp', 'step', 'igs', 'iges', 'brep'].includes(ext)) ? await invoke('export_viewer_mesh_to_temp_stl', { assetId: l.assetId }) : l.path;
    switchPage('render'); await addBlendRenderPaths([rp]);
  };
  $('v-btn-layers').onclick = () => { const h = $('v-layer-panel').classList.toggle('hidden'); $('v-btn-layers').classList.toggle('active', !h); };
  const toggleNP = () => {
    if ($('v-layer-panel').classList.contains('hidden')) { $('v-layer-panel').classList.remove('hidden'); $('v-btn-layers').classList.add('active'); }
    const c = $('vl-n-pane').classList.toggle('collapsed');
    $('vl-n-chev').textContent = c ? '▸' : '▾';
  };
  $('vl-n-toggle').onclick = toggleNP;
  document.querySelectorAll('.v-tool-btn[data-tool]').forEach((b) => (b.onclick = () => ensureViewer().setActiveTool(b.dataset.tool)));
  $('v-btn-reset-xform').onclick = () => ensureViewer().resetTransform('all');
  $('vl-btn-group').onclick = () => {
    const ids = getGroupableLayerIds();
    if (ids.length < 2) return;
    ensureViewer().createCollection(ids);
    st.checkedLayerIds.clear();
  };
  $('vl-btn-dup').onclick = () => ensureViewer().duplicateLayer(undefined, false);
  $('vl-btn-clear-all').onclick = () => { if (viewer?.layers.length) viewer.clearScene({ recordUndo: true }); };
  ['x', 'y', 'z'].forEach((a, i) => {
    $(`vl-dim-${a}`).onchange = () => { const v = Number($(`vl-dim-${a}`).value); if (v > 0) ensureViewer().setProportionalDimension(i, v); };
    $(`vl-pos-${a}`).onchange = () => { const v = Number($(`vl-pos-${a}`).value); if (Number.isFinite(v)) ensureViewer().setActivePosAxis(i, v, true); };
    $(`vl-rot-${a}`).onchange = () => { const v = Number($(`vl-rot-${a}`).value); if (Number.isFinite(v)) ensureViewer().setActiveRotAxis(i, v, true); };
  });
  $('vl-scale').onchange = () => { const v = Number($('vl-scale').value); if (v > 0) ensureViewer().setActiveScale(v, true); };
  document.querySelectorAll('[data-mul]').forEach((b) => (b.onclick = () => ensureViewer().multiplyActiveScale(Number(b.dataset.mul), true)));
  document.querySelectorAll('[data-rot90]').forEach((b) => (b.onclick = () => ensureViewer().rotateActive90(Number(b.dataset.rot90), true)));
  [['vl-btn-reset-all', 'all'], ['vl-reset-scale', 'scale'], ['vl-reset-pos', 'pos'], ['vl-reset-rot', 'rot']].forEach(([id, m]) => ($(id).onclick = () => ensureViewer().resetTransform(m)));
  $('vl-drop-ground').onclick = () => ensureViewer().dropToGround();
  initResizableLayerPanel();
  $('v-pop-view').querySelectorAll('[data-view]').forEach((b) => (b.onclick = () => { ensureViewer().setStandardView(b.dataset.view); hideViewerPops(); }));
  $('v-btn-ortho').onclick = () => { ensureViewer().toggleOrtho(); hideViewerPops(); };
  $('v-pop-disp').querySelectorAll('[data-disp]').forEach((b) => (b.onclick = () => {
    const v = ensureViewer(); v.moldActive = false; $('v-btn-mold').classList.remove('active'); $('v-mold-bar').classList.add('hidden');
    v.displayMode = b.dataset.disp; v.dirty = true;
    $('v-pop-disp').querySelectorAll('[data-disp]').forEach((x) => x.classList.toggle('active', x === b));
    $('v-btn-disp').textContent = b.dataset.disp === 'matcap' ? t('v.dispMenu') : `${b.textContent} ▾`;
  }));
  $('v-pop-bg').querySelectorAll('[data-bg]').forEach((b) => (b.onclick = () => { setViewerBg(b.dataset.bg); scheduleSave(); hideViewerPops(); }));
  $('v-btn-bbox').onclick = () => { const v = ensureViewer(); v.showBbox = !v.showBbox; v.dirty = true; $('v-btn-bbox').classList.toggle('active', v.showBbox); $('v-sel-unit').classList.toggle('hidden', !v.showBbox); };
  $('v-sel-unit').onchange = () => { const v = ensureViewer(), u = $('v-sel-unit').value; v.unitLabel = u; v.unitScale = u === 'cm' ? 0.1 : u === 'm' ? 0.001 : 1.0; v.dirty = true; syncTransformInputs(); };
  $('v-btn-measure').onclick = () => { const v = ensureViewer(); v.measureMode = !v.measureMode; v.pendingPt = null; v.dirty = true; $('v-btn-measure').classList.toggle('active', v.measureMode); $('viewer-canvas').classList.toggle('measure-cursor', v.measureMode); };
  $('v-btn-measure-undo').onclick = () => ensureViewer().undo();
  $('v-btn-measure-clear').onclick = () => ensureViewer().clearMeasurements();
  $('v-btn-mold').onclick = () => { const v = ensureViewer(); v.moldActive = !v.moldActive; v.dirty = true; $('v-btn-mold').classList.toggle('active', v.moldActive); $('v-mold-bar').classList.toggle('hidden', !v.moldActive); if (v.moldActive) v.refreshMoldCheck(); };
  $('v-mold-bar').querySelectorAll('[data-axis]').forEach((b) => (b.onclick = () => { const v = ensureViewer(); v.pullDir = b.dataset.axis.split(',').map(Number); v.dirty = true; $('v-mold-bar').querySelectorAll('.v-axis-btn').forEach((x) => x.classList.toggle('active', x === b)); if (v.moldActive) v.refreshMoldCheck(); }));
  $('v-mold-cam-dir').onclick = () => { $('v-mold-bar').querySelectorAll('.v-axis-btn').forEach((x) => x.classList.remove('active')); $('v-mold-cam-dir').classList.add('active'); ensureViewer().setPullFromCamera(); };
  $('v-mold-deg').oninput = () => { const v = ensureViewer(); v.draftDeg = Math.max(0, Math.min(45, Number($('v-mold-deg').value) || 0)); v.dirty = true; if (v.moldActive) v.refreshMoldCheck(); };
  $('v-mold-shadow').onchange = () => { const v = ensureViewer(); v.shadowUndercut = $('v-mold-shadow').checked; v.dirty = true; if (v.moldActive) v.refreshMoldCheck(); };
  $('v-mold-wire').onchange = () => { const v = ensureViewer(); v.moldWire = $('v-mold-wire').checked; v.dirty = true; };
  $('v-slot-orig').onclick = () => viewer?.switchCompare('orig'); $('v-slot-dec').onclick = () => viewer?.switchCompare('dec');
  [['v-exp-single', 'single'], ['v-exp-10-ortho', 'ortho'], ['v-exp-10-50mm', '50mm'], ['v-exp-10-both', 'both']].forEach(([id, k]) => ($(id).onclick = () => doExportImages(k)));

  // Decimate page & modals
  const removeSel = () => { if (!st.selectedId || st.running) return; const i = st.items.findIndex((x) => x.id === st.selectedId); if (i < 0) return; st.items.splice(i, 1); st.selectedId = st.items[Math.min(i, st.items.length - 1)]?.id || null; renderTable(); updatePreview(); };
  const viewSel = () => { const s = selItem(); if (s) openIn3DViewer(s.path, (!s.isDir && s.outputPath) ? s.outputPath : null, true); };
  $('btn-add-files').onclick = async () => { const s = await open({ multiple: true, title: '选择 3D 模型', filters: [{ name: '3D 模型', extensions: MODEL_EXTS }] }); if (s) await addPaths(Array.isArray(s) ? s : [s]); };
  $('btn-add-folder').onclick = async () => { const d = await open({ directory: true, title: '选择模型文件夹' }); if (d) await addPaths([d]); };
  $('btn-remove').onclick = removeSel; $('btn-clear').onclick = () => { if (!st.running) { st.items = []; st.selectedId = null; renderTable(); updatePreview(); } };
  $('btn-view-3d').onclick = viewSel; $('btn-preview-blender').onclick = () => previewItem(selItem(), true); $('btn-open-folder').onclick = () => { const s = selItem(); if (s) locate(s.outputPath || s.path); };
  $('btn-compress').onclick = () => st.running ? invoke('cancel_batch').catch((e) => log(String(e), 'err')) : runBatchFor(st.items.filter((x) => x.status !== 'done'));
  $('btn-settings').onclick = $('btn-blender-status').onclick = openSettings;
  $('ctx-view-3d').onclick = () => { hideCtx(); viewSel(); }; $('ctx-custom-size').onclick = () => { const s = selItem(); hideCtx(); if (s && !st.running) openCustomSizeModal(s); };
  $('ctx-rerun').onclick = () => { const s = selItem(); hideCtx(); if (s && !st.running) runBatchFor([s]); };
  $('ctx-locate-src').onclick = () => { const s = selItem(); hideCtx(); if (s) locate(s.path); }; $('ctx-locate-out').onclick = () => { const s = selItem(); hideCtx(); if (s?.outputPath) locate(s.outputPath); };
  $('ctx-preview-src').onclick = () => { const s = selItem(); hideCtx(); if (s) previewItem(s, false); }; $('ctx-preview-out').onclick = () => { const s = selItem(); hideCtx(); if (s?.outputPath) previewItem(s, true); };
  $('ctx-remove').onclick = () => { hideCtx(); removeSel(); };

  const closeMulti = () => { $('modal-multi-import').classList.add('hidden'); st.pendingImport = null; };
  $('btn-multi-x').onclick = $('btn-multi-cancel').onclick = closeMulti;
  $('btn-import-separate').onclick = () => { const e = st.pendingImport; closeMulti(); if (e) addSeparateEntries(e); };
  $('btn-import-merge').onclick = () => { const e = st.pendingImport, n = $('inp-merge-name').value; closeMulti(); if (e) addMergedGroup(e, n); };
  $('inp-merge-name').onkeydown = (e) => { if (e.key === 'Enter') $('btn-import-merge').click(); };
  const closeCustom = () => { $('modal-custom-size').classList.add('hidden'); st.editingTargetId = null; };
  $('btn-custom-x').onclick = $('btn-custom-cancel').onclick = closeCustom;
  $('btn-custom-reset').onclick = () => applyCustomTarget(null);
  $('btn-custom-save').onclick = () => applyCustomTarget({ value: Math.max(0.1, Number($('inp-custom-value').value) || 50), unit: $('sel-custom-unit').value || 'MB' });
  $('inp-custom-value').onkeydown = (e) => { if (e.key === 'Enter') $('btn-custom-save').click(); };
  document.querySelectorAll('.custom-preset').forEach((c) => (c.onclick = () => { $('inp-custom-value').value = c.dataset.size; $('sel-custom-unit').value = c.dataset.unit; }));

  document.querySelectorAll('.s-tab-btn').forEach((b) => (b.onclick = () => { document.querySelectorAll('.s-tab-btn,.stab-panel').forEach((e) => e.classList.remove('active')); b.classList.add('active'); $(`stab-${b.dataset.stab}`).classList.add('active'); }));
  document.querySelectorAll('.tab-btn').forEach((b) => (b.onclick = () => { document.querySelectorAll('.tab-btn,.tab-panel').forEach((e) => e.classList.remove('active')); b.classList.add('active'); $(`tab-${b.dataset.tab}`).classList.add('active'); }));
  $('btn-hk-reset').onclick = () => { st.draftHotkeys = { ...DEFAULT_HOTKEYS }; st.recordingHk = null; renderHotkeysEditor(); };
  $('sel-mode').onchange = $('chk-same-dir').onchange = () => { syncUI(); scheduleSave(); };
  document.querySelectorAll('input[name="structure"]').forEach((r) => (r.onchange = () => { syncUI(); scheduleSave(); }));
  ['inp-target-value', 'inp-min-part-faces', 'inp-suffix'].forEach((id) => ($(id).oninput = scheduleSave));
  ['sel-target-unit', 'sel-format'].forEach((id) => ($(id).onchange = scheduleSave));
  document.querySelectorAll('#panel-mode-size .m3-chip').forEach((c) => (c.onclick = () => { $('inp-target-value').value = c.dataset.size; $('sel-target-unit').value = c.dataset.unit; scheduleSave(); }));
  $('rng-ratio').oninput = () => { $('inp-ratio').value = Number($('rng-ratio').value).toFixed(2); scheduleSave(); };
  $('inp-ratio').oninput = () => { $('rng-ratio').value = Math.max(0.01, Math.min(1, Number($('inp-ratio').value) || 0.5)).toFixed(2); scheduleSave(); };
  $('btn-pick-output-dir').onclick = async () => { const d = await open({ directory: true, title: '选择输出文件夹' }); if (d) { $('inp-output-dir').value = d; scheduleSave(); } };
  $('log-drawer-header').onclick = (e) => { if (e.target.id !== 'btn-clear-log') $('log-drawer').classList.toggle('collapsed'); };
  $('btn-clear-log').onclick = () => { $('log-body').innerHTML = ''; $('log-live-status').textContent = t('dyn.logCleared'); };
  $('btn-summary-x').onclick = $('btn-summary-ok').onclick = () => $('modal-summary').classList.add('hidden');
  $('btn-summary-open').onclick = () => locate(st.lastOut);
  $('sel-language').onchange = () => applyLanguage($('sel-language').value);
  $('chk-pc-fx').onchange = syncPcFxSubState;
  const closeSettingsCancel = () => {
    st.recordingHk = null;
    if (st.prevSettingsLang && st.prevSettingsLang !== st.cfg.language) {
      applyLanguage(st.prevSettingsLang);
    }
    st.prevSettingsLang = null;
    $('modal-settings').classList.add('hidden');
  };
  $('btn-settings-x').onclick = $('btn-settings-cancel').onclick = closeSettingsCancel;
  $('btn-copy-mcp').onclick = async () => { await navigator.clipboard.writeText($('mcp-snippet-box').textContent || '').catch(() => {}); $('btn-copy-mcp').textContent = t('dyn.copied'); setTimeout(() => ($('btn-copy-mcp').textContent = t('set.copyMcp')), 1500); };
  $('btn-browse-blender').onclick = async () => { const s = await open({ title: 'Select blender.exe', filters: [{ name: 'Blender', extensions: ['exe'] }] }); if (!s) return; $('inp-blender-path').value = s; const i = await invoke('validate_blender_path', { path: s }); $('settings-blender-msg').textContent = i.valid ? `✓ ${i.version}` : `✗ ${i.message}`; };
  $('btn-autodetect-blender').onclick = async () => { const i = await invoke('detect_blender', { preferredPath: null }); if (i.valid) $('inp-blender-path').value = i.path; $('settings-blender-msg').textContent = i.valid ? `✓ ${i.version}` : `✗ ${i.message}`; };
  $('btn-settings-save').onclick = async () => {
    const p = $('inp-blender-path').value.trim();
    const prevRepo = st.cfg.github_repo || '';
    if (p) { const i = await invoke('validate_blender_path', { path: p }); setBlender(i); if (!i.valid) return ($('settings-blender-msg').textContent = `✗ ${i.message}`); }
    st.cfg = {
      ...collectCfg(),
      blender_path: st.blender.path || p,
      language: $('sel-language').value === 'en' ? 'en' : 'zh-CN',
      point_cloud_fx: $('chk-pc-fx').checked,
      point_cloud_style: $('sel-pc-style').value === 'night' ? 'night' : 'adaptive',
      point_cloud_speed: ['fast', 'standard', 'cinematic'].includes($('sel-pc-speed').value) ? $('sel-pc-speed').value : 'standard',
      github_repo: $('inp-github-repo').value.trim(),
      hotkeys: { ...st.draftHotkeys },
    };
    st.prevSettingsLang = null;
    syncPointCloudOptionsToViewer();
    applyLanguage(st.cfg.language);
    syncHotkeyLabels();
    await invoke('save_settings', { settings: st.cfg }).catch(() => {}); st.recordingHk = null; $('modal-settings').classList.add('hidden'); loadMatCapsOnce(true);
    if (st.cfg.github_repo && st.cfg.github_repo !== prevRepo) checkAppUpdate({ silent: true });
  };
  $('btn-update-pill').onclick = () => openUpdateModal();
  $('btn-check-update').onclick = () => checkAppUpdate({ silent: false, repoOverride: $('inp-github-repo').value.trim() });
  const closeUpdateModal = () => { if (!st.installingUpdate) $('modal-update').classList.add('hidden'); };
  $('btn-update-x').onclick = $('btn-update-later').onclick = closeUpdateModal;
  $('btn-update-install').onclick = installAppUpdate;

  // Render & LAN Farm events
  $('r-sel-render-mode').onchange = syncRenderModeUI;
  $('r-btn-add-blend').onclick = async () => { const s = await open({ multiple: true, title: '选择 .blend 工程或 3D 模型', filters: [{ name: 'Blender / 3D 模型', extensions: MODEL_EXTS }] }); if (s) await addBlendRenderPaths(Array.isArray(s) ? s : [s]); };

  // Page 4: FBX Material Migration & Export events
  $('fbx-btn-pick').onclick = async () => { const s = await open({ title: '选择 .blend 工程', filters: [{ name: 'Blender 工程', extensions: ['blend'] }] }); if (s) setFbxSource(s); };
  $('fbx-btn-clear').onclick = () => { if (!st.fbx.busy) { st.fbx = { sourcePath: '', outDir: '', stem: '', preview: null, exportRes: null, busy: false }; $('fbx-inp-out-dir').value = ''; $('fbx-mat-list').innerHTML = '<div class="helper-note">点击「1. 迁移材质并生成预览」后显示每个材质的迁移通道与移除节点组。</div>'; $('fbx-footer-status').textContent = '未选择 .blend 文件'; syncFbxUI(); } };
  $('fbx-btn-pick-dir').onclick = async () => { const d = await open({ directory: true, title: '选择 FBX 套件导出父目录' }); if (d) { st.fbx.outDir = d; $('fbx-inp-out-dir').value = d; } };
  $('fbx-btn-preview').onclick = runFbxPreview;
  $('fbx-btn-export').onclick = runFbxConfirmExport;
  $('fbx-btn-open-bundle').onclick = () => st.fbx.exportRes?.bundle_dir && locate(st.fbx.exportRes.bundle_dir);
  $('r-btn-clear').onclick = () => { if (!st.renderRunning) { st.renderItems = []; renderBlendList(); } };
  $('r-btn-start').onclick = startOrStopBlendRender;
  $('r-chk-same-dir').onchange = () => { const d = $('r-chk-same-dir').checked; $('r-inp-out-dir').disabled = $('r-btn-pick-dir').disabled = d; };
  $('r-btn-pick-dir').onclick = async () => { const d = await open({ directory: true, title: '选择输出文件夹' }); if (d) $('r-inp-out-dir').value = d; };
  $('r-log-header').onclick = (e) => { if (e.target.id !== 'r-btn-clear-log') $('r-log-drawer').classList.toggle('collapsed'); };
  $('r-btn-clear-log').onclick = () => { $('r-log-body').innerHTML = ''; $('r-log-status').textContent = t('dyn.logCleared'); };
  const pushLanHost = async () => { st.lanSelf = await invoke('set_lan_worker_config', { enabled: $('r-chk-lan-host').checked, pin: $('r-inp-host-pin').value.trim() }); updateLanHostInfo(); };
  $('r-chk-lan-host').onchange = $('r-inp-host-pin').onchange = pushLanHost;
  $('r-btn-copy-cli').onclick = async () => {
    const pin = $('r-inp-host-pin').value.trim();
    const cmd = `mesh-mate.exe --render-node${pin ? ` --pin ${pin}` : ''}`;
    await navigator.clipboard.writeText(cmd).catch(() => {});
    $('r-btn-copy-cli').textContent = t('dyn.copied'); setTimeout(() => ($('r-btn-copy-cli').textContent = t('r.copyCli')), 1500);
  };
  $('r-btn-scan-lan').onclick = () => scanLanPeersSilent(true);
  $('lwb-stop').onclick = () => invoke('cancel_blend_render').catch((e) => rLog(String(e), 'err'));
  const closeLanIp = () => $('modal-lan-ip').classList.add('hidden');
  $('r-btn-add-ip').onclick = () => { $('lan-ip-msg').textContent = '提示：对方需打开 MeshMate 开启“开放本机接收”或运行 mesh-mate.exe --render-node'; $('modal-lan-ip').classList.remove('hidden'); $('inp-lan-ip').focus(); };
  $('btn-lan-ip-x').onclick = $('btn-lan-ip-cancel').onclick = closeLanIp;
  $('btn-lan-ip-ok').onclick = async () => {
    const ip = $('inp-lan-ip').value.trim(), port = parseInt($('inp-lan-port').value, 10) || 45822;
    if (!ip) return;
    $('lan-ip-msg').textContent = `正在探测 ${ip}:${port}...`;
    try {
      const peer = await invoke('add_manual_lan_peer', { ip, port });
      st.selectedNodes.add(peer.node_id); closeLanIp(); await refreshLanPeers();
      rLog(`✓ 已添加局域网节点 ${peer.hostname} (${peer.ip}:${peer.tcp_port} · ${peer.gpu_name})`, 'ok');
    } catch (e) { $('lan-ip-msg').textContent = `✗ ${e}`; }
  };

  // Global click & keyboard dispatcher
  document.addEventListener('click', (e) => { if (!$('row-context-menu').contains(e.target)) hideCtx(); if (!e.target.closest('.v-pop-wrap')) hideViewerPops(); });
  window.addEventListener('blur', () => { hideCtx(); hideViewerPops(); });
  document.addEventListener('keydown', (e) => {
    if (st.recordingHk) {
      e.preventDefault(); e.stopPropagation();
      if (e.key === 'Escape') { st.recordingHk = null; return renderHotkeysEditor(); }
      const c = eventToCombo(e); if (c) { st.draftHotkeys[st.recordingHk] = c; st.recordingHk = null; renderHotkeysEditor(); }
      return;
    }
    if (e.target.tagName === 'INPUT' || e.target.tagName === 'SELECT') return;
    if (e.key === 'Escape') { if (viewer?.modalOp) return viewer.cancelModalTransform(); hideCtx(); hideViewerPops(); closeMulti(); closeCustom(); closeLanIp(); closeUpdateModal(); if (viewer?.measureMode) $('v-btn-measure').click(); return; }
    if (st.page === 'decimate' && e.key === 'Delete') return removeSel();
    if (st.page === 'viewer' && viewer) {
      if (viewer.modalOp) { if (e.key === 'Enter') return viewer.commitModalTransform(); if (['x', 'y', 'z'].includes(e.key.toLowerCase())) return viewer.setModalAxis(e.key.toLowerCase()); }
      const c = eventToCombo(e); if (!c) return;
      const m = (a) => getHk(a) === c;
      if (m('toggle_ortho')) { e.preventDefault(); $('v-btn-ortho').click(); }
      else if (m('measure_undo') || c === 'Ctrl+KeyZ') { if (viewer.undo()) e.preventDefault(); }
      else if (c === 'Ctrl+KeyY' || c === 'Ctrl+Shift+KeyZ') { if (viewer.redo()) e.preventDefault(); }
      else if (m('grab')) { e.preventDefault(); viewer.beginModalTransform('grab'); }
      else if (m('rotate')) { e.preventDefault(); viewer.beginModalTransform('rotate'); }
      else if (m('scale')) { e.preventDefault(); viewer.beginModalTransform('scale'); }
      else if (m('duplicate')) { e.preventDefault(); viewer.duplicateLayer(undefined, true); }
      else if (m('reset_pos')) { e.preventDefault(); viewer.resetTransform('pos'); }
      else if (m('reset_rot')) { e.preventDefault(); viewer.resetTransform('rot'); }
      else if (m('reset_scale')) { e.preventDefault(); viewer.resetTransform('scale'); }
      else if (m('toggle_n_panel')) { e.preventDefault(); $('vl-n-toggle').click(); }
      else if (m('blink_compare') && viewer.comparePair) { e.preventDefault(); viewer.switchCompare(viewer.comparePair.showing === 'orig' ? 'dec' : 'orig'); }
      else ['front', 'back', 'right', 'left', 'top', 'bottom', 'home', 'iso'].forEach((v) => { if (m(`view_${v}`)) viewer.setStandardView(v); });
    }
  });
}

(async () => {
  bindAllEvents();
  try { st.cfg = { ...st.cfg, ...(await invoke('load_settings')) }; } catch {}
  applyCfg(st.cfg);
  switchPage('viewer');
  try { const i = await invoke('detect_blender', { preferredPath: st.cfg.blender_path || null }); setBlender(i); log(i.valid ? `就绪：检测到 ${i.version}` : i.message, i.valid ? '' : 'err'); if (i.valid) loadMatCapsOnce(true); } catch (e) { log(`检测 Blender 失败: ${e}`, 'err'); }
  await listen('decimate-event', (e) => onDecimateEvent(e.payload));
  await listen('blend-render-event', (e) => onBlendRenderEvent(e.payload));
  await getCurrentWebview().onDragDropEvent(({ payload: p }) => {
    const over = p.type === 'over' || p.type === 'enter';
    const ovId = st.page === 'viewer' ? 'viewer-drop-overlay' : (st.page === 'render' ? 'r-drop-overlay' : (st.page === 'fbx' ? 'fbx-drop-overlay' : 'drop-overlay'));
    $(ovId)?.classList.toggle('hidden', !over);
    if (p.type === 'drop') {
      if (st.page === 'render') { if (!st.renderRunning) addBlendRenderPaths(p.paths); }
      else if (st.page === 'fbx') { const b = p.paths.find((x) => x.toLowerCase().endsWith('.blend')); if (b && !st.fbx.busy) setFbxSource(b); }
      else if (!st.running) addPaths(p.paths);
    }
  });
  renderTable(); renderBlendList(); syncRenderModeUI(); syncFbxUI(); refreshLanPeers();
  setInterval(() => { if (st.page === 'render' && !st.renderRunning) refreshLanPeers(); }, 3000);
  setTimeout(() => checkAppUpdate({ silent: true }), 1800);
})();
