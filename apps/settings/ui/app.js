// SPDX-License-Identifier: GPL-3.0-or-later
'use strict';

const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);

const state = {
  page: 'library',
  version: '',
  cli: true,
  engine: true,
  starting: false,
  status: null,
  displays: [],
  library: [],
  thumbs: new Map(),
  busy: new Set(),
  autostart: null,
  fps: {},
  rendered: '',
};

// ---------- small helpers ----------
const $ = (sel, root = document) => root.querySelector(sel);
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const ICON = {
  check: '<svg viewBox="0 0 16 16"><path d="M3.5 8.5 6.5 11.5 12.5 4.5"/></svg>',
  more: '<svg viewBox="0 0 16 16"><circle class="fill" cx="3.5" cy="8" r="1.2"/><circle class="fill" cx="8" cy="8" r="1.2"/><circle class="fill" cx="12.5" cy="8" r="1.2"/></svg>',
  add: '<svg viewBox="0 0 16 16"><path d="M8 3v10M3 8h10"/></svg>',
  chevron: '<svg viewBox="0 0 16 16"><path d="M4.5 6.5 8 10l3.5-3.5"/></svg>',
  folder: '<svg viewBox="0 0 16 16"><path d="M2 4.5c0-.8.6-1.5 1.5-1.5h2.8l1.5 1.5h4.7c.8 0 1.5.7 1.5 1.5v5.5c0 .8-.7 1.5-1.5 1.5h-9c-.9 0-1.5-.7-1.5-1.5z"/></svg>',
  file: '<svg viewBox="0 0 16 16"><path d="M4 2h5l3.5 3.5V13c0 .6-.4 1-1 1H4c-.6 0-1-.4-1-1V3c0-.6.4-1 1-1z"/><path d="M9 2v3.5h3.5"/></svg>',
  all: '<svg viewBox="0 0 16 16"><rect x="1.5" y="3" width="6" height="5" rx="1"/><rect x="8.5" y="3" width="6" height="5" rx="1"/><path d="M4.5 11h7"/></svg>',
  monitor: '<svg viewBox="0 0 16 16"><rect x="2" y="2.5" width="12" height="8.5" rx="1.3"/><path d="M5.5 13.5h5"/></svg>',
  trash: '<svg viewBox="0 0 16 16"><path d="M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.6 8.5c0 .6.5 1 1 1h3.8c.5 0 1-.4 1-1l.6-8.5"/></svg>',
  warn: '<svg viewBox="0 0 20 20"><path d="M10 3 2.5 16.5h15z"/><path d="M10 8v4"/><circle class="fill" cx="10" cy="14.2" r=".8"/></svg>',
  error: '<svg viewBox="0 0 20 20"><circle cx="10" cy="10" r="7.25"/><path d="M7.5 7.5l5 5M12.5 7.5l-5 5"/></svg>',
  power: '<svg viewBox="0 0 20 20"><path d="M10 3v6.5"/><path d="M6 5.5a6 6 0 1 0 8 0"/></svg>',
  pause: '<svg viewBox="0 0 20 20"><rect x="5.5" y="4" width="3" height="12" rx="1"/><rect x="11.5" y="4" width="3" height="12" rx="1"/></svg>',
  play: '<svg viewBox="0 0 20 20"><path d="M6.5 4.5v11l9-5.5z"/></svg>',
  eye: '<svg viewBox="0 0 20 20"><path d="M2 10s3-5.5 8-5.5 8 5.5 8 5.5-3 5.5-8 5.5S2 10 2 10z"/><circle cx="10" cy="10" r="2.5"/></svg>',
  speed: '<svg viewBox="0 0 20 20"><path d="M3.5 14a6.5 6.5 0 1 1 13 0"/><path d="M10 14l3.2-4.2"/></svg>',
  pulse: '<svg viewBox="0 0 20 20"><path d="M2.5 10.5h3.5l2-5 4 9 2-4h3.5"/></svg>',
  apply: '<svg viewBox="0 0 16 16"><rect x="2" y="2.5" width="12" height="8.5" rx="1.3"/><path d="M4.5 9 7 6.5l1.5 1.5 1.5-1.5L12 9"/><path d="M5.5 13.5h5"/></svg>',
  link: '<svg viewBox="0 0 16 16"><path d="M9.5 2.5h4v4M13.5 2.5 8 8M12 9.5V13c0 .6-.4 1-1 1H3c-.6 0-1-.4-1-1V5c0-.6.4-1 1-1h3.5"/></svg>',
};

// ---------- engine calls ----------
class Quiet extends Error {}

const MESSAGES = {
  wallpaper_exists: '壁纸库里已经有相同 ID 的壁纸',
  wallpaper_active: '这张壁纸正在使用，请先换一张再移除',
  wallpaper_not_found: '找不到这张壁纸，壁纸库可能已经变化',
  monitor_not_found: '找不到这台显示器，显示器布局可能已经变化',
  unsupported_version: '这张壁纸需要更新版本的 Wispy',
  invalid_package: '这不是有效的 Wispy 壁纸包',
  daemon_start_failed: '引擎没有在 5 秒内启动',
};

async function call(op, extra = {}) {
  try {
    return await invoke('engine', { op: { op, ...extra } });
  } catch (e) {
    const msg = String(e?.message ?? e);
    if (e?.code === 'daemon_not_running') {
      setEngine(false);
      throw new Quiet();
    }
    if (e?.code === 'cli_missing') {
      state.cli = false;
      renderBanner();
      render(true);
      throw new Quiet();
    }
    throw new Error(MESSAGES[e?.code] || msg);
  }
}

async function act(fn) {
  try {
    return await fn();
  } catch (e) {
    if (!(e instanceof Quiet)) toast(e.message || String(e), true);
  }
}

function setEngine(running) {
  if (state.engine === running) return;
  state.engine = running;
  if (!running) {
    state.status = null;
    state.fps = {};
  }
  renderBanner();
  render(true);
  if (running) refresh();
}

async function refresh() {
  if (!state.cli || !state.engine) return;
  await act(async () => {
    const [status, displays, library] = await Promise.all([call('status'), call('displays'), call('list')]);
    state.status = status;
    state.displays = (displays || []).slice().sort((a, b) => a.id - b.id);
    state.library = (library || []).slice().sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'));
    sampleFps(status);
    render();
    loadThumbs();
  });
}

async function refreshStatus() {
  if (!state.cli || !state.engine) return;
  await act(async () => {
    state.status = await call('status');
    sampleFps(state.status);
    render();
  });
}

function sampleFps(status) {
  state.fps = Object.fromEntries((status?.outputs || []).map((o) => [o.monitor, o.recent_fps]));
}

// ---------- thumbnails ----------
let thumbQueue = Promise.resolve();
const thumbKeys = new Map();
function loadThumbs() {
  for (const w of state.library) {
    const key = JSON.stringify(w);
    if (thumbKeys.get(w.id)?.key === key && state.thumbs.has(w.id)) continue;
    const revision = { key };
    thumbKeys.set(w.id, revision);
    state.thumbs.set(w.id, null);
    thumbQueue = thumbQueue.then(async () => {
      try {
        const url = await invoke('thumbnail', { id: w.id, package: w.path, preview: w.preview_path ?? null });
        if (thumbKeys.get(w.id) !== revision) return;
        state.thumbs.set(w.id, url);
        document.querySelectorAll(`img[data-thumb="${CSS.escape(w.id)}"]`).forEach(setImg);
      } catch {
        if (thumbKeys.get(w.id) === revision) state.thumbs.delete(w.id);
      }
    });
  }
}
function setImg(img) {
  const url = state.thumbs.get(img.dataset.thumb);
  if (!url || img.src === url) return;
  img.onload = () => img.classList.add('loaded');
  img.src = url;
}
const thumbImg = (id) => (id ? `<img alt="" data-thumb="${esc(id)}">` : '');

// ---------- derived data ----------
function wallpaperFor(monitor) {
  const w = state.status?.config?.wallpaper;
  if (typeof w === 'string') return w || null;
  if (w && typeof w === 'object') return w[state.displays.find((d) => d.id === monitor || d.key === monitor)?.key ?? String(monitor)] || w.all || null;
  return null;
}
function monitorsUsing(id) {
  if (state.displays.length) return state.displays.filter((d) => wallpaperFor(d.id) === id).map((d) => d.id);
  const w = state.status?.config?.wallpaper;
  return typeof w === 'string' && w === id ? [0] : [];
}
const entry = (id) => state.library.find((w) => w.id === id);
const nameOf = (id) => entry(id)?.name ?? id;
const hz = (v) => (Math.abs(v - Math.round(v)) < 0.05 ? Math.round(v) : v.toFixed(2));
const displayLabel = (d) => `显示器 ${d.id}`;
function displayDetail(d) {
  const raw = d.name || '';
  return /^\\\\\.\\DISPLAY\d+$/i.test(raw) ? '' : raw;
}

// ---------- rendering ----------
const PAGES = { library: renderLibrary, displays: renderDisplays, settings: renderSettings, about: renderAbout };

function render(force = false, animate = false) {
  const page = $('#page');
  const html = PAGES[state.page]();
  if (!force && html === state.rendered) return;
  state.rendered = html;
  const scroll = page.scrollTop;
  page.innerHTML = html;
  page.scrollTop = animate ? 0 : scroll;
  if (animate) {
    page.classList.remove('enter');
    void page.offsetWidth;
    page.classList.add('enter');
  } else {
    page.querySelectorAll('.card, .mon').forEach((el) => (el.style.animation = 'none'));
  }
  page.querySelectorAll('img[data-thumb]').forEach(setImg);
  if (state.page === 'displays') layoutArrangement();
}

function head(title, subtitle, actions = '') {
  return `<div class="page-head"><div class="titles"><h1>${esc(title)}</h1>${subtitle ? `<div class="subtitle">${subtitle}</div>` : ''}</div>${actions}</div>`;
}

function offline(what) {
  if (!state.cli) {
    return `<div class="empty"><span class="orb"></span><div class="e-title">无法连接 Wispy</div><div>找不到命令行工具 wispy.exe，${esc(what)}暂时无法显示。</div></div>`;
  }
  return `<div class="empty"><span class="orb"></span><div class="e-title">引擎未运行</div><div>点击上方的“启动引擎”后即可查看${esc(what)}。</div></div>`;
}

function renderLibrary() {
  const ready = state.cli && state.engine;
  const count = state.library.length;
  const importBtn = `<button class="btn accent" data-action="import-menu" ${ready ? '' : 'disabled'}>${ICON.add}导入…</button>`;
  const sub = ready && state.status ? (count ? `${count} 张壁纸 · 点击卡片即可应用` : '把壁纸文件夹或 .wisp 文件拖进来') : '';
  let body;
  if (!ready) body = offline('壁纸库');
  else if (!state.status) body = '<div class="loading"><span class="spinner"></span>正在读取壁纸库…</div>';
  else if (!count) {
    body = `<div class="empty"><span class="orb"></span><div class="e-title">壁纸库还是空的</div>
      <div>把壁纸文件夹或 .wisp 文件拖到这里，或者从文件中导入。</div>
      <button class="btn accent" data-action="import-menu">${ICON.add}导入壁纸…</button></div>`;
  } else {
    const multi = state.displays.length > 1;
    body = `<div class="grid">${state.library
      .map((w, i) => {
        const using = monitorsUsing(w.id);
        const badge = using.length
          ? `<span class="badge">${ICON.check}${multi && using.length < state.displays.length ? `显示器 ${using.join('、')}` : '使用中'}</span>`
          : '';
        const author = w.author ? esc(w.author) : '未署名';
        return `<div class="card${using.length ? ' current' : ''}${state.busy.has(w.id) ? ' busy' : ''}" style="animation-delay:${Math.min(i, 12) * 28}ms"
            data-action="apply" data-id="${esc(w.id)}" tabindex="0" role="button" aria-label="应用 ${esc(w.name)}">
          <div class="thumb">${thumbImg(w.id)}${badge}
            <button class="more" data-action="card-menu" data-id="${esc(w.id)}" aria-label="更多操作" title="更多操作">${ICON.more}</button></div>
          <div class="meta"><div class="name" title="${esc(w.name)}">${esc(w.name)}</div><div class="author">${author}</div></div>
        </div>`;
      })
      .join('')}</div>`;
  }
  return head('壁纸库', sub, importBtn) + body;
}

function renderDisplays() {
  const ready = state.cli && state.engine;
  if (!ready) return head('显示器', '') + offline('显示器');
  if (!state.status) return head('显示器', '') + '<div class="loading"><span class="spinner"></span>正在读取显示器…</div>';
  const n = state.displays.length;
  const rows = state.displays
    .map((d) => {
      const id = wallpaperFor(d.id);
      const detail = displayDetail(d);
      const change = state.library.length
        ? `<button class="btn" data-action="monitor-menu" data-monitor="${d.id}">更换${ICON.chevron}</button>`
        : '';
      return `<div class="row mon-row">
        <div class="thumb-mini">${thumbImg(id)}</div>
        <div class="text"><div class="label">${displayLabel(d)}${d.primary ? '<span class="pill">主显示器</span>' : ''}</div>
          <div class="desc">${d.size[0]} × ${d.size[1]} · ${hz(d.refresh_hz)} Hz${detail ? ` · ${esc(detail)}` : ''}</div></div>
        <div class="wp" title="${esc(id ? nameOf(id) : '')}">${id ? esc(nameOf(id)) : '未设置壁纸'}</div>
        ${change}
      </div>`;
    })
    .join('');
  const mons = state.displays
    .map((d) => `<div class="mon${d.primary ? ' primary' : ''}" data-monitor="${d.id}">${thumbImg(wallpaperFor(d.id))}<div class="num">${d.id}</div></div>`)
    .join('');
  return (
    head('显示器', n ? `${n} 台显示器 · 下图按系统中的实际位置排列` : '没有检测到显示器') +
    `<div class="arrangement" id="arrangement">${mons}</div><h2>显示器详情</h2><div class="group">${rows}</div>`
  );
}

function layoutArrangement() {
  const box = $('#arrangement');
  if (!box || !state.displays.length) return;
  const rects = state.displays.map((d) => d.rect);
  const minX = Math.min(...rects.map((r) => r.left));
  const minY = Math.min(...rects.map((r) => r.top));
  const maxX = Math.max(...rects.map((r) => r.right));
  const maxY = Math.max(...rects.map((r) => r.bottom));
  const pad = 32;
  const W = box.clientWidth - pad * 2;
  const H = box.clientHeight - pad * 2;
  const s = Math.min(W / (maxX - minX), H / (maxY - minY));
  const ox = pad + (W - (maxX - minX) * s) / 2;
  const oy = pad + (H - (maxY - minY) * s) / 2;
  const gap = 3;
  state.displays.forEach((d) => {
    const el = box.querySelector(`.mon[data-monitor="${d.id}"]`);
    if (!el) return;
    el.style.left = `${ox + (d.rect.left - minX) * s + gap}px`;
    el.style.top = `${oy + (d.rect.top - minY) * s + gap}px`;
    el.style.width = `${(d.rect.right - d.rect.left) * s - gap * 2}px`;
    el.style.height = `${(d.rect.bottom - d.rect.top) * s - gap * 2}px`;
  });
}
new ResizeObserver(() => state.page === 'displays' && layoutArrangement()).observe(document.body);

function toggle(action, on, busy = false) {
  return `<button class="toggle${on ? ' on' : ''}${busy ? ' busy' : ''}" data-action="${action}" role="switch" aria-checked="${on}">
    <span class="toggle-label">${on ? '开' : '关'}</span><span class="switch"></span></button>`;
}

function renderSettings() {
  const ready = state.cli && state.engine;
  if (!ready) return head('设置', '') + offline('设置');
  const s = state.status;
  if (!s) return head('设置', '') + '<div class="loading"><span class="spinner"></span>正在读取设置…</div>';
  const c = s.config || {};
  const autostart = state.autostart ?? c.autostart;
  const fps = c.fps_cap ?? 0;
  const seg = [0, 30, 60, 120, 144]
    .map((v) => `<button class="${v === fps ? 'on' : ''}" data-action="fps" data-value="${v}">${v ? v : '跟随显示器'}</button>`)
    .join('');
  const outputs = (s.outputs || []).slice().sort((a, b) => a.monitor - b.monitor);
  const mem = s.working_set_bytes ? ` · 内存 ${Math.round(s.working_set_bytes / 1048576)} MB` : '';
  const engineRow = `<div class="row compact"><span class="ico">${ICON.pulse}</span>
      <div class="text"><div class="label"><span class="status-dot${s.paused ? ' paused' : ''}"></span>${s.paused ? '已暂停' : '正在运行'}</div></div>
      <div class="value">引擎版本 ${esc(s.version)}${mem}</div></div>`;
  const outRows = outputs
    .map((o) => {
      const f = state.fps[o.monitor];
      const hidden = o.paused != null && o.paused !== false;
      const value = o.error
        ? '出现错误'
        : s.paused || hidden
          ? '暂停中'
          : `${f != null ? f.toFixed(1) : '—'} fps<span style="color:var(--text-3)"> / 目标 ${hz(o.target_hz)}</span>`;
      return `<div class="row compact"><span class="ico">${ICON.monitor.replace('viewBox="0 0 16 16"', 'viewBox="0 0 16 16" style="width:20px;height:20px"')}</span>
        <div class="text"><div class="label">显示器 ${o.monitor}</div><div class="desc">${o.wallpaper ? esc(nameOf(o.wallpaper)) : '未设置壁纸'}</div></div>
        <div class="value">${value}</div></div>`;
    })
    .join('');
  return (
    head('设置', '') +
    `<div class="group">
      <div class="row"><span class="ico">${ICON.power}</span><div class="text"><div class="label">开机自启</div><div class="desc">登录 Windows 后自动在后台启动 Wispy</div></div>${toggle('autostart', !!autostart, state.busy.has('autostart'))}</div>
      <div class="row"><span class="ico">${ICON.eye}</span><div class="text"><div class="label">被遮挡时暂停</div><div class="desc">桌面被全屏或最大化窗口挡住时停止渲染，节省电量和显卡占用</div></div>${toggle('pause-hidden', !!c.pause_when_hidden, state.busy.has('pause-hidden'))}</div>
      <div class="row"><span class="ico">${ICON.speed}</span><div class="text"><div class="label">帧率上限</div><div class="desc">“跟随显示器”会按每台显示器的刷新率播放</div></div><div class="segmented" role="radiogroup">${seg}</div></div>
      <div class="row"><span class="ico">${s.paused ? ICON.play : ICON.pause}</span><div class="text"><div class="label">${s.paused ? '壁纸已暂停' : '壁纸正在播放'}</div><div class="desc">${s.paused ? '所有显示器上的动态壁纸都停在当前画面' : '暂停后壁纸停在当前画面，不再占用显卡'}</div></div>
        <button class="btn" data-action="pause" ${state.busy.has('pause') ? 'disabled' : ''}>${s.paused ? '继续' : '暂停'}</button></div>
    </div>
    <h2 style="margin-top:28px">引擎状态</h2>
    <div class="group">${engineRow}${outRows}</div>`
  );
}

function renderAbout() {
  const engine = state.status?.version ? ` · 引擎 ${esc(state.status.version)}` : '';
  return `<div class="about-hero" style="margin-top:6px"><span class="orb"></span><div><div class="app-name">Wispy</div>
      <div class="app-sub">分层动态桌面壁纸 · 版本 ${esc(state.version)}${engine}</div></div></div>
    <div class="group">
      <div class="row"><div class="text"><div class="label">开源许可</div>
        <div class="license" style="margin-top:6px">
          <p>Wispy 是自由软件。你可以依据自由软件基金会发布的 GNU 通用公共许可证第 3 版，或（由你选择）任何更新的版本，重新发布和修改它。</p>
          <p>发布 Wispy 是希望它有用，但不提供任何担保，也不提供适销性或特定用途适用性的暗示担保。详情请参阅许可证全文。</p>
          <p class="mono" style="margin:0">SPDX-License-Identifier: GPL-3.0-or-later</p>
        </div></div></div>
      <div class="row compact"><div class="text"><div class="label">项目主页</div><div class="desc">源代码、问题反馈和更新</div></div>
        <button class="btn" data-action="repo">github.com/BetterNiuNiu/wispy${ICON.link}</button></div>
    </div>`;
}

function renderBanner() {
  const el = $('#banner');
  if (!state.cli) {
    el.className = 'banner error';
    el.innerHTML = `<span class="b-icon">${ICON.error}</span><div class="b-text"><span class="b-title">找不到 wispy.exe</span><span class="b-msg">它应和本程序在同一个文件夹，请检查安装目录。</span></div>`;
    el.hidden = false;
  } else if (!state.engine) {
    el.className = 'banner';
    el.innerHTML = `<span class="b-icon">${ICON.warn}</span><div class="b-text"><span class="b-title">引擎未运行</span><span class="b-msg">壁纸现在没有播放。</span></div>
      <button class="btn accent" data-action="start" ${state.starting ? 'disabled' : ''}>${state.starting ? '<span class="spinner"></span>正在启动…' : '启动引擎'}</button>`;
    el.hidden = false;
  } else {
    el.hidden = true;
  }
}

// ---------- menus, dialogs, toasts ----------
let menuClose = null;
function showMenu(anchor, items, align = 'right') {
  hideMenu();
  const menu = $('#menu');
  menu.innerHTML = items
    .map((it, i) => {
      if (it === '-') return '<hr>';
      if (it.head) return `<div class="m-head">${esc(it.head)}</div>`;
      return `<button data-i="${i}" class="${it.danger ? 'danger' : ''}" ${it.disabled ? 'disabled' : ''} role="menuitem">${it.icon || ''}<span>${esc(it.label)}</span>${it.hint ? `<span class="hint">${esc(it.hint)}</span>` : ''}</button>`;
    })
    .join('');
  menu.hidden = false;
  const r = anchor.getBoundingClientRect();
  const m = menu.getBoundingClientRect();
  let x = align === 'right' ? r.right - m.width : r.left;
  let y = r.bottom + 4;
  if (y + m.height > innerHeight - 8) y = r.top - m.height - 4;
  x = Math.max(8, Math.min(x, innerWidth - m.width - 8));
  menu.style.left = `${x}px`;
  menu.style.top = `${Math.max(8, y)}px`;
  menu.style.transformOrigin = align === 'right' ? 'top right' : 'top left';
  anchor.classList.add('open');
  const onClick = (e) => {
    const b = e.target.closest('button[data-i]');
    if (b) {
      hideMenu();
      items[+b.dataset.i].run();
    } else if (!menu.contains(e.target)) hideMenu();
  };
  setTimeout(() => document.addEventListener('mousedown', onDown, true));
  function onDown(e) {
    if (!menu.contains(e.target)) hideMenu();
  }
  menu.onclick = onClick;
  menuClose = () => {
    document.removeEventListener('mousedown', onDown, true);
    anchor.classList.remove('open');
  };
  menu.querySelector('button:not(:disabled)')?.focus({ preventScroll: true });
}
function hideMenu() {
  $('#menu').hidden = true;
  menuClose?.();
  menuClose = null;
}

function confirmDialog({ title, text, ok, danger }) {
  return new Promise((resolve) => {
    const layer = $('#dialog-layer');
    layer.innerHTML = `<div class="dialog" role="dialog" aria-modal="true"><div class="d-body"><div class="d-title">${esc(title)}</div><div class="d-text">${esc(text)}</div></div>
      <div class="d-foot"><button class="btn ${danger ? 'danger' : 'accent'}" data-r="1">${esc(ok)}</button><button class="btn" data-r="0">取消</button></div></div>`;
    layer.hidden = false;
    const done = (v) => {
      layer.hidden = true;
      layer.innerHTML = '';
      document.removeEventListener('keydown', key, true);
      resolve(v);
    };
    const key = (e) => {
      if (e.key === 'Escape') { e.stopPropagation(); done(false); }
    };
    document.addEventListener('keydown', key, true);
    layer.onclick = (e) => {
      const b = e.target.closest('[data-r]');
      if (b) done(b.dataset.r === '1');
    };
    layer.querySelector('[data-r="0"]').focus();
  });
}

function toast(text, error = false) {
  const el = document.createElement('div');
  el.className = `toast${error ? ' error' : ''}`;
  el.innerHTML = `${error ? ICON.error.replace('0 0 20 20', '0 0 20 20') : ICON.check}<span>${esc(text)}</span>`;
  $('#toasts').append(el);
  setTimeout(() => {
    el.classList.add('out');
    setTimeout(() => el.remove(), 220);
  }, error ? 5200 : 2600);
}

// ---------- actions ----------
async function apply(id, monitor = null) {
  if (state.busy.has(id)) return;
  state.busy.add(id);
  render();
  await act(async () => {
    await call('apply', { id, monitor: state.displays.find((d) => d.id === monitor)?.key ?? monitor });
    toast(monitor ? `已在显示器 ${monitor} 上应用「${nameOf(id)}」` : `已应用「${nameOf(id)}」`);
  });
  state.busy.delete(id);
  await refresh();
  render();
}

async function remove(id) {
  const name = nameOf(id);
  const ok = await confirmDialog({
    title: `移除「${name}」？`,
    text: '这张壁纸会从壁纸库中删除，文件无法恢复。原始的壁纸文件夹或 .wisp 文件不受影响。',
    ok: '移除',
    danger: true,
  });
  if (!ok) return;
  await act(async () => {
    await call('remove', { id });
    thumbKeys.delete(id);
    state.thumbs.delete(id);
    toast(`已移除「${name}」`);
  });
  await refresh();
}

async function importPaths(paths) {
  if (!state.cli || !state.engine) {
    toast('请先启动引擎再导入壁纸', true);
    return;
  }
  for (const path of paths) {
    await act(async () => {
      const result = await call('import', { path, apply: false });
      state.thumbs.delete(result?.id);
      thumbKeys.delete(result?.id);
      await refresh();
      if (result?.apply_error) toast(`导入成功，但应用失败：${MESSAGES[result.apply_error.code] || result.apply_error.message}`, true);
      toast(`已导入「${nameOf(result?.id)}」`);
    });
  }
}

async function pickImport(directory) {
  const picked = await act(() =>
    T.dialog.open(
      directory
        ? { directory: true, multiple: false, title: '选择壁纸文件夹' }
        : { multiple: true, title: '选择 .wisp 壁纸文件', filters: [{ name: 'Wispy 壁纸', extensions: ['wisp'] }] },
    ),
  );
  if (!picked) return;
  await importPaths(Array.isArray(picked) ? picked : [picked]);
}

async function startEngine() {
  if (state.starting) return;
  state.starting = true;
  renderBanner();
  render(true);
  await act(async () => {
    await call('daemon_start');
    toast('引擎已启动');
  });
  state.starting = false;
  const env = await invoke('environment').catch(() => null);
  if (env) {
    state.cli = env.cli;
    if (env.engine) {
      state.engine = false;
      setEngine(true);
      return;
    }
  }
  renderBanner();
  render(true);
}

async function setting(key, fn) {
  state.busy.add(key);
  render();
  await act(fn);
  state.busy.delete(key);
  await refreshStatus();
  render(true);
}

function cardMenu(anchor, id) {
  const using = monitorsUsing(id);
  const items = [];
  if (state.displays.length > 1) {
    items.push({ label: '应用到所有显示器', icon: ICON.apply, run: () => apply(id) });
    items.push('-', { head: '仅应用到' });
    for (const d of state.displays) {
      items.push({
        label: `${displayLabel(d)}${d.primary ? '（主）' : ''}`,
        hint: `${d.size[0]}×${d.size[1]}`,
        icon: ICON.monitor,
        disabled: wallpaperFor(d.id) === id,
        run: () => apply(id, d.id),
      });
    }
  } else {
    items.push({ label: using.length ? '正在使用' : '设为壁纸', icon: using.length ? ICON.check : ICON.apply, disabled: !!using.length, run: () => apply(id) });
  }
  items.push('-', {
    label: '移除…',
    icon: ICON.trash,
    danger: true,
    disabled: !!using.length,
    hint: using.length ? '使用中' : '',
    run: () => remove(id),
  });
  showMenu(anchor, items);
}

function monitorMenu(anchor, monitor) {
  const current = wallpaperFor(monitor);
  showMenu(
    anchor,
    state.library.map((w) => ({
      label: w.name,
      icon: w.id === current ? ICON.check : '<svg viewBox="0 0 16 16"></svg>',
      disabled: w.id === current,
      run: () => apply(w.id, monitor),
    })),
  );
}

// ---------- events ----------
function go(page) {
  if (!PAGES[page]) return;
  hideMenu();
  state.page = page;
  document.querySelectorAll('.nav-item').forEach((b) => {
    b.classList.toggle('active', b.dataset.page === page);
    b.setAttribute('aria-current', b.dataset.page === page ? 'page' : 'false');
  });
  render(true, true);
  if (page === 'settings' && state.engine && state.cli) {
    call('autostart', { enabled: null })
      .then((v) => {
        state.autostart = !!v;
        render();
      })
      .catch(() => {});
  }
}

document.querySelectorAll('.nav-item').forEach((b) => b.addEventListener('click', () => go(b.dataset.page)));

document.addEventListener('click', (e) => {
  const el = e.target.closest('[data-action]');
  if (!el || el.disabled) return;
  const id = el.dataset.id;
  switch (el.dataset.action) {
    case 'apply':
      if (!monitorsUsing(id).length || (state.displays.length > 1 && monitorsUsing(id).length < state.displays.length)) apply(id);
      break;
    case 'card-menu':
      e.stopPropagation();
      cardMenu(el, id);
      break;
    case 'monitor-menu':
      monitorMenu(el, +el.dataset.monitor);
      break;
    case 'import-menu':
      showMenu(el, [
        { label: '壁纸文件夹…', icon: ICON.folder, run: () => pickImport(true) },
        { label: '.wisp 文件…', icon: ICON.file, run: () => pickImport(false) },
      ]);
      break;
    case 'start':
      startEngine();
      break;
    case 'autostart': {
      const next = !(state.autostart ?? state.status?.config?.autostart);
      setting('autostart', async () => {
        state.autostart = !!(await call('autostart', { enabled: next }));
      });
      break;
    }
    case 'pause-hidden': {
      const next = !state.status?.config?.pause_when_hidden;
      setting('pause-hidden', () => call('set_pause_when_hidden', { value: next }));
      break;
    }
    case 'fps': {
      const value = +el.dataset.value;
      if (value === state.status?.config?.fps_cap) break;
      if (state.status?.config) state.status.config.fps_cap = value;
      render();
      setting('fps', () => call('set_fps_cap', { value }));
      break;
    }
    case 'pause':
      setting('pause', () => call(state.status?.paused ? 'resume' : 'pause'));
      break;
    case 'repo':
      act(() => invoke('open_repo'));
      break;
  }
});

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') hideMenu();
  if (e.ctrlKey && !e.altKey && /^[1-4]$/.test(e.key)) {
    e.preventDefault();
    go(['library', 'displays', 'settings', 'about'][+e.key - 1]);
  }
  if ((e.key === 'Enter' || e.key === ' ') && e.target.matches?.('.card[data-action]')) {
    e.preventDefault();
    e.target.click();
  }
});
document.addEventListener('contextmenu', (e) => {
  const card = e.target.closest('.card');
  e.preventDefault();
  if (card) cardMenu(card.querySelector('.more'), card.dataset.id);
});
$('#page').addEventListener('scroll', hideMenu, { passive: true });
window.addEventListener('blur', hideMenu);
window.addEventListener('resize', hideMenu);

// Drag and drop of folders and .wisp files (delivered by the window, with real paths).
(async () => {
  const drop = $('#drop');
  const listen = T.event.listen;
  await listen('tauri://drag-enter', () => (drop.hidden = false));
  await listen('tauri://drag-leave', () => (drop.hidden = true));
  await listen('tauri://drag-drop', (e) => {
    drop.hidden = true;
    const paths = e.payload?.paths || [];
    if (paths.length) {
      if (state.page !== 'library') go('library');
      importPaths(paths);
    }
  });
})().catch(() => {});

// Mica shows through only on Windows 11; elsewhere keep the solid window colour.
(async () => {
  try {
    const v = await navigator.userAgentData?.getHighEntropyValues(['platformVersion']);
    if (v && parseInt(v.platformVersion, 10) >= 13) document.documentElement.classList.add('mica');
  } catch {}
})();

// ---------- polling ----------
async function poll() {
  if (document.hidden) return;
  if (!state.engine || !state.cli) {
    if (state.starting) return;
    const env = await invoke('environment').catch(() => null);
    if (!env) return;
    if (env.cli !== state.cli) {
      state.cli = env.cli;
      renderBanner();
      render(true);
    }
    if (env.engine) setEngine(true);
    return;
  }
  const before = state.library.length;
  await refreshStatus();
  if (state.page === 'library' || state.page === 'displays') {
    const list = await call('list').catch(() => null);
    if (list && (list.length !== before || list.some((w) => !entry(w.id)))) refresh();
  }
}
setInterval(poll, 2000);

// ---------- boot ----------
(async () => {
  const env = await invoke('environment').catch(() => ({ version: '', cli: false, engine: false }));
  state.version = env.version;
  state.cli = env.cli;
  state.engine = env.engine;
  renderBanner();
  go(new URLSearchParams(location.search).get('page') || 'library');
  requestAnimationFrame(() => requestAnimationFrame(() => invoke('ready').catch(() => {})));
  await refresh();
})();
