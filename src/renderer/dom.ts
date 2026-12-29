// Shared DOM helpers, SVG icons, confirmation dialogs, Menus, formatters, and toast notifications.

export const VC_REDIST_URL = 'https://aka.ms/vs/17/release/vc_redist.x64.exe';

export const $ = <T extends HTMLElement = HTMLElement>(sel: string) => document.querySelector(sel) as T;

export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Record<string, unknown> = {},
  ...kids: (Node | string | null | false | undefined)[]
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === 'class') el.className = String(v);
    else if (k === 'style' || k.startsWith('data-')) el.setAttribute(k, String(v));
    else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v as EventListener);
    else if (v !== undefined && v !== false) (el as unknown as Record<string, unknown>)[k] = v;
  }
  for (const c of kids) if (c !== null && c !== false && c !== undefined) el.append(c);
  return el;
}

export function svg(inner: string, cls = ''): SVGElement {
  const t = document.createElement('template');
  t.innerHTML = `<svg viewBox="0 0 24 24" class="${cls}">${inner}</svg>`;
  return t.content.firstElementChild as SVGElement;
}

export const ICON = {
  more: '<path d="M6 12h.01M12 12h.01M18 12h.01" stroke-width="3.2"/>',
  caption: '<rect x="3" y="4.5" width="18" height="13" rx="3"/><path d="M8 21l3-3.5M7 9.5h4M13 9.5h4M7 13h7M16 13h1"/>',
  download: '<path d="M12 4v11M7.5 10.5L12 15l4.5-4.5M5 19.5h14"/>',
  wave: '<path d="M4 12h1.5M7.5 8v8M11 5v14M14.5 9v6M18 7v10M20.5 12h-.5"/>',
  warn: '<path d="M12 4l9 16H3zM12 10v4.5M12 17.3v.2"/>',
  text: '<path d="M5 6h14M12 6v13M9 19h6"/>',
  redo: '<path d="M19 12a7 7 0 1 1-2.2-5.1M19 4v4.5h-4.5"/>',
  translate: '<path d="M4 6h9M8.5 4v2M11 6c-.8 3.6-3.2 6-6.5 7.5M6 9c1 2 3 3.6 5.5 4.5M12 20l4-9 4 9M13.4 17h5.2"/>',
  ai: '<path d="M11 4.500l1.700 4.800 4.800 1.700-4.800 1.700L11 17.500l-1.700-4.800L4.500 11l4.800-1.700z"/><path d="M18 15.500v5M15.500 18h5"/>',
  copy: '<rect x="9" y="9" width="10.5" height="10.5" rx="2"/><path d="M15 9V6.5a2 2 0 0 0-2-2H6.500a2 2 0 0 0-2 2V13a2 2 0 0 0 2 2H9"/>',
  share: '<path d="M12 15V4M8 7.500L12 3.500l4 4M6 11.500H5v8h14v-8h-1"/>',
  folder: '<path d="M3.5 7a1.5 1.5 0 0 1 1.5-1.500h4l2 2.500h8a1.5 1.5 0 0 1 1.5 1.500v8a1.5 1.5 0 0 1-1.5 1.500H5A1.5 1.5 0 0 1 3.5 17.500z"/>',
  edit: '<path d="M5 19l.8-3.800L16 5l3 3L8.800 18.200zM13.500 7.500l3 3"/>',
  trash: '<path d="M5 7h14M9.5 7V4.500h5V7M7 7l.8 12.500h8.400L17 7M10.3 10.500v5.500M13.7 10.500v5.5"/>',
};

/** A button that shows only an icon; its name appears on hover and is read out by screen readers. */
export function iconBtn(
  icon: string,
  name: string,
  onclick: (e: Event) => unknown,
  opts: { cls?: string; disabled?: boolean } = {},
): HTMLButtonElement {
  const b = h('button', { class: `btn icon ${opts.cls ?? ''}`, title: name, disabled: opts.disabled, onclick }, svg(icon));
  b.setAttribute('aria-label', name);
  return b;
}

/** Ask before something that is hard to undo. (window.confirm() does nothing in the macOS web view.)
 *  Enter cancels, unless `enterAgrees`: for what was asked for from the keyboard and can be taken back. */
export function ask(message: string, detail: string, yes: string, enterAgrees = false): Promise<boolean> {
  return new Promise((resolve) => {
    const no = h('button', { type: 'button', onclick: () => box.close() }, 'キャンセル');
    const ok = h('button', { type: 'button', class: 'danger', onclick: () => box.close('yes') }, yes);
    const box = h(
      'dialog',
      { class: 'ask' },
      h('div', { class: 'dlg' }, h('h2', {}, message), h('p', { class: 'muted' }, detail), h('div', { class: 'row end' }, no, ok)),
    );
    box.addEventListener('close', () => {
      box.remove();
      resolve(box.returnValue === 'yes');
    });
    document.body.append(box);
    box.showModal();
    (enterAgrees ? ok : no).focus();
  });
}

let closeOpen: (() => void) | null = null;

export function closePopup() {
  closeOpen?.();
  closeOpen = null;
}

/** Opens `list` from `button`. Only one is open at a time; app.ts closes it on a click anywhere else. */
export function popup(button: HTMLElement, list: HTMLElement) {
  button.addEventListener('click', (e) => {
    e.stopPropagation();
    const open = list.hidden;
    closePopup();
    if (!open) return;
    list.hidden = false;
    closeOpen = () => { list.hidden = true; };
  });
}

/** Opens `items` where the pointer is, inside the window. */
export function contextMenu(x: number, y: number, items: MenuItem[]) {
  closePopup();
  const list = h('div', { class: 'items' }, ...menuButtons(items));
  const box = h('div', { class: 'menu at' }, list);
  document.body.append(box);
  box.style.left = `${Math.max(4, Math.min(x, window.innerWidth - list.offsetWidth - 4))}px`;
  box.style.top = `${Math.max(4, Math.min(y, window.innerHeight - list.offsetHeight - 4))}px`;
  closeOpen = () => box.remove();
}

const menuButtons = (items: MenuItem[]) => items.map(([t, fn, o]) =>
  h('button', { class: o?.cls ?? '', disabled: o?.disabled, onclick: () => { closePopup(); fn(); } }, t));

export type MenuItem = [string, () => void, { cls?: string; disabled?: boolean }?];

export function menu(
  icon: string,
  label: string,
  items: MenuItem[],
  opts: { note?: string; disabled?: boolean } = {},
): HTMLElement {
  const list = h('div', { class: 'items', hidden: true }, ...menuButtons(items));
  if (opts.note) list.append(h('p', { class: 'muted' }, opts.note));
  const button = iconBtn(icon, label, () => {}, { disabled: opts.disabled });
  popup(button, list);
  return h('div', { class: 'menu' }, button, list);
}

export const fmtTime = (sec: number) => {
  sec = Math.max(0, Math.floor(sec));
  const hh = Math.floor(sec / 3600), mm = Math.floor((sec % 3600) / 60), ss = sec % 60;
  const p = (n: number) => String(n).padStart(2, '0');
  return hh ? `${hh}:${p(mm)}:${p(ss)}` : `${p(mm)}:${p(ss)}`;
};

export const fmtDate = (iso: string) =>
  new Date(iso).toLocaleString('ja-JP', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });

export const gb = (b: number) => (b / 1e9).toFixed(2);

export const SOURCE_LABEL = { mic: 'マイク', system: 'PC音声', mix: 'マイク+PC音声', import: '読み込み' } as const;
export const STATUS_LABEL = { recording: '録音中', pending: '未処理', transcribing: '文字起こし中', done: '', error: 'エラー' } as const;

let toastTimer = 0;
export function toast(msg: string, ms = 3000) {
  const t = $('#toast');
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => (t.hidden = true), ms);
}
