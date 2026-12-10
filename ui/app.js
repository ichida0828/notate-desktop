// Notate メイン画面。素の JS（Tauri の window.__TAURI__ を使う）。
const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const S = {
  recordings: [], // 一覧
  selected: null, // 選んでいる録音の id
  view: null, // { meta, dir, mix_path, notes, silence }
  live: [], // 録音中の本文（その場の文字起こし）
  recording: null, // { id, started_ms, stars }
  busy: {}, // 保存・作り直し・話者の区別の最中の録音 id → 'finishing' | 'refining' | 'diarizing'
  progress: {}, // id → { done, total }
  settings: null,
  defaultRoot: '',
  activeLine: -1,
  notes: [], // 選んでいる録音のメモ [{ ms, text }]（ms が null は書き始め前の下書き）
  notesId: null, // notes がどの録音のものか
  editing: null, // 本文の行を編集中 { i, speaker, done }
  titleEditing: false,
  find: { open: false, query: '', hits: [], cur: -1 }, // この録音の中で探す
  search: { query: '', groups: null, seq: 0 }, // 全録音の検索
  tab: 'notes', // 右の列: notes | summary | ask | glossary
  ai: null, // 選んでいる録音の { summary, glossary, ask }（get_ai の結果）
  run: null, // 動いている AI の処理 { id, kind, status, percent, stream }
  pendingQ: null, // 答えを待っている質問 { id, text }
  diar: { ready: false, dir: '', size_text: '', total_bytes: 0, downloading: false },
  llmPresets: [],
  dl: { active: false, phase: '', done: 0, total: 0 }, // 話者の区別のモデルのダウンロード
  diarN: 0, // 話者の区別の人数（0 = 自動）
  spkEditing: 0, // 名前を付け替え中の相手の番号（0 = なし）
  attach: { id: null, items: [] }, // 選んでいる録音の添付（get_attachments の結果）
  folder: '', // 今開いているフォルダ（保存先ルートからの相対パス。空 = すべて）。一覧・検索・新しい録音の入れ先
  folderView: false, // フォルダの画面（質問・まとめ）を出している（folder.js）
};

// ---------------------------------------------------------------- 整形
const pad2 = (n) => String(n).padStart(2, '0');
function fmtTs(ms) {
  const t = Math.floor(ms / 1000);
  return `${pad2(Math.floor(t / 60))}:${pad2(t % 60)}`;
}
function fmtDur(ms) {
  const t = Math.round(ms / 1000);
  const h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), s = t % 60;
  return h > 0 ? `${h}時間${pad2(m)}分` : m > 0 ? `${m}分${pad2(s)}秒` : `${s}秒`;
}
function fmtDate(startedAt) {
  // "2026-12-09 19:30:12" → "12月9日 19:30"
  const m = /^(\d+)-(\d+)-(\d+) (\d+):(\d+)/.exec(startedAt || '');
  return m ? `${+m[2]}月${+m[3]}日 ${m[4]}:${m[5]}` : startedAt || '';
}
const keyLabel = (s) => (s || '').replace(/\+/g, ' + ');

function toast(msg, info = false) {
  const el = document.createElement('div');
  el.className = 'toast' + (info ? ' info' : '');
  el.textContent = msg;
  $('toasts').appendChild(el);
  setTimeout(() => el.remove(), 8000);
}

// ---------------------------------------------------------------- 共通の部品
const debounce = (fn, ms) => {
  let t = null;
  return (...a) => {
    clearTimeout(t);
    t = setTimeout(() => fn(...a), ms);
  };
};

// text を、強調する範囲（UTF-16 の位置）つきで el に入れる
function fillMarked(el, text, ranges) {
  el.textContent = '';
  let p = 0;
  for (const [s, e] of ranges || []) {
    if (s > p) el.append(text.slice(p, s));
    const m = document.createElement('mark');
    m.textContent = text.slice(s, e);
    el.append(m);
    p = e;
  }
  if (p < text.length) el.append(text.slice(p));
}

function autoGrow(ta) {
  ta.style.height = 'auto';
  ta.style.height = ta.scrollHeight + 'px';
}

// 本文を書き換えてよい状態か（録音中・保存中・作り直し中は不可。★と同じ）
function canEdit() {
  const id = S.selected;
  return !!(S.view && id && !S.busy[id] && !(S.recording && S.recording.id === id));
}

// 行の話者の表示名（自分／相手／区別済みの相手の名前）
function otherName(meta, no) {
  const n = (meta.other_names || [])[no - 1];
  return n && n.trim() ? n.trim() : `相手${no}`;
}
function lineLabel(l) {
  if (l.speaker === 'me') return '自分';
  return l.other_no && S.view ? otherName(S.view.meta, l.other_no) : '相手';
}
const otherCount = (meta) => meta.lines.reduce((m, l) => Math.max(m, l.other_no || 0), 0);

const recTitle = (r) => r.title || fmtDate(r.started_at);

// 今の位置（ミリ秒）。録音を開いていれば再生位置、録音中なら経過時間
function currentPosMs() {
  if (S.view) return Math.floor($('audio').currentTime * 1000);
  if (S.recording && S.recording.id === S.selected) return Math.max(0, Date.now() - S.recording.started_ms);
  return 0;
}

// ---------------------------------------------------------------- 一覧
function renderList() {
  const box = $('list');
  box.textContent = '';
  const rec = S.recording;
  if (rec) box.appendChild(listItem({ id: rec.id, live: true }));
  const rows = S.recordings.filter((r) => !(rec && r.id === rec.id) && inFolder(r.id, S.folder));
  for (const r of rows) box.appendChild(listItem(r));
  if (!rec && rows.length === 0) {
    const d = document.createElement('div');
    d.className = 'list-empty';
    d.textContent = S.folder ? 'このフォルダには録音がありません' : 'まだ録音がありません';
    box.appendChild(d);
  }
}

function tag(text, cls = '') {
  const s = document.createElement('span');
  s.className = 'tag ' + cls;
  s.textContent = text;
  return s;
}

// id（ルートからの相対パス）が folder（とその下）に入っているか。folder が空ならすべて
const inFolder = (id, folder) => !folder || id === folder || id.startsWith(folder + '/');

function listItem(r) {
  const b = document.createElement('button');
  b.className = 'item' + (S.selected === r.id && !S.folderView ? ' selected' : '');
  if (!r.live) b.dataset.rid = r.id; // フォルダへのドラッグ移動（folder.js）
  b.setAttribute('role', 'option');
  const t1 = document.createElement('div');
  t1.className = 't1';
  const title = document.createElement('span');
  title.className = 'grow ellip';
  title.textContent = r.live ? '録音中' : recTitle(r);
  t1.appendChild(title);
  const t2 = document.createElement('div');
  t2.className = 't2';
  if (r.live) {
    t2.textContent = 'その場の文字起こしを表示中';
    t1.appendChild(tag('● 録音中', 'live'));
  } else {
    if (r.title) {
      const d = document.createElement('span');
      d.textContent = fmtDate(r.started_at);
      t2.appendChild(d);
    }
    // 開いているフォルダより深いところにある録音は、その場所を出す
    if (r.folder && r.folder !== S.folder) {
      const f = document.createElement('span');
      f.className = 'item-folder ellip';
      f.textContent = S.folder ? r.folder.slice(S.folder.length + 1) : r.folder;
      f.title = r.folder;
      t2.appendChild(f);
    }
    const dur = document.createElement('span');
    dur.textContent = fmtDur(r.duration_ms);
    t2.appendChild(dur);
    if (r.star_count > 0) {
      const st = document.createElement('span');
      st.className = 'star';
      st.textContent = `★ ${r.star_count}`;
      t2.appendChild(st);
    }
    if (r.edited_count > 0) {
      const ed = document.createElement('span');
      ed.textContent = `✎ ${r.edited_count}`;
      ed.title = `直した行が ${r.edited_count} 行あります`;
      t2.appendChild(ed);
    }
    if (S.busy[r.id] === 'refining') t1.appendChild(tag('作り直し中', 'work'));
    else if (S.busy[r.id] === 'diarizing') t1.appendChild(tag('話者を区別中', 'work'));
    else if (S.busy[r.id] === 'finishing') t1.appendChild(tag('保存中', 'work'));
    else if (r.model === 'nano' && r.refine === 'failed') t1.appendChild(tag('その場の結果'));
  }
  b.append(t1, t2);
  // 要約があれば、題名の下に冒頭を少しだけ出す
  if (!r.live && r.summary) {
    const t3 = document.createElement('div');
    t3.className = 't3';
    t3.textContent = r.summary;
    t3.title = r.summary;
    b.appendChild(t3);
  }
  b.addEventListener('click', () => select(r.id));
  return b;
}

// 要約ができたあと: 一覧（題名・要約の冒頭）と、開いている録音の題名を読み直す
async function refreshAfterSummary(id) {
  await refreshList();
  if (S.selected !== id || !S.view) return;
  try {
    const v = await invoke('get_recording', { id });
    if (S.selected === id && S.view) S.view.meta.title = v.meta.title;
  } catch (_) {
    /* 読めなくても要約は済んでいる */
  }
}

async function refreshList() {
  try {
    S.recordings = await invoke('list_recordings');
  } catch (e) {
    toast(String(e));
  }
  await refreshFolders(); // folder.js: フォルダの木
  renderList();
  if (S.search.query) runSearch();
}

// ---------------------------------------------------------------- 全録音の検索
async function runSearch() {
  const q = $('q').value.trim();
  const seq = ++S.search.seq;
  S.search.query = q;
  if (!q) {
    S.search.groups = null;
    renderSearch();
    return;
  }
  try {
    const groups = await invoke('search_all', { folder: S.folder, query: q });
    if (seq !== S.search.seq) return; // 古い結果は捨てる
    S.search.groups = groups;
  } catch (e) {
    toast(String(e));
    return;
  }
  renderSearch();
}

function renderSearch() {
  const groups = S.search.groups;
  $('list').hidden = groups !== null;
  const box = $('results');
  box.hidden = groups === null;
  box.textContent = '';
  if (groups === null) return;
  if (groups.length === 0) {
    const d = document.createElement('div');
    d.className = 'list-empty';
    d.textContent = '見つかりませんでした';
    box.appendChild(d);
    return;
  }
  for (const g of groups) {
    const head = document.createElement('button');
    head.className = 'res-head' + (S.selected === g.id ? ' selected' : '');
    const t = document.createElement('span');
    t.className = 'grow ellip';
    t.textContent = g.title;
    const c = document.createElement('span');
    c.className = 'sub';
    c.textContent = g.total > g.hits.length ? `${g.total} 件（先頭の ${g.hits.length} 件）` : `${g.total} 件`;
    head.append(t, c);
    head.addEventListener('click', () => select(g.id));
    box.appendChild(head);
    for (const h of g.hits) box.appendChild(hitRow(g, h));
  }
}

function hitRow(g, h) {
  const b = document.createElement('button');
  b.className = 'hit';
  const meta = document.createElement('div');
  meta.className = 'hit-meta';
  const kind = { title: '題名', line: h.speaker === 'me' ? '自分' : '相手', note: 'メモ', attach: '添付' }[h.kind];
  meta.textContent = h.kind === 'title' ? kind : `${fmtTs(h.ms)}　${kind}`;
  if (h.star) {
    const st = document.createElement('span');
    st.className = 'star';
    st.textContent = ' ★';
    meta.appendChild(st);
  }
  const body = document.createElement('div');
  body.className = 'hit-text';
  fillMarked(body, h.text, h.ranges);
  b.append(meta);
  if (h.prev) b.appendChild(ctxLine(h.prev));
  b.appendChild(body);
  if (h.next) b.appendChild(ctxLine(h.next));
  b.addEventListener('click', () => openHit(g.id, h));
  return b;
}

function ctxLine(text) {
  const d = document.createElement('div');
  d.className = 'hit-ctx';
  d.textContent = text;
  return d;
}

// 検索結果を押したら、その録音のその行（メモ）へ飛んで、再生位置を合わせる
async function openHit(id, h) {
  if (S.selected !== id) await select(id);
  if (!S.view) return;
  openFind({ query: S.search.query, focus: false, pick: { kind: h.kind, index: h.index } });
  if (h.kind === 'line') jumpToLine(h.index, { seek: true });
  else if (h.kind === 'note') jumpToNote(h.index, { seek: true });
  else if (h.kind === 'attach') jumpToAttach(h.index, { seek: true });
}

$('q').addEventListener('input', debounce(runSearch, 200));
$('q').addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    $('q').value = '';
    runSearch();
  }
});

// ---------------------------------------------------------------- 詳細
async function select(id) {
  await flushNotes();
  cancelEditSilently();
  closeFind();
  S.selected = id;
  S.folderView = false;
  S.view = null;
  S.activeLine = -1;
  const audio = $('audio');
  audio.pause();
  audio.removeAttribute('src');
  const hasDisk = S.recordings.some((r) => r.id === id);
  if (hasDisk) {
    try {
      S.view = await invoke('get_recording', { id });
      audio.src = convertFileSrc(S.view.mix_path);
      applyRate();
    } catch (e) {
      if (!S.busy[id] && !(S.recording && S.recording.id === id)) toast(String(e));
    }
  }
  // メモ。同じ録音を読み直すときは、手元の（入力途中かもしれない）ものを使う
  if (S.notesId !== id) {
    S.notes = S.view ? S.view.notes.map((n) => ({ ...n })) : [];
    if (!S.view) {
      try {
        S.notes = (await invoke('get_notes', { id })).map((n) => ({ ...n }));
      } catch (_) {
        S.notes = [];
      }
    }
    S.notesId = id;
  }
  S.ai = null;
  S.spkEditing = 0;
  await loadAttachments(id);
  if (S.view) await loadAi(id);
  renderList();
  if (S.search.groups) renderSearch();
  renderDetail();
  renderNotes();
}

function renderDetail() {
  if (renderFolderPane()) return; // フォルダの画面（folder.js）を出しているときは、録音の画面は出さない
  const id = S.selected;
  const isLive = !!(S.recording && S.recording.id === id);
  const finishingNoMeta = !S.view && !!S.busy[id];
  const show = !!id && (S.view || isLive || finishingNoMeta);
  $('empty').hidden = show;
  $('detail').hidden = !show;
  if (!show) return;

  let title, sub;
  if (S.view) {
    const m = S.view.meta;
    title = m.title || fmtDate(m.started_at);
    const stars = m.lines.filter((l) => l.star).length;
    const edited = m.lines.filter((l) => l.edited).length;
    const model = m.model === '2b' ? '作り直し済み（2B）' : m.refine === 'failed' ? 'その場の結果（作り直しに失敗）' : 'その場の結果（Nano）';
    sub = [m.title ? fmtDate(m.started_at) : null, fmtDur(m.duration_ms), stars ? `★ ${stars}` : null, edited ? `✎ 直した行 ${edited}` : null, model]
      .filter(Boolean)
      .join('　');
  } else {
    title = isLive ? '録音中' : '保存しています';
    sub = 'その場の文字起こし（Nano）。録音を止めると 2B で作り直します';
  }
  if (!S.titleEditing) $('d-title').textContent = title;
  $('d-sub').textContent = sub;
  $('btn-open-folder').hidden = !S.view;
  $('btn-shot').hidden = !(S.view || isLive);
  $('btn-find').hidden = !S.view;
  $('btn-export').hidden = !S.view || !!S.busy[id];
  $('btn-title').hidden = !canEdit() || S.titleEditing;
  $('player').hidden = !S.view;
  $('btn-rebuild').hidden = !S.view || !!S.busy[id];
  $('btn-move').hidden = !S.view || !!S.busy[id];
  const why = aiReason();
  $('btn-rebuild').disabled = !!why;
  $('btn-rebuild').title = why || '大きいモデル（2B）で、この録音の文字起こしを作り直します';

  renderBanner();
  renderLines();
  renderStarbar();
  renderSpkbar();
  renderAi();
  renderAttachPane();
}

// 本文の行。スクロール位置は保つ
function renderLines() {
  const id = S.selected;
  const isLive = !!(S.recording && S.recording.id === id);
  const lines = S.view ? S.view.meta.lines : S.live;
  const box = $('lines');
  const keepTop = box.scrollTop;
  box.textContent = '';
  if (!lines.length) {
    const d = document.createElement('div');
    d.className = 'lines-empty';
    d.textContent = isLive ? '話し始めると、ここに文字が出ます' : '文字起こしされた言葉はありません';
    box.appendChild(d);
  }
  const editable = canEdit();
  const slots = attachSlots();
  lines.forEach((l, i) => {
    for (const a of slots.get(i) || []) box.appendChild(attachRow(a));
    box.appendChild(lineRow(l, i, editable));
  });
  for (const a of slots.get(lines.length) || []) box.appendChild(attachRow(a));
  if (!S.view) box.scrollTop = box.scrollHeight;
  else box.scrollTop = keepTop;
  S.activeLine = -1;
  markActiveLine();
  applyFindMarks();
}

function lineRow(l, i, editable) {
  const row = document.createElement('div');
  row.className = 'line ' + (l.speaker === 'me' ? 'me' : 'other') + (l.star ? ' starred' : '') + (l.edited ? ' edited' : '');
  row.dataset.index = i;
  const ts = document.createElement('div');
  ts.className = 'ts';
  ts.textContent = fmtTs(l.start_ms);
  const who = document.createElement('div');
  who.className = 'who';
  who.textContent = lineLabel(l);
  if (l.speaker === 'other' && l.other_no) row.classList.add('split');
  const tx = document.createElement('div');
  tx.className = 'tx';
  const tt = document.createElement('span');
  tt.className = 'tt';
  tt.textContent = l.text;
  tx.appendChild(tt);
  if (l.edited) {
    const e = document.createElement('span');
    e.className = 'edited-tag';
    e.textContent = '編集済';
    e.title = '直した行です。録音を作り直すと元に戻ります';
    tx.appendChild(e);
  }
  const act = document.createElement('div');
  act.className = 'act';
  const ed = document.createElement('button');
  ed.className = 'ed';
  ed.textContent = '✎';
  ed.title = '文字を直す（ダブルクリックでも）';
  ed.hidden = !editable;
  ed.addEventListener('click', (ev) => {
    ev.stopPropagation();
    startEdit(i);
  });
  const st = document.createElement('button');
  st.className = 'st';
  st.textContent = l.star ? '★' : '☆';
  st.title = l.star ? '★を外す' : '★を付ける';
  st.hidden = !editable;
  st.addEventListener('click', (ev) => {
    ev.stopPropagation();
    toggleStar(i);
  });
  act.append(ed, st);
  row.append(ts, who, tx, act);
  if (S.view) {
    row.addEventListener('click', () => {
      if (S.editing) return;
      playFrom(l.start_ms);
    });
    if (editable) row.addEventListener('dblclick', () => startEdit(i));
  }
  return row;
}

function lineEl(i) {
  return [...$('lines').children].find((r) => +r.dataset.index === i);
}

function renderBanner() {
  const id = S.selected;
  const ph = S.busy[id];
  const banner = $('banner');
  if ((S.recording && S.recording.id === id) || !ph) {
    banner.hidden = true;
    return;
  }
  banner.hidden = false;
  const p = S.progress[id];
  const bar = $('bar');
  if (ph === 'refining' && p && p.total > 0) {
    $('banner-text').textContent = '大きいモデル（2B）で作り直しています';
    $('banner-num').textContent = `${p.done} / ${p.total}`;
    bar.classList.remove('indeterminate');
    $('bar-fill').style.width = `${Math.round((p.done / p.total) * 100)}%`;
  } else if (ph === 'diarizing') {
    const r = S.run && S.run.id === id && S.run.kind === 'diarize' ? S.run : null;
    $('banner-text').textContent = (r && r.status) || '話者を区別しています';
    if (r && r.percent != null) {
      $('banner-num').textContent = `${r.percent}%`;
      bar.classList.remove('indeterminate');
      $('bar-fill').style.width = `${r.percent}%`;
    } else {
      $('banner-num').textContent = '';
      bar.classList.add('indeterminate');
      $('bar-fill').style.width = '';
    }
  } else {
    $('banner-text').textContent = ph === 'refining' ? '大きいモデルを読み込んでいます' : '録音を保存しています';
    $('banner-num').textContent = '';
    bar.classList.add('indeterminate');
    $('bar-fill').style.width = '';
  }
}

async function toggleStar(i) {
  if (!S.view) return;
  const l = S.view.meta.lines[i];
  try {
    S.view.meta = await invoke('set_star', { id: S.selected, index: i, star: !l.star });
    renderDetail();
    refreshList();
  } catch (e) {
    toast(String(e));
  }
}

// ---------------------------------------------------------------- ★の一覧
function renderStarbar() {
  const bar = $('starbar');
  bar.textContent = '';
  const stars = S.view ? S.view.meta.lines.map((l, i) => ({ l, i })).filter((x) => x.l.star) : [];
  bar.hidden = stars.length === 0;
  if (!stars.length) return;
  const label = document.createElement('span');
  label.className = 'star-label';
  label.textContent = `★ ${stars.length}`;
  bar.appendChild(label);
  for (const { l, i } of stars) {
    const b = document.createElement('button');
    b.className = 'chip';
    b.title = l.text;
    const t = document.createElement('span');
    t.className = 'chip-ts';
    t.textContent = fmtTs(l.start_ms);
    const x = document.createElement('span');
    x.className = 'chip-tx';
    x.textContent = l.text;
    b.append(t, x);
    b.addEventListener('click', () => jumpToLine(i, { seek: true }));
    bar.appendChild(b);
  }
}

// その行へ飛ぶ（見える所までスクロールし、印をつけ、seek なら再生位置を合わせる）
function jumpToLine(i, { seek = false } = {}) {
  const row = lineEl(i);
  if (!row) return;
  row.scrollIntoView({ block: 'center', behavior: 'smooth' });
  flash(row);
  if (seek && S.view) seekTo(S.view.meta.lines[i].start_ms);
}
function flash(el) {
  el.classList.remove('flash');
  void el.offsetWidth;
  el.classList.add('flash');
}
function seekTo(ms) {
  const a = $('audio');
  if (!a.getAttribute('src')) return;
  a.currentTime = Math.max(0, ms / 1000 - 0.15);
}

// ---------------------------------------------------------------- 本文の編集
function startEdit(i) {
  if (!canEdit() || S.editing) return;
  const l = S.view.meta.lines[i];
  const row = lineEl(i);
  if (!row) return;
  const tx = row.querySelector('.tx');
  S.editing = { i, speaker: l.speaker, done: false };
  tx.textContent = '';
  row.classList.add('editing');
  const ta = document.createElement('textarea');
  ta.className = 'edit-ta';
  ta.rows = 1;
  ta.value = l.text;
  ta.spellcheck = false;
  const bar = document.createElement('div');
  bar.className = 'edit-bar';
  const seg = document.createElement('div');
  seg.className = 'seg';
  const btns = {};
  for (const [v, name] of [['me', '自分'], ['other', '相手']]) {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = name;
    b.className = S.editing.speaker === v ? 'on' : '';
    b.addEventListener('mousedown', (e) => e.preventDefault()); // 入力欄から焦点を外さない
    b.addEventListener('click', () => {
      S.editing.speaker = v;
      for (const k in btns) btns[k].className = k === v ? 'on' : '';
      ta.focus();
    });
    btns[v] = b;
    seg.appendChild(b);
  }
  const hint = document.createElement('span');
  hint.className = 'sub';
  hint.textContent = 'Enter で確定　Esc で取り消し';
  bar.append(seg, hint);
  tx.append(ta, bar);
  autoGrow(ta);
  ta.addEventListener('input', () => autoGrow(ta));
  ta.addEventListener('keydown', (e) => {
    if (e.isComposing || e.keyCode === 229) return; // 変換中の Enter は確定に使わない
    if (e.key === 'Enter') {
      e.preventDefault();
      commitEdit(ta.value);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      cancelEdit();
    }
  });
  ta.addEventListener('blur', () => {
    if (S.editing && !S.editing.done) commitEdit(ta.value);
  });
  ta.focus();
  ta.setSelectionRange(ta.value.length, ta.value.length);
}

function cancelEditSilently() {
  if (S.editing) S.editing.done = true;
  S.editing = null;
}
function cancelEdit() {
  cancelEditSilently();
  renderLines();
}

async function commitEdit(raw) {
  const ed = S.editing;
  if (!ed || ed.done) return;
  ed.done = true;
  const l = S.view.meta.lines[ed.i];
  const text = raw.replace(/\s*[\r\n]+\s*/g, ' ').trim();
  S.editing = null;
  if (!text) {
    toast('文字を空にはできません。元に戻しました');
    renderLines();
    return;
  }
  if (text === l.text && ed.speaker === l.speaker) {
    renderLines();
    return;
  }
  try {
    S.view.meta = await invoke('update_line', { id: S.selected, index: ed.i, text, speaker: ed.speaker });
  } catch (e) {
    toast(String(e));
  }
  renderDetail();
  refreshList();
  if (S.find.open && S.find.query) runFind(true);
}

// ---------------------------------------------------------------- この録音の中で探す
function openFind({ query = null, focus = true, pick = null } = {}) {
  if (!S.view) return;
  S.find.open = true;
  $('findbar').hidden = false;
  if (query !== null) $('find-q').value = query;
  S.find.query = $('find-q').value.trim();
  if (focus) {
    $('find-q').focus();
    $('find-q').select();
  }
  runFind(false, pick);
}
function closeFind() {
  S.find = { open: false, query: '', hits: [], cur: -1 };
  $('findbar').hidden = true;
  $('find-q').value = '';
  applyFindMarks();
}

async function runFind(keepCur = false, pick = null) {
  const q = $('find-q').value.trim();
  S.find.query = q;
  if (!q || !S.view) {
    S.find.hits = [];
    S.find.cur = -1;
    updateFindCount();
    applyFindMarks();
    return;
  }
  let hits = [];
  try {
    hits = (await invoke('search_in', { id: S.selected, query: q })).filter((h) => h.kind !== 'title');
  } catch (e) {
    toast(String(e));
  }
  if (q !== S.find.query) return; // 入力が進んでいたら古い結果は捨てる
  const prev = keepCur ? S.find.hits[S.find.cur] : null;
  S.find.hits = hits;
  let cur = hits.length ? 0 : -1;
  const want = pick || (prev && { kind: prev.kind, index: prev.index });
  if (want) {
    const k = hits.findIndex((h) => h.kind === want.kind && h.index === want.index);
    if (k >= 0) cur = k;
  }
  S.find.cur = cur;
  updateFindCount();
  applyFindMarks();
  if (!pick && cur >= 0 && !keepCur) focusHit(hits[cur]);
}

function updateFindCount() {
  const f = S.find;
  $('find-count').textContent = !f.query ? '' : f.hits.length ? `${f.cur + 1} / ${f.hits.length}` : '見つかりません';
}

// 当たりの行（メモ）に印を付け、文字の当たった部分を強調する
function applyFindMarks() {
  const open = S.find.open && S.view;
  const byLine = new Map();
  const noteHits = [];
  if (open) {
    S.find.hits.forEach((h, k) => {
      if (h.kind === 'line') byLine.set(h.index, { h, k });
      else if (h.kind === 'note') noteHits.push({ h, k });
    });
  }
  for (const row of $('lines').children) {
    const i = +row.dataset.index;
    const hit = byLine.get(i);
    row.classList.toggle('found', !!hit);
    row.classList.toggle('cur-hit', !!hit && hit.k === S.find.cur);
    const tt = row.querySelector('.tt');
    const l = S.view && S.view.meta.lines[i];
    if (!tt || !l || S.editing) continue;
    if (hit && hit.h.text === l.text) fillMarked(tt, l.text, hit.h.ranges);
    else if (tt.querySelector('mark')) tt.textContent = l.text;
  }
  for (const r of $('notes').children) {
    const idx = +r.dataset.index;
    const hit = noteHits.find((x) => x.h.index === idx);
    r.classList.toggle('found', !!open && !!hit);
    r.classList.toggle('cur-hit', !!open && !!hit && hit.k === S.find.cur);
  }
}

function focusHit(h) {
  if (!h) return;
  if (h.kind === 'line') jumpToLine(h.index);
  else if (h.kind === 'attach') jumpToAttach(h.index);
  else jumpToNote(h.index);
}
function stepFind(d) {
  const n = S.find.hits.length;
  if (!n) return;
  S.find.cur = (S.find.cur + d + n) % n;
  updateFindCount();
  applyFindMarks();
  focusHit(S.find.hits[S.find.cur]);
}

$('btn-find').addEventListener('click', () => openFind());
$('find-q').addEventListener('input', debounce(() => runFind(), 150));
$('find-q').addEventListener('keydown', (e) => {
  if (e.isComposing || e.keyCode === 229) return;
  if (e.key === 'Enter') {
    e.preventDefault();
    stepFind(e.shiftKey ? -1 : 1);
  } else if (e.key === 'Escape') {
    e.preventDefault();
    closeFind();
  }
});
$('find-next').addEventListener('click', () => stepFind(1));
$('find-prev').addEventListener('click', () => stepFind(-1));
$('find-close').addEventListener('click', closeFind);
document.addEventListener('keydown', (e) => {
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'f') {
    e.preventDefault();
    if (S.view && !$('detail').hidden) openFind();
    else $('q').focus();
  } else if (e.altKey && !e.ctrlKey && e.key.toLowerCase() === 'n') {
    if (!$('detail').hidden) {
      e.preventDefault();
      addNote();
    }
  } else if (e.key === 'Escape') {
    $('export-menu').hidden = true;
  }
});

// ---------------------------------------------------------------- 題名
function startTitleEdit() {
  if (!canEdit() || S.titleEditing) return;
  S.titleEditing = true;
  const inp = $('d-title-input');
  inp.value = S.view.meta.title || '';
  inp.placeholder = fmtDate(S.view.meta.started_at);
  $('d-title').hidden = true;
  $('btn-title').hidden = true;
  inp.hidden = false;
  inp.focus();
  inp.select();
}
function endTitleEdit() {
  S.titleEditing = false;
  $('d-title-input').hidden = true;
  $('d-title').hidden = false;
}
async function commitTitle() {
  if (!S.titleEditing) return;
  const v = $('d-title-input').value;
  endTitleEdit();
  const cur = S.view ? S.view.meta.title || '' : '';
  if (!S.view || v.trim().replace(/\s+/g, ' ') === cur) {
    renderDetail();
    return;
  }
  try {
    S.view.meta = await invoke('set_title', { id: S.selected, title: v });
  } catch (e) {
    toast(String(e));
  }
  renderDetail();
  refreshList();
}
$('btn-title').addEventListener('click', startTitleEdit);
$('d-title').addEventListener('dblclick', startTitleEdit);
$('d-title-input').addEventListener('keydown', (e) => {
  if (e.isComposing || e.keyCode === 229) return;
  if (e.key === 'Enter') {
    e.preventDefault();
    commitTitle();
  } else if (e.key === 'Escape') {
    e.preventDefault();
    e.stopPropagation();
    endTitleEdit();
    renderDetail();
  }
});
$('d-title-input').addEventListener('blur', commitTitle);

// ---------------------------------------------------------------- メモ欄
let notesTimer = null;
function scheduleSaveNotes() {
  clearTimeout(notesTimer);
  notesTimer = setTimeout(() => {
    notesTimer = null;
    saveNotesNow();
  }, 600);
}
async function saveNotesNow() {
  const id = S.notesId;
  if (!id) return;
  const notes = S.notes.filter((n) => n.ms !== null && n.text.trim()).map((n) => ({ ms: n.ms, text: n.text }));
  try {
    await invoke('save_notes', { id, notes });
    if (S.search.query) runSearch();
  } catch (e) {
    toast('メモを保存できません: ' + e);
  }
}
async function flushNotes() {
  if (notesTimer !== null) {
    clearTimeout(notesTimer);
    notesTimer = null;
    await saveNotesNow();
  }
}

function noteRow(n, i) {
  const row = document.createElement('div');
  row.className = 'note';
  row.dataset.index = i;
  const ts = document.createElement('button');
  ts.className = 'nts';
  const showTs = () => {
    ts.textContent = n.ms === null ? '--:--' : fmtTs(n.ms);
    ts.disabled = n.ms === null || !S.view;
    ts.title = S.view ? 'ここから再生' : '録音の経過時間';
  };
  showTs();
  ts.addEventListener('click', () => {
    if (n.ms !== null) playFrom(n.ms);
  });
  const ta = document.createElement('textarea');
  ta.className = 'note-ta';
  ta.rows = 1;
  ta.value = n.text;
  ta.placeholder = 'メモ';
  ta.spellcheck = false;
  ta.addEventListener('input', () => {
    if (n.ms === null) {
      n.ms = Math.floor(currentPosMs() / 1000) * 1000; // 書き始めた時点の位置
      showTs();
    }
    n.text = ta.value;
    autoGrow(ta);
    scheduleSaveNotes();
  });
  ta.addEventListener('keydown', (e) => {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Escape' || (e.key === 'Enter' && !e.shiftKey)) {
      e.preventDefault();
      e.stopPropagation();
      ta.blur();
    }
  });
  ta.addEventListener('blur', () => {
    if (!S.notes.includes(n)) return;
    if (!n.text.trim()) {
      S.notes = S.notes.filter((x) => x !== n);
      renderNotes();
      scheduleSaveNotes();
      return;
    }
    // 時刻順に並べ直す（順番が変わるときだけ作り直す）
    const sorted = [...S.notes].sort((a, b) => (a.ms ?? Infinity) - (b.ms ?? Infinity));
    if (sorted.some((x, k) => x !== S.notes[k])) {
      S.notes = sorted;
      renderNotes();
    }
  });
  const del = document.createElement('button');
  del.className = 'note-del';
  del.textContent = '×';
  del.title = 'このメモを削除';
  del.addEventListener('click', () => {
    S.notes = S.notes.filter((x) => x !== n);
    renderNotes();
    scheduleSaveNotes();
  });
  row.append(ts, ta, del);
  queueMicrotask(() => autoGrow(ta));
  return row;
}

function renderNotes() {
  const box = $('notes');
  box.textContent = '';
  if (!S.notes.length) {
    const d = document.createElement('div');
    d.className = 'notes-empty';
    d.textContent = '「＋ メモを足す」を押して書き始めると、そのときの再生位置（録音中は経過時間）が時刻になります。時刻を押すとそこから再生します。';
    box.appendChild(d);
  }
  S.notes.forEach((n, i) => box.appendChild(noteRow(n, i)));
  applyFindMarks();
}

function addNote() {
  if (!S.selected || $('detail').hidden) return;
  let draft = S.notes.find((n) => n.ms === null && !n.text);
  if (!draft) {
    draft = { ms: null, text: '' };
    S.notes.push(draft);
    renderNotes();
  }
  const row = [...$('notes').children].find((r) => r.dataset.index === String(S.notes.indexOf(draft)));
  const ta = row && row.querySelector('textarea');
  if (ta) {
    ta.focus();
    row.scrollIntoView({ block: 'nearest' });
  }
}
$('btn-note-add').addEventListener('click', addNote);

function jumpToNote(i, { seek = false } = {}) {
  const row = [...$('notes').children].find((r) => r.dataset.index === String(i));
  if (!row) return;
  row.scrollIntoView({ block: 'center', behavior: 'smooth' });
  flash(row);
  if (seek && S.view && S.notes[i] && S.notes[i].ms !== null) seekTo(S.notes[i].ms);
}

// ---------------------------------------------------------------- 書き出し
$('btn-export').addEventListener('click', (e) => {
  e.stopPropagation();
  $('export-menu').hidden = !$('export-menu').hidden;
});
document.addEventListener('click', (e) => {
  if (!e.target.closest('.menu-wrap')) $('export-menu').hidden = true;
});
$('export-menu').addEventListener('click', async (e) => {
  const b = e.target.closest('button[data-kind]');
  if (!b) return;
  $('export-menu').hidden = true;
  await flushNotes(); // 書いたばかりのメモも含める
  try {
    const path = await invoke('export_recording', { id: S.selected, kind: b.dataset.kind });
    if (path) toast(`書き出しました: ${path}`, true);
  } catch (err) {
    toast(String(err));
  }
});

// ---------------------------------------------------------------- 再生
function playFrom(ms) {
  const a = $('audio');
  if (!a.getAttribute('src')) return;
  a.currentTime = Math.max(0, ms / 1000 - 0.15);
  a.play().catch((e) => toast('再生できません: ' + e));
}

function markActiveLine() {
  if (!S.view) return;
  const idx = S.activeLine;
  const rows = $('lines').children;
  for (const r of rows) r.classList.toggle('active', +r.dataset.index === idx);
  const row = [...rows].find((r) => +r.dataset.index === idx);
  if (row && !$('audio').paused) row.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
}

$('audio').addEventListener('timeupdate', () => {
  if (!S.view) return;
  const t = $('audio').currentTime * 1000;
  const lines = S.view.meta.lines;
  let idx = -1;
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].start_ms <= t + 150) idx = i;
    else break;
  }
  if (lines[idx] && t > lines[idx].end_ms + 1500) idx = -1;
  if (idx === S.activeLine) return;
  S.activeLine = idx;
  markActiveLine();
});
$('audio').addEventListener('error', () => {
  if (S.view && $('audio').getAttribute('src')) toast('音声（mix.wav）を再生できません');
});

// 再生の速さ
function applyRate() {
  const a = $('audio');
  const r = S.settings ? S.settings.playback_rate || 1 : 1;
  a.defaultPlaybackRate = r;
  a.playbackRate = r;
}
$('audio').addEventListener('loadedmetadata', applyRate);

// 無音を飛ばす。再生中だけ 80 ミリ秒ごとに見て、飛ばす区間の中なら終わりへ移る
// （区間の計算は notate-core の silence.rs。ここでは位置の探索だけ）
function skipTarget(ranges, posMs) {
  let lo = 0, hi = ranges.length - 1, ans = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (ranges[mid][0] <= posMs) { ans = mid; lo = mid + 1; } else hi = mid - 1;
  }
  if (ans < 0) return null;
  return posMs < ranges[ans][1] ? ranges[ans][1] : null;
}
let skipTimer = null;
function skipTick() {
  const a = $('audio');
  if (!S.view || a.paused || a.ended || !$('opt-skip').checked) return;
  const to = skipTarget(S.view.silence || [], a.currentTime * 1000);
  if (to !== null) a.currentTime = Math.min(to / 1000, a.duration || to / 1000);
}
function startSkipTimer() {
  if (skipTimer === null) skipTimer = setInterval(skipTick, 80);
}
function stopSkipTimer() {
  clearInterval(skipTimer);
  skipTimer = null;
}
$('audio').addEventListener('play', startSkipTimer);
$('audio').addEventListener('pause', stopSkipTimer);
$('audio').addEventListener('ended', stopSkipTimer);

async function savePlaybackPrefs() {
  const rate = parseFloat($('opt-rate').value) || 1;
  try {
    S.settings = await invoke('set_playback_prefs', { skipSilence: $('opt-skip').checked, rate });
  } catch (e) {
    toast(String(e));
  }
  applyRate();
}
$('opt-skip').addEventListener('change', savePlaybackPrefs);
$('opt-rate').addEventListener('change', savePlaybackPrefs);

// ---------------------------------------------------------------- 録音の操作
function applyRecordingState() {
  const rec = S.recording;
  $('btn-rec').classList.toggle('recording', !!rec);
  $('rec-label').textContent = rec ? '録音を停止' : '録音を開始';
  renderDeviceButtons();
}
$('btn-rec').addEventListener('click', async () => {
  try {
    if (S.recording) await invoke('stop_recording');
    else await invoke('start_recording');
  } catch (e) {
    toast(String(e));
  }
});
$('btn-root').addEventListener('click', () => invoke('open_folder', { id: null }).catch((e) => toast(String(e))));
$('btn-open-folder').addEventListener('click', () => invoke('open_folder', { id: S.selected }).catch((e) => toast(String(e))));

// ---------------------------------------------------------------- イベント
listen('recording-started', async (ev) => {
  await flushNotes();
  cancelEditSilently();
  closeFind();
  S.recording = ev.payload;
  S.folderView = false;
  S.live = [];
  applyRecordingState();
  S.selected = ev.payload.id;
  S.view = null;
  S.notes = [];
  S.notesId = ev.payload.id;
  $('audio').removeAttribute('src');
  renderList();
  renderDetail();
  renderNotes();
});
listen('recording-stopped', () => {
  S.recording = null;
  applyRecordingState();
  renderList();
  renderDetail();
});
listen('live-line', (ev) => {
  S.live.push(ev.payload);
  if (!S.view && S.selected && (S.recording?.id === S.selected || S.busy[S.selected])) renderLines();
});
listen('phase', async (ev) => {
  const { id, phase } = ev.payload;
  if (phase === 'finishing' || phase === 'refining' || phase === 'diarizing') S.busy[id] = phase;
  else if (phase === 'idle') {
    delete S.busy[id];
    delete S.progress[id];
  }
  if (phase === 'idle' || phase === 'refining' || phase === 'diarizing') await refreshList();
  if (S.selected === id && phase === 'idle') await select(id);
  else {
    renderList();
    if (S.selected === id) renderDetail();
  }
});
listen('refine-progress', (ev) => {
  const { id, done, total } = ev.payload;
  S.progress[id] = { done, total };
  if (S.selected === id) renderBanner();
});
listen('saved', async (ev) => {
  const { id } = ev.payload;
  await refreshList();
  // 保存できたら、その場の本文からディスクの本文へ切り替える
  if (S.selected === id && !(S.recording && S.recording.id === id)) {
    const keepTop = $('lines').scrollTop;
    await select(id);
    $('lines').scrollTop = keepTop;
  }
});
listen('warning', (ev) => toast(String(ev.payload)));

// ---------------------------------------------------------------- 添付（スクショ・PC 内ファイル）
async function loadAttachments(id) {
  try {
    S.attach = { id, items: await invoke('get_attachments', { id }) };
  } catch (_) {
    S.attach = { id, items: [] };
  }
}
const attachItems = () => (S.attach.id === S.selected ? S.attach.items : []);

// 本文の「何行目の前に」入れるか（slot）ごとの添付
function attachSlots() {
  const m = new Map();
  if (!S.view) return m;
  for (const a of attachItems()) {
    if (a.ms === null || a.ms === undefined || a.slot === null || a.slot === undefined) continue;
    if (!m.has(a.slot)) m.set(a.slot, []);
    m.get(a.slot).push(a);
  }
  return m;
}

function openImage(a) {
  $('dlg-image-img').src = convertFileSrc(a.abs);
  $('dlg-image-cap').textContent = a.desc ? `${a.name}　画像の文字: ${a.desc}` : a.name;
  $('dlg-image').showModal();
}
$('dlg-image-close').addEventListener('click', () => $('dlg-image').close());
$('dlg-image').addEventListener('click', (e) => {
  if (e.target === $('dlg-image')) $('dlg-image').close();
});

async function openAttach(a) {
  try {
    const msg = await invoke('open_attach', { id: S.selected, attId: a.id });
    if (msg) toast(msg, true);
  } catch (e) {
    toast(String(e));
    await reloadAttachments();
  }
}

// 本文の中の添付（小さく差し込む。画像は押すと拡大、ファイルは押すと開く）
function attachRow(a) {
  const row = document.createElement('div');
  row.className = 'att-row ' + (a.kind === 'shot' ? 'shot' : 'file');
  row.dataset.att = a.id;
  const ts = document.createElement('button');
  ts.className = 'nts';
  ts.textContent = fmtTs(a.ms);
  ts.title = 'ここから再生';
  ts.addEventListener('click', () => playFrom(a.ms));
  const body = document.createElement('div');
  body.className = 'att-body';
  if (a.kind === 'shot') {
    if (a.exists) {
      const img = document.createElement('img');
      img.className = 'att-thumb';
      img.src = convertFileSrc(a.abs);
      img.alt = a.name;
      img.loading = 'lazy';
      img.title = 'クリックで拡大';
      img.addEventListener('click', () => openImage(a));
      body.appendChild(img);
    } else {
      const m = document.createElement('span');
      m.className = 'att-missing';
      m.textContent = `${a.name}（画像が見つかりません）`;
      body.appendChild(m);
    }
    if (a.desc) {
      const d = document.createElement('div');
      d.className = 'att-desc';
      d.textContent = '画像の文字: ' + (a.desc.length > 90 ? a.desc.slice(0, 90) + '…' : a.desc);
      d.title = a.desc;
      body.appendChild(d);
    }
  } else {
    const b = document.createElement('button');
    b.className = 'att-chip' + (a.exists ? '' : ' missing');
    b.textContent = '📎 ' + a.name + (a.exists ? '' : '（見つかりません）');
    b.title = a.path;
    b.addEventListener('click', () => openAttach(a));
    body.appendChild(b);
  }
  row.append(ts, body);
  return row;
}

function attachBtn(label, title, fn, cls = '') {
  const b = document.createElement('button');
  b.textContent = label;
  b.title = title;
  if (cls) b.className = cls;
  b.addEventListener('click', fn);
  return b;
}

// 右の列の「添付」タブ
function attachItemEl(a, index) {
  const el = document.createElement('div');
  el.className = 'att-item';
  el.dataset.index = index;
  const head = document.createElement('div');
  head.className = 'att-head';
  const tag = document.createElement('span');
  tag.className = 'tag';
  tag.textContent = a.type_label;
  const name = document.createElement('span');
  name.className = 'att-name grow ellip';
  name.textContent = a.name;
  name.title = a.kind === 'shot' ? a.name : a.path;
  head.append(tag, name);
  el.appendChild(head);
  if (a.kind === 'shot') {
    if (a.exists) {
      const img = document.createElement('img');
      img.className = 'att-thumb big';
      img.src = convertFileSrc(a.abs);
      img.alt = a.name;
      img.addEventListener('click', () => openImage(a));
      el.appendChild(img);
    }
    const sub = document.createElement('div');
    sub.className = 'att-sub';
    const t = document.createElement('button');
    t.className = 'nts';
    t.textContent = fmtTs(a.ms || 0);
    t.title = 'ここから再生';
    t.disabled = !S.view;
    t.addEventListener('click', () => playFrom(a.ms || 0));
    sub.append(t, document.createTextNode(a.busy ? ' 画像の文字を読んでいます…' : a.desc ? ' 画像の文字は要約・質問に使われます' : ' 画像の文字は読めませんでした'));
    el.appendChild(sub);
    if (a.desc) {
      const d = document.createElement('div');
      d.className = 'att-desc full';
      d.textContent = a.desc;
      el.appendChild(d);
    }
  } else {
    const sub = document.createElement('div');
    sub.className = 'att-sub' + (a.exists ? '' : ' att-missing');
    sub.textContent = a.exists ? a.path : 'ファイルが見つかりません（移動・削除された可能性があります）: ' + a.path;
    el.appendChild(sub);
    if (a.kind === 'file' && a.type_label === '画像' && a.desc) {
      const d = document.createElement('div');
      d.className = 'att-desc full';
      d.textContent = '画像の文字: ' + a.desc;
      el.appendChild(d);
    }
  }
  if (a.busy) {
    const b = document.createElement('div');
    b.className = 'att-busy';
    b.textContent = '文字を取り出しています…';
    el.appendChild(b);
  } else if (a.note) {
    const n = document.createElement('div');
    n.className = 'att-note';
    n.textContent = a.note;
    el.appendChild(n);
  }
  const act = document.createElement('div');
  act.className = 'att-actions';
  if (a.kind === 'shot') {
    act.appendChild(attachBtn('拡大', '画像を大きく見る', () => openImage(a)));
    act.appendChild(attachBtn('削除', '画像ごと外します', async () => {
      if (!(await askConfirm('スクショを削除します', 'images フォルダの画像も消えます（元に戻せません）。', '削除'))) return;
      await attachCmd('remove_attach', { attId: a.id });
    }));
  } else {
    act.appendChild(attachBtn('開く', '既定のアプリで開く', () => openAttach(a)));
    if (a.readable) {
      const lab = document.createElement('label');
      lab.className = 'check';
      const cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.checked = !!a.read_ai;
      cb.disabled = a.busy;
      cb.addEventListener('change', () => attachCmd('set_attach_ai', { attId: a.id, on: cb.checked }));
      const sp = document.createElement('span');
      sp.textContent = 'AI に読ませる' + (a.read_ai && a.text_chars ? `（${a.text_chars} 文字）` : '');
      lab.title = '文字を取り出して、この録音の要約・質問の材料にします';
      lab.append(cb, sp);
      act.appendChild(lab);
    }
    if (a.ms !== null && a.ms !== undefined) {
      act.appendChild(attachBtn(`${fmtTs(a.ms)} の位置から外す`, '本文への差し込みをやめます（リンクは残ります）', () => attachCmd('set_attach_ms', { attId: a.id, ms: null })));
    } else {
      act.appendChild(attachBtn('この時刻に差し込む', '今の再生位置（録音中は経過時間）に、本文中の印として置きます', () => attachCmd('set_attach_ms', { attId: a.id, ms: currentPosMs() })));
    }
    act.appendChild(attachBtn('外す', 'この録音から外します（元のファイルは消えません）', () => attachCmd('remove_attach', { attId: a.id })));
  }
  el.appendChild(act);
  return el;
}

async function attachCmd(cmd, args) {
  try {
    await invoke(cmd, { id: S.selected, ...args });
  } catch (e) {
    toast(String(e));
  }
  await reloadAttachments();
}

function renderAttachPane() {
  const box = $('attach-list');
  const items = attachItems();
  box.textContent = '';
  const can = !!S.selected && !!(S.view || (S.recording && S.recording.id === S.selected));
  $('btn-attach-add').disabled = !can;
  if (!items.length) {
    const d = document.createElement('div');
    d.className = 'ai-empty';
    d.textContent = 'まだ添付がありません。スクショ（ボタンかショートカット）や、ファイルのドロップで足せます。';
    box.appendChild(d);
  }
  items.forEach((a, i) => box.appendChild(attachItemEl(a, i)));
  // 添付があるタブに件数を出す
  const tab = document.querySelector('.tabs button[data-tab="attach"]');
  if (tab) tab.textContent = items.length ? `添付 ${items.length}` : '添付';
}

async function reloadAttachments() {
  const id = S.selected;
  if (!id) return;
  await loadAttachments(id);
  if (S.selected !== id) return;
  if (S.view && !S.editing) renderLines();
  renderAttachPane();
}

function jumpToAttach(i, { seek = false } = {}) {
  if (typeof setTab === 'function') setTab('attach');
  const el = [...$('attach-list').children].find((r) => r.dataset.index === String(i));
  if (!el) return;
  el.scrollIntoView({ block: 'center', behavior: 'smooth' });
  flash(el);
  const a = attachItems()[i];
  if (seek && S.view && a && a.ms) seekTo(a.ms);
}

function reportAdd(r) {
  if (!r) return;
  const parts = [];
  if (r.added) parts.push(`${r.added} 件を添えました`);
  if (r.already) parts.push(`${r.already} 件はすでに添えてあります`);
  if (parts.length) toast(parts.join('、'), true);
  for (const s of r.skipped || []) toast('添えられませんでした: ' + s);
}

$('btn-attach-add').addEventListener('click', async () => {
  try {
    reportAdd(await invoke('pick_attach_files', { id: S.selected }));
  } catch (e) {
    toast(String(e));
  }
});

// スクショ: 録音中ならその録音に（経過時間）、そうでなければ開いている録音に（再生位置）
async function startSnip(hideMain) {
  try {
    if (S.recording) await invoke('start_snip', { id: null, ms: null, hideMain });
    else if (S.view) await invoke('start_snip', { id: S.selected, ms: currentPosMs(), hideMain });
    else toast('録音を開いてから撮ってください');
  } catch (e) {
    toast(String(e));
  }
}
$('btn-shot').addEventListener('click', () => startSnip(true));
listen('screenshot-request', () => startSnip(false));
listen('screenshot-taken', (ev) => toast(`スクショを撮りました（${fmtTs(ev.payload.ms)}）。画像の文字を読んでいます`, true));
listen('attachments-changed', async (ev) => {
  if (ev.payload.id === S.selected) await reloadAttachments();
});

// ドラッグ＆ドロップ（Tauri が窓へのファイルのドロップを知らせる）
const canDrop = () => !!S.selected && !$('detail').hidden;
listen('tauri://drag-enter', () => {
  if (canDrop()) $('drop-hint').hidden = false;
});
listen('tauri://drag-leave', () => ($('drop-hint').hidden = true));
listen('tauri://drag-drop', async (ev) => {
  $('drop-hint').hidden = true;
  const paths = (ev.payload && ev.payload.paths) || [];
  if (!paths.length) return;
  if (!canDrop()) {
    toast('録音を開いてから、ファイルを落としてください');
    return;
  }
  try {
    reportAdd(await invoke('attach_paths', { id: S.selected, paths }));
  } catch (e) {
    toast(String(e));
  }
});

// ---------------------------------------------------------------- 設定
function normalizeKey(e) {
  const k = e.key;
  if (['Control', 'Alt', 'Shift', 'Meta'].includes(k)) return null;
  let name;
  if (/^[a-z]$/i.test(k)) name = k.toUpperCase();
  else if (/^[0-9]$/.test(k) || /^F\d{1,2}$/.test(k)) name = k;
  else {
    const map = { ' ': 'Space', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right' };
    name = map[k] || k;
    if (k === 'Escape' || k === 'Tab' || k === 'Backspace') return null;
  }
  const mods = [];
  if (e.ctrlKey) mods.push('Ctrl');
  if (e.altKey) mods.push('Alt');
  if (e.shiftKey) mods.push('Shift');
  if (e.metaKey) mods.push('Super');
  if (mods.length === 0) return null;
  return [...mods, name].join('+');
}
for (const id of ['s-key-rec', 's-key-star', 's-key-shot']) {
  $(id).addEventListener('keydown', (e) => {
    if (e.key === 'Tab' || e.key === 'Escape') return;
    e.preventDefault();
    const v = normalizeKey(e);
    if (v) $(id).value = v;
  });
}
// マイクと出力の選択欄。value は WASAPI のデバイス ID（空 = Windows の既定）
async function fillMicSelect(s) {
  await Promise.all([fillDevSelect(s, 'mic'), fillDevSelect(s, 'out')]);
}
async function fillDevSelect(s, kind) {
  const isMic = kind === 'mic';
  const what = isMic ? 'マイク' : '出力';
  const curId = (isMic ? s.mic_device_id : s.out_device_id) || '';
  const curName = (isMic ? s.mic_device_name : s.out_device_name) || '';
  const sel = $(`s-${kind}`);
  sel.replaceChildren();
  let devices = [];
  let failed = null;
  try {
    devices = await invoke(isMic ? 'list_input_devices' : 'list_output_devices');
  } catch (e) {
    failed = String(e);
  }
  const def = devices.find((d) => d.is_default);
  const first = document.createElement('option');
  first.value = '';
  first.textContent = def ? `Windows の既定（今は ${def.name}）` : 'Windows の既定';
  sel.appendChild(first);
  for (const d of devices) {
    const o = document.createElement('option');
    o.value = d.id;
    o.textContent = d.name;
    sel.appendChild(o);
  }
  let note = '';
  if (curId && !devices.some((d) => d.id === curId)) {
    // 選んだデバイスが今は無い: 項目は残し、録音時は既定に戻ることを伝える
    const o = document.createElement('option');
    o.value = curId;
    o.dataset.name = curName;
    o.textContent = `${curName || `選んだ${what}`}（見つかりません）`;
    sel.appendChild(o);
    note = `選んだ${what}が見つからないため、録音は Windows の既定の${what}で行います。`;
  }
  sel.value = curId;
  if (failed) note = failed;
  if (S.recording) note += (note ? ' ' : '') + '録音中です。変更は次の録音から反映されます。';
  $(`s-${kind}-hint`).textContent = note;
}
function openSettings() {
  const s = S.settings;
  fillMicSelect(s);
  $('s-root').value = s.root_dir;
  $('s-root').placeholder = S.defaultRoot;
  $('s-root-hint').textContent = `空にすると ${S.defaultRoot} に保存します`;
  $('s-key-rec').value = s.shortcut_record;
  $('s-key-star').value = s.shortcut_star;
  $('s-key-shot').value = s.shortcut_shot;
  $('s-nano').value = s.nano_model;
  $('s-big').value = s.big_model;
  $('s-live-threads').value = s.live_threads;
  $('s-final-threads').value = s.final_threads;
  $('s-llm-threads').value = s.llm_threads;
  $('s-diar-threads').value = s.diar_threads;
  fillLlmSelect(s);
  renderDiarStatus();
  $('dlg').showModal();
}
$('btn-settings').addEventListener('click', openSettings);
$('s-cancel').addEventListener('click', () => $('dlg').close());
$('s-pick').addEventListener('click', async () => {
  const p = await invoke('pick_folder');
  if (p) $('s-root').value = p;
});
// 選んだマイクの表示名（既定を選んだときは空）
function micName(kind = 'mic') {
  const o = $(`s-${kind}`).selectedOptions[0];
  if (!o || !o.value) return '';
  return o.dataset.name !== undefined ? o.dataset.name : o.textContent;
}
$('dlg-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  // 再生の設定（無音を飛ばす・速さ）はここでは触らず、今の値を保つ
  const next = {
    ...S.settings,
    root_dir: $('s-root').value.trim(),
    nano_model: $('s-nano').value.trim(),
    big_model: $('s-big').value.trim(),
    mic_device_id: $('s-mic').value,
    mic_device_name: micName(),
    out_device_id: $('s-out').value,
    out_device_name: micName('out'),
    shortcut_record: $('s-key-rec').value.trim(),
    shortcut_star: $('s-key-star').value.trim(),
    shortcut_shot: $('s-key-shot').value.trim(),
    live_threads: Math.max(1, parseInt($('s-live-threads').value, 10) || 4),
    final_threads: Math.max(1, parseInt($('s-final-threads').value, 10) || 6),
    llm_model: $('s-llm').value.trim(),
    llm_threads: Math.max(1, parseInt($('s-llm-threads').value, 10) || 6),
    diar_threads: Math.max(1, parseInt($('s-diar-threads').value, 10) || 6),
  };
  try {
    applyState(await invoke('save_settings', { settings: next }));
    $('dlg').close();
    toast('設定を保存しました', true);
    await refreshList();
  } catch (err) {
    toast(String(err));
  }
});

// ---------------------------------------------------------------- ホーム画面の入力・出力の選択欄
// kind: 'mic'（録音に使うマイク）／'out'（相手の音を録る出力のループバック元）。
// 一覧は開くたびに取り直す（USB の抜き差しに追従）。録音中は変えられない（次の録音から）。
const DEV = {
  mic: { cmd: 'list_input_devices', idKey: 'mic_device_id', nameKey: 'mic_device_name', what: 'マイク', defName: 'Windows の既定のマイク' },
  out: { cmd: 'list_output_devices', idKey: 'out_device_id', nameKey: 'out_device_name', what: '出力', defName: 'Windows の既定の出力' },
};
function devShortName(kind) {
  const d = DEV[kind];
  return (S.settings && S.settings[d.nameKey]) || '既定';
}
function renderDeviceButtons() {
  for (const kind of Object.keys(DEV)) {
    const d = DEV[kind];
    const id = (S.settings && S.settings[d.idKey]) || '';
    const name = id ? devShortName(kind) : '既定';
    const btn = $(`dev-${kind}-btn`);
    $(`dev-${kind}-name`).textContent = name;
    const locked = !!S.recording;
    btn.disabled = locked;
    // 一覧が開くのでふだんはツールチップを出さない。録音中だけ理由を出す
    btn.title = locked ? '録音中は変えられません（次の録音から使えます）' : '';
    btn.setAttribute('aria-label', `${kind === 'mic' ? '録音に使うマイク' : '相手の音を録る出力'}: ${id ? devShortName(kind) : d.defName}`);
    btn.classList.toggle('custom', !!id);
    if (locked) closeDeviceMenu(kind);
  }
}
function closeDeviceMenu(kind) {
  const m = $(`dev-${kind}-menu`);
  if (!m.hidden) m.hidden = true;
  $(`dev-${kind}-btn`).setAttribute('aria-expanded', 'false');
}
function closeAllDeviceMenus(except) {
  for (const k of Object.keys(DEV)) if (k !== except) closeDeviceMenu(k);
}
async function pickDevice(kind, id, name) {
  closeDeviceMenu(kind);
  try {
    applyState(await invoke('set_audio_device', { kind, id, name }));
    if ($('dlg').open) fillMicSelect(S.settings);
  } catch (e) {
    toast(String(e));
  }
}
async function openDeviceMenu(kind) {
  const d = DEV[kind];
  const menu = $(`dev-${kind}-menu`);
  closeAllDeviceMenus(kind);
  menu.hidden = false;
  $(`dev-${kind}-btn`).setAttribute('aria-expanded', 'true');
  menu.replaceChildren();
  const note = document.createElement('div');
  note.className = 'dev-note';
  note.textContent = '一覧を取っています…';
  menu.appendChild(note);
  let devices = [];
  let failed = null;
  try {
    devices = await invoke(d.cmd);
  } catch (e) {
    failed = String(e);
  }
  if (menu.hidden) return; // 取っている間に閉じられた
  const curId = (S.settings && S.settings[d.idKey]) || '';
  menu.replaceChildren();
  const title = document.createElement('div');
  title.className = 'dev-title';
  title.textContent = kind === 'mic' ? '録音に使うマイク' : '相手の音を録る出力';
  menu.appendChild(title);
  const add = (id, label, name, cls) => {
    const b = document.createElement('button');
    b.type = 'button';
    b.setAttribute('role', 'option');
    b.className = 'dev-item' + (id === curId ? ' sel' : '') + (cls ? ' ' + cls : '');
    b.textContent = label;
    b.title = label;
    b.setAttribute('aria-selected', id === curId ? 'true' : 'false');
    b.addEventListener('click', () => pickDevice(kind, id, name));
    menu.appendChild(b);
  };
  const def = devices.find((x) => x.is_default);
  add('', def ? `Windows の既定（今は ${def.name}）` : 'Windows の既定', '');
  for (const x of devices) add(x.id, x.name, x.name);
  if (curId && !devices.some((x) => x.id === curId)) {
    const nm = S.settings[d.nameKey] || `選んだ${d.what}`;
    add(curId, `${nm}（見つかりません）`, S.settings[d.nameKey] || '', 'missing');
  }
  if (failed) {
    const n = document.createElement('div');
    n.className = 'dev-note';
    n.textContent = failed;
    menu.appendChild(n);
  }
}
// クリックで開閉、カーソルを合わせても開く。離れて少したったら閉じる
const devHoverTimer = {};
const devHoverOpened = {};
for (const kind of Object.keys(DEV)) {
  const wrap = $(`dev-${kind}`);
  $(`dev-${kind}-btn`).addEventListener('click', () => {
    if (S.recording) return;
    if ($(`dev-${kind}-menu`).hidden) openDeviceMenu(kind);
    // カーソルを合わせて開いた直後のクリックでは閉じない
    else if (devHoverOpened[kind]) devHoverOpened[kind] = false;
    else closeDeviceMenu(kind);
  });
  wrap.addEventListener('mouseenter', () => {
    clearTimeout(devHoverTimer[kind]);
    if (S.recording) return;
    if ($(`dev-${kind}-menu`).hidden) {
      devHoverOpened[kind] = true;
      openDeviceMenu(kind);
    }
  });
  wrap.addEventListener('mouseleave', () => {
    clearTimeout(devHoverTimer[kind]);
    devHoverOpened[kind] = false;
    devHoverTimer[kind] = setTimeout(() => closeDeviceMenu(kind), 350);
  });
}
document.addEventListener('click', (e) => {
  if (!e.target.closest('.dev')) closeAllDeviceMenus();
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') closeAllDeviceMenus();
});
window.addEventListener('blur', () => closeAllDeviceMenus());

function applyState(st) {
  S.settings = st.settings;
  S.defaultRoot = st.default_root;
  S.recording = st.recording;
  S.busy = st.busy || {};
  S.diar = st.diar || S.diar;
  S.llmPresets = st.llm_presets || [];
  S.run = st.heavy ? { id: st.heavy.id, kind: st.heavy.kind, status: st.heavy.status, percent: st.heavy.percent, stream: (S.run && S.run.id === st.heavy.id && S.run.kind === st.heavy.kind) ? S.run.stream : '' } : null;
  const rk = keyLabel(st.settings.shortcut_record);
  const sk = keyLabel(st.settings.shortcut_star);
  $('rec-key').textContent = rk;
  $('empty-key-rec').textContent = rk;
  $('empty-key-star').textContent = sk;
  $('btn-shot').title = `画面の範囲を囲んで撮ります（${keyLabel(st.settings.shortcut_shot)}）。撮った時刻（録音中は経過時間、再生中は再生位置）の本文に差し込まれます`;
  $('opt-skip').checked = !!st.settings.skip_silence;
  $('opt-rate').value = String(st.settings.playback_rate || 1);
  applyRate();
  applyRecordingState();
}

// 起動処理は ai.js の末尾（AI の部品を読み込んだあとに動かす）
