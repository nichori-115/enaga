// Recording history list, search, detail transcript/slide editor, translation, AI prompt copy, and export.
import type { Api, Details, MtStatus, RecordingMeta, Settings, Slide } from './types.js';
import type { JobProgress } from './status.js';
import { mimeFor } from './audio.js';
import { $, ask, contextMenu, fmtDate, fmtTime, h, ICON, iconBtn, menu, type MenuItem, SOURCE_LABEL, STATUS_LABEL, svg, toast } from './dom.js';
import { markdown } from './markdown.js';
import { aiPrompt, type AiTask } from './prompt.js';
import { inOrder } from './screentext.js';

export interface LibraryDeps {
  api: Api;
  getSettings: () => Settings;
  getMt: () => MtStatus;
  asrReady: () => boolean;
  getActiveRecordingId: () => string | null;
  getJobs: () => Map<string, JobProgress>;
  transcribeRecording: (id: string) => Promise<void>;
  renderStatus: () => void;
}

export function createLibraryController(deps: LibraryDeps) {
  let recordings: RecordingMeta[] = [];
  let view: 'live' | 'library' = 'live';
  let selectedId: string | null = null;
  let current: RecordingMeta | null = null;
  let audioUrl: string | null = null;
  let shown: string[] = []; // ids in the list, as the search leaves them
  let picked = new Set<string>(); // with ⌘, Ctrl or Shift; just the open one otherwise
  let anchor: string | null = null; // where a range picked with Shift begins
  let minutes: Record<string, string> = {};
  const foldedMinutes = new Set<string>();
  const openSlides = new Set<string>(); // which are unfolded, as the page is drawn anew now and then

  function showView(v: 'live' | 'library') {
    view = v;
    $('#live').hidden = v !== 'live';
    $('#library').hidden = v !== 'library';
    const lib = $('#lib');
    lib.title = v === 'library' ? 'ライブ字幕に戻る' : '録音履歴';
    lib.setAttribute('aria-label', lib.title);
    lib.replaceChildren(svg(v === 'library' ? ICON.caption : ICON.folder));
    if (v === 'library') {
      void refreshList();
      if (!selectedId && recordings[0]) void select(recordings[0].id);
      else if (selectedId) void select(selectedId);
    }
  }

  async function openLibrary(id?: string) {
    if (id) selectedId = id;
    showView('library');
  }

  async function refreshList() {
    [recordings, minutes] = await Promise.all([deps.api.list(), deps.api.minutes()]);
    renderList();
  }

  function renderList() {
    const q = ($('#search') as HTMLInputElement).value.trim().toLowerCase();
    const ul = $('#list');
    const jobs = deps.getJobs();
    ul.replaceChildren();
    shown = [];
    for (const r of recordings) {
      const body = r.segments.map((s) => s.text).join(' ');
      const onScreen = () => (r.slides ?? []).flatMap((s) => s.blocks.flatMap((b) => [...b.cells, ...(b.tr ?? [])].flat())).join(' ');
      const notes = minutes[r.id] ?? '';
      if (q && !`${r.title} ${r.meeting ?? ''} ${body} ${notes} ${onScreen()}`.toLowerCase().includes(q)) continue;
      let preview = body.slice(0, 80);
      if (q) {
        const i = body.toLowerCase().indexOf(q);
        const n = notes.toLowerCase().indexOf(q);
        if (i > 20) preview = '…' + body.slice(i - 20, i + 60);
        else if (i < 0 && n >= 0) preview = `議事録：${n > 20 ? '…' : ''}${notes.slice(Math.max(0, n - 20), n + 60)}`;
      }
      shown.push(r.id);
      const st = jobs.get(r.id);
      const label = st ? st.label + (st.total ? ` ${Math.round((st.done / st.total) * 100)}%` : '') : STATUS_LABEL[r.status];
      const sel = r.id === selectedId || picked.has(r.id);
      ul.append(h('li', {
        class: sel ? 'sel' : '', onclick: (e: MouseEvent) => pick(r.id, e),
        oncontextmenu: (e: MouseEvent) => { e.preventDefault(); void listMenu(r.id, e.clientX, e.clientY); },
      },
        h('div', { class: 't' }, r.title),
        h('div', { class: 'm' }, h('span', {}, fmtDate(r.heldAt)), h('span', {}, fmtTime(r.durationSec)),
          r.meeting ? h('span', { class: 'cut', title: r.meeting }, r.meeting) : null,
          label && !st ? h('span', { class: `badge ${r.status}` }, r.unreadable ? '開けません' : label) : null),
        // On a line of its own: next to the date it is wider than the list.
        st ? h('div', { class: 'p' }, h('span', { class: 'badge transcribing' }, label)) : preview ? h('div', { class: 'p' }, preview) : null));
    }
    if (!ul.children.length) ul.append(h('li', { class: 'muted' }, recordings.length ? '該当なし' : 'まだ録音がありません'));
  }

  /** The recordings picked together, in the order of the list; none while only one is open. */
  function several(): RecordingMeta[] {
    const ids = shown.filter((id) => picked.has(id));
    return ids.length > 1 ? ids.map((id) => recordings.find((r) => r.id === id)!) : [];
  }

  function pickAll(ids: string[]) {
    if (ids.length === 1) { void select(ids[0]); return; }
    picked = new Set(ids);
    selectedId = null;
    current = null;
    renderList();
    renderDetail();
  }

  /** A click on the list: ⌘ (Ctrl on Windows) adds or takes away one, Shift takes all up to it. */
  function pick(id: string, e: MouseEvent) {
    if (deps.api.platform === 'darwin' && e.ctrlKey) { e.stopPropagation(); return; } // the click that has just opened the menu
    const from = anchor === null ? -1 : shown.indexOf(anchor), to = shown.indexOf(id);
    if (e.shiftKey && from >= 0) {
      pickAll(shown.slice(Math.min(from, to), Math.max(from, to) + 1));
    } else if (deps.api.platform === 'darwin' ? e.metaKey : e.ctrlKey) {
      const ids = new Set(shown.filter((x) => picked.has(x)));
      if (!ids.delete(id)) ids.add(id);
      anchor = id;
      if (ids.size) pickAll([...ids]);
    } else {
      void select(id);
    }
  }

  async function listMenu(id: string, x: number, y: number) {
    if (!picked.has(id)) await select(id);
    const many = several();
    const all = many.length ? many : recordings.filter((r) => r.id === id);
    if (deps.getActiveRecordingId() === id && !many.length) return;
    const count = many.length ? `${many.length}件を` : '';
    contextMenu(x, y, [
      [`${count}再文字起こし`, () => void redo(all), { disabled: !deps.asrReady() || !all.some(canRedo) }],
      ...(many.length ? [] : [['フォルダを開く', () => void deps.api.reveal(id)] as MenuItem]),
      [`${count}削除…`, () => void remove(all), { cls: 'danger', disabled: all.every(isBusy) }],
    ]);
  }

  async function select(id: string) {
    selectedId = id;
    picked = new Set([id]);
    anchor = id;
    renderList();
    if (deps.getActiveRecordingId() === id) {
      showView('live');
      return;
    }
    [current, minutes] = await Promise.all([deps.api.get(id), deps.api.minutes()]);
    if (audioUrl) URL.revokeObjectURL(audioUrl);
    audioUrl = null;
    try {
      const bytes = await deps.api.readAudio(id);
      audioUrl = URL.createObjectURL(new Blob([bytes as BlobPart], { type: mimeFor(current.audioFile) }));
    } catch { /* missing audio */ }
    renderDetail();
  }

  /** Text read from the screen, between the lines of the transcript: one line until it is opened. */
  function slideBox(m: RecordingMeta, s: Slide, i: number, play: () => void) {
    const show = (cells: string[][], cls: string) => (cells.length > 1
      ? h('table', { class: cls }, ...cells.map((r) => h('tr', {}, ...r.map((c) => h('td', {}, c)))))
      : h('p', { class: cls }, cells[0]?.[0] ?? ''));
    const del = iconBtn(ICON.trash, 'この資料を削除', async () => {
      if (!await ask('この資料の文字を削除しますか？', '録音と文字起こしは残ります。元に戻せません。', '削除')) return;
      current = await deps.api.deleteSlide(m.id, i);
      void refreshList();
      renderDetail();
    });
    const key = `${m.id} ${s.at}`, first = s.blocks[0];
    const title = (first?.tr ?? first?.cells)?.[0]?.join(' | ') ?? '';
    const box = h('details', { class: 'slide-text', open: openSlides.has(key) },
      h('summary', {}, `画面の資料：${title}`), ...s.blocks.flatMap((b) => [show(b.cells, 'src'), b.tr ? show(b.tr, 'trl') : null])) as HTMLDetailsElement;
    box.addEventListener('toggle', () => { if (box.open) openSlides.add(key); else openSlides.delete(key); });
    return h('div', { class: `slide${m.omitSlides ? ' off' : ''}` },
      h('span', { class: 'ts', title: 'ここから再生', onclick: play }, fmtTime(s.at)),
      box,
      del);
  }

  /** From an ISO time to what a datetime-local input takes, in the time of this place. */
  const localInput = (iso: string) => {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? '' : new Date(d.getTime() - d.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
  };

  /** What the user can say about a recording. */
  function editDetails(m: RecordingMeta) {
    const when = localInput(m.heldAt);
    const held = h('input', { type: 'datetime-local', value: when }) as HTMLInputElement;
    const meeting = h('input', { type: 'text', value: m.meeting ?? '', maxLength: 100, placeholder: 'なし' }) as HTMLInputElement;
    meeting.setAttribute('list', 'meetings');
    meeting.setAttribute('autocomplete', 'off');
    const used = [...new Set(recordings.flatMap((r) => (r.meeting ? [r.meeting] : [])))];
    const known = h('datalist', { id: 'meetings' }, ...used.map((n) => h('option', { value: n })));
    const err = h('p', { class: 'small err', hidden: true });
    const store = async () => {
      const d: Details = {};
      if (held.value && held.value !== when) d.heldAt = new Date(held.value).toISOString();
      if (meeting.value.trim() !== (m.meeting ?? '')) d.meeting = meeting.value;
      try {
        if (Object.keys(d).length) {
          const now = await deps.api.setDetails(m.id, d);
          if (current?.id === m.id) current = now;
        }
      } catch (e) {
        err.textContent = (e as Error)?.message ?? String(e);
        err.hidden = false;
        return;
      }
      box.close();
      await refreshList();
      if (current?.id === m.id) renderDetail();
    };
    const box = h('dialog', { class: 'details' },
      h('form', { class: 'dlg', onsubmit: (e: Event) => { e.preventDefault(); void store(); } }, h('h2', {}, '録音の情報'),
        h('label', { class: 'field' }, '会議の日時', held),
        h('label', { class: 'field' }, '会議名', meeting), known, err,
        h('div', { class: 'row end' }, h('button', { type: 'button', onclick: () => box.close() }, 'キャンセル'), h('button', { type: 'submit', class: 'primary' }, '保存'))));
    box.addEventListener('close', () => box.remove());
    document.body.append(box);
    box.showModal();
    meeting.focus();
  }

  function minutesBox(m: RecordingMeta, text: string) {
    const box = h('details', { class: 'minutes-text', open: !foldedMinutes.has(m.id) },
      h('summary', {}, '議事録'), h('div', { class: 'md' }, ...markdown(text))) as HTMLDetailsElement;
    box.addEventListener('toggle', () => { if (box.open) foldedMinutes.delete(m.id); else foldedMinutes.add(m.id); });
    return h('div', { class: 'minutes' }, box, iconBtn(ICON.edit, '議事録を編集', () => editMinutes(m)));
  }

  /** In a dialog, as the page behind it is drawn anew now and then. */
  function editMinutes(m: RecordingMeta) {
    const base = minutes[m.id] ?? null;
    const input = h('textarea', { value: base ?? '', spellcheck: false, placeholder: 'AI が作った議事録をここに貼り付け' }) as HTMLTextAreaElement;
    input.setAttribute('aria-label', '議事録');
    const err = h('p', { class: 'small err', hidden: true });
    const show = () => {
      renderList();
      if (current?.id === m.id) renderDetail();
    };
    const attempt = async (what: () => Promise<void>) => {
      err.hidden = true;
      save.disabled = true;
      try {
        await what();
        box.close();
        show();
      } catch (e) {
        err.textContent = (e as Error)?.message ?? String(e);
        err.hidden = false;
      }
      save.disabled = false;
    };
    const leave = async () => {
      if (input.value === (base ?? '') || await ask('変更を捨てますか？', '書いた内容は保存されません。', '捨てる')) box.close();
    };
    const save = h('button', { type: 'button', class: 'primary', onclick: () => attempt(async () => {
      minutes[m.id] = await deps.api.saveMinutes(m.id, input.value, base);
    }) }, '保存');
    const del = base === null ? null : h('button', { type: 'button', class: 'quiet', onclick: async () => {
      if (!await ask('議事録を削除しますか？', '前の版の控えと一緒に、ごみ箱に移動します。録音と文字起こしは残ります。', '削除')) return;
      await attempt(async () => {
        await deps.api.deleteMinutes(m.id);
        delete minutes[m.id];
      });
    } }, '削除…');
    const box = h('dialog', { class: 'minutes-edit' },
      h('div', { class: 'dlg' }, h('h2', {}, '議事録'), input, err,
        h('div', { class: 'row end' }, del, h('span', { class: 'flex' }), h('button', { type: 'button', onclick: leave }, 'キャンセル'), save)));
    box.addEventListener('cancel', (e) => { e.preventDefault(); void leave(); });
    box.addEventListener('close', () => box.remove());
    document.body.append(box);
    box.showModal();
    input.focus();
  }

  async function translateRecording(id: string) {
    const jobs = deps.getJobs();
    jobs.set(id, { done: 0, total: current?.segments.length ?? 0, label: '翻訳中' });
    deps.renderStatus();
    renderDetail();
    try {
      await deps.api.translateRecording(id);
    } catch (e) {
      toast('翻訳に失敗しました: ' + (e as Error).message, 6000);
    }
    jobs.delete(id);
    await refreshDetail(id);
    deps.renderStatus();
  }

  async function copyForAi(m: RecordingMeta, task: AiTask) {
    const text = aiPrompt(task, m);
    try {
      await navigator.clipboard.writeText(text);
    } catch (e) {
      toast(`コピーできませんでした: ${(e as Error)?.message ?? e}`, 6000);
      return;
    }
    const then = task === 'minutes' ? '。返ってきた議事録は、同じメニューから録音に残せます' : '';
    toast(`コピーしました（${text.length.toLocaleString()}文字）。ChatGPT などに貼り付けてください${then}`, 5000);
  }

  async function doExport(fmt: 'txt' | 'txt-ts' | 'md' | 'srt') {
    if (await deps.api.exportText(current!.id, fmt)) toast('保存しました');
  }

  const isBusy = (m: RecordingMeta) => m.status === 'transcribing' || deps.getJobs().has(m.id) || deps.getActiveRecordingId() === m.id;
  const canRedo = (m: RecordingMeta) => !m.unreadable && !isBusy(m);

  async function redo(all: RecordingMeta[]) {
    const ready = all.filter(canRedo);
    const edited = ready.filter((m) => m.edited);
    if (edited.length) {
      const which = ready.length > 1 ? `${ready.length}件のうち${edited.length}件は、` : '';
      if (!await ask('手で直した文字を置き換えますか？', `${which}文字起こしが手で直してあります。やり直すと、直した所は残りません。`, 'やり直す')) return;
    }
    for (const m of ready) void deps.transcribeRecording(m.id);
    renderList();
    renderDetail();
  }

  /** Delete on the keyboard (the key macOS calls delete is Backspace) asks to remove what is chosen; ⌘A or Ctrl+A
   *  chooses the whole list. */
  function onKey(e: KeyboardEvent) {
    const wantsAll = e.key.toLowerCase() === 'a' && (deps.api.platform === 'darwin' ? e.metaKey : e.ctrlKey);
    if ((!wantsAll && e.key !== 'Delete' && e.key !== 'Backspace') || e.repeat || e.isComposing || view !== 'library') return;
    const at = document.activeElement as HTMLElement | null;
    if (at?.isContentEditable || at?.closest('input, textarea, select') || document.querySelector('dialog[open]')) return;
    if (wantsAll) {
      e.preventDefault();
      if (shown.length) pickAll(shown);
      return;
    }
    const many = several();
    if (!many.length && (!current || current.id !== selectedId)) return; // still loading the one just chosen
    e.preventDefault();
    void remove(many.length ? many : [current!], true);
  }

  async function remove(all: RecordingMeta[], byKey = false) {
    const free = all.filter((m) => !isBusy(m)), left = all.length - free.length;
    if (!free.length) { toast('処理が終わるまで削除できません'); return; }
    const what = `音声と文字起こし${free.some((m) => minutes[m.id]) ? '、議事録' : ''}をごみ箱に移動します。`;
    if (!await ask(
      free.length > 1 ? `${free.length}件の録音を削除しますか？` : `「${free[0].title}」を削除しますか？`,
      what + (left ? `処理中の${left}件は残ります。` : ''), '削除', byKey,
    )) return;
    // The one to open afterwards: the next in the list that stays, or else the one before.
    const gone = new Set(free.map((m) => m.id));
    const last = Math.max(...free.map((m) => shown.indexOf(m.id)));
    const next = shown.slice(last + 1).find((id) => !gone.has(id)) ?? shown.slice(0, last).reverse().find((id) => !gone.has(id));
    for (const m of free) {
      try {
        await deps.api.remove(m.id);
      } catch (e) {
        toast(`「${m.title}」を削除できませんでした: ${(e as Error)?.message ?? e}`, 6000);
        await refreshList();
        return;
      }
    }
    picked.clear();
    selectedId = null;
    current = null;
    await refreshList();
    if (next) await select(next);
    else renderDetail();
  }

  /** An edit is saved when its field is left, often by opening another recording: that one stays open. */
  function keep(saved: RecordingMeta) {
    if (selectedId === saved.id) current = saved;
  }

  function renderDetail() {
    const d = $('#detail');
    const many = several();
    if (many.length) {
      d.replaceChildren(h('div', { class: 'lib-many' }, h('div', {}, `${many.length}件を選択中`),
        h('div', { class: 'row' },
          h('button', { class: 'btn', disabled: !deps.asrReady() || !many.some(canRedo), onclick: () => void redo(many) }, '再文字起こし'),
          h('button', { class: 'btn danger', disabled: many.every(isBusy), onclick: () => void remove(many) }, '削除…'))));
      return;
    }
    if (!current) {
      d.replaceChildren(h('div', { class: 'lib-empty' }, '録音を選んでください'));
      return;
    }
    const m = current;
    if (m.unreadable) {
      d.replaceChildren(
        h('div', { class: 'dhead' }, h('div', { class: 'dtitle' }, m.title),
          h('div', { class: 'row wrap' }, menu(ICON.more, 'その他', [
            ['フォルダを開く', () => void deps.api.reveal(m.id)],
            ['削除…', () => void remove([m]), { cls: 'danger' }],
          ]))),
        h('div', { class: 'banner err' }, m.error ?? ''));
      return;
    }
    const settings = deps.getSettings();
    const mt = deps.getMt();
    const jobs = deps.getJobs();
    const title = h('input', { class: 'dtitle', value: m.title }) as HTMLInputElement;
    title.addEventListener('change', async () => { keep(await deps.api.rename(m.id, title.value)); void refreshList(); });
    title.addEventListener('keydown', (e) => { if (e.key === 'Enter') title.blur(); });

    const busy = isBusy(m);
    const slides = m.slides ?? [], empty = !m.segments.length && !slides.length;
    const noAsk = { disabled: busy || empty };
    const canTr = settings.translateTo !== 'off' && mt.state !== 'no-model';
    const actions = h('div', { class: 'row wrap' },
      m.segments.length ? null : iconBtn(ICON.text, '文字起こし', () => deps.transcribeRecording(m.id), { cls: 'primary', disabled: busy || !deps.asrReady() }),
      iconBtn(ICON.copy, 'コピー', async () => { await navigator.clipboard.writeText(await deps.api.text(m.id, 'txt')); toast('コピーしました'); }, { disabled: empty }),
      menu(ICON.ai, 'AI に頼む', [
        ['議事録を作ってもらう', () => void copyForAi(m, 'minutes'), noAsk],
        ['要約してもらう', () => void copyForAi(m, 'summary'), noAsk],
        ['文字起こしを直してもらう', () => void copyForAi(m, 'fix'), noAsk],
        ...(minutes[m.id] ? [] : [['返ってきた議事録を貼り付け…', () => editMinutes(m)] as MenuItem]),
      ], { note: '上の3つは、ChatGPT などに貼り付ける文をコピーします。貼り付けた内容は、そのサービスに送られます。' }),
      menu(ICON.share, '書き出し', [
        ['テキスト (.txt)', () => void doExport('txt')],
        ['テキスト・時刻/翻訳付き (.txt)', () => void doExport('txt-ts')],
        ['Markdown (.md)', () => void doExport('md')],
        ['字幕 (.srt)', () => void doExport('srt')],
        ['音声ファイル', async () => { if (await deps.api.exportAudio(m.id)) toast('保存しました'); }],
      ]),
      menu(ICON.more, 'その他', [
        ...(m.segments.length ? [['再文字起こし', () => void redo([m]), { disabled: busy || !deps.asrReady() }] as MenuItem] : []),
        ...(canTr ? [['翻訳', () => void translateRecording(m.id), { disabled: busy || !m.segments.length }] as MenuItem] : []),
        ['フォルダを開く', () => void deps.api.reveal(m.id)],
        ['削除…', () => void remove([m]), { cls: 'danger', disabled: busy }],
      ]),
    );
    const audio = audioUrl ? h('audio', { controls: true, src: audioUrl, preload: 'metadata' }) as HTMLAudioElement : null;

    const banners: HTMLElement[] = [];
    const job = jobs.get(m.id);
    if (job) banners.push(h('div', { class: 'banner' }, `${job.label}…${job.total ? ` ${job.done}/${job.total}` : ''}`, h('div', { class: 'bar2' }, h('i', { style: `width:${Math.round((job.done / Math.max(1, job.total)) * 100)}%` }))));
    else if (m.status === 'error') banners.push(h('div', { class: 'banner err' }, `エラー: ${m.error || '不明'}`));
    else if (m.status === 'done' && m.error) banners.push(h('div', { class: 'banner err' }, `文字起こしのやり直しに失敗したため、前の文字を残しています: ${m.error}`));
    else if (m.status === 'pending' && !deps.asrReady()) banners.push(h('div', { class: 'banner' }, 'モデルの準備ができたら自動で文字起こしします。'));
    else if (m.status === 'done' && !m.segments.length) banners.push(h('div', { class: 'banner' }, '音声が検出されませんでした。'));

    const tr = h('div', { class: 'transcript' });
    if (minutes[m.id]) tr.append(minutesBox(m, minutes[m.id]));
    if (slides.length) {
      const box = h('input', { type: 'checkbox', checked: !m.omitSlides }) as HTMLInputElement;
      box.addEventListener('change', async () => { m.omitSlides = !box.checked; current = await deps.api.omitSlides(m.id, !box.checked); renderDetail(); });
      tr.append(h('label', { class: 'slides-in small' }, box, `画面の資料（${slides.length}件）をコピーと書き出しに含める`));
    }
    for (const x of inOrder(m.segments, slides)) {
      if ('slide' in x) {
        tr.append(slideBox(m, x.slide, x.i, () => { if (audio) { audio.currentTime = x.slide.at; void audio.play(); } }));
        continue;
      }
      const { segment: s, i } = x;
      const tx = h('div', { class: 'tx', contentEditable: 'true', spellcheck: false }, s.text);
      tx.addEventListener('blur', async () => {
        const v = tx.textContent ?? '';
        if (v !== s.text) { s.text = v; keep(await deps.api.updateSegment(m.id, i, v)); void refreshList(); }
      });
      tr.append(h('div', { class: 'line' },
        h('span', { class: 'ts', title: 'ここから再生', onclick: () => { if (audio) { audio.currentTime = s.start; void audio.play(); } } }, fmtTime(s.start)),
        h('div', {}, tx, s.tr ? h('div', { class: 'trl' }, s.tr) : null)));
    }

    d.replaceChildren(
      h('div', { class: 'dhead' }, title,
        h('div', { class: 'dmeta' }, h('span', {}, new Date(m.heldAt).toLocaleString('ja-JP')), m.meeting ? h('span', {}, m.meeting) : null, h('span', {}, fmtTime(m.durationSec)),
          h('span', {}, SOURCE_LABEL[m.source]), h('span', {}, `言語: ${m.language === 'auto' ? '自動' : m.language}`),
          iconBtn(ICON.edit, '録音の情報を編集', () => editDetails(m))),
        actions, audio),
      ...banners, tr);

    if (audio) {
      const lines = [...tr.querySelectorAll<HTMLElement>('.line')];
      audio.addEventListener('timeupdate', () => {
        const t = audio.currentTime;
        let active: HTMLElement | null = null;
        for (let i = 0; i < m.segments.length; i++) {
          if (m.segments[i].start <= t + 0.05 && t < (m.segments[i + 1]?.start ?? Infinity)) active = lines[i];
        }
        for (const l of lines) l.classList.toggle('now', l === active);
        if (active && !audio.paused && document.activeElement?.closest('.line') !== active) {
          active.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
        }
      });
    }
  }

  async function refreshDetail(id: string) {
    if (view === 'library' && selectedId === id) {
      current = await deps.api.get(id);
      renderDetail();
    }
    renderList();
  }

  async function afterImport(metas: RecordingMeta[]) {
    if (!metas.length) return;
    await refreshList();
    await openLibrary(metas[0].id);
    if (deps.asrReady()) {
      for (const m of metas) void deps.transcribeRecording(m.id);
    }
  }

  /** An AI app may have changed names or saved minutes via MCP/CLI meanwhile. */
  async function syncTitleOnFocus() {
    if (view !== 'library') return;
    // Drawing the list again under the pointer would lose the click that brought the focus.
    const drawn = JSON.stringify([recordings, minutes]);
    const about = (m?: RecordingMeta | null) => m && JSON.stringify([m.title, m.meeting, minutes[m.id]]);
    const before = about(current);
    [recordings, minutes] = await Promise.all([deps.api.list(), deps.api.minutes()]);
    if (JSON.stringify([recordings, minutes]) !== drawn) renderList();
    const now = recordings.find((r) => r.id === current?.id);
    if (now && about(now) !== before && !document.activeElement?.closest('#detail')) {
      current = now;
      renderDetail();
    }
  }

  return {
    getView: () => view,
    getRecordings: () => recordings,
    hasCurrent: () => current !== null,
    showView,
    openLibrary,
    refreshList,
    renderList,
    renderDetail,
    refreshDetail,
    afterImport,
    syncTitleOnFocus,
    onKey,
  };
}
