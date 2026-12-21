'use strict';
const { invoke, Channel } = window.__TAURI__.core;
const $ = (s, r = document) => r.querySelector(s);
let T = TEXT.en; // the words, in the language chosen
const app = $('#app'), view = $('#view'), seam = $('#seam'), stage = $('#stage');

// ---- words ----

const esc = s => s.replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
// characters that reorder or hide text would let a name pass for another
const plain = s => s.replace(/[\u0000-\u001f\u007f\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, '\ufffd');

// a name with its extension set apart: in Arabic names it would otherwise run into a number
// («zip.2006»), and the real type of a file should always be plain to see
const name = s => {
  s = plain(s);
  const m = /^(.+)\.([A-Za-z0-9]{1,5})$/.exec(s);
  if (!m) return `<bdi>${esc(s)}</bdi>`;
  return `<bdi dir="${/[\u0600-\u06ff]/.test(m[1]) ? 'rtl' : 'ltr'}"><bdi>${esc(m[1])}</bdi><span class="ext">.<bdi>${m[2]}</bdi></span></bdi>`;
};
const base = p => p.split(/[\\/]/).filter(Boolean).at(-1) || p;
const folder = p => p.replace(/[\\/][^\\/]*$/, '');
// D:\…\folder
const short = p => { const l = p.split('\\').filter(Boolean); return l.length > 2 && !p.startsWith('\\\\') ? `${l[0]}\\…\\${l.at(-1)}` : p; };

const two = n => String(n).padStart(2, '0');
const date = t => { if (t === null) return ''; const d = new Date(t); return isNaN(d) ? '' : `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}`; };
// MS-DOS time is the creating PC's local time
const dosTime = t => t ? new Date((t >>> 25) + 1980, (t >>> 21 & 15) - 1, t >>> 16 & 31, t >>> 11 & 31, t >>> 5 & 63, (t & 31) * 2).getTime() : null;

// ---- dialogs ----

function fail(e) {
  // commands reject with {code, detail}; anything else is a fault of this page
  if (!e?.code) { console.error(e); e = { code: 'other', detail: String(e) }; }
  const [title, text] = T.errors[e.code] || T.errors.other;
  $('#msgT').textContent = title; $('#msgP').textContent = text; $('#msgD').textContent = e.detail || '';
  $('#msg').showModal();
}

// asks until `attempt(password)` goes through: its result, or undefined when given up
function askPassword(file, action, attempt) {
  const d = $('#pw'), box = $('#pwIn'), go = $('#pwGo'), err = $('#pwErr');
  $('form', d).reset(); box.type = 'password'; err.textContent = ''; go.textContent = action;
  $('#pwName').innerHTML = name(file);
  return new Promise((done, broken) => {
    let open = true;
    $('form', d).onsubmit = async e => {
      e.preventDefault();
      if (go.disabled) return;
      if (!box.value) { err.textContent = T.pwEmpty; return box.focus(); }
      go.disabled = true; go.textContent = T.pwChecking; err.textContent = '';
      try {
        const r = await attempt(box.value);
        if (open) { d.onclose = null; d.close(); done(r); }
      } catch (x) {
        if (!open) return;
        if (x?.code === 'badPassword') { err.textContent = T.pwWrong; box.select(); box.focus(); }
        else { d.onclose = null; d.close(); broken(x); }
      } finally { go.disabled = false; go.textContent = action; }
    };
    d.onclose = () => { open = false; done(); };
    d.showModal(); box.focus();
  }).finally(() => { box.value = ''; });
}

function askExisting({ count, names }) {
  const d = $('#cf');
  $('#cfT').textContent = T.exists(count);
  $('#cfNames').innerHTML = (count > 2 ? T.among : '') + names.map(name).join(T.and);
  const m = /^(.*?)(\.[^.]*)?$/.exec(names[0]);
  $('#cfBoth').innerHTML = T.bothWhat(name(`${m[1]} (2)${m[2] || ''}`));
  $('[value=skip]', d).checked = true;
  d.returnValue = '';
  return new Promise(done => {
    d.onclose = () => done(d.returnValue === 'go' ? $(':checked', d).value : undefined);
    d.showModal();
  });
}

$('#pwShow').onchange = e => { $('#pwIn').type = e.target.checked ? 'text' : 'password'; };
document.querySelectorAll('[data-close]').forEach(b => { b.onclick = () => b.closest('dialog').close(); });

// whether to go ahead
function askFirst(title, text, action) {
  const d = $('#ask');
  $('#askT').innerHTML = title; $('#askP').textContent = text; $('#askGo').textContent = action;
  d.returnValue = '';
  return new Promise(done => { d.onclose = () => done(d.returnValue === 'go'); d.showModal(); });
}

// ---- the archive as a tree ----

const DIR = 1, ENCRYPTED = 2, LINK = 4;
const newDir = (n, up) => ({ n, up, dirs: new Map(), files: [], i: -1, s: 0, d: null, count: 0 });

function treeOf(entries) {
  const root = newDir('', null);
  entries.forEach(([path, flags, s, time, dos], i) => {
    const parts = path.split('/').filter(p => p && p !== '.');
    const leaf = flags & DIR ? null : parts.pop() ?? path;
    let at = root;
    for (const p of parts) {
      if (!at.dirs.has(p)) at.dirs.set(p, newDir(p, at));
      at = at.dirs.get(p);
    }
    const d = time ?? dosTime(dos);
    if (flags & DIR) { at.i = i; at.d = d; return; }
    at.files.push({ n: leaf, up: at, i, s, d, count: 1, locked: !!(flags & ENCRYPTED), link: !!(flags & LINK) });
    for (let a = at; a; a = a.up) { a.s += s; a.count++; }
  });
  return root;
}
const isDir = e => !!e.dirs;
const kids = e => [...e.dirs.values(), ...e.files];
// everything under `e`, itself included, however deep
function* under(e) {
  const todo = [e];
  while (todo.length) { const x = todo.pop(); yield x; if (isDir(x)) for (const k of kids(x)) todo.push(k); }
}

// ---- selection: a picked folder stands for all that is in it ----

const pickedBy = e => { for (let a = e; a; a = a.up) if (st.picked.has(a)) return a; return null; };
function pick(e) {
  if (pickedBy(e)) return;
  if (isDir(e)) for (const p of [...st.picked]) for (let a = p.up; a; a = a.up) if (a === e) { st.picked.delete(p); break; }
  st.picked.add(e);
}
function unpick(e) {
  const by = pickedBy(e);
  if (!by) return;
  st.picked.delete(by);
  // its folder was picked: everything else in there stays picked
  for (let x = e; x !== by; x = x.up) for (const k of kids(x.up)) if (k !== x) st.picked.add(k);
}

// ---- screens ----

let st = null, recent = [], busy = false;
function teeth() {
  const h = stage.clientHeight, n = Math.max(8, Math.round(h / 22));
  // the panel is on the side the text starts from, its teeth on the other
  const [side, gap, tip] = T.dir === 'rtl' ? ['100%', '11px', '0'] : ['0', 'calc(100% - 11px)', '100%'], p = [`${side} 0`];
  for (let i = 0; i <= n; i++) {
    p.push(`${gap} ${(i / n * 100).toFixed(3)}%`);
    if (i < n) p.push(`${tip} ${((i + .5) / n * 100).toFixed(3)}%`);
  }
  seam.style.clipPath = `polygon(${p.join(',')},${side} 100%)`;
  stage.style.setProperty('--full', stage.clientWidth + 'px');
}
new ResizeObserver(() => { teeth(); if (app.dataset.view === 'archive') paint(); }).observe(stage);

let again = () => {};
function show(v, ...args) {
  again = () => show(v, ...args);
  app.dataset.view = v;
  $('#stop').hidden = v !== 'progress';
  $('#title').innerHTML = v === 'start' ? 'RaRix' : v === 'create' ? T.newArchive : name(mk ? made() : st.name);
  ({ boot() {}, start, archive, progress, report, create, made: madeReport })[v](...args);
}

function setBusy(on) { busy = on; app.setAttribute('aria-busy', on); }

function start() {
  seam.innerHTML = `<div class="panel start"><h1>${T.drop}</h1><p>${T.kinds}</p><div class="row"><button class="btn main" id="pick">${T.choose}</button><button class="btn" id="compose">${T.compose}</button></div></div>`;
  $('#pick').onclick = pickArchive;
  $('#compose').onclick = () => compose();
  view.innerHTML = `<div class="recent"><header><h2>${T.recent}</h2>${recent.length ? `<button class="link" id="forget">${T.clear}</button>` : ''}</header>${recent.length
    ? `<ul>${recent.map((r, i) => `<li><button data-i="${i}" title="${esc(plain(r.path))}"><b>${name(base(r.path))}</b><small class="num">${T.size(r.size)}</small><small class="where"><span class="ltr">${esc(plain(folder(r.path)))}</span></small></button></li>`).join('')}</ul>`
    : `<p>${T.nothing}</p>`}</div>`;
  view.querySelectorAll('[data-i]').forEach(b => { b.onclick = () => openArchive(recent[b.dataset.i].path); });
  const f = $('#forget'); if (f) f.onclick = () => invoke('clear_recents').then(() => { recent = []; start(); }, fail);
}

async function pickArchive() {
  if (busy) return;
  setBusy(true);
  let p; try { p = await invoke('pick_archive'); } catch (e) { fail(e); } finally { setBusy(false); }
  if (p) openArchive(p);
}

async function openArchive(path) {
  if (busy) return;
  setBusy(true);
  const slow = setTimeout(() => { const h = $('.start h1'); if (h) h.textContent = T.opening; }, 300);
  try {
    let l;
    try { l = await invoke('open', { path }); } catch (e) {
      if (e?.code !== 'needPassword') throw e;
      l = await askPassword(base(path), T.pwOpen, password => invoke('open', { path, password }));
    }
    if (l) {
      st = { name: l.name, size: l.size, dest: l.dest, path, enc: l.encoding, auto: l.encoding, root: treeOf(l.entries), picked: new Set(), sort: 'n', up: true, q: '', cur: 0 };
      st.at = st.root; mk = null;
      show('archive');
    }
  } catch (e) {
    fail(e);
  } finally {
    clearTimeout(slow); setBusy(false);
    recent = await invoke('recents').catch(() => recent);
    if (app.dataset.view === 'start') start();
  }
}

function archive() {
  const r = st.root;
  seam.innerHTML = `<div class="panel info"><h1>${name(st.name)}</h1>
    <div class="facts num"><span><b>${T.files(r.count)}</b></span><span>${T.unpacked} <b>${T.size(r.s)}</b></span><span>${T.packed} <b>${T.size(st.size)}</b></span></div>
    <div class="dest"><span>${T.to}</span><div class="path"><span class="ltr" id="dest"></span><button class="link" id="change">${T.change}</button></div></div>
    <button class="btn main go" id="goX"></button></div>`;
  view.innerHTML = `<div class="tools"><nav class="crumbs" aria-label="${T.path}"></nav><input class="find" type="search" placeholder="${T.find}" aria-label="${T.find}" spellcheck="false"></div>
    ${st.enc ? `<div class="names"><span>${T.oldNames}</span><select aria-label="${T.encoding}">${Object.entries(T.encodings).map(([k, v]) => `<option value="${k}">${v}${k === st.auto ? T.auto : ''}</option>`).join('')}</select></div>` : ''}
    <div class="list"><table role="grid" aria-multiselectable="true" aria-label="${T.contents}"><colgroup><col class="c-check"><col><col class="c-size"><col class="c-date"></colgroup>
    <thead><tr><th class="check"><input type="checkbox" id="all" aria-label="${T.all}"></th><th data-s="n"><button>${T.name}</button></th><th data-s="s"><button>${T.bytes}</button></th><th data-s="d" class="date"><button>${T.modified}</button></th></tr></thead><tbody></tbody></table><div class="empty" hidden></div></div>`;
  $('#change').onclick = async () => {
    if (busy) return;
    setBusy(true);
    try { const p = await invoke('pick_folder', { from: st.dest }); if (p) { st.dest = p; dest(); } } catch (e) { fail(e); } finally { setBusy(false); }
  };
  dest();
  const find = $('.find'); find.value = st.q;
  let wait; find.oninput = () => { clearTimeout(wait); wait = setTimeout(() => { st.q = find.value.trim(); st.cur = 0; list(); }, 120); };
  const sel = $('.names select');
  if (sel) { sel.value = st.enc; sel.onchange = () => encode(sel); }
  view.querySelectorAll('th[data-s]').forEach(t => { t.onclick = () => { st.up = st.sort === t.dataset.s ? !st.up : true; st.sort = t.dataset.s; list(); }; });
  $('#all').onchange = e => { const on = e.target.checked; if (!st.q) { on ? pick(st.at) : unpick(st.at); if (on && st.at === st.root) { st.picked.delete(st.root); kids(st.root).forEach(k => st.picked.add(k)); } } else shown.forEach(on ? pick : unpick); marks(); };
  $('#goX').onclick = extract;
  grid();
  list();
}

function dest() { const d = $('#dest'); d.textContent = short(st.dest); d.title = st.dest; }

// other names for the same members: the selection follows, the folders may not be the same ones
async function encode(sel) {
  if (busy) return;
  setBusy(true);
  try {
    const l = await invoke('set_encoding', { encoding: sel.value });
    const was = new Set(chosen());
    st.enc = l.encoding; st.root = treeOf(l.entries); st.at = st.root; st.picked = new Set(); st.cur = 0;
    for (const e of under(st.root)) if (e !== st.root && was.has(e.i)) if (!isDir(e)) pick(e);
    list();
  } catch (e) { sel.value = st.enc; fail(e); } finally { setBusy(false); }
}

// the members the selection stands for
const chosen = () => { const l = []; for (const p of st.picked) for (const e of under(p)) if (e.i >= 0) l.push(e.i); return l; };

// ---- the list: only the rows in sight are in the page ----

const ROW = 35;
let shown = [], from = -1, to = -1;
// each language puts its own letters first
const orders = { en: new Intl.Collator('en', { numeric: true }).compare, ar: new Intl.Collator('ar', { numeric: true }).compare };

const icon = e => isDir(e)
  ? '<svg viewBox="0 0 18 18" aria-hidden="true"><path fill="#e0ae55" d="M16 4.5V14a1.500 1.500 0 0 1-1.500 1.500h-11A1.500 1.500 0 0 1 2 14V6.500A1.500 1.500 0 0 1 3.500 5H9l1.500-2h4A1.500 1.500 0 0 1 16 4.500z"/></svg>'
  : '<svg viewBox="0 0 18 18" aria-hidden="true"><path fill="none" stroke="currentColor" stroke-width="1.200" opacity=".6" d="M14.500 2.600v12.800h-11V6l3.400-3.400zM7 2.800V6H3.700"/></svg>';
const lockIcon = () => `<svg class="lock" viewBox="0 0 12 12" role="img" aria-label="${T.locked}"><path fill="currentColor" d="M3 5V3.500a3 3 0 0 1 6 0V5h1v6H2V5zm1.300 0h3.400V3.500a1.700 1.700 0 0 0-3.400 0z"/></svg>`;

function list(focus) {
  if (st.q) {
    const q = st.q.toLowerCase(); shown = [];
    for (const e of under(st.root)) if (e !== st.root && e.n.toLowerCase().includes(q)) shown.push(e);
  } else shown = kids(st.at);
  const up = st.up ? 1 : -1, by = { n: () => 0, s: (a, b) => a.s - b.s, d: (a, b) => (a.d ?? 0) - (b.d ?? 0) }[st.sort];
  shown.sort((a, b) => isDir(b) - isDir(a) || (by(a, b) || orders[document.documentElement.lang](a.n, b.n)) * up);
  const path = []; for (let a = st.at; a; a = a.up) path.unshift(a);
  $('.crumbs').innerHTML = path.map((e, i) => `${i ? '<i aria-hidden="true">/</i>' : ''}<button data-i="${i}" ${i === path.length - 1 ? 'aria-current="page"' : ''}>${i ? `<bdi>${esc(plain(e.n))}</bdi>` : name(st.name)}</button>`).join('');
  view.querySelectorAll('.crumbs button').forEach((b, i) => { b.onclick = () => enter(path[i]); });
  view.querySelectorAll('th[data-s]').forEach(t => t.setAttribute('aria-sort', t.dataset.s === st.sort ? (st.up ? 'ascending' : 'descending') : 'none'));
  const empty = $('.empty'); empty.hidden = shown.length > 0;
  empty.textContent = st.q ? T.notFound(st.q) : st.at === st.root ? T.emptyArchive : T.emptyFolder;
  $('table', view).setAttribute('aria-rowcount', shown.length + 1);
  st.cur = Math.max(0, Math.min(st.cur, shown.length - 1));
  $('.list').scrollTop = 0;
  marks(focus);
}

function enter(dir) { st.at = dir; st.q = $('.find').value = ''; st.cur = 0; list(true); }

// the selection changed
function marks(focus) {
  st.part = new Set(); for (const p of st.picked) for (let a = p.up; a && !st.part.has(a); a = a.up) st.part.add(a);
  const all = $('#all');
  const full = shown.length > 0 && (!st.q && pickedBy(st.at) ? true : shown.every(pickedBy));
  all.checked = full; all.indeterminate = !full && shown.some(e => pickedBy(e) || st.part.has(e));
  let n = 0; for (const p of st.picked) n += p.count;
  $('#goX').textContent = !st.picked.size ? T.extractAll : n ? T.extractN(n) : T.extractPicked;
  $('#goX').disabled = !st.root.count && !st.root.dirs.size;
  paint(true, focus);
}

function paint(force, focus) {
  const box = $('.list'), body = $('tbody', view), h = box.clientHeight;
  const a = Math.max(0, Math.floor(box.scrollTop / ROW) - 8), b = Math.min(shown.length, Math.ceil((box.scrollTop + h) / ROW) + 8);
  if (!force && a === from && b === to) return;
  const had = focus ?? body.contains(document.activeElement);
  [from, to] = [a, b];
  body.innerHTML = '<tr class="gap" aria-hidden="true"><td></td></tr>' + shown.slice(a, b).map((e, k) => {
    const i = a + k, on = !!pickedBy(e), n = esc(plain(e.n));
    return `<tr data-i="${i}" tabindex="${i === st.cur ? 0 : -1}" aria-rowindex="${i + 2}" aria-selected="${on}"><td class="check"><input type="checkbox" tabindex="-1" ${on ? 'checked' : ''} aria-label="${T.select(n)}"></td><td class="name" title="${esc(plain(where(e)))}">${icon(e)}${isDir(e) ? `<bdi>${n}</bdi>` : name(e.n)}${e.locked ? lockIcon() : ''}</td><td class="num">${e.link ? '' : T.size(e.s)}</td><td class="num date"><span class="ltr">${date(e.d)}</span></td></tr>`;
  }).join('') + '<tr class="gap" aria-hidden="true"><td></td></tr>';
  body.firstChild.style.setProperty('--h', a * ROW + 'px');
  body.lastChild.style.setProperty('--h', (shown.length - b) * ROW + 'px');
  body.querySelectorAll('tr[data-i]').forEach(tr => { const e = shown[tr.dataset.i]; $('input', tr).indeterminate = !pickedBy(e) && st.part.has(e); });
  if (had) $(`tr[data-i="${st.cur}"]`, body)?.focus({ preventScroll: true, focusVisible: focus === undefined ? undefined : false });
}
const where = e => { const p = []; for (let a = e; a.up; a = a.up) p.unshift(a.n); return p.join('/'); };

function grid() {
  const box = $('.list'), body = $('tbody', view);
  const at = e => e.target.closest('tr[data-i]');
  const toggle = i => { const e = shown[i]; st.cur = i; pickedBy(e) ? unpick(e) : pick(e); marks(true); };
  const go = i => { const e = shown[i]; if (isDir(e)) enter(e); };
  box.onscroll = () => paint();
  body.onclick = e => { const tr = at(e); if (tr) toggle(+tr.dataset.i); };
  body.ondblclick = e => { const tr = at(e); if (tr && !e.target.closest('.check')) go(+tr.dataset.i); };
  body.onkeydown = e => {
    if (!at(e) || e.ctrlKey || e.altKey) return;
    const page = Math.max(1, Math.floor(box.clientHeight / ROW) - 2);
    const next = { ArrowDown: st.cur + 1, ArrowUp: st.cur - 1, PageDown: st.cur + page, PageUp: st.cur - page, Home: 0, End: shown.length - 1 }[e.key];
    if (next !== undefined) {
      st.cur = Math.max(0, Math.min(shown.length - 1, next));
      // the heading covers the top row's height
      const y = st.cur * ROW, high = box.clientHeight - $('thead', view).offsetHeight;
      if (y < box.scrollTop) box.scrollTop = y; else if (y + ROW > box.scrollTop + high) box.scrollTop = y + ROW - high;
      paint(true);
    } else if (e.key === ' ') toggle(st.cur);
    else if (e.key === 'Enter') go(st.cur);
    else if (e.key === 'Backspace' && st.at.up) enter(st.at.up);
    else return;
    e.preventDefault();
  };
}

// ---- extraction ----

async function extract() {
  if (busy) return;
  setBusy(true);
  const indexes = st.picked.size ? chosen() : null, dest = st.dest;
  try {
    let found;
    try { found = await invoke('check', { indexes, dest }); } catch (e) {
      if (e?.code !== 'needPassword') throw e;
      const ok = await askPassword(st.name, T.pwGo, password => invoke('unlock', { password }).then(() => true));
      if (!ok) return;
      found = await invoke('check', { indexes, dest });
    }
    const existing = found.count ? await askExisting(found) : 'skip';
    if (!existing) return;
    const steps = new Channel();
    show('progress');
    steps.onmessage = s => { if (app.dataset.view === 'progress') step(s); };
    show('report', await invoke('extract', { indexes, dest, existing, steps }), dest, existing);
  } catch (e) {
    if (app.dataset.view === 'progress') show('archive');
    fail(e);
  } finally { setBusy(false); }
}

// the same text twice, light on the maroon side of the edge
function progress() {
  const run = `<div class="run"><h1>${mk ? T.creating : T.extracting}</h1><div class="big num">0%</div><p class="now">&nbsp;</p><p class="left num">&nbsp;</p></div>`;
  view.innerHTML = run; seam.innerHTML = run; $('.run', seam).setAttribute('aria-hidden', 'true');
  const bar = $('.big', view); bar.setAttribute('role', 'progressbar'); bar.setAttribute('aria-label', mk ? T.creatingProgress : T.progress);
  app.style.setProperty('--p', 0);
  const stop = $('#stop'); stop.disabled = false; stop.textContent = T.cancel; stop.focus({ focusVisible: false });
}

function step({ name: file, percent, files: done, totalFiles }) {
  app.style.setProperty('--p', percent);
  const set = (s, h) => document.querySelectorAll(s).forEach(x => { x.innerHTML = h; });
  const p = Math.floor(percent);
  set('.big', p + '%'); $('.big', view).setAttribute('aria-valuenow', p);
  set('.now', name(base(file)));
  set('.left', T.of(done, totalFiles));
}

$('#stop').onclick = e => { e.target.disabled = true; e.target.textContent = T.cancelling; invoke('cancel'); };

// a part of a report: some members and how many there are
const part = (g, title, text, row, bad) => !g.count ? '' : `<section ${bad ? 'class="bad"' : ''}><h2>${title}</h2><p>${text}</p><ul>${g.items.map(x => `<li>${row(x)}</li>`).join('')}${g.count > g.items.length ? `<li><small>${T.others(g.count - g.items.length)}</small></li>` : ''}</ul></section>`;
const why = (e, reasons = T.reasons) => reasons[e.code] || esc(e.detail || T.errors[e.code]?.[0] || T.errors.other[0]);

function report(r, dest, existing) {
  const whole = r.extracted === r.files && !r.cancelled;
  const title = r.cancelled ? T.cancelled : whole ? T.done : r.extracted ? T.partly(r.extracted, r.files) : T.none;
  seam.innerHTML = `<div class="panel info"><h1>${title}</h1><div class="facts"><span>${T.in} <b class="ltr" title="${esc(plain(dest))}">${esc(plain(short(dest)))}</b></span></div><div class="dest"><button class="btn main" id="done">${T.openFolder}</button><button class="btn" id="back">${T.back}</button></div></div>`;
  const existed = r.existed.count, failed = r.failed.count;
  view.innerHTML = `<div class="report">${r.cancelled ? `<section><h2>${T.stayed(r.extracted)}</h2><p>${T.removed}</p></section>` : ''}
    ${whole ? `<section><h2>${T.inFolder(r.files)}</h2><p>${T.verified}</p></section>` : ''}
    ${part(r.failed, T.failed(failed), r.failed.items.some(f => f.why.code === 'damaged') ? T.failedDamaged : T.failedWhy(failed), f => `${name(f.name)}<small>${why(f.why)}</small>`, true)}
    ${part(r.existed, T.existed(existed), T.existedWhy(existed), name)}
    ${part(r.links, T.links(r.links.count), T.linksWhy, name)}
    ${part(r.renamed, T.renamed(r.renamed.count), existing === 'both' ? T.renamedTaken : T.renamedTwice, f => `${name(f.now)}<small>${T.was} ${name(f.name)}</small>`)}</div>`;
  const done = $('#done');
  done.disabled = !r.extracted && !r.existed.count;
  done.onclick = () => invoke('show_folder').catch(fail);
  $('#back').onclick = () => show('archive');
  (done.disabled ? $('#back') : done).focus({ focusVisible: false });
}

// ---- a new archive ----

let mk = null; // what goes in and how, until it is done
const made = () => `${mk.name.trim()}.${mk.seven ? '7z' : 'zip'}`;

// the screen for a new archive, with `paths` in it
async function compose(paths = []) {
  if (busy) return;
  const back = app.dataset.view === 'archive' || app.dataset.view === 'report' ? 'archive' : 'start';
  const now = mk ?? { items: [], dir: '', name: '', named: false, placed: false, seven: false, level: 'normal', password: '', repeat: '', reveal: false, hide: false, back };
  await add(now, paths);
}

async function add(to, paths) {
  setBusy(true);
  try {
    if (paths.length) {
      const l = await invoke('look', { paths: [...new Set([...to.items.map(x => x.path), ...paths])] });
      to.items = l.items;
      if (!to.placed) to.dir = l.dir;
      if (!to.named) to.name = l.name;
    }
    mk = to;
    show('create');
  } catch (e) { fail(e); } finally { setBusy(false); }
}

// dropped on the window: one archive is opened, anything else goes into a new one
async function take(paths) {
  if (app.dataset.view !== 'create' && paths.length === 1) {
    let l; try { l = await invoke('look', { paths }); } catch (e) { return fail(e); }
    if (l.items[0].archive) return openArchive(paths[0]);
  }
  compose(paths);
}

function create() {
  const n = mk.items.length, size = mk.items.reduce((s, x) => s + x.size, 0);
  const seg = (group, values, now) => `<div class="seg" role="radiogroup" aria-labelledby="${group}L">${values.map(([v, t]) => `<label><input type="radio" name="${group}" value="${v}" ${v === now ? 'checked' : ''}>${t}</label>`).join('')}</div>`;
  const cross = '<svg viewBox="0 0 10 10" aria-hidden="true"><path d="M0 0l10 10M10 0L0 10"/></svg>';
  seam.innerHTML = `<div class="panel info"><h1>${T.newArchive}</h1><div class="facts num">${n ? `<span><b>${T.items(n)}</b></span>` : ''}${n && !mk.items.some(x => x.dir) ? `<span><b>${T.size(size)}</b></span>` : ''}</div>
    <div class="dest"><span>${T.saveIn}</span><div class="path"><span class="ltr" id="dir"></span><button class="link" id="place">${T.change}</button></div><button class="btn main go" id="make">${T.create}</button><button class="btn" id="leave">${T.cancel}</button></div></div>`;
  view.innerHTML = `<div class="tools"><h2>${T.inputs}</h2><button class="btn" id="files">${T.addFiles}</button><button class="btn" id="folders">${T.addFolders}</button></div>
    <div class="make">${n ? `<ul class="inputs">${mk.items.slice(0, 500).map((x, i) => `<li><span class="what" title="${esc(plain(x.path))}">${name(base(x.path))}</span><small class="num">${x.dir ? T.folder : T.size(x.size)}</small><button data-i="${i}" aria-label="${T.remove(esc(plain(base(x.path))))}">${cross}</button></li>`).join('')}${n > 500 ? `<li><small>${T.others(n - 500)}</small></li>` : ''}</ul>` : `<div class="inputs empty">${T.addHint}</div>`}
    <form class="opts">
      <label for="nameIn">${T.archiveName}</label><div><div class="named"><input type="text" id="nameIn" dir="auto" autocomplete="off" spellcheck="false" maxlength="240"><span id="ext"></span></div><span role="alert" id="nameErr"></span></div>
      <span id="formatL">${T.format}</span><div>${seg('format', [['zip', 'ZIP'], ['7z', '7z']], mk.seven ? '7z' : 'zip')}<small id="formatWhat"></small></div>
      <span id="levelL">${T.level}</span><div>${seg('level', Object.entries(T.levels), mk.level)}<small id="levelWhat"></small></div>
      <label for="secret">${T.optional}</label><div><div class="secret"><input class="pw" type="password" id="secret" autocomplete="new-password" spellcheck="false"><input class="pw" type="password" id="repeat" autocomplete="new-password" placeholder="${T.repeat}" aria-label="${T.repeat}"></div><span role="alert" id="secretErr"></span>
        <div id="secretMore"><div class="checks"><label><input type="checkbox" id="reveal"> ${T.reveal}</label><label id="hideL"><input type="checkbox" id="hide"> ${T.hideNames}</label></div><small>${T.pwKeep}</small></div></div>
    </form></div>`;
  view.querySelectorAll('.inputs li').forEach((li, i) => { if (mk.items[i] && i < 500) li.insertAdjacentHTML('afterbegin', icon(mk.items[i].dir ? { dirs: 1 } : {})); });
  view.querySelectorAll('.inputs [data-i]').forEach(b => { b.onclick = () => {
    const i = +b.dataset.i, y = $('.make').scrollTop;
    mk.items.splice(i, 1); create(); $('.make').scrollTop = y;
    (view.querySelectorAll('.inputs [data-i]')[Math.min(i, mk.items.length - 1)] ?? $('#files')).focus({ focusVisible: false });
  }; });
  const fields = { '#nameIn': 'name', '#secret': 'password', '#repeat': 'repeat' };
  for (const [id, f] of Object.entries(fields)) { $(id).value = mk[f]; $(id).oninput = e => { mk[f] = e.target.value; if (f === 'name') mk.named = true; $(f === 'name' ? '#nameErr' : '#secretErr').textContent = ''; look(); }; }
  for (const [id, f] of [['#reveal', 'reveal'], ['#hide', 'hide']]) { $(id).checked = mk[f]; $(id).onchange = e => { mk[f] = e.target.checked; look(); }; }
  view.querySelectorAll('[name=format]').forEach(r => { r.onchange = () => { mk.seven = r.value === '7z'; look(); }; });
  view.querySelectorAll('[name=level]').forEach(r => { r.onchange = () => { mk.level = r.value; look(); }; });
  // what depends on the choices
  function look() {
    $('#ext').textContent = mk.seven ? '.7z' : '.zip';
    $('#formatWhat').textContent = mk.seven ? T.sevenWhat : T.zipWhat;
    $('#levelWhat').textContent = T.levelWhat[mk.level];
    $('#secretMore').hidden = !mk.password; $('#hideL').hidden = !mk.seven;
    $('#repeat').hidden = !mk.password || mk.reveal;
    $('#secret').type = mk.reveal ? 'text' : 'password';
    $('#dir').textContent = short(mk.dir); $('#dir').title = mk.dir;
  }
  look();
  $('.opts').onsubmit = e => { e.preventDefault(); make(); };
  $('#files').onclick = () => pickInputs(false);
  $('#folders').onclick = () => pickInputs(true);
  $('#place').onclick = async () => {
    if (busy) return;
    setBusy(true);
    try { const p = await invoke('pick_folder', { from: mk.dir, save: true }); if (p) { mk.dir = p; mk.placed = true; look(); } } catch (e) { fail(e); } finally { setBusy(false); }
  };
  $('#make').disabled = !n; $('#make').onclick = make;
  $('#leave').onclick = () => { const to = mk.back; mk = null; show(to); };
}

async function pickInputs(folders) {
  if (busy) return;
  setBusy(true);
  let l = []; try { l = await invoke('pick_inputs', { folders }); } catch (e) { fail(e); } finally { setBusy(false); }
  if (l.length) add(mk, l);
}

async function make() {
  if (busy || !mk.items.length) return;
  const wrong = (at, box, text) => { $(at).textContent = text; $(box).focus(); };
  if (!mk.name.trim()) return wrong('#nameErr', '#nameIn', T.noName);
  if (mk.password && !mk.reveal && mk.password !== mk.repeat) return wrong('#secretErr', '#repeat', T.pwDiffer);
  setBusy(true);
  const making = { inputs: mk.items.map(x => x.path), dir: mk.dir, name: mk.name.trim(), seven: mk.seven, level: mk.level, password: mk.password || null, hideNames: mk.hide && !!mk.password, replace: false };
  const run = async replace => {
    const steps = new Channel();
    // refusals come at once: no screen for them
    const soon = setTimeout(() => show('progress'), 120);
    steps.onmessage = s => { if (app.dataset.view === 'progress') step(s); };
    try { return await invoke('make', { making: { ...making, replace }, steps }); } finally { clearTimeout(soon); }
  };
  try {
    let r;
    try { r = await run(false); } catch (e) {
      if (e?.code !== 'exists') throw e;
      if (app.dataset.view !== 'create') show('create');
      if (!await askFirst(T.replaceArchive(name(made())), T.replaceArchiveWhat, T.replaceGo)) return;
      r = await run(true);
    }
    if (r.size !== null) mk.password = mk.repeat = making.password = '';
    show('made', r, making);
  } catch (e) {
    if (app.dataset.view !== 'create') show('create');
    if (e?.code === 'badName') wrong('#nameErr', '#nameIn', T.errors.badName.join('. ')); else fail(e);
  } finally { setBusy(false); }
}

function madeReport(r, { dir }) {
  const there = r.size !== null, failed = r.failed.count, saved = r.before && !failed ? Math.floor((1 - r.size / r.before) * 100) : 0;
  const title = r.cancelled ? T.madeCancelled : !there ? T.madeNone : failed ? T.madePartly(failed) : T.made;
  seam.innerHTML = `<div class="panel info"><h1>${title}</h1><div class="facts">${there ? `<span><b>${name(made())}</b></span><span><b class="num">${T.size(r.size)}</b></span><span>${T.in} <b class="ltr" title="${esc(plain(dir))}">${esc(plain(short(dir)))}</b></span>` : ''}</div>
    <div class="dest">${there ? `<button class="btn main" id="done">${T.openFolder}</button><button class="btn" id="openMade">${T.openMade}</button>` : `<button class="btn main" id="edit">${T.edit}</button>`}<button class="btn" id="finish">${T.finish}</button></div></div>`;
  view.innerHTML = `<div class="report">${r.cancelled ? `<section><h2>${T.nothingLeft}</h2></section>` : ''}
    ${there ? `<section><h2>${T.inArchive(r.added)}</h2><p class="num">${failed || !r.before ? '' : T.from(T.size(r.before), T.size(r.size))}${saved >= 1 ? `<br>${T.saved(saved)}` : ''}</p>${!failed && r.before && saved < 3 ? `<p>${T.noSmaller}</p>` : ''}</section>` : ''}
    ${part(r.failed, T.notAdded(failed), T.failedWhy(failed), f => `${name(f.name)}<small>${why(f.why, T.addReasons)}</small>`, true)}
    ${part(r.links, T.links(r.links.count), T.linksLeft, name)}</div>`;
  const on = (id, f) => { const b = $(id); if (b) b.onclick = f; };
  on('#done', () => invoke('show_folder').catch(fail));
  on('#openMade', () => openArchive(`${dir.replace(/\\$/, '')}\\${made()}`));
  on('#edit', () => show('create'));
  on('#finish', () => { mk = null; show('start'); });
  ($('#done') ?? $('#edit')).focus({ focusVisible: false });
}

// ---- the window ----

const win = window.__TAURI__.window.getCurrentWindow();
document.querySelectorAll('[data-win]').forEach(b => { b.onclick = () => win[b.dataset.win](); });

const idle = () => !busy && !$('dialog[open]') && !['progress', 'boot'].includes(app.dataset.view);
window.__TAURI__.webview.getCurrentWebview().onDragDropEvent(({ payload: p }) => {
  if (p.type === 'over') return;
  app.classList.toggle('drag', p.type === 'enter' && idle());
  if (p.type === 'drop' && p.paths.length && idle()) take(p.paths);
});

// the browser's own menu and shortcuts (reload, print, find) have no place here
addEventListener('contextmenu', e => { if (!e.target.closest('input')) e.preventDefault(); });
addEventListener('keydown', e => {
  const key = e.ctrlKey && !e.altKey ? e.code : '';
  if (['F5', 'F3', 'F7'].includes(e.key) || ['KeyR', 'KeyP', 'KeyF', 'KeyG', 'KeyO', 'KeyU', 'KeyS', 'KeyJ'].includes(key)) e.preventDefault();
  if (key === 'KeyO' && idle()) pickArchive();
  if (key === 'KeyF' && idle()) $('.find')?.focus();
});

// ---- language and theme ----

const root = document.documentElement;
let settings = { language: 'en', theme: null };
const dark = () => settings.theme ? settings.theme === 'dark' : matchMedia('(prefers-color-scheme: dark)').matches;

// puts `settings` on screen
function dress() {
  T = TEXT[settings.language];
  root.lang = settings.language; root.dir = T.dir;
  if (settings.theme) root.dataset.theme = settings.theme; else delete root.dataset.theme;
  document.querySelectorAll('[data-t]').forEach(x => { x.textContent = T[x.dataset.t]; });
  document.querySelectorAll('[data-label]').forEach(x => x.setAttribute('aria-label', T[x.dataset.label]));
  $('#lang').textContent = T.language; $('#lang').lang = settings.language === 'ar' ? 'en' : 'ar';
  const t = $('#theme'); t.title = dark() ? T.toLight : T.toDark; t.setAttribute('aria-label', t.title); t.classList.toggle('dark', dark());
  teeth();
}
let saving = Promise.resolve();
function set(change) {
  settings = { ...settings, ...change };
  dress();
  // one after the other: the last choice is the one that stays
  const now = settings;
  saving = saving.then(() => invoke('set_settings', { settings: now })).catch(fail);
}
$('#theme').onclick = () => set({ theme: dark() ? 'light' : 'dark' });
// the screen is made anew: not while something is under way on it
$('#lang').onclick = () => { if (idle()) { set({ language: settings.language === 'ar' ? 'en' : 'ar' }); again(); } };
matchMedia('(prefers-color-scheme: dark)').onchange = dress;

dress();
invoke('start').then(s => {
  recent = s.recent; settings = s.settings;
  dress();
  show('start');
  if (s.path) openArchive(s.path);
}, e => { show('start'); fail(e); });
