// 録音中の小窓。経過時間・その場の文字起こしの直近数行・★・停止。
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const pad2 = (n) => String(n).padStart(2, '0');

let startedMs = null;
let timer = null;
let lines = [];
const MAX_ROWS = 4;

function tick() {
  if (startedMs == null) return;
  const t = Math.max(0, Math.floor((Date.now() - startedMs) / 1000));
  const h = Math.floor(t / 3600), m = Math.floor((t % 3600) / 60), s = t % 60;
  $('elapsed').textContent = h > 0 ? `${h}:${pad2(m)}:${pad2(s)}` : `${pad2(m)}:${pad2(s)}`;
}
function setStatus(text, warn = false) {
  const el = $('status');
  el.textContent = text;
  el.classList.toggle('warn', warn);
}
function renderFeed() {
  const box = $('feed');
  box.textContent = '';
  for (const l of lines.slice(-MAX_ROWS)) {
    const row = document.createElement('div');
    row.className = 'row ' + (l.speaker === 'me' ? 'me' : 'other');
    const who = document.createElement('span');
    who.className = 'who';
    who.textContent = l.speaker === 'me' ? '自分' : '相手';
    const tx = document.createElement('span');
    tx.className = 'tx';
    tx.textContent = l.text;
    row.append(who, tx);
    box.appendChild(row);
  }
}
function setStars(n) {
  const el = $('stars');
  el.hidden = !n;
  el.textContent = `★ ${n}`;
}
function begin(info) {
  startedMs = info.started_ms;
  lines = [];
  renderFeed();
  setStars(info.stars || 0);
  setStatus('モデルを読み込んでいます。話し始めると文字が出ます');
  tick();
  clearInterval(timer);
  timer = setInterval(tick, 500);
}

$('btn-stop').addEventListener('click', () => invoke('stop_recording').catch((e) => setStatus(String(e), true)));
$('btn-star').addEventListener('click', async () => {
  const b = $('btn-star');
  b.classList.add('flash');
  setTimeout(() => b.classList.remove('flash'), 250);
  try {
    await invoke('mark_star');
  } catch (e) {
    setStatus(String(e), true);
  }
});

listen('recording-started', (ev) => begin(ev.payload));
listen('recording-stopped', () => {
  clearInterval(timer);
  startedMs = null;
});
listen('live-line', (ev) => {
  lines.push(ev.payload);
  setStatus('');
  renderFeed();
});
listen('star-added', (ev) => setStars(ev.payload.count));
listen('warning', (ev) => setStatus(String(ev.payload), true));

// 窓を作り直したあとなど、すでに録音中ならそこから続ける
invoke('get_state').then((st) => {
  if (st.recording) begin(st.recording);
});
$('btn-shot').addEventListener('click', () => invoke('start_snip', { id: null, ms: null, hideMain: false }).catch((e) => setStatus(String(e), true)));
