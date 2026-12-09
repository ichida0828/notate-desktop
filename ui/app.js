// Notate メイン画面。素の JS（Tauri の window.__TAURI__ を使う）。
const { invoke, convertFileSrc } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const S = {
  recordings: [], // 一覧
  selected: null, // 選んでいる録音の id
  view: null, // { meta, dir, mix_path }
  live: [], // 録音中の本文（その場の文字起こし）
  recording: null, // { id, started_ms, stars }
  busy: {}, // 保存・作り直し中の録音 id → 'finishing' | 'refining'
  progress: {}, // id → { done, total }
  settings: null,
  defaultRoot: '',
  activeLine: -1,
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

// ---------------------------------------------------------------- 一覧
function renderList() {
  const box = $('list');
  box.textContent = '';
  const rec = S.recording;
  if (rec) box.appendChild(listItem({ id: rec.id, live: true }));
  const rows = S.recordings.filter((r) => !(rec && r.id === rec.id));
  for (const r of rows) box.appendChild(listItem(r));
  if (!rec && rows.length === 0) {
    const d = document.createElement('div');
    d.className = 'list-empty';
    d.textContent = 'まだ録音がありません';
    box.appendChild(d);
  }
}

function tag(text, cls = '') {
  const s = document.createElement('span');
  s.className = 'tag ' + cls;
  s.textContent = text;
  return s;
}

function listItem(r) {
  const b = document.createElement('button');
  b.className = 'item' + (S.selected === r.id ? ' selected' : '');
  b.setAttribute('role', 'option');
  const t1 = document.createElement('div');
  t1.className = 't1';
  const title = document.createElement('span');
  title.className = 'grow';
  title.textContent = r.live ? '録音中' : fmtDate(r.started_at);
  t1.appendChild(title);
  const t2 = document.createElement('div');
  t2.className = 't2';
  if (r.live) {
    t2.textContent = 'その場の文字起こしを表示中';
    t1.appendChild(tag('● 録音中', 'live'));
  } else {
    const dur = document.createElement('span');
    dur.textContent = fmtDur(r.duration_ms);
    t2.appendChild(dur);
    if (r.star_count > 0) {
      const st = document.createElement('span');
      st.className = 'star';
      st.textContent = `★ ${r.star_count}`;
      t2.appendChild(st);
    }
    if (S.busy[r.id] === 'refining') t1.appendChild(tag('作り直し中', 'work'));
    else if (S.busy[r.id] === 'finishing') t1.appendChild(tag('保存中', 'work'));
    else if (r.model === 'nano' && r.refine === 'failed') t1.appendChild(tag('その場の結果'));
  }
  b.append(t1, t2);
  b.addEventListener('click', () => select(r.id));
  return b;
}

async function refreshList() {
  try {
    S.recordings = await invoke('list_recordings');
  } catch (e) {
    toast(String(e));
  }
  renderList();
}

// ---------------------------------------------------------------- 詳細
async function select(id) {
  S.selected = id;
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
    } catch (e) {
      if (!S.busy[id] && !(S.recording && S.recording.id === id)) toast(String(e));
    }
  }
  renderList();
  renderDetail();
}

function renderDetail() {
  const id = S.selected;
  const isLive = !!(S.recording && S.recording.id === id);
  const finishingNoMeta = !S.view && !!S.busy[id];
  const show = !!id && (S.view || isLive || finishingNoMeta);
  $('empty').hidden = show;
  $('detail').hidden = !show;
  if (!show) return;

  let lines, title, sub;
  if (S.view) {
    const m = S.view.meta;
    lines = m.lines;
    title = fmtDate(m.started_at);
    const stars = m.lines.filter((l) => l.star).length;
    const model = m.model === '2b' ? '作り直し済み（2B）' : m.refine === 'failed' ? 'その場の結果（作り直しに失敗）' : 'その場の結果（Nano）';
    sub = [fmtDur(m.duration_ms), stars ? `★ ${stars}` : null, model].filter(Boolean).join('　');
  } else {
    lines = S.live;
    title = isLive ? '録音中' : '保存しています';
    sub = 'その場の文字起こし（Nano）。録音を止めると 2B で作り直します';
  }
  $('d-title').textContent = title;
  $('d-sub').textContent = sub;
  $('btn-open-folder').hidden = !S.view;
  $('player').hidden = !S.view;

  renderBanner();
  const box = $('lines');
  box.textContent = '';
  if (!lines.length) {
    const d = document.createElement('div');
    d.className = 'lines-empty';
    d.textContent = isLive ? '話し始めると、ここに文字が出ます' : '文字起こしされた言葉はありません';
    box.appendChild(d);
  }
  lines.forEach((l, i) => box.appendChild(lineRow(l, i, !!S.view)));
  if (!S.view) box.scrollTop = box.scrollHeight;
}

function lineRow(l, i, editable) {
  const row = document.createElement('div');
  row.className = 'line ' + (l.speaker === 'me' ? 'me' : 'other') + (l.star ? ' starred' : '');
  row.dataset.index = i;
  const ts = document.createElement('div');
  ts.className = 'ts';
  ts.textContent = fmtTs(l.start_ms);
  const who = document.createElement('div');
  who.className = 'who';
  who.textContent = l.speaker === 'me' ? '自分' : '相手';
  const tx = document.createElement('div');
  tx.className = 'tx';
  tx.textContent = l.text;
  const st = document.createElement('button');
  st.className = 'st';
  st.textContent = l.star ? '★' : '☆';
  st.title = l.star ? '★を外す' : '★を付ける';
  st.hidden = !editable;
  st.addEventListener('click', (ev) => {
    ev.stopPropagation();
    toggleStar(i);
  });
  row.append(ts, who, tx, st);
  if (editable) row.addEventListener('click', () => playFrom(l.start_ms));
  return row;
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

// ---------------------------------------------------------------- 再生
function playFrom(ms) {
  const a = $('audio');
  if (!a.getAttribute('src')) return;
  a.currentTime = Math.max(0, ms / 1000 - 0.15);
  a.play().catch((e) => toast('再生できません: ' + e));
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
  const rows = $('lines').children;
  for (const r of rows) r.classList.remove('active');
  const row = [...rows].find((r) => +r.dataset.index === idx);
  if (row) {
    row.classList.add('active');
    if (!$('audio').paused) row.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  }
});
$('audio').addEventListener('error', () => {
  if (S.view && $('audio').getAttribute('src')) toast('音声（mix.wav）を再生できません');
});

// ---------------------------------------------------------------- 録音の操作
function applyRecordingState() {
  const rec = S.recording;
  $('btn-rec').classList.toggle('recording', !!rec);
  $('rec-label').textContent = rec ? '録音を停止' : '録音を開始';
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
listen('recording-started', (ev) => {
  S.recording = ev.payload;
  S.live = [];
  applyRecordingState();
  S.selected = ev.payload.id;
  S.view = null;
  $('audio').removeAttribute('src');
  renderList();
  renderDetail();
});
listen('recording-stopped', () => {
  S.recording = null;
  applyRecordingState();
  renderList();
  renderDetail();
});
listen('live-line', (ev) => {
  S.live.push(ev.payload);
  if (!S.view && S.selected && (S.recording?.id === S.selected || S.busy[S.selected])) renderDetail();
});
listen('phase', async (ev) => {
  const { id, phase } = ev.payload;
  if (phase === 'finishing' || phase === 'refining') S.busy[id] = phase;
  else if (phase === 'idle') {
    delete S.busy[id];
    delete S.progress[id];
  }
  if (phase === 'idle' || phase === 'refining') await refreshList();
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
for (const id of ['s-key-rec', 's-key-star']) {
  $(id).addEventListener('keydown', (e) => {
    if (e.key === 'Tab' || e.key === 'Escape') return;
    e.preventDefault();
    const v = normalizeKey(e);
    if (v) $(id).value = v;
  });
}
// マイクの選択欄。value は WASAPI のデバイス ID（空 = Windows の既定）
async function fillMicSelect(s) {
  const sel = $('s-mic');
  sel.replaceChildren();
  let devices = [];
  let failed = null;
  try {
    devices = await invoke('list_input_devices');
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
  if (s.mic_device_id && !devices.some((d) => d.id === s.mic_device_id)) {
    // 選んだマイクが今は無い: 項目は残し、録音時は既定に戻ることを伝える
    const o = document.createElement('option');
    o.value = s.mic_device_id;
    o.dataset.name = s.mic_device_name || '';
    o.textContent = `${s.mic_device_name || '選んだマイク'}（見つかりません）`;
    sel.appendChild(o);
    note = '選んだマイクが見つからないため、録音は Windows の既定のマイクで行います。';
  }
  sel.value = s.mic_device_id || '';
  if (failed) note = failed;
  if (S.recording) note += (note ? ' ' : '') + '録音中です。変更は次の録音から反映されます。';
  $('s-mic-hint').textContent = note;
}
function openSettings() {
  const s = S.settings;
  fillMicSelect(s);
  $('s-root').value = s.root_dir;
  $('s-root').placeholder = S.defaultRoot;
  $('s-root-hint').textContent = `空にすると ${S.defaultRoot} に保存します`;
  $('s-key-rec').value = s.shortcut_record;
  $('s-key-star').value = s.shortcut_star;
  $('s-nano').value = s.nano_model;
  $('s-big').value = s.big_model;
  $('s-live-threads').value = s.live_threads;
  $('s-final-threads').value = s.final_threads;
  $('dlg').showModal();
}
$('btn-settings').addEventListener('click', openSettings);
$('s-cancel').addEventListener('click', () => $('dlg').close());
$('s-pick').addEventListener('click', async () => {
  const p = await invoke('pick_folder');
  if (p) $('s-root').value = p;
});
// 選んだマイクの表示名（既定を選んだときは空）
function micName() {
  const o = $('s-mic').selectedOptions[0];
  if (!o || !o.value) return '';
  return o.dataset.name !== undefined ? o.dataset.name : o.textContent;
}
$('dlg-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const next = {
    root_dir: $('s-root').value.trim(),
    nano_model: $('s-nano').value.trim(),
    big_model: $('s-big').value.trim(),
    mic_device_id: $('s-mic').value,
    mic_device_name: micName(),
    shortcut_record: $('s-key-rec').value.trim(),
    shortcut_star: $('s-key-star').value.trim(),
    live_threads: Math.max(1, parseInt($('s-live-threads').value, 10) || 4),
    final_threads: Math.max(1, parseInt($('s-final-threads').value, 10) || 6),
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

function applyState(st) {
  S.settings = st.settings;
  S.defaultRoot = st.default_root;
  S.recording = st.recording;
  S.busy = st.busy || {};
  const rk = keyLabel(st.settings.shortcut_record);
  const sk = keyLabel(st.settings.shortcut_star);
  $('rec-key').textContent = rk;
  $('empty-key-rec').textContent = rk;
  $('empty-key-star').textContent = sk;
  applyRecordingState();
}

(async function init() {
  applyState(await invoke('get_state'));
  await refreshList();
  if (S.recording) await select(S.recording.id);
  else renderDetail();
})();
