// フォルダ分けと、フォルダ全体への質問・まとめ（段階 4）。
// app.js の部品（$・S・invoke・listen・toast・select・renderList・jumpToLine など）と、ai.js の部品
// （askConfirm・renderMd・plainLines・setStatus・KIND_LABEL）を、呼ばれたときに使う。読み込みは app.js の次、ai.js の前。

S.tree = null; // フォルダの木 { path, name, count, total, children }
S.collapsed = new Set(); // たたんでいるフォルダのパス
S.fv = { info: null, ai: null, tab: 'ask', pendingQ: null }; // フォルダの画面の状態

const folderJob = () => 'folder:' + S.folder;
const leafOf = (p) => p.split('/').pop();
const folderLabel = (p) => (p ? p.split('/').join(' / ') : 'すべての録音');

// ---------------------------------------------------------------- 木
function findNode(n, path) {
  if (n.path === path) return n;
  for (const c of n.children) {
    const r = findNode(c, path);
    if (r) return r;
  }
  return null;
}
function flattenTree(n, depth = 0, out = []) {
  out.push({ path: n.path, name: n.name, depth, total: n.total });
  for (const c of n.children) flattenTree(c, depth + 1, out);
  return out;
}

async function refreshFolders() {
  try {
    S.tree = await invoke('list_folders');
  } catch (e) {
    toast(String(e));
    return;
  }
  // 開いていたフォルダが無くなっていたら、すべてに戻る
  if (S.folder && !findNode(S.tree, S.folder)) {
    S.folder = '';
    invoke('set_current_folder', { path: '' });
  }
  renderTree();
}

function renderTree() {
  const box = $('folder-tree');
  box.textContent = '';
  if (!S.tree) return;
  const walk = (n, depth) => {
    const row = document.createElement('div');
    row.className = 'fnode' + (S.folder === n.path ? ' selected' : '');
    row.dataset.folder = n.path; // ドラッグで録音を移す先
    row.style.paddingLeft = 6 + depth * 14 + 'px';
    const tg = document.createElement('button');
    tg.className = 'ftoggle';
    if (n.children.length) {
      const closed = S.collapsed.has(n.path);
      tg.textContent = closed ? '▸' : '▾';
      tg.title = closed ? '開く' : 'たたむ';
      tg.addEventListener('click', (e) => {
        e.stopPropagation();
        if (closed) S.collapsed.delete(n.path);
        else S.collapsed.add(n.path);
        renderTree();
      });
    } else tg.disabled = true;
    const name = document.createElement('button');
    name.className = 'fname ellip';
    name.textContent = n.path === '' ? 'すべての録音' : n.name;
    name.title = n.path === '' ? '保存先のすべての録音' : n.path;
    name.addEventListener('click', () => openFolder(n.path));
    const cnt = document.createElement('span');
    cnt.className = 'fcount';
    cnt.textContent = String(n.total);
    cnt.title = n.children.length ? `このフォルダ直下 ${n.count} 件、下のフォルダを含めて ${n.total} 件` : `${n.total} 件`;
    row.append(tg, name, cnt);
    box.appendChild(row);
    if (!S.collapsed.has(n.path)) for (const c of n.children) walk(c, depth + 1);
  };
  walk(S.tree, 0);
  const cur = findNode(S.tree, S.folder);
  $('fl-rename').disabled = !S.folder;
  $('fl-del').disabled = !S.folder || !cur || cur.total > 0 || cur.children.length > 0;
  $('fl-del').title = !S.folder ? '保存先のルートは消せません' : cur && (cur.total > 0 || cur.children.length > 0) ? '中に録音かフォルダがあるときは消せません（先に移すか消してください）' : '今開いているフォルダを消します（中が空のときだけ）';
  $('q').placeholder = S.folder ? `「${leafOf(S.folder)}」とその下から探す（本文・メモ・題名）` : '全録音から探す（本文・メモ・題名）';
  $('rec-key').title = S.folder ? `新しい録音は「${folderLabel(S.folder)}」に入ります` : '';
}

// ---------------------------------------------------------------- 録音の画面から出る・フォルダを開く
async function leaveRecording() {
  await flushNotes();
  cancelEditSilently();
  closeFind();
  const a = $('audio');
  a.pause();
  a.removeAttribute('src');
  a.load(); // 再生が音声ファイルをつかんだままだと、フォルダを動かせない
  S.selected = null;
  S.view = null;
  S.activeLine = -1;
  S.ai = null;
  S.spkEditing = 0;
  S.notes = [];
  S.notesId = null;
}

async function openFolder(path) {
  await leaveRecording();
  S.folder = path;
  S.folderView = true;
  S.fv.ai = null;
  S.fv.info = null;
  invoke('set_current_folder', { path });
  renderTree();
  renderList();
  renderDetail();
  renderNotes();
  if (S.search.query) runSearch();
  await loadFolderInfo();
  await loadFolderAi();
}

async function loadFolderInfo() {
  const f = S.folder;
  try {
    const info = await invoke('get_folder_info', { folder: f });
    if (f === S.folder) S.fv.info = info;
  } catch (e) {
    if (f === S.folder) S.fv.info = null;
    toast(String(e));
  }
  if (S.folderView && f === S.folder) renderFolderPane();
}
async function loadFolderAi() {
  const f = S.folder;
  try {
    const ai = await invoke('get_folder_ai', { folder: f });
    if (f === S.folder) S.fv.ai = ai;
  } catch (e) {
    if (f === S.folder) S.fv.ai = { summary: null, ask: [] };
  }
  if (S.folderView && f === S.folder) renderFolderPane();
}

// 根拠（録音名と時刻）を押したとき: その録音のその行へ
async function openRef(rec, line) {
  await select(rec);
  if (S.view) jumpToLine(line, { seek: true });
}

// ---------------------------------------------------------------- 名前を聞く
function askName(title, label, initial = '') {
  return new Promise((resolve) => {
    const d = $('dlg-name');
    $('name-title').textContent = title;
    $('name-label').textContent = label;
    const inp = $('name-input');
    inp.value = initial;
    let val = null;
    $('name-form').onsubmit = (e) => {
      e.preventDefault();
      const v = inp.value.trim();
      if (!v) return;
      val = v;
      d.close();
    };
    $('name-cancel').onclick = () => d.close();
    d.onclose = () => resolve(val);
    d.showModal();
    inp.focus();
    inp.select();
  });
}

// ---------------------------------------------------------------- フォルダの操作（新規・名前変更・削除）
$('fl-new').addEventListener('click', async () => {
  const name = await askName('新しいフォルダ', S.folder ? `「${folderLabel(S.folder)}」の下に作るフォルダの名前` : '作るフォルダの名前');
  if (name === null) return;
  try {
    const path = await invoke('create_folder', { parent: S.folder, name });
    await refreshFolders();
    await openFolder(path);
  } catch (e) {
    toast(String(e));
  }
});
$('fl-rename').addEventListener('click', async () => {
  if (!S.folder) return;
  const name = await askName('フォルダの名前を変える', '新しい名前', leafOf(S.folder));
  if (name === null || name === leafOf(S.folder)) return;
  const old = S.folder;
  if (S.selected && inFolder(S.selected, old)) await leaveRecording(); // 中の録音の id が変わる
  try {
    S.folder = await invoke('rename_folder', { path: old, name });
    S.collapsed.delete(old);
    toast(`フォルダの名前を「${name}」に変えました`, true);
  } catch (e) {
    toast(String(e));
  }
  await refreshList();
  if (S.folderView) await openFolder(S.folder);
  else renderDetail();
});
$('fl-del').addEventListener('click', async () => {
  if (!S.folder) return;
  const old = S.folder;
  if (!(await askConfirm('フォルダを消します', `「${folderLabel(old)}」を消します。中が空のフォルダだけ消せます（このフォルダの質問の会話とまとめも消えます。元に戻せません）。`, '消す'))) return;
  try {
    await invoke('delete_folder', { path: old });
  } catch (e) {
    toast(String(e));
    return;
  }
  const parent = old.includes('/') ? old.slice(0, old.lastIndexOf('/')) : '';
  toast('フォルダを消しました', true);
  await refreshList();
  await openFolder(parent);
});

// ---------------------------------------------------------------- 録音を移す（メニュー・ドラッグ）
async function moveRec(id, dest) {
  const here = S.selected === id;
  if (here) {
    await flushNotes();
    cancelEditSilently();
    const a = $('audio');
    a.pause();
    a.removeAttribute('src');
    a.load();
  }
  try {
    const nid = await invoke('move_recording', { id, dest });
    if (nid === id) return here ? select(id) : undefined;
    if (here) S.notesId = null;
    await refreshList();
    toast(`録音を「${folderLabel(dest)}」に移しました`, true);
    if (here) await select(nid);
  } catch (e) {
    toast(String(e));
    if (here) await select(id);
  }
}

function renderMoveMenu() {
  const menu = $('move-menu');
  menu.textContent = '';
  if (!S.tree || !S.selected) return;
  const cur = S.selected.includes('/') ? S.selected.slice(0, S.selected.lastIndexOf('/')) : '';
  for (const f of flattenTree(S.tree)) {
    const b = document.createElement('button');
    b.style.paddingLeft = 10 + f.depth * 14 + 'px';
    b.textContent = (f.path === '' ? 'すべての録音（ルート直下）' : f.name) + (f.path === cur ? '　（今ここ）' : '');
    b.disabled = f.path === cur;
    b.addEventListener('click', () => {
      menu.hidden = true;
      moveRec(S.selected, f.path);
    });
    menu.appendChild(b);
  }
}
$('btn-move').addEventListener('click', (e) => {
  e.stopPropagation();
  const menu = $('move-menu');
  if (menu.hidden) renderMoveMenu();
  menu.hidden = !menu.hidden;
});
document.addEventListener('click', () => ($('move-menu').hidden = true));

// ポインターでのドラッグ: 一覧の録音をフォルダの木の行へ落とす（HTML5 のドラッグ＆ドロップは使わない）
let drag = null;
let suppressClick = false;
$('list').addEventListener('pointerdown', (e) => {
  if (e.button !== 0) return;
  const it = e.target.closest('.item[data-rid]');
  if (!it) return;
  drag = { id: it.dataset.rid, x: e.clientX, y: e.clientY, on: false, ghost: null, over: null };
});
window.addEventListener('pointermove', (e) => {
  if (!drag) return;
  if (!drag.on) {
    if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < 6) return;
    drag.on = true;
    const g = document.createElement('div');
    g.className = 'drag-ghost';
    const r = S.recordings.find((x) => x.id === drag.id);
    g.textContent = r ? recTitle(r) : drag.id;
    document.body.appendChild(g);
    drag.ghost = g;
    document.body.classList.add('dragging');
  }
  drag.ghost.style.left = e.clientX + 12 + 'px';
  drag.ghost.style.top = e.clientY + 8 + 'px';
  const el = document.elementFromPoint(e.clientX, e.clientY);
  const row = el && el.closest ? el.closest('.fnode[data-folder]') : null;
  if (drag.over !== row) {
    if (drag.over) drag.over.classList.remove('drop-over');
    if (row) row.classList.add('drop-over');
    drag.over = row;
  }
});
window.addEventListener('pointerup', async () => {
  if (!drag) return;
  const d = drag;
  drag = null;
  if (!d.on) return;
  if (d.ghost) d.ghost.remove();
  if (d.over) d.over.classList.remove('drop-over');
  document.body.classList.remove('dragging');
  suppressClick = true; // 離したあとに出るクリックで、録音を開いてしまわない
  setTimeout(() => (suppressClick = false), 0);
  if (d.over) await moveRec(d.id, d.over.dataset.folder);
});
window.addEventListener('pointercancel', () => {
  if (!drag) return;
  if (drag.ghost) drag.ghost.remove();
  if (drag.over) drag.over.classList.remove('drop-over');
  document.body.classList.remove('dragging');
  drag = null;
});
$('list').addEventListener(
  'click',
  (e) => {
    if (suppressClick) {
      e.stopPropagation();
      e.preventDefault();
    }
  },
  true,
);

// ---------------------------------------------------------------- フォルダの画面
const fKinds = ['folder_ask', 'folder_summary'];
const fRun = (kind) => (S.run && S.run.id === folderJob() && S.run.kind === kind ? S.run : null);

// フォルダの AI を動かせない理由（動かせるなら空）
function fReason(kind) {
  if (S.recording) return '録音中は AI の処理を動かせません。録音を止めてからお試しください';
  if (Object.keys(S.busy).length) return '録音の保存・作り直し・話者の区別の最中は動かせません';
  if (S.run && !fRun(kind)) return `${KIND_LABEL[S.run.kind] || '処理'}が動いています。終わるか中止してからお試しください`;
  const info = S.fv.info;
  if (!info) return 'フォルダの情報を読み込んでいます';
  if (info.recordings === 0) return 'このフォルダ（とその下）には録音がありません';
  if (info.paras === 0) return '文字起こしのある録音がありません';
  return '';
}

// 画面を出したら true（録音の画面は出さない）
function renderFolderPane() {
  $('folder-view').hidden = !S.folderView;
  if (!S.folderView) return false;
  $('empty').hidden = true;
  $('detail').hidden = true;
  const info = S.fv.info;
  $('fv-title').textContent = folderLabel(S.folder);
  if (!info) $('fv-sub').textContent = '読み込んでいます…';
  else {
    const st = info.stats;
    const idx = st.rebuilt + st.moved + st.removed > 0 ? `索引を更新（作り直し ${st.rebuilt}・移動 ${st.moved}・削除 ${st.removed}）` : '索引は最新';
    $('fv-sub').textContent = `録音 ${info.recordings} 件（その下を含む）・合計 ${fmtDur(info.duration_ms)}・段落 ${info.paras}・要約のある録音 ${info.summaries}/${info.recordings}　${idx}`;
  }
  for (const b of document.querySelectorAll('[data-ftab]')) b.classList.toggle('on', b.dataset.ftab === S.fv.tab);
  $('fv-pane-ask').hidden = S.fv.tab !== 'ask';
  $('fv-pane-summary').hidden = S.fv.tab !== 'summary';
  const mark = (kind, tab) => {
    const b = document.querySelector(`[data-ftab="${tab}"]`);
    const on = !!fRun(kind);
    const m = b.querySelector('.dotmark');
    if (on && !m) {
      const d = document.createElement('span');
      d.className = 'dotmark';
      d.textContent = '●';
      b.appendChild(d);
    } else if (!on && m) m.remove();
  };
  mark('folder_ask', 'ask');
  mark('folder_summary', 'summary');
  if (S.fv.tab === 'ask') renderFolderAsk();
  else renderFolderSummary();
  return true;
}
for (const b of document.querySelectorAll('[data-ftab]')) {
  b.addEventListener('click', () => {
    S.fv.tab = b.dataset.ftab;
    renderFolderPane();
  });
}
$('fv-open').addEventListener('click', () => invoke('open_folder', { id: S.folder || null }).catch((e) => toast(String(e))));

function renderFolderAsk() {
  const run = fRun('folder_ask');
  const why = fReason('folder_ask');
  $('fv-ask-cancel').hidden = !run;
  $('fv-ask').hidden = !!run;
  $('fv-ask').disabled = !!why || !$('fv-ask-input').value.trim();
  $('fv-ask').title = why;
  $('fv-ask-input').disabled = !!run;
  const msgs = (S.fv.ai && S.fv.ai.ask) || [];
  $('fv-ask-clear').disabled = !!run || !msgs.length;
  setStatus('fv-ask-status', run);
  const log = $('fv-ask-log');
  log.textContent = '';
  for (const m of msgs) {
    const b = document.createElement('div');
    b.className = 'bubble ' + m.role;
    if (m.role === 'assistant') {
      b.classList.add('md');
      renderMd(b, m.lines);
    } else b.textContent = m.content;
    log.appendChild(b);
  }
  const pq = S.fv.pendingQ;
  if (pq && pq.folder === S.folder && run) {
    const u = document.createElement('div');
    u.className = 'bubble user';
    u.textContent = pq.text;
    log.appendChild(u);
    if (run.stream) {
      const a = document.createElement('div');
      a.className = 'bubble assistant md streaming';
      renderMd(a, plainLines(run.stream));
      log.appendChild(a);
    }
  }
  if (!msgs.length && !run) {
    const d = document.createElement('div');
    d.className = 'ai-empty';
    d.textContent = '例: 「第 3 回で先生が強調したことは？」「期末の範囲について言っていたのはどの回？」。このフォルダ（とその下）の全録音から、質問に関係しそうな段落を選んで AI に渡します。会話はフォルダの .notate\\ask.json に残ります。';
    log.appendChild(d);
  }
  log.scrollTop = log.scrollHeight;
}

async function sendFolderAsk() {
  const q = $('fv-ask-input').value.trim();
  if (!q || fReason('folder_ask')) return;
  try {
    await invoke('start_folder_ask', { folder: S.folder, question: q });
    S.fv.pendingQ = { folder: S.folder, text: q };
    S.run = { id: folderJob(), kind: 'folder_ask', status: '準備しています…', percent: null, stream: '' };
    $('fv-ask-input').value = '';
    autoGrow($('fv-ask-input'));
    renderFolderPane();
  } catch (e) {
    toast(String(e));
  }
}
$('fv-ask').addEventListener('click', sendFolderAsk);
$('fv-ask-input').addEventListener('input', () => {
  autoGrow($('fv-ask-input'));
  $('fv-ask').disabled = !!fReason('folder_ask') || !$('fv-ask-input').value.trim();
});
$('fv-ask-input').addEventListener('keydown', (e) => {
  if (e.isComposing || e.keyCode === 229) return;
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault();
    sendFolderAsk();
  }
});
$('fv-ask-clear').addEventListener('click', async () => {
  if (!(await askConfirm('会話を消します', 'このフォルダの質問と答えをすべて消します（元に戻せません）。', '消す'))) return;
  try {
    await invoke('clear_folder_ask', { folder: S.folder });
    if (S.fv.ai) S.fv.ai.ask = [];
    renderFolderPane();
  } catch (e) {
    toast(String(e));
  }
});
for (const id of ['fv-ask-cancel', 'fv-sum-cancel']) $(id).addEventListener('click', () => invoke('cancel_ai'));

function renderFolderSummary() {
  const run = fRun('folder_summary');
  const why = fReason('folder_summary');
  const has = !!(S.fv.ai && S.fv.ai.summary);
  $('fv-sum').hidden = !!run;
  $('fv-sum-cancel').hidden = !run;
  $('fv-sum').textContent = has ? 'まとめを作り直す' : 'まとめを作る';
  $('fv-sum').disabled = !!why;
  $('fv-sum').title = why;
  setStatus('fv-sum-status', run);
  const body = $('fv-sum-body');
  body.classList.toggle('streaming', !!run);
  if (run && run.stream) renderMd(body, plainLines(run.stream));
  else if (has) {
    const sm = S.fv.ai.summary;
    renderMd(body, sm.lines);
    const meta = document.createElement('div');
    meta.className = 'ai-meta';
    const srcs = sm.sources.map((s) => `#${s.n} ${s.title}`).join('、');
    meta.textContent = `${sm.created ? sm.created + ' に作成。' : ''}材料にした録音の要約: ${srcs}。根拠（録音名と時刻）を押すと、その録音のその行へ飛びます。灰色の取り消し線の根拠は、録音か時刻が見つかりません（AI の誤りか、録音を直した・移した後です）。録音を足したり直したりしても、まとめは作り直すまで古いままです。`;
    body.prepend(meta);
  } else {
    body.textContent = '';
    const d = document.createElement('div');
    d.className = 'ai-empty';
    d.textContent = run ? 'モデルを読み込んでいます…' : '「まとめを作る」を押すと、このフォルダ（とその下）の各録音の要約をもとに、全体のまとめを作ります。要約のない録音があるときは、先に作るか聞きます。結果はフォルダの .notate\\summary.md に保存されます。';
    body.appendChild(d);
  }
}

// 録音ごとの要約が足りないとき: 'make'（先に作る）／'skip'（ある分だけ）／null（やめる）
function askMissing(n) {
  return new Promise((resolve) => {
    const d = $('dlg-sum');
    $('sum-text').textContent = `${n} 件の録音に、まだ要約がありません。フォルダ全体のまとめは、各録音の要約をまとめて作ります。\n「先に要約を作る」は、足りない録音の要約を 1 件ずつ作ってから全体をまとめます（録音の数と長さによっては時間がかかります）。「ある分だけでまとめる」は、要約のある録音だけを使います。`;
    let val = null;
    $('sum-make').onclick = () => {
      val = 'make';
      d.close();
    };
    $('sum-skip').onclick = () => {
      val = 'skip';
      d.close();
    };
    $('sum-cancel').onclick = () => d.close();
    d.onclose = () => resolve(val);
    d.showModal();
  });
}

async function startFolderSummary(missing) {
  try {
    await invoke('start_folder_summary', { folder: S.folder, missing });
    S.run = { id: folderJob(), kind: 'folder_summary', status: '準備しています…', percent: null, stream: '' };
    renderFolderPane();
  } catch (e) {
    const m = /^MISSING:(\d+)/.exec(String(e));
    if (m) {
      const choice = await askMissing(+m[1]);
      if (choice) await startFolderSummary(choice);
    } else toast(String(e));
  }
}
$('fv-sum').addEventListener('click', () => startFolderSummary('ask'));

// ---------------------------------------------------------------- AI の知らせ（ai.js が S.run を更新したあとで描き直す）
listen('ai-progress', (ev) => {
  if (ev.payload.id === folderJob()) setTimeout(() => S.folderView && renderFolderPane(), 0);
});
listen('ai-stream', (ev) => {
  if (ev.payload.id === folderJob()) setTimeout(() => S.folderView && renderFolderPane(), 0);
});
listen('ai-done', async (ev) => {
  const { id, kind, ok } = ev.payload;
  if (!fKinds.includes(kind)) return;
  const q = S.fv.pendingQ;
  if (kind === 'folder_ask') {
    if (!ok && q && id === 'folder:' + q.folder && S.folder === q.folder && !$('fv-ask-input').value) $('fv-ask-input').value = q.text;
    S.fv.pendingQ = null;
  }
  // 録音ごとの要約と題名が増えているかもしれないので、一覧も読み直す
  if (kind === 'folder_summary') await refreshList();
  if (id === folderJob()) {
    await loadFolderAi();
    await loadFolderInfo();
  }
  if (S.folderView) renderFolderPane();
});
