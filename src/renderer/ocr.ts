// The window with the text of a part of the screen and its translation.
import { copyText, type Block, type ScreenView } from './screentext.js';
import type { DlState } from './types.js';

const tauri = window.__TAURI__!;
const invoke = tauri.core.invoke;
const el = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const make = (tag: string, cls = '', text = '') => {
  const e = document.createElement(tag);
  e.className = cls;
  e.textContent = text;
  return e;
};

let view: ScreenView = { phase: '', blocks: [], to: 'ja' };
let dl: DlState | null = null;
let note = 0;

function table(cells: string[][], cls: string) {
  const t = make('table', cls);
  for (const r of cells) {
    const tr = make('tr');
    tr.append(...r.map((c) => make('td', '', c)));
    t.append(tr);
  }
  return t;
}

function block(b: Block, waiting: boolean) {
  const box = make('section');
  const show = (cells: string[][], cls: string) => (cells.length > 1 ? table(cells, cls) : make('p', cls, cells[0][0]));
  box.append(show(b.cells, 'src'));
  if (b.tr) box.append(show(b.tr, 'tr'));
  else if (waiting) box.append(make('p', 'tr wait', '…'));
  return box;
}

function message(title: string, text = '', button?: [string, () => void]) {
  const box = make('div', 'ocr-msg');
  box.append(make('p', '', title));
  if (text) box.append(make('p', 'muted small', text));
  if (button) {
    const b = make('button', 'btn', button[0]);
    b.addEventListener('click', button[1]);
    box.append(b);
  }
  return box;
}

function download() {
  const what = view.model === 'mt' ? '翻訳モデル（約1.3GB）' : '文字を読むモデル（合計約31MB）';
  const d = dl?.kind === view.model ? dl : null;
  const stuck = d && (d.state === 'error' || (d.state === 'retrying' && (d.attempt ?? 1) >= 2));
  if (stuck) {
    return message(`${what}をダウンロードできません`, `${d.error ?? ''}。接続できしだい、そのまま続けます。`, ['対処方法', () => void invoke('ocr_help', { kind: view.model })]);
  }
  const box = message(`${what}を準備しています`, '初回だけです。終わると自動で続けます。');
  const bar = make('div', 'bigbar'), fill = make('i');
  fill.style.width = `${d?.total ? (100 * d.got) / d.total : 0}%`;
  bar.append(fill);
  box.append(bar);
  return box;
}

function render() {
  const body = el('ocr-body');
  const at = body.scrollTop;
  const waiting = view.phase === 'translating' || view.phase === 'model';
  // The next one without a translation is being worked on; those after it wait too.
  body.replaceChildren(...view.blocks.map((b) => block(b, waiting && !b.tr && needsTranslation(b))));
  if (view.phase === 'permission') {
    body.append(message('画面を読み取る許可が必要です', '「画面収録とシステムオーディオ録音」で Enaga をオンにし、アプリを開き直してください。', ['設定を開く', () => void invoke('sys_open_screen_settings')]));
  } else if (view.phase === 'reading') body.append(message('文字を読み取っています…'));
  else if (view.phase === 'model') body.prepend(download());
  else if (view.phase === 'error') body.append(message(view.error ?? '失敗しました'));
  else if (view.phase === 'done' && !view.blocks.length) body.append(message('文字が見つかりませんでした', '文字が大きく写るように囲むと、読み取りやすくなります。'));
  body.scrollTop = at;
  const left = view.blocks.filter((b) => !b.tr && needsTranslation(b)).length;
  if (!note) {
    el('ocr-state').textContent = view.phase === 'translating' && left ? `訳しています（残り ${left}）`
      : view.phase !== 'done' || !view.blocks.length ? ''
        : view.blocks.some((b) => b.tr) ? '大事な内容は原文も確認してください' : '訳す文はありませんでした';
  }
  const keep = el<HTMLButtonElement>('ocr-keep');
  keep.hidden = !view.canKeep || !view.blocks.length;
  keep.disabled = !!view.kept;
  keep.textContent = view.kept ? '録音に残しました' : '録音に残す';
  el<HTMLButtonElement>('ocr-copy').disabled = !view.blocks.length;
  el<HTMLButtonElement>('ocr-copy-tr').disabled = !view.blocks.some((b) => b.tr);
}

/** Numbers, and text already in the target language, get no translation; the backend decides, this only avoids a "…". */
function needsTranslation(b: Block) {
  const text = b.cells.flat().join(' ');
  return /\p{L}/u.test(text) && !(view.to === 'ja' && /[ぁ-ヺ]/.test(text));
}

const copy = (what: 'both' | 'tr') => async () => {
  let said = 'コピーしました';
  try {
    await navigator.clipboard.writeText(copyText(view.blocks, what));
  } catch {
    said = 'コピーできませんでした';
  }
  say(said);
};

function say(text: string, ms = 1600) {
  clearTimeout(note);
  el('ocr-state').textContent = text;
  note = window.setTimeout(() => { note = 0; render(); }, ms);
}

el('ocr-keep').addEventListener('click', async () => {
  try {
    view = await invoke<ScreenView>('ocr_keep');
    render();
  } catch (e) {
    say(`録音に残せませんでした（${e}）`, 6000);
  }
});

el('ocr-copy').addEventListener('click', copy('both'));
el('ocr-copy-tr').addEventListener('click', copy('tr'));
el('ocr-again').addEventListener('click', () => void invoke('ocr_start'));
addEventListener('keydown', (e) => { if (e.key === 'Escape') void invoke('ocr_close'); });

await tauri.event.listen<ScreenView>('ocr:view', (e) => {
  if (e.payload.phase === 'reading') el('ocr-body').scrollTop = 0;
  view = e.payload;
  render();
});
await tauri.event.listen<DlState>('dl:progress', (e) => {
  dl = e.payload;
  if (view.phase === 'model') render();
});
view = await invoke<ScreenView>('ocr_view');
render();
