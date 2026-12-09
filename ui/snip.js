// スクショの範囲選び。撮っておいた全画面（snip_image）を背景にして、ドラッグで囲んだ範囲（画像の画素）を snip_finish に渡す。
const { invoke } = window.__TAURI__.core;
const bg = document.getElementById('bg');
const sel = document.getElementById('sel');
const shade = document.getElementById('shade');
let start = null;
let done = false;

function finish(rect) {
  if (done) return;
  done = true;
  invoke('snip_finish', { rect }).catch(() => {});
}

(async () => {
  try {
    const buf = await invoke('snip_image');
    bg.src = URL.createObjectURL(new Blob([buf], { type: 'image/png' }));
  } catch (e) {
    finish(null);
  }
})();

function box(a, b) {
  return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), w: Math.abs(a.x - b.x), h: Math.abs(a.y - b.y) };
}
function show(r) {
  sel.hidden = false;
  shade.classList.add('has-sel');
  sel.style.left = r.x + 'px';
  sel.style.top = r.y + 'px';
  sel.style.width = r.w + 'px';
  sel.style.height = r.h + 'px';
}

document.addEventListener('mousedown', (e) => {
  if (e.button === 2) return finish(null);
  if (e.button !== 0) return;
  start = { x: e.clientX, y: e.clientY };
  show({ x: start.x, y: start.y, w: 0, h: 0 });
});
document.addEventListener('mousemove', (e) => {
  if (start) show(box(start, { x: e.clientX, y: e.clientY }));
});
document.addEventListener('mouseup', (e) => {
  if (!start || e.button !== 0) return;
  const r = box(start, { x: e.clientX, y: e.clientY });
  start = null;
  if (r.w < 6 || r.h < 6) {
    // 小さすぎる（クリックだけ）。選び直せるようにする
    sel.hidden = true;
    shade.classList.remove('has-sel');
    return;
  }
  // 画面上の位置（CSS 画素）→ 撮った画像の画素
  const sx = bg.naturalWidth / window.innerWidth;
  const sy = bg.naturalHeight / window.innerHeight;
  finish({ x: r.x * sx, y: r.y * sy, w: r.w * sx, h: r.h * sy });
});
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') finish(null);
});
document.addEventListener('contextmenu', (e) => {
  e.preventDefault();
  finish(null);
});
