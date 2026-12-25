/**
 * MeshMate v5.3.0 — UI FX & Interactive Primitives Engine
 * Zero-dependency:
 *  1. XSS-safe Markdown Renderer (renderSafeMarkdown)
 *  2. Instant Frosted-Glass Tooltip Engine with Hotkey Pills (initTooltips)
 *  3. Dynamic Island Frosted-Glass Toast (showToast)
 *  4. Liquid Spring Sliding Segmented Indicator (initLiquidSegments / updateLiquidSegments)
 *  5. Linear Cursor-Follow Spotlight Glow (initSpotlightGlow)
 *  6. Frosted Command Palette Ctrl+K (createCommandPalette)
 */

// ===== 1. XSS-Safe Zero-Dependency Markdown Renderer =====
function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function renderInlineMarkdown(escapedText) {
  const tokens = [];
  const stash = (html) => { const idx = tokens.length; tokens.push(html); return `\u0000TOK${idx}\u0000`; };
  // Protect inline code spans & safe links before bold/italic so underscores in URLs are never mangled
  let s = escapedText.replace(/`([^`\n]+)`/g, (_, code) => stash(`<code>${code}</code>`));
  s = s.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (_, label, url) =>
    stash(`<a href="${url}" target="_blank" rel="noopener noreferrer">${label}</a>`));
  s = s.replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>')
       .replace(/__([^_\n]+)__/g, '<strong>$1</strong>')
       .replace(/(^|[^\w*])\*([^*\n]+)\*(?!\*)/g, '$1<em>$2</em>')
       .replace(/(^|[^\w_])_([^_\n]+)_(?!_)/g, '$1<em>$2</em>');
  return s.replace(/\u0000TOK(\d+)\u0000/g, (_, idx) => tokens[Number(idx)] || '');
}

export function renderSafeMarkdown(md) {
  const raw = String(md ?? '').replace(/\r\n?/g, '\n').trim();
  if (!raw) return '';

  const lines = raw.split('\n');
  const out = [];
  let inUl = false;
  let inOl = false;
  let inCode = false;
  let codeLines = [];
  let paraLines = [];

  const flushPara = () => {
    if (!paraLines.length) return;
    out.push(`<p>${paraLines.map((l) => renderInlineMarkdown(escapeHtml(l))).join('<br/>')}</p>`);
    paraLines = [];
  };
  const closeLists = () => {
    if (inUl) { out.push('</ul>'); inUl = false; }
    if (inOl) { out.push('</ol>'); inOl = false; }
  };

  for (const line of lines) {
    const trimmed = line.trim();

    if (/^```/.test(trimmed)) {
      flushPara();
      closeLists();
      if (!inCode) {
        inCode = true;
        codeLines = [];
      } else {
        out.push(`<pre><code>${escapeHtml(codeLines.join('\n'))}</code></pre>`);
        inCode = false;
        codeLines = [];
      }
      continue;
    }

    if (inCode) {
      codeLines.push(line);
      continue;
    }

    if (!trimmed) {
      flushPara();
      closeLists();
      continue;
    }

    if (/^(?:---+|\*\*\*+|___+)$/.test(trimmed)) {
      flushPara();
      closeLists();
      out.push('<hr/>');
      continue;
    }

    const hMatch = trimmed.match(/^(#{1,4})\s+(.+)$/);
    if (hMatch) {
      flushPara();
      closeLists();
      const lvl = hMatch[1].length;
      out.push(`<h${lvl}>${renderInlineMarkdown(escapeHtml(hMatch[2].trim()))}</h${lvl}>`);
      continue;
    }

    const bqMatch = trimmed.match(/^>\s?(.*)$/);
    if (bqMatch) {
      flushPara();
      closeLists();
      out.push(`<blockquote>${renderInlineMarkdown(escapeHtml(bqMatch[1]))}</blockquote>`);
      continue;
    }

    const ulMatch = trimmed.match(/^[-*+]\s+(.+)$/);
    if (ulMatch) {
      flushPara();
      if (inOl) { out.push('</ol>'); inOl = false; }
      if (!inUl) { out.push('<ul>'); inUl = true; }
      out.push(`<li>${renderInlineMarkdown(escapeHtml(ulMatch[1]))}</li>`);
      continue;
    }

    const olMatch = trimmed.match(/^\d+\.\s+(.+)$/);
    if (olMatch) {
      flushPara();
      if (inUl) { out.push('</ul>'); inUl = false; }
      if (!inOl) { out.push('<ol>'); inOl = true; }
      out.push(`<li>${renderInlineMarkdown(escapeHtml(olMatch[1]))}</li>`);
      continue;
    }

    closeLists();
    paraLines.push(trimmed);
  }

  if (inCode) {
    out.push(`<pre><code>${escapeHtml(codeLines.join('\n'))}</code></pre>`);
  }
  flushPara();
  closeLists();
  return out.join('\n');
}

// ===== 2. Custom Instant Frosted-Glass Tooltip Engine =====
let tipEl = null;
let tipTimer = null;
let tipTarget = null;
let tipGetHk = () => '';

function ensureTipEl() {
  if (tipEl) return tipEl;
  tipEl = document.createElement('div');
  tipEl.id = 'mm-tooltip';
  tipEl.className = 'mm-tooltip';
  tipEl.setAttribute('role', 'tooltip');
  document.body.appendChild(tipEl);
  return tipEl;
}

export function hideTooltip() {
  clearTimeout(tipTimer);
  tipTimer = null;
  tipTarget = null;
  if (tipEl) tipEl.classList.remove('show');
}

export function computeTooltipPosition(rect, tw, th, vw, vh, pad = 8, gap = 8) {
  let x = rect.left + rect.width / 2 - tw / 2;
  x = Math.max(pad, Math.min(Math.max(pad, vw - tw - pad), x));

  // Default ABOVE the icon; flip below only if there isn't room above
  let y = rect.top - th - gap;
  if (y < pad) y = rect.bottom + gap;
  y = Math.max(pad, Math.min(Math.max(pad, vh - th - pad), y));
  return { x: Math.round(x), y: Math.round(y) };
}

function positionTooltip(target) {
  if (!tipEl || !target || !document.body.contains(target)) return hideTooltip();
  const rect = target.getBoundingClientRect();
  if (rect.width === 0 && rect.height === 0) return hideTooltip();
  const { x, y } = computeTooltipPosition(rect, tipEl.offsetWidth, tipEl.offsetHeight, window.innerWidth, window.innerHeight);
  tipEl.style.transform = `translate3d(${x}px, ${y}px, 0)`;
}

function renderTooltipFor(target) {
  const el = ensureTipEl();
  // Automatically migrate any native title -> data-tip to eliminate OS tooltips
  const rawTitle = target.getAttribute('title');
  if (rawTitle) {
    target.dataset.tip = rawTitle;
    target.removeAttribute('title');
  }
  const text = (target.dataset.tip || '').trim();
  const hkAction = target.dataset.tipHk || '';
  const hkLabel = target.dataset.tipKbd || (hkAction ? tipGetHk(hkAction) : '');
  if (!text && !hkLabel) return hideTooltip();

  el.innerHTML = '';
  if (text) {
    const span = document.createElement('span');
    span.className = 'mm-tip-text';
    span.textContent = text;
    el.appendChild(span);
  }
  if (hkLabel) {
    const kbd = document.createElement('kbd');
    kbd.className = 'mm-tip-hk';
    kbd.textContent = hkLabel;
    el.appendChild(kbd);
  }
  el.classList.toggle('multiline', text.includes('\n'));
  el.classList.add('show');
  positionTooltip(target);
}

export function initTooltips({ getHotkeyLabel } = {}) {
  if (typeof getHotkeyLabel === 'function') tipGetHk = getHotkeyLabel;
  ensureTipEl();

  // Proactively migrate existing static titles on startup
  document.querySelectorAll('[title]').forEach((el) => {
    const val = el.getAttribute('title');
    if (val) {
      el.dataset.tip = val;
      el.removeAttribute('title');
    }
  });

  document.addEventListener('pointerover', (e) => {
    const target = e.target?.closest?.('[data-tip], [title], [data-tip-hk], [data-tip-kbd]');
    if (!target) {
      hideTooltip();
      return;
    }
    if (target.getAttribute('title')) {
      target.dataset.tip = target.getAttribute('title');
      target.removeAttribute('title');
    }
    if (target === tipTarget) return;
    hideTooltip();
    tipTarget = target;
    tipTimer = setTimeout(() => {
      if (tipTarget === target) renderTooltipFor(target);
    }, 100);
  }, true);

  document.addEventListener('pointerout', (e) => {
    if (!tipTarget) return;
    const rel = e.relatedTarget;
    if (rel && tipTarget.contains(rel)) return;
    const nextTarget = rel?.closest?.('[data-tip], [title], [data-tip-hk], [data-tip-kbd]');
    if (nextTarget === tipTarget) return;
    hideTooltip();
  }, true);

  document.addEventListener('pointerdown', hideTooltip, true);
  window.addEventListener('blur', hideTooltip);
  window.addEventListener('scroll', hideTooltip, true);
}

// ===== 3. Dynamic Island Frosted-Glass Toast =====
let toastEl = null;
let toastTid = null;

const TOAST_ICONS = {
  info: '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><circle cx="10" cy="10" r="7.5"/><path d="M10 9v4.5M10 6.5h.01"/></svg>',
  success: '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="10" cy="10" r="7.5"/><path d="M6.8 10.2l2.1 2.2 4.3-4.6"/></svg>',
  warn: '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M10 3.2L17.6 16.4H2.4L10 3.2z"/><path d="M10 8v3.6M10 14h.01"/></svg>',
  error: '<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="10" cy="10" r="7.5"/><path d="M7.4 7.4l5.2 5.2M12.6 7.4l-5.2 5.2"/></svg>',
};

export function showToast(msg, kind = 'info', durationMs = 2200) {
  if (!msg) return;
  if (!toastEl) {
    toastEl = document.createElement('div');
    toastEl.id = 'mm-toast';
    toastEl.className = 'mm-toast';
    toastEl.setAttribute('role', 'status');
    toastEl.setAttribute('aria-live', 'polite');
    document.body.appendChild(toastEl);
  }
  const k = TOAST_ICONS[kind] ? kind : 'info';
  toastEl.className = `mm-toast kind-${k}`;
  toastEl.innerHTML = `<span class="mm-toast-ic">${TOAST_ICONS[k]}</span><span class="mm-toast-msg"></span>`;
  toastEl.querySelector('.mm-toast-msg').textContent = String(msg);

  // Trigger fresh spring pop animation
  void toastEl.offsetWidth;
  toastEl.classList.add('show');

  clearTimeout(toastTid);
  toastTid = setTimeout(() => {
    toastEl?.classList.remove('show');
  }, Math.max(900, durationMs));
}

// ===== 4. Liquid Spring Sliding Indicator for .m3-seg =====
let segResizeObserver = null;

function syncSingleSegment(seg) {
  if (!seg) return;
  let thumb = seg.querySelector(':scope > .m3-seg-thumb');
  if (!thumb) {
    thumb = document.createElement('span');
    thumb.className = 'm3-seg-thumb';
    thumb.setAttribute('aria-hidden', 'true');
    seg.insertBefore(thumb, seg.firstChild);
  }
  const active = seg.querySelector(':scope > button.active');
  if (!active || active.offsetWidth === 0) {
    thumb.style.opacity = '0';
    return;
  }
  thumb.style.opacity = '1';
  thumb.style.width = `${active.offsetWidth}px`;
  thumb.style.height = `${active.offsetHeight}px`;
  thumb.style.transform = `translate3d(${active.offsetLeft}px, ${active.offsetTop}px, 0)`;
}

export function updateLiquidSegments(root = document) {
  root.querySelectorAll('.m3-seg').forEach((seg) => syncSingleSegment(seg));
}

export function initLiquidSegments() {
  if (!segResizeObserver && typeof ResizeObserver !== 'undefined') {
    segResizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.target.classList.contains('m3-seg')) syncSingleSegment(entry.target);
      }
    });
  }
  document.querySelectorAll('.m3-seg').forEach((seg) => {
    syncSingleSegment(seg);
    segResizeObserver?.observe(seg);
  });
  window.addEventListener('resize', () => updateLiquidSegments());
}

// ===== 5. Linear Cursor-Follow Spotlight Glow =====
const SPOT_SELECTOR = '.v-dock-pill, .m3-seg, .r-card, .m3-card';

export function initSpotlightGlow() {
  let activeEl = null;
  let rafPending = false;
  let lastX = 0;
  let lastY = 0;

  const flush = () => {
    rafPending = false;
    if (!activeEl) return;
    const rect = activeEl.getBoundingClientRect();
    activeEl.style.setProperty('--mx', `${(lastX - rect.left).toFixed(1)}px`);
    activeEl.style.setProperty('--my', `${(lastY - rect.top).toFixed(1)}px`);
  };

  document.addEventListener('pointermove', (e) => {
    const target = e.target?.closest?.(SPOT_SELECTOR) || null;
    if (target !== activeEl) {
      if (activeEl) activeEl.removeAttribute('data-spot');
      activeEl = target;
      if (activeEl) activeEl.setAttribute('data-spot', '1');
    }
    if (!activeEl) return;
    lastX = e.clientX;
    lastY = e.clientY;
    if (!rafPending) {
      rafPending = true;
      requestAnimationFrame(flush);
    }
  }, { passive: true });

  window.addEventListener('blur', () => {
    if (activeEl) {
      activeEl.removeAttribute('data-spot');
      activeEl = null;
    }
  });
}

// ===== 6. Command Palette (Ctrl+K) =====
function fuzzyScore(query, text) {
  if (!query) return 1;
  const q = query.toLowerCase().trim();
  const s = text.toLowerCase();
  const idx = s.indexOf(q);
  if (idx >= 0) return 100 - Math.min(idx, 50) + (q.length / Math.max(1, s.length)) * 20;
  // Subsequence match
  let qi = 0;
  let bonus = 0;
  let prev = -2;
  for (let i = 0; i < s.length && qi < q.length; i++) {
    if (s[i] === q[qi]) {
      if (i === prev + 1) bonus += 6;
      prev = i;
      qi++;
    }
  }
  return qi === q.length ? 20 + bonus : 0;
}

export function createCommandPalette({ getCommands, getHotkeyLabel }) {
  const modal = document.getElementById('modal-cmd');
  const input = document.getElementById('cmd-input');
  const listEl = document.getElementById('cmd-list');
  const emptyEl = document.getElementById('cmd-empty');
  if (!modal || !input || !listEl) {
    return { open() {}, close() {}, toggle() {}, isOpen: () => false };
  }

  let filtered = [];
  let activeIdx = 0;

  const isOpen = () => !modal.classList.contains('hidden');

  const renderList = () => {
    const q = input.value.trim();
    const all = getCommands() || [];
    if (!q) {
      filtered = all;
    } else {
      filtered = all
        .map((cmd) => {
          const hay = `${cmd.label || ''} ${cmd.category || ''} ${cmd.keywords || ''}`;
          return { cmd, score: fuzzyScore(q, hay) };
        })
        .filter((x) => x.score > 0)
        .sort((a, b) => b.score - a.score)
        .map((x) => x.cmd);
    }

    if (activeIdx >= filtered.length) activeIdx = Math.max(0, filtered.length - 1);
    listEl.innerHTML = '';
    emptyEl?.classList.toggle('hidden', filtered.length > 0);

    filtered.forEach((cmd, idx) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = `cmd-item${idx === activeIdx ? ' active' : ''}`;
      const hk = cmd.kbd || (cmd.hk && getHotkeyLabel ? getHotkeyLabel(cmd.hk) : '');
      btn.innerHTML = `
        <span class="cmd-item-ic">${cmd.icon || ''}</span>
        <span class="cmd-item-main">
          <span class="cmd-item-title"></span>
          ${cmd.category ? '<span class="cmd-item-cat"></span>' : ''}
        </span>
        ${cmd.state ? `<span class="cmd-item-state"></span>` : ''}
        ${hk ? `<kbd class="cmd-item-hk"></kbd>` : ''}
      `;
      btn.querySelector('.cmd-item-title').textContent = cmd.label;
      if (cmd.category) btn.querySelector('.cmd-item-cat').textContent = cmd.category;
      if (cmd.state) btn.querySelector('.cmd-item-state').textContent = cmd.state;
      if (hk) btn.querySelector('.cmd-item-hk').textContent = hk;
      btn.onmouseenter = () => {
        if (activeIdx === idx) return;
        listEl.querySelector('.cmd-item.active')?.classList.remove('active');
        activeIdx = idx;
        btn.classList.add('active');
      };
      btn.onclick = () => executeIdx(idx);
      listEl.appendChild(btn);
    });
  };

  const scrollActiveIntoView = () => {
    const el = listEl.children[activeIdx];
    el?.scrollIntoView({ block: 'nearest' });
  };

  const close = () => {
    modal.classList.add('hidden');
  };

  const executeIdx = (idx) => {
    const cmd = filtered[idx];
    if (!cmd) return;
    close();
    try { cmd.run?.(); } catch {}
  };

  const open = () => {
    hideTooltip();
    input.value = '';
    activeIdx = 0;
    modal.classList.remove('hidden');
    renderList();
    requestAnimationFrame(() => input.focus());
  };

  const toggle = () => (isOpen() ? close() : open());

  input.addEventListener('input', () => {
    activeIdx = 0;
    renderList();
  });

  input.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (filtered.length) {
        activeIdx = (activeIdx + 1) % filtered.length;
        renderList();
        scrollActiveIntoView();
      }
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (filtered.length) {
        activeIdx = (activeIdx - 1 + filtered.length) % filtered.length;
        renderList();
        scrollActiveIntoView();
      }
    } else if (e.key === 'Enter') {
      e.preventDefault();
      executeIdx(activeIdx);
    }
  });

  modal.addEventListener('mousedown', (e) => {
    if (e.target === modal) close();
  });

  return { open, close, toggle, isOpen };
}
