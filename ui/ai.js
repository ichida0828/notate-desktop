// AI まわりの画面（要約・質問・用語集・相手の話者の区別・2B での作り直し・話者の区別のモデルの取得）。
// app.js の部品（$・S・invoke・listen・toast・jumpToLine など）を使う。起動処理は末尾。

const KIND_LABEL = { summary: '要約', ask: '質問', glossary: '用語集', diarize: '話者の区別', rebuild: '作り直し', import: '取り込み', folder_ask: 'フォルダへの質問', folder_summary: 'フォルダのまとめ' };
const KIND_TAB = { summary: 'summary', ask: 'ask', glossary: 'glossary' };

// AI を動かせない理由（動かせるなら空）
function aiReason() {
  if (!S.view) return '録音を開いてください';
  if (S.recording) return '録音中は AI の処理を動かせません。録音を止めてからお試しください';
  if (Object.keys(S.busy).length) return '録音の保存・作り直し・話者の区別の最中は動かせません';
  if (S.run) return `${KIND_LABEL[S.run.kind] || '処理'}が動いています。終わるか中止してからお試しください`;
  return '';
}
const runHere = (kind) => (S.run && S.run.id === S.selected && S.run.kind === kind ? S.run : null);

// ---------------------------------------------------------------- 確認ダイアログ
function askConfirm(title, text, okLabel = 'OK') {
  return new Promise((resolve) => {
    const d = $('dlg-confirm');
    $('confirm-title').textContent = title;
    $('confirm-text').textContent = text;
    $('confirm-ok').textContent = okLabel;
    let ok = false;
    $('confirm-form').onsubmit = (e) => {
      e.preventDefault();
      ok = true;
      d.close();
    };
    $('confirm-cancel').onclick = () => d.close();
    d.onclose = () => resolve(ok);
    d.showModal();
  });
}

// ---------------------------------------------------------------- 読み込み
async function loadAi(id) {
  try {
    S.ai = { id, ...(await invoke('get_ai', { id })) };
  } catch (e) {
    S.ai = { id, summary: null, glossary: null, ask: [] };
  }
}

// ---------------------------------------------------------------- Markdown 風の表示（根拠の時刻は押せる印）
// lines: 行ごとの断片 [[{ text, ms, line }]]。ms があれば時刻の印、line があれば押せる（本文のその行へ飛ぶ）。
function addBold(el, t) {
  t.split(/\*\*(.+?)\*\*/).forEach((s, i) => {
    if (!s) return;
    if (i % 2) {
      const b = document.createElement('strong');
      b.textContent = s;
      el.appendChild(b);
    } else el.append(s);
  });
}
function appendPieces(el, pieces, strip) {
  let skip = strip;
  for (const p of pieces) {
    let t = p.text;
    if (skip > 0) {
      const n = Math.min(skip, t.length);
      t = t.slice(n);
      skip -= n;
      if (!t) continue;
    }
    if (p.ms !== null && p.ms !== undefined) {
      if (p.line !== null && p.line !== undefined) {
        const b = document.createElement('button');
        b.className = 'ref';
        b.textContent = t;
        b.title = `${fmtTs(p.ms)} の行へ飛びます（本文で確かめられます）`;
        b.addEventListener('click', () => {
          if (p.rec) openRef(p.rec, p.line); // フォルダの質問・まとめの根拠: 別の録音へ（folder.js）
          else jumpToLine(p.line, { seek: true });
        });
        el.appendChild(b);
      } else {
        const sp = document.createElement('span');
        sp.className = 'ref-bad';
        sp.textContent = t;
        sp.title = '本文にない時刻です（AI が作った時刻かもしれません）';
        el.appendChild(sp);
      }
    } else addBold(el, t);
  }
}
function renderMd(box, lines) {
  box.textContent = '';
  let ul = null;
  for (const pieces of lines) {
    const raw = pieces.map((p) => p.text).join('');
    if (!raw.trim()) {
      ul = null;
      continue;
    }
    let kind = 'p';
    let strip = 0;
    let m;
    if ((m = /^\s{0,3}#{1,6}\s+/.exec(raw))) {
      kind = 'h';
      strip = m[0].length;
    } else if ((m = /^\s*(?:[-*・]|\d+[.．)])\s+/.exec(raw))) {
      kind = 'li';
      strip = m[0].length;
    }
    const el = document.createElement(kind === 'h' ? 'h3' : kind === 'li' ? 'li' : 'p');
    appendPieces(el, pieces, strip);
    if (kind === 'li') {
      if (!ul) {
        ul = document.createElement('ul');
        box.appendChild(ul);
      }
      ul.appendChild(el);
    } else {
      ul = null;
      box.appendChild(el);
    }
  }
}
// 流れてくる途中の文字（時刻の行は未確認なので、印は付けない）
const plainLines = (text) => text.split('\n').map((l) => [{ text: l, ms: null, line: null }]);

// ---------------------------------------------------------------- 右の列のタブ
function setTab(tab) {
  S.tab = tab;
  for (const b of document.querySelectorAll('.tabs button')) b.classList.toggle('on', b.dataset.tab === tab);
  for (const t of ['notes', 'summary', 'ask', 'glossary', 'attach']) $('pane-' + t).hidden = t !== tab;
  renderAi();
}
for (const b of document.querySelectorAll('.tabs button')) b.addEventListener('click', () => setTab(b.dataset.tab));

function setStatus(boxId, run) {
  const box = $(boxId);
  box.hidden = !run;
  if (!run) return;
  box.textContent = '';
  const t = document.createElement('div');
  t.textContent = run.status || '処理しています…';
  box.appendChild(t);
}

function renderAi() {
  // 動いている処理があるタブに印を付ける
  for (const b of document.querySelectorAll('.tabs button')) {
    const k = Object.keys(KIND_TAB).find((k) => KIND_TAB[k] === b.dataset.tab);
    const on = !!(k && runHere(k));
    const mark = b.querySelector('.dotmark');
    if (on && !mark) {
      const d = document.createElement('span');
      d.className = 'dotmark';
      d.textContent = '●';
      b.appendChild(d);
    } else if (!on && mark) mark.remove();
  }
  if (!S.view) return;
  if (S.tab === 'summary') renderSummary();
  else if (S.tab === 'ask') renderAsk();
  else if (S.tab === 'glossary') renderGlossary();
}

function setRunButtons(btn, cancelBtn, kind, label) {
  const run = runHere(kind);
  const why = aiReason();
  $(btn).hidden = !!run;
  $(cancelBtn).hidden = !run;
  $(btn).textContent = label;
  $(btn).disabled = !!why;
  $(btn).title = why;
  return run;
}

function renderSummary() {
  const run = setRunButtons('btn-summary', 'btn-summary-cancel', 'summary', S.ai && S.ai.summary ? '要約を作り直す' : '要約を作る');
  setStatus('summary-status', run);
  const body = $('summary-body');
  body.classList.toggle('streaming', !!run);
  if (run && run.stream) {
    renderMd(body, plainLines(run.stream));
  } else if (S.ai && S.ai.summary) {
    renderMd(body, S.ai.summary.lines);
    const meta = document.createElement('div');
    meta.className = 'ai-meta';
    meta.textContent = `${S.ai.summary.created ? S.ai.summary.created + ' に作成。' : ''}時刻を押すと本文のその行へ飛びます。灰色の取り消し線の時刻は本文にありません（AI の誤り）。`;
    body.prepend(meta);
  } else {
    body.textContent = '';
    const d = document.createElement('div');
    d.className = 'ai-empty';
    d.textContent = run ? 'モデルを読み込んでいます。9B は読み込みに十数秒かかります。' : '「要約を作る」を押すと、本文から要約を作ります。各項目の末尾に根拠の時刻が付き、押すと本文のその行へ飛びます。結果は録音フォルダの summary.md に保存されます。';
    body.appendChild(d);
  }
}

function renderAsk() {
  const run = runHere('ask');
  const why = aiReason();
  $('btn-ask-cancel').hidden = !run;
  $('btn-ask').hidden = !!run;
  const q = $('ask-input').value.trim();
  $('btn-ask').disabled = !!why || !q;
  $('btn-ask').title = why;
  $('ask-input').disabled = !!run;
  $('btn-ask-clear').disabled = !!run || !(S.ai && S.ai.ask.length);
  setStatus('ask-status', run);
  const log = $('ask-log');
  log.textContent = '';
  const msgs = (S.ai && S.ai.ask) || [];
  for (const m of msgs) {
    const b = document.createElement('div');
    b.className = 'bubble ' + m.role;
    if (m.role === 'assistant') {
      b.classList.add('md');
      renderMd(b, m.lines);
    } else b.textContent = m.content;
    log.appendChild(b);
  }
  if (S.pendingQ && S.pendingQ.id === S.selected && run) {
    const u = document.createElement('div');
    u.className = 'bubble user';
    u.textContent = S.pendingQ.text;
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
    d.textContent = '例: 「この会議で決まったことは？」「ティンプーでは何を調べたと言っていた？」。長い本文は、質問に関係しそうな部分を選んで AI に渡します。会話は録音フォルダの ask.json に残ります。';
    log.appendChild(d);
  }
  log.scrollTop = log.scrollHeight;
}

async function sendAsk() {
  const q = $('ask-input').value.trim();
  if (!q || aiReason()) return;
  try {
    await invoke('start_ask', { id: S.selected, question: q });
    S.pendingQ = { id: S.selected, text: q };
    S.run = { id: S.selected, kind: 'ask', status: '準備しています…', percent: null, stream: '' };
    $('ask-input').value = '';
    renderDetail();
  } catch (e) {
    toast(String(e));
  }
}

function renderGlossary() {
  const run = setRunButtons('btn-glossary', 'btn-glossary-cancel', 'glossary', S.ai && S.ai.glossary ? '用語集を作り直す' : '用語集を作る');
  setStatus('glossary-status', run);
  const body = $('glossary-body');
  body.textContent = '';
  const terms = S.ai && S.ai.glossary;
  if (!terms) {
    const d = document.createElement('div');
    d.className = 'ai-empty';
    d.textContent = run ? 'モデルを読み込んでいます…' : '「用語集を作る」を押すと、本文から専門用語と短い説明を AI が抜き出します。結果は録音フォルダの glossary.md に保存されます。用語を押すと、この録音の中でその語を探します。';
    body.appendChild(d);
    return;
  }
  for (const t of terms) {
    const row = document.createElement('div');
    row.className = 'gl-term';
    const b = document.createElement('button');
    b.textContent = t.term;
    b.title = 'この録音の中で探す';
    b.addEventListener('click', () => openFind({ query: t.term }));
    const d = document.createElement('div');
    d.className = 'gl-desc';
    d.textContent = t.desc;
    row.append(b, d);
    body.appendChild(row);
  }
}

async function startAi(kind, cmd, args) {
  try {
    await invoke(cmd, args);
    S.run = { id: S.selected, kind, status: '準備しています…', percent: null, stream: '' };
    renderDetail();
  } catch (e) {
    toast(String(e));
  }
}
$('btn-summary').addEventListener('click', () => startAi('summary', 'start_summary', { id: S.selected }));
$('btn-glossary').addEventListener('click', () => startAi('glossary', 'start_glossary', { id: S.selected }));
for (const id of ['btn-summary-cancel', 'btn-glossary-cancel', 'btn-ask-cancel']) $(id).addEventListener('click', () => invoke('cancel_ai'));
$('btn-ask').addEventListener('click', sendAsk);
$('ask-input').addEventListener('input', () => {
  autoGrow($('ask-input'));
  $('btn-ask').disabled = !!aiReason() || !$('ask-input').value.trim();
});
$('ask-input').addEventListener('keydown', (e) => {
  if (e.isComposing || e.keyCode === 229) return; // 変換中の Enter は送信に使わない
  if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault();
    sendAsk();
  }
});
$('btn-ask-clear').addEventListener('click', async () => {
  if (!(await askConfirm('会話を消します', 'この録音の質問と答えをすべて消します（元に戻せません）。', '消す'))) return;
  try {
    await invoke('clear_ask', { id: S.selected });
    S.ai.ask = [];
    renderAi();
  } catch (e) {
    toast(String(e));
  }
});

// ---------------------------------------------------------------- AI の進み具合（バックエンドからの知らせ）
listen('ai-progress', (ev) => {
  const { id, kind, status, percent } = ev.payload;
  if (!S.run || S.run.id !== id || S.run.kind !== kind) S.run = { id, kind, status, percent, stream: '' };
  else {
    S.run.status = status;
    if (percent !== null && percent !== undefined) S.run.percent = percent;
  }
  if (kind === 'import') renderImportBox();
  else if (S.selected === id) {
    renderAi();
    if (kind === 'diarize') renderBanner();
  }
});
listen('ai-stream', (ev) => {
  const { id, kind, text } = ev.payload;
  if (!S.run || S.run.id !== id || S.run.kind !== kind) return;
  S.run.stream = text;
  if (S.selected === id) renderAi();
});
listen('ai-done', async (ev) => {
  const { id, kind, ok, cancelled, error, data } = ev.payload;
  S.run = null;
  if (kind === 'import') {
    renderImportBox();
    if (cancelled) toast('取り込みを中止しました', true);
    else if (!ok) toast(error || '取り込みに失敗しました');
    else {
      toast(`取り込みました（${data.lines} 行）。題名は「${data.title}」です`, true);
      await refreshList();
      await select(data.id);
    }
    return;
  }
  if (kind === 'ask' && !ok && S.pendingQ && S.pendingQ.id === id && !$('ask-input').value) $('ask-input').value = S.pendingQ.text;
  if (kind === 'ask') S.pendingQ = null;
  if (cancelled) toast(`${KIND_LABEL[kind] || '処理'}を中止しました`, true);
  else if (!ok) toast(error || '失敗しました');
  else if (kind === 'diarize') {
    toast(`相手を ${data.count} 人に分けました（発話 ${data.turns} 件のうち ${data.embedded} 件で声を比べました。区切り ${data.seg_secs.toFixed(0)} 秒・声の特徴 ${data.emb_secs.toFixed(0)} 秒）。名前は付け替えられます`, true);
  } else if (kind === 'rebuild') {
    toast(data && data.refine === 'failed' ? '作り直しに失敗しました（2B を読めなかった可能性）。元の本文のままです' : '2B で作り直しました', data && data.refine !== 'failed');
  }
  if (S.selected === id && S.view && kind !== 'rebuild' && kind !== 'diarize') await loadAi(id);
  // 要約のあとは AI が題名を付けていることがあるので、題名と一覧（要約の冒頭）を読み直す
  if (kind === 'summary' && ok) await refreshAfterSummary(id);
  if (S.selected === id) renderDetail();
  else renderList();
});

// ---------------------------------------------------------------- 相手の話者の区別
function renderSpkbar() {
  const bar = $('spkbar');
  bar.textContent = '';
  const m = S.view && S.view.meta;
  const others = m ? m.lines.filter((l) => l.speaker === 'other' && l.text.trim()).length : 0;
  bar.hidden = !m || others === 0;
  if (bar.hidden) return;
  const n = otherCount(m);
  const why = aiReason();
  const label = document.createElement('span');
  label.textContent = n ? '相手の話者:' : '相手の話者（今は区別していません）:';
  bar.appendChild(label);
  for (let no = 1; no <= n; no++) {
    const chip = document.createElement('span');
    chip.className = 'spk-chip';
    if (S.spkEditing === no) {
      const inp = document.createElement('input');
      inp.type = 'text';
      inp.value = otherName(m, no);
      inp.maxLength = 30;
      let done = false;
      const commit = async (save) => {
        if (done) return;
        done = true;
        S.spkEditing = 0;
        if (save && inp.value.trim() !== otherName(m, no)) {
          try {
            S.view.meta = await invoke('rename_other', { id: S.selected, no, name: inp.value });
          } catch (e) {
            toast(String(e));
          }
        }
        renderLines();
        renderSpkbar();
        if (S.ai) renderAi();
      };
      inp.addEventListener('keydown', (e) => {
        if (e.isComposing || e.keyCode === 229) return;
        if (e.key === 'Enter') commit(true);
        else if (e.key === 'Escape') {
          e.stopPropagation();
          commit(false);
        }
      });
      inp.addEventListener('blur', () => commit(true));
      chip.appendChild(inp);
      setTimeout(() => {
        inp.focus();
        inp.select();
      }, 0);
    } else {
      chip.append(otherName(m, no));
      const b = document.createElement('button');
      b.textContent = '✎';
      b.title = '名前を付け替える';
      b.disabled = !canEdit();
      b.addEventListener('click', () => {
        S.spkEditing = no;
        renderSpkbar();
      });
      chip.appendChild(b);
    }
    bar.appendChild(chip);
  }
  const sel = document.createElement('select');
  sel.title = '人数（自動のままで足りないときだけ指定します）';
  for (const v of [0, 2, 3, 4, 5, 6]) {
    const o = document.createElement('option');
    o.value = v;
    o.textContent = v ? `${v} 人に分ける` : '人数は自動';
    sel.appendChild(o);
  }
  sel.value = String(S.diarN);
  sel.addEventListener('change', () => (S.diarN = +sel.value));
  const go = document.createElement('button');
  go.textContent = n ? '区別し直す' : '相手の話者を区別する';
  go.disabled = !!why;
  go.title = why || '相手（PC の音）の声を聞き分けて「相手1」「相手2」…に分けます。押したときだけ動きます';
  go.addEventListener('click', runDiarize);
  bar.append(sel, go);
  if (n) {
    const clr = document.createElement('button');
    clr.textContent = '区別を消す';
    clr.disabled = !canEdit();
    clr.addEventListener('click', async () => {
      try {
        S.view.meta = await invoke('clear_diarization', { id: S.selected });
        renderLines();
        renderSpkbar();
      } catch (e) {
        toast(String(e));
      }
    });
    bar.appendChild(clr);
  }
}

async function runDiarize() {
  if (aiReason()) return;
  if (!S.diar.ready) {
    const go = await askConfirm(
      '話者の区別のモデルが必要です',
      `話者の区別のモデル（${S.diar.size_text}、2 ファイル）がまだありません。設定画面の「話者の区別のモデルをダウンロード」で取得できます（押したときだけ通信します）。`,
      '設定を開く',
    );
    if (go) openSettings();
    return;
  }
  try {
    await invoke('start_diarize', { id: S.selected, speakers: S.diarN });
    S.busy[S.selected] = 'diarizing';
    S.run = { id: S.selected, kind: 'diarize', status: '準備しています…', percent: 0, stream: '' };
    renderList();
    renderDetail();
  } catch (e) {
    if (String(e) === 'NO_DIAR_MODEL') {
      await refreshDiar();
      toast('話者の区別のモデルがありません。設定からダウンロードしてください');
    } else toast(String(e));
  }
}

// ---------------------------------------------------------------- 2B での作り直し
$('btn-rebuild').addEventListener('click', async () => {
  if (aiReason() || !S.view) return;
  const m = S.view.meta;
  const edited = m.lines.filter((l) => l.edited).length;
  const split = otherCount(m) > 0;
  let confirmed = false;
  if (edited > 0 || split) {
    const parts = [];
    if (edited > 0) parts.push(`直した行が ${edited} 行あります。作り直すと本文が置き換わり、直した内容は元に戻ります。`);
    if (split) parts.push('相手の話者の区別と付けた名前も消えます（作り直したあとにもう一度区別できます）。');
    parts.push('★は時刻で付け直します。メモ・要約・質問の会話はそのまま残ります。');
    if (!(await askConfirm('2B で作り直しますか？', parts.join('\n'), '作り直す'))) return;
    confirmed = true;
  }
  try {
    await invoke('start_rebuild', { id: S.selected, confirmed });
    S.busy[S.selected] = 'refining';
    renderList();
    renderDetail();
  } catch (e) {
    toast(String(e).startsWith('EDITED:') ? '直した行があります。もう一度押して確認してください' : String(e));
  }
});

// ---------------------------------------------------------------- 設定: 言語モデル・話者の区別のモデル
function fillLlmSelect(s) {
  const sel = $('s-llm-preset');
  sel.replaceChildren();
  for (const p of S.llmPresets) {
    const o = document.createElement('option');
    o.value = p.path;
    o.textContent = p.label + (p.exists ? '' : '（見つかりません）');
    sel.appendChild(o);
  }
  const other = document.createElement('option');
  other.value = '';
  other.textContent = 'その他（下の欄にパスを入れる）';
  sel.appendChild(other);
  $('s-llm').value = s.llm_model;
  sel.value = S.llmPresets.some((p) => p.path === s.llm_model) ? s.llm_model : '';
}
$('s-llm-preset').addEventListener('change', () => {
  if ($('s-llm-preset').value) $('s-llm').value = $('s-llm-preset').value;
  else $('s-llm').focus();
});
$('s-llm').addEventListener('input', () => {
  $('s-llm-preset').value = S.llmPresets.some((p) => p.path === $('s-llm').value.trim()) ? $('s-llm').value.trim() : '';
});

const fmtMB = (b) => `${(b / 1000000).toFixed(1)} MB`;
function renderDiarStatus() {
  const st = $('s-diar-status');
  const dl = S.dl;
  const bar = $('s-diar-bar');
  bar.hidden = !dl.active;
  $('s-diar-cancel').hidden = !dl.active;
  $('s-diar-dl').disabled = dl.active || S.diar.ready;
  if (dl.active) {
    st.textContent = dl.phase === 'verifying' ? '検証しています（大きさと SHA-256）…' : `ダウンロード中 ${fmtMB(dl.done)} / ${fmtMB(dl.total || S.diar.total_bytes)}`;
    const pct = dl.total ? Math.round((dl.done / dl.total) * 100) : 0;
    bar.classList.toggle('indeterminate', dl.phase === 'verifying');
    $('s-diar-fill').style.width = dl.phase === 'verifying' ? '' : `${pct}%`;
  } else if (S.diar.ready) {
    st.textContent = `入っています（${S.diar.dir}）。`;
    $('s-diar-dl').textContent = 'ダウンロード済み';
  } else {
    st.textContent = `入っていません。合計 ${S.diar.size_text}（話者の区切り pyannote-seg-3.0 と声の特徴 titanet-large の 2 ファイル）。ボタンを押したときだけ Hugging Face から取得し、SHA-256 を確かめてから ${S.diar.dir} に置きます。`;
    $('s-diar-dl').textContent = `話者の区別のモデルをダウンロード（${S.diar.size_text}）`;
  }
}
async function refreshDiar() {
  try {
    S.diar = await invoke('get_diar_info');
  } catch (_) {}
  renderDiarStatus();
  if (S.view) renderSpkbar();
}
$('s-diar-dl').addEventListener('click', async () => {
  try {
    await invoke('download_diar_models');
    S.dl = { active: true, phase: 'downloading', done: 0, total: S.diar.total_bytes };
    renderDiarStatus();
  } catch (e) {
    toast(String(e));
  }
});
$('s-diar-cancel').addEventListener('click', () => invoke('cancel_download'));
listen('diar-download', async (ev) => {
  const p = ev.payload;
  if (p.phase === 'downloading') S.dl = { active: true, phase: 'downloading', done: p.done, total: p.total };
  else if (p.phase === 'verifying') S.dl = { ...S.dl, active: true, phase: 'verifying' };
  else {
    S.dl = { active: false, phase: p.phase, done: 0, total: 0 };
    if (p.phase === 'done') toast('話者の区別のモデルを取得しました', true);
    else if (p.phase === 'error') toast(p.message || 'ダウンロードに失敗しました');
    await refreshDiar();
  }
  renderDiarStatus();
});

// ---------------------------------------------------------------- 起動
(async function init() {
  applyState(await invoke('get_state'));
  S.dl.active = !!S.diar.downloading;
  await refreshList();
  if (S.recording) await select(S.recording.id);
  else renderDetail();
})();

// ---------------------------------------------------------------- 動画・音声の取り込み
function renderImportBox() {
  const run = S.run && S.run.kind === 'import' ? S.run : null;
  $('import-box').hidden = !run;
  $('btn-import').disabled = !!run;
  if (!run) return;
  $('import-text').textContent = run.status || '取り込んでいます…';
  $('import-fill').style.width = (run.percent || 0) + '%';
}
$('btn-import').addEventListener('click', async () => {
  const why = S.recording ? '録音中は取り込めません' : S.run ? '別の処理が動いています' : Object.keys(S.busy).length ? '録音の保存・作り直しの最中は取り込めません' : '';
  if (why) return toast(why);
  try {
    const id = await invoke('import_media');
    if (id) {
      S.run = { id, kind: 'import', status: '準備しています…', percent: 0, stream: '' };
      renderImportBox();
    }
  } catch (e) {
    toast(String(e));
  }
});
$('btn-import-cancel').addEventListener('click', () => {
  if (S.run && S.run.kind === 'import') invoke('cancel_ai').catch((e) => toast(String(e)));
});
