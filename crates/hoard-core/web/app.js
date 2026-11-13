// Hoard web UI (ADR 0005). Rule: untrusted text only via textContent / append(string);
// never parse HTML.
'use strict';

const KEY = 'hoard-token';
const main = document.getElementById('main');

// The token arrives once as #token=… (printed by `hoard serve`); keep it out of the address bar.
if (location.hash.startsWith('#token=')) {
  sessionStorage.setItem(KEY, location.hash.slice(7));
  history.replaceState(null, '', location.pathname + '#/search');
}

/** `el('a', { href }, 'text', child)`; strings become text nodes. */
function el(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v != null && v !== false) e.setAttribute(k, v === true ? '' : v);
  }
  for (const k of kids) if (k != null) e.append(k);
  return e;
}

const enc = encodeURIComponent;
const dec = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
const pathHref = (p) => p.split('/').map(enc).join('/');
const fileHref = (source, path, start, end) =>
  `#/file/${enc(source)}/${pathHref(path)}` + (start ? `?start=${start}&end=${end}` : '');
const noteHref = (source, path) => `#/note/${enc(source)}/${pathHref(path)}`;

class Unauthorized extends Error {}

async function api(path, method) {
  const token = sessionStorage.getItem(KEY);
  if (!token) throw new Unauthorized();
  const r = await fetch(path, { method: method || 'GET', headers: { Authorization: `Bearer ${token}` } });
  if (r.status === 401) {
    sessionStorage.removeItem(KEY);
    throw new Unauthorized();
  }
  const body = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(body.error || `HTTP ${r.status}`);
  return body;
}

/** Replaces the view; moves focus to its heading on navigation (not on first load). */
function show(title, ...kids) {
  const h1 = el('h1', { tabindex: '-1' }, title);
  main.replaceChildren(h1, ...kids);
  document.title = `${title} · Hoard`;
  if (show.moved) h1.focus();
  show.moved = true;
}

function failure(e) {
  if (e instanceof Unauthorized) return tokenForm();
  main.append(el('p', { role: 'alert', class: 'error' }, e.message));
}

function tokenForm() {
  const input = el('input', { id: 'token', type: 'password', autocomplete: 'off', required: true });
  const form = el('form', {},
    el('label', { for: 'token' }, 'Access token'), input, el('button', { type: 'submit' }, 'Use token'));
  form.addEventListener('submit', (ev) => {
    ev.preventDefault();
    sessionStorage.setItem(KEY, input.value.trim());
    route();
  });
  show('Sign in', el('p', { class: 'hint' },
    'Paste the token printed by hoard serve (the part after #token=).'), form);
}

function searchView(q) {
  const input = el('input', { id: 'q', type: 'search', name: 'q', value: q, required: true });
  const form = el('form', { role: 'search' },
    el('label', { for: 'q' }, 'Search the knowledge base'), input, el('button', { type: 'submit' }, 'Search'));
  const status = el('p', { 'aria-live': 'polite', class: 'muted' });
  const list = el('ol', { class: 'hits' });
  form.addEventListener('submit', (ev) => {
    ev.preventDefault();
    const v = input.value.trim();
    if (!v) return;
    history.pushState(null, '', `#/search?q=${enc(v)}`);
    run(v);
  });
  async function run(v) {
    status.textContent = 'Searching…';
    list.replaceChildren();
    try {
      const { files } = await api(`/api/search?q=${enc(v)}`);
      status.textContent = files.length ? `${files.length} files for “${v}”` : `No results for “${v}”`;
      for (const f of files) list.append(fileHits(f));
    } catch (e) {
      status.textContent = '';
      failure(e);
    }
  }
  show('Search', form, el('section', { 'aria-label': 'Results' }, status, list));
  if (q) run(q);
}

function fileHits(f) {
  const hits = el('ul', { class: 'hits' });
  for (const h of f.hits) {
    const m = /:(\d+)-(\d+)$/.exec(h.loc);
    hits.append(el('li', {},
      el('a', { href: fileHref(f.source, f.path, m && m[1], m && m[2]) }, h.loc),
      h.symbol ? el('span', { class: 'muted' }, ` · ${h.symbol}`) : null,
      el('pre', {}, h.snippet)));
  }
  return el('li', {}, el('h2', {}, `[${f.source}] `, el('a', { href: fileHref(f.source, f.path) }, f.path)), hits);
}

async function fileView(source, path, params) {
  const start = params.get('start');
  const end = params.get('end');
  const range = start ? `&start=${enc(start)}&end=${enc(end || start)}` : '';
  show(`${source}: ${path}`);
  try {
    const { text } = await api(`/api/file?source=${enc(source)}&path=${enc(path)}${range}`);
    const pre = el('pre', {});
    const lines = text.replace(/\n$/, '').split('\n');
    lines.forEach((line, i) =>
      pre.append(el('span', { class: 'line' }, el('span', { class: 'ln' }, String(Number(start || 1) + i)), line)));
    const links = el('p', {});
    if (start) links.append(el('a', { href: fileHref(source, path) }, 'Whole file'), ' · ');
    if (/\.md$/i.test(path)) links.append(el('a', { href: noteHref(source, path) }, 'As note'));
    main.append(links, pre);
  } catch (e) {
    failure(e);
  }
}

async function noteView(source, path) {
  show(`${source}: ${path}`);
  try {
    const n = await api(`/api/note?source=${enc(source)}&path=${enc(path)}`);
    main.querySelector('h1').textContent = n.title || path;
    document.title = `${n.title || path} · Hoard`;
    const meta = el('dl', {},
      el('dt', {}, 'File'), el('dd', {}, el('a', { href: fileHref(n.source, n.path) }, `[${n.source}] ${n.path}`)));
    if (n.type) meta.append(el('dt', {}, 'Type'), el('dd', {}, n.type));
    if (n.tags && n.tags.length) meta.append(el('dt', {}, 'Tags'), el('dd', {}, n.tags.join(', ')));
    const back = el('ul', {});
    for (const p of n.backlinks) back.append(el('li', {}, el('a', { href: noteHref(n.source, p) }, p)));
    main.append(meta, el('pre', { class: 'wrap' }, n.body),
      el('h2', {}, 'Backlinks'), n.backlinks.length ? back : el('p', { class: 'muted' }, 'None.'));
  } catch (e) {
    failure(e);
  }
}

const when = (s) => new Date(s * 1000).toLocaleString();

async function proposalsView() {
  show('Proposals');
  try {
    const ps = await api('/api/proposals');
    if (!ps.length) return main.append(el('p', {}, 'No open proposals.'));
    const head = el('tr', {}, ...['Path', 'Reason', 'Author', 'Status', 'Created'].map((h) => el('th', { scope: 'col' }, h)));
    const body = el('tbody', {});
    for (const p of ps) {
      body.append(el('tr', {},
        el('th', { scope: 'row' }, el('a', { href: `#/proposals/${enc(p.id)}` }, `[${p.source}] ${p.path}`)),
        el('td', {}, p.reason), el('td', {}, p.author), el('td', {}, p.status), el('td', {}, when(p.created_at))));
    }
    main.append(el('table', {}, el('thead', {}, head), body));
  } catch (e) {
    failure(e);
  }
}

function diffPre(diff) {
  const pre = el('pre', { class: 'diff' });
  for (const line of diff.split('\n')) {
    const cls = /^(\+\+\+|---)/.test(line) ? 'line'
      : line.startsWith('+') ? 'add' : line.startsWith('-') ? 'del' : line.startsWith('@@') ? 'hunk' : 'line';
    pre.append(el('span', { class: cls }, line));
  }
  return pre;
}

async function proposalView(id) {
  show(`Proposal ${id}`);
  try {
    const p = await api(`/api/proposals/${enc(id)}`);
    const meta = el('dl', {});
    for (const [k, v] of [['Source', p.source], ['Path', p.path], ['Reason', p.reason],
      ['Author', p.author], ['Status', p.status], ['Created', when(p.created_at)]]) {
      meta.append(el('dt', {}, k), el('dd', {}, v));
    }
    const result = el('p', { role: 'status' });
    const actions = el('div', { class: 'actions' });
    const decide = async (verb) => {
      if (!confirm(`${verb === 'approve' ? 'Approve and merge' : 'Reject'} proposal for ${p.path}?`)) return;
      try {
        const r = await api(`/api/proposals/${enc(id)}/${verb}`, 'POST');
        actions.remove();
        result.textContent = r.message || `Proposal ${r.status}.`;
      } catch (e) {
        if (e instanceof Unauthorized) return tokenForm();
        result.textContent = e.message;
        result.className = 'error';
      }
    };
    for (const verb of ['approve', 'reject']) {
      const b = el('button', { type: 'button' }, verb === 'approve' ? 'Approve' : 'Reject');
      b.addEventListener('click', () => decide(verb));
      actions.append(b);
    }
    main.append(meta, el('h2', {}, 'Diff'), diffPre(p.diff || '(empty diff)'),
      ['open', 'conflict'].includes(p.status) ? actions : null, result);
  } catch (e) {
    failure(e);
  }
}

function route() {
  if (!sessionStorage.getItem(KEY)) return tokenForm();
  const [path, qs] = location.hash.slice(1).split('?');
  const params = new URLSearchParams(qs || '');
  const parts = path.split('/').filter(Boolean).map(dec);
  for (const a of document.querySelectorAll('nav a')) {
    const here = a.getAttribute('href').slice(2) === (parts[0] || 'search');
    if (here) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  }
  switch (parts[0]) {
    case 'file': return fileView(parts[1], parts.slice(2).join('/'), params);
    case 'note': return noteView(parts[1], parts.slice(2).join('/'));
    case 'proposals': return parts[1] ? proposalView(parts[1]) : proposalsView();
    default: return searchView(params.get('q') || '');
  }
}

// The skip link's #main would be read as a route.
document.querySelector('.skip').addEventListener('click', (ev) => { ev.preventDefault(); main.focus(); });
window.addEventListener('hashchange', route);
route();
