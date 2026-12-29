import test from 'node:test';
import assert from 'node:assert/strict';

// Minimal deterministic DOM & Api harness exercising the real compiled `dist/renderer/app.js`
// end-to-end without modifying application behavior.

class ClassList {
  constructor(el) {
    this._el = el;
  }
  _set() {
    return new Set((this._el.className || '').split(/\s+/).filter(Boolean));
  }
  _write(s) {
    this._el.className = [...s].join(' ');
  }
  add(...names) {
    const s = this._set();
    for (const n of names) if (n) s.add(n);
    this._write(s);
  }
  remove(...names) {
    const s = this._set();
    for (const n of names) s.delete(n);
    this._write(s);
  }
  contains(name) {
    return this._set().has(name);
  }
  toggle(name, force) {
    const s = this._set();
    const on = force !== undefined ? !!force : !s.has(name);
    if (on) s.add(name);
    else s.delete(name);
    this._write(s);
    return on;
  }
}

class FakeElement {
  constructor(tag, doc) {
    this.tagName = tag.toUpperCase();
    this.ownerDocument = doc;
    this.children = [];
    this.parentElement = null;
    this.attributes = new Map();
    this.dataset = {};
    this.className = '';
    this.classList = new ClassList(this);
    this.style = {
      width: '',
      height: '',
      paddingBottom: '0px',
      setProperty(k, v) {
        this[k] = v;
      },
    };
    this.hidden = false;
    this.disabled = false;
    this.checked = false;
    this.open = false;
    this.value = '';
    this.title = '';
    this.src = '';
    this.returnValue = '';
    this.clientHeight = 0;
    this.offsetHeight = 20;
    this.offsetTop = 0;
    this.scrollTop = 0;
    this._text = '';
    this._listeners = new Map();
  }

  get id() {
    return this.attributes.get('id') ?? '';
  }
  set id(v) {
    this.setAttribute('id', v);
  }

  get isConnected() {
    let cur = this;
    while (cur) {
      if (cur === this.ownerDocument.body) return true;
      cur = cur.parentElement;
    }
    return false;
  }

  get firstChild() {
    return this.children[0] ?? null;
  }
  get firstElementChild() {
    return this.children.find((c) => c instanceof FakeElement) ?? null;
  }
  get nextSibling() {
    if (!this.parentElement) return null;
    const idx = this.parentElement.children.indexOf(this);
    return idx >= 0 ? (this.parentElement.children[idx + 1] ?? null) : null;
  }

  get textContent() {
    if (this.children.length === 0) return this._text;
    return this.children
      .map((c) => (typeof c === 'string' ? c : c.textContent))
      .join('');
  }
  set textContent(v) {
    this.children = [];
    this._text = String(v ?? '');
  }

  setAttribute(k, v) {
    const str = String(v);
    this.attributes.set(k, str);
    if (k === 'class') this.className = str;
    if (k === 'disabled') this.disabled = true;
    if (k === 'hidden') this.hidden = true;
    if (k.startsWith('data-')) {
      const camel = k.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
      this.dataset[camel] = str;
    }
  }
  getAttribute(k) {
    return this.attributes.get(k) ?? null;
  }
  removeAttribute(k) {
    this.attributes.delete(k);
    if (k === 'disabled') this.disabled = false;
    if (k === 'hidden') this.hidden = false;
    if (k === 'src') this.src = '';
  }

  append(...nodes) {
    for (const n of nodes) {
      if (n === null || n === undefined) continue;
      if (typeof n === 'string') {
        const span = new FakeElement('#text', this.ownerDocument);
        span._text = n;
        span.parentElement = this;
        this.children.push(span);
      } else {
        n.remove?.();
        n.parentElement = this;
        this.children.push(n);
      }
    }
  }

  insertBefore(node, before) {
    node.remove?.();
    node.parentElement = this;
    if (!before) {
      this.children.push(node);
      return node;
    }
    const idx = this.children.indexOf(before);
    if (idx >= 0) this.children.splice(idx, 0, node);
    else this.children.push(node);
    return node;
  }

  replaceChildren(...nodes) {
    for (const c of this.children) if (c instanceof FakeElement) c.parentElement = null;
    this.children = [];
    this._text = '';
    this.append(...nodes);
  }

  remove() {
    if (!this.parentElement) return;
    const idx = this.parentElement.children.indexOf(this);
    if (idx >= 0) this.parentElement.children.splice(idx, 1);
    this.parentElement = null;
  }

  addEventListener(type, fn) {
    if (!this._listeners.has(type)) this._listeners.set(type, []);
    this._listeners.get(type).push(fn);
  }
  dispatchEvent(ev) {
    let stopped = false;
    const e = {
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {
        stopped = true;
      },
      ...ev,
    };
    const bubble = e.type === 'click';
    let cur = this;
    while (cur && !stopped) {
      e.currentTarget = cur;
      for (const fn of [...(cur._listeners.get(e.type) ?? [])]) fn(e);
      cur = bubble ? cur.parentElement : null;
    }
    return !e.defaultPrevented;
  }
  click() {
    this.dispatchEvent({ type: 'click' });
  }
  focus() {
    this.ownerDocument.activeElement = this;
  }
  blur() {
    this.dispatchEvent({ type: 'blur' });
  }
  pause() {
    this.paused = true;
  }
  play() {
    this.paused = false;
  }
  scrollTo() {}
  scrollIntoView() {}
  closest(sel) {
    let cur = this;
    while (cur) {
      if (matchesSelector(cur, sel)) return cur;
      cur = cur.parentElement;
    }
    return null;
  }

  showModal() {
    this.open = true;
  }
  close(ret = '') {
    this.open = false;
    this.returnValue = ret;
    this.dispatchEvent({ type: 'close' });
  }

  querySelector(sel) {
    return this.querySelectorAll(sel)[0] ?? null;
  }
  querySelectorAll(sel) {
    const parts = sel.trim().split(/\s+/);
    const walk = (root) => {
      const out = [];
      for (const ch of root.children) {
        if (!(ch instanceof FakeElement) || ch.tagName === '#TEXT') continue;
        out.push(ch, ...walk(ch));
      }
      return out;
    };
    let candidates = walk(this);
    for (let p = 0; p < parts.length; p++) {
      const part = parts[p];
      if (p === 0) {
        candidates = candidates.filter((el) => matchesSelector(el, part));
      } else {
        const next = [];
        for (const anc of candidates) {
          for (const d of walk(anc)) {
            if (matchesSelector(d, part) && !next.includes(d)) next.push(d);
          }
        }
        candidates = next;
      }
    }
    return candidates;
  }
}

function matchesSelector(el, sel) {
  if (sel.includes(',')) return sel.split(',').some((one) => matchesSelector(el, one.trim()));
  if (sel.endsWith('[open]')) return el.open && matchesSelector(el, sel.slice(0, -6));
  const attrMatch = /^([a-z0-9_-]+)?\[([a-z0-9_-]+)="([^"]*)"\]$/i.exec(sel);
  if (attrMatch) {
    const [, tag, attr, val] = attrMatch;
    if (tag && el.tagName !== tag.toUpperCase()) return false;
    const actual = attr === 'value' ? el.value : el.getAttribute(attr);
    return actual === val;
  }
  if (sel.startsWith('#')) return el.id === sel.slice(1);
  if (sel.startsWith('.')) return el.classList.contains(sel.slice(1));
  const tagCls = /^([a-z0-9_-]+)\.([a-z0-9_-]+)$/i.exec(sel);
  if (tagCls) {
    return el.tagName === tagCls[1].toUpperCase() && el.classList.contains(tagCls[2]);
  }
  return el.tagName === sel.toUpperCase();
}

function makeSpeechClip(sec = 1.6) {
  // Leading & trailing silence establishes a realistic low noise floor for Segmenter's 10th-percentile VAD
  const pcm = new Float32Array(Math.round(16000 * sec));
  const from = Math.round(16000 * 0.35);
  const to = Math.round(16000 * (sec - 0.35));
  for (let i = from; i < to; i++) pcm[i] = Math.sin(i * 0.2) * 0.25;
  return pcm;
}

function buildIndexDom() {
  const doc = {
    hidden: false,
    activeElement: null,
    _listeners: new Map(),
    createElement(tag) {
      if (tag === 'template') {
        const tpl = new FakeElement('template', doc);
        let html = '';
        Object.defineProperty(tpl, 'innerHTML', {
          get: () => html,
          set(v) {
            html = v;
            const svg = new FakeElement('svg', doc);
            const cls = /class="([^"]*)"/.exec(v)?.[1] ?? '';
            svg.className = cls;
            tpl.content = { firstElementChild: svg };
          },
        });
        tpl.content = { firstElementChild: new FakeElement('svg', doc) };
        return tpl;
      }
      return new FakeElement(tag, doc);
    },
    getElementById(id) {
      return doc.body.querySelector(`#${id}`);
    },
    querySelector(sel) {
      return doc.body.querySelector(sel);
    },
    querySelectorAll(sel) {
      return doc.body.querySelectorAll(sel);
    },
    addEventListener(type, fn) {
      if (!doc._listeners.has(type)) doc._listeners.set(type, []);
      doc._listeners.get(type).push(fn);
    },
    dispatchEvent(ev) {
      for (const fn of doc._listeners.get(ev.type) ?? []) fn(ev);
    },
  };
  const body = new FakeElement('body', doc);
  doc.body = body;

  const el = (tag, id, props = {}, ...kids) => {
    const e = new FakeElement(tag, doc);
    if (id) e.id = id;
    for (const [k, v] of Object.entries(props)) {
      if (k === 'class') e.className = v;
      else if (k === 'text') e.textContent = v;
      else e[k] = v;
    }
    e.append(...kids);
    return e;
  };
  const opt = (val, label) => el('option', '', { value: val, text: label });

  const recBtn = el('button', 'rec', { class: 'pill rec' }, el('span', '', { class: 'lbl', text: '録音開始' }), el('span', 'rec-time', { hidden: true }));
  const langWrap = el('label', '', {}, el('select', 'lang', {}, opt('auto', '自動'), opt('ja', '日本語'), opt('en', 'English')));
  const trWrap = el('label', '', {}, el('select', 'tr', {}, opt('off', '翻訳'), opt('en', '→ English'), opt('ja', '→ 日本語')));
  const morePop = el(
    'div',
    'more-pop',
    { hidden: true },
    ...['import', 'clear', 'pin', 'settings', 'models'].map((a) => {
      const b = el('button', '');
      b.setAttribute('data-act', a);
      return b;
    }),
  );

  body.append(
    el('button', 'src-sys'),
    el('button', 'src-mic'),
    el('button', 'src-mix'),
    langWrap,
    trWrap,
    el('button', 'more'),
    morePop,
    el('button', 'snip'),
    ...['general', 'test', 'outside', 'more', 'models'].map(k => el('button', 'tab-' + k)),
    el('section', 's-general'),
    el('section', 's-models'),
    el('button', 'lib'),
    recBtn,
    el('div', 'ask', { hidden: true }),
    el(
      'section',
      'live',
      {},
      el('div', 'cap-err', { hidden: true }),
      el('div', 'cap-notice', { hidden: true }),
      el('div', 'captions'),
      el('div', 'empty', {}, el('div', 'empty-icon'), el('p', 'empty-text'), el('div', 'empty-extra')),
    ),
    el('section', 'library', { hidden: true }, el('input', 'search'), el('ul', 'list'), el('div', 'detail')),
    el('div', 'dlbar', { hidden: true }),
    el('span', 'sdot'),
    el('span', 'stext'),
    el('span', 'smeter', { hidden: true }, el('i', '')),
    el(
      'dialog',
      'settings',
      {},
      el('select', 's-asr-model', {}, opt('auto', '自動'), opt('standard', '標準'), opt('nano', 'nano')),
      el('select', 's-mic'),
      el('input', 's-speakers'),
      el(
        'details',
        's-test',
        {},
        el('select', 't-source', {}, opt('system', 'PC'), opt('mic', 'マイク'), opt('mix', '両方')),
        el('button', 't-toggle'),
        el('button', 't-apply', { hidden: true }),
        el('span', 't-dot'),
        el('div', 't-meter', {}, el('i', '')),
        el('span', 't-peak'),
        el('div', 't-msg'),
        el('audio', 't-audio', { hidden: true }),
        el('p', 's-audio-note'),
      ),
      el(
        'details',
        's-outside',
        {},
        el('input', 's-outside-on'),
        el('div', 's-outside-how', {}, el('button', 's-outside-ask'), el('button', 's-outside-copy')),
        el('p', 's-outside-no', { hidden: true }),
      ),
      el(
        'details',
        's-more',
        {},
        el('input', 's-mic-ns'),
        el('input', 's-mic-agc'),
        el('select', 's-backend', {}, opt('auto', 'auto'), opt('cpu', 'cpu'), opt('vulkan', 'vulkan'), opt('metal', 'metal')),
        el('input', 's-threads'),
        el('input', 's-proxy'),
        el('p', 's-proxy-err', { hidden: true }),
        el('div', 'm-status'),
        el('button', 'm-pick'),
        el('button', 'm-dir'),
        el('button', 'm-dl'),
        el('div', 't-status'),
        el('pre', 'devices'),
      ),
    ),
    el('div', 'toast', { hidden: true }),
    el('div', 'drop', { hidden: true }),
  );
  return doc;
}

let bootSeq = 0;

async function bootTestApp(overrides = {}) {
  const doc = buildIndexDom();
  const timers = new Set();
  const intervals = new Set();
  const events = new Map();
  const logs = [];
  const calls = [];
  let clipboardText = '';

  const settings = {
    modelPath: '',
    asrModel: 'standard',
    asrAuto: false,
    language: 'ja',
    backend: 'auto',
    threads: 0,
    source: 'system',
    micDeviceId: '',
    micNoiseSuppression: true,
    micAutoGain: true,
    liveTranscribe: true,
    splitSpeakers: false,
    translateTo: 'off',
    translateAccepted: false,
    proxy: '',
    outsideAccess: false,
    ...(overrides.settings ?? {}),
  };

  let asr = {
    state: 'ready',
    modelPath: '/models/cohere-transcribe-2.0-Q5_K_M.gguf',
    backend: 'Metal',
    device: 'Apple GPU',
    ...(overrides.asr ?? {}),
  };
  let mt = {
    state: 'off',
    modelPath: null,
    ...(overrides.mt ?? {}),
  };
  const recordings = new Map();
  const minutes = structuredClone(overrides.minutes ?? {});
  for (const r of overrides.recordings ?? []) recordings.set(r.id, structuredClone(r));

  const on = (name) => (fn) => {
    if (!events.has(name)) events.set(name, new Set());
    events.get(name).add(fn);
    return () => events.get(name)?.delete(fn);
  };
  const emit = (name, payload) => {
    for (const fn of [...(events.get(name) ?? [])]) fn(payload);
  };
  const listenerCount = (name) => events.get(name)?.size ?? 0;

  let nextId = 1;
  const api = {
    platform: overrides.platform ?? 'darwin',
    isNativeAudio: true,
    async getSettings() {
      return structuredClone(settings);
    },
    async setSettings(patch) {
      calls.push(['setSettings', patch]);
      if (patch.proxy === 'bad://proxy') throw new Error('プロキシの形式が正しくありません');
      if (patch.asrAuto) settings.asrAuto = true;
      if (patch.asrModel) {
        settings.asrModel = patch.asrModel;
        settings.asrAuto = false;
      }
      Object.assign(settings, patch);
      return structuredClone(settings);
    },
    async asrStatus() {
      return structuredClone(asr);
    },
    async asrLoad() {
      calls.push(['asrLoad']);
      return structuredClone(asr);
    },
    async asrDevices() {
      return ['Metal: Apple GPU'];
    },
    async pickModel() {
      return null;
    },
    async openModelsDir() {
      calls.push(['openModelsDir']);
    },
    async dlState(kind) {
      return { kind, state: 'idle', got: 0, total: 0, bytesPerSec: 0 };
    },
    async dlStart(kind, again) {
      calls.push(['dlStart', kind, again]);
    },
    async dlOpenInBrowser(kind) {
      calls.push(['dlOpenInBrowser', kind]);
    },
    async dlCancel(kind) {
      calls.push(['dlCancel', kind]);
    },
    async mtStatus() {
      return structuredClone(mt);
    },
    async mtSetTarget(to) {
      calls.push(['mtSetTarget', to]);
      settings.translateTo = to;
      mt = { state: to === 'off' ? 'off' : 'ready', modelPath: '/models/Hy-MT3.gguf', gpu: 'Metal' };
      return structuredClone(settings);
    },
    async clearLiveMt() {
      calls.push(['clearLiveMt']);
    },
    async pin() {
      return true;
    },
    async attention() {
      calls.push(['attention']);
    },
    async screenAccess() {
      return overrides.screenAccess ?? 'granted';
    },
    async openScreenSettings() {
      calls.push(['openScreenSettings']);
    },
    log(line) {
      logs.push(line);
    },
    async translateRecording(id) {
      calls.push(['translateRecording', id]);
      return structuredClone(recordings.get(id));
    },
    async translateLive(id, start, end, text, language, to) {
      calls.push(['translateLive', id, text, to]);
      return { status: 'ok', tr: `[${to}] ${text}`, trLang: to, waitMs: 1, runMs: 5 };
    },
    async transcribeLiveSegment(id, start, end, pcm, language, lead) {
      calls.push(['transcribeLiveSegment', id, start, end, language, lead]);
      if (overrides.transcribeLiveSegment) {
        return overrides.transcribeLiveSegment(id, start, end, pcm, language, lead, recordings);
      }
      const seg = { start, end, text: 'テスト発話です。' };
      if (id && recordings.has(id)) {
        recordings.get(id).segments.push(seg);
      }
      return { status: 'ok', segments: [seg], waitMs: 1, runMs: 10, audioSec: Math.max(0.5, end - start) };
    },
    async transcribeSegment(id, start, end, pcm, language) {
      calls.push(['transcribeSegment', id, start, end, language]);
      if (overrides.transcribeSegment) {
        return overrides.transcribeSegment(id, start, end, pcm, language, recordings);
      }
      const seg = { start, end, text: '再認識された全文です。' };
      if (id && recordings.has(id)) recordings.get(id).segments.push(seg);
      return [seg];
    },
    async transcribePartial() {
      return null;
    },
    async speakers() {
      return { turns: [] };
    },
    async list() {
      return [...recordings.values()].map((r) => structuredClone(r));
    },
    async get(id) {
      const r = recordings.get(id);
      if (!r) throw new Error(`missing recording ${id}`);
      return structuredClone(r);
    },
    async begin(source) {
      calls.push(['begin', source]);
      if (overrides.begin) return overrides.begin(source);
      const id = `rec-${nextId++}`;
      const meta = {
        id,
        title: `録音 ${id}`,
        createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-28T12:00:00Z',
        durationSec: 0,
        source,
        language: settings.language,
        status: 'recording',
        audioFile: 'audio.wav',
        segments: [],
        slides: [],
      };
      recordings.set(id, meta);
      return { meta: structuredClone(meta), clock: 0 };
    },
    async end(id) {
      calls.push(['end', id]);
      if (overrides.end) return overrides.end(id, recordings);
      const meta = recordings.get(id);
      meta.status = 'pending';
      meta.durationSec = 3;
      return { meta: structuredClone(meta), missingSec: overrides.missingSec ?? 0 };
    },
    async setStatus(id, status, error) {
      calls.push(['setStatus', id, status, error]);
      const meta = recordings.get(id);
      meta.status = status;
      meta.error = error;
      return structuredClone(meta);
    },
    async setDuration(id, sec) {
      const meta = recordings.get(id);
      meta.durationSec = sec;
      return structuredClone(meta);
    },
    async clearSegments(id, language) {
      const meta = recordings.get(id);
      meta.segments = [];
      meta.language = language;
      meta.status = 'transcribing';
      return structuredClone(meta);
    },
    async rename(id, title) {
      const meta = recordings.get(id);
      meta.title = title;
      return structuredClone(meta);
    },
    async updateSegment(id, index, text) {
      const meta = recordings.get(id);
      meta.edited ||= meta.segments[index].text !== text;
      meta.segments[index].text = text;
      return structuredClone(meta);
    },
    async setRedo(id, redo) {
      calls.push(['setRedo', id, redo]);
      const meta = recordings.get(id);
      meta.redo = redo ?? undefined;
      return structuredClone(meta);
    },
    async replaceSegments(id, expected, segments, language) {
      calls.push(['replaceSegments', id, expected, segments]);
      if (overrides.replaceSegments) return overrides.replaceSegments(id, expected, segments, recordings);
      const meta = recordings.get(id);
      const cur = meta.segments.map((s) => s.text);
      if (cur.length !== expected.length || cur.some((t, i) => t !== expected[i])) {
        return { replaced: false, meta: structuredClone(meta) };
      }
      Object.assign(meta, { segments: structuredClone(segments), language, edited: false });
      return { replaced: true, meta: structuredClone(meta) };
    },
    async remove(id) {
      calls.push(['remove', id]);
      recordings.delete(id);
    },
    async minutes() {
      return structuredClone(minutes);
    },
    async saveMinutes(id, text, base) {
      calls.push(['saveMinutes', id, text, base]);
      if ((minutes[id] ?? null) !== base) throw new Error('ほかのアプリが議事録を変えました');
      return (minutes[id] = text.trim());
    },
    async setDetails(id, d) {
      calls.push(['setDetails', id, d]);
      return structuredClone(Object.assign(recordings.get(id), d));
    },
    async deleteMinutes(id) {
      calls.push(['deleteMinutes', id]);
      delete minutes[id];
    },
    async deleteSlide(id) {
      return structuredClone(recordings.get(id));
    },
    async omitSlides(id, omit) {
      const meta = recordings.get(id);
      meta.omitSlides = omit;
      return structuredClone(meta);
    },
    async readAudio() {
      return new Uint8Array(44);
    },
    async decodeAudioMono16k(id) {
      if (overrides.decodeAudioMono16k) return overrides.decodeAudioMono16k(id);
      return makeSpeechClip(2.0);
    },
    async importDialog() {
      return overrides.importDialog ? overrides.importDialog(recordings) : [];
    },
    async importPaths(paths) {
      return paths.map((p, idx) => {
        const id = `imp-${idx + 1}`;
        const meta = {
          id,
          title: p,
          createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-28T12:00:00Z',
          durationSec: 2,
          source: 'import',
          language: settings.language,
          status: 'pending',
          audioFile: 'audio.wav',
          segments: [],
        };
        recordings.set(id, meta);
        return structuredClone(meta);
      });
    },
    async importFiles() {
      return [];
    },
    async exportText() {
      return '/tmp/out.txt';
    },
    async exportAudio() {
      return '/tmp/out.wav';
    },
    async text() {
      return 'transcript';
    },
    async outsideInfo() {
      return { forbidden: false, command: '/Applications/Enaga.app/Contents/MacOS/enaga' };
    },
    async reveal(id) {
      calls.push(['reveal', id]);
    },
    async audioListMics() {
      return [
        { deviceId: 'default', label: 'Default' },
        { deviceId: 'usb-mic', label: 'USB Condenser Mic' },
      ];
    },
    async audioStart(source, micDeviceId) {
      calls.push(['audioStart', source, micDeviceId]);
      if (overrides.audioStart) return overrides.audioStart(source, micDeviceId);
    },
    async audioStop() {
      calls.push(['audioStop']);
    },
    onAudioPcm: (fn) => on('audio:pcm')(({ pcm, raw, clock }) => fn(pcm, raw ?? pcm, clock)),
    onAudioEnded: (fn) => on('audio:ended')(() => fn()),
    onRecTrouble: on('rec:trouble'),
    onSpeakersHeard: (fn) => on('audio:speakers')(() => fn()),
    onFileDrop: (fn) => on('file:drop')(({ kind, paths }) => fn(kind, paths)),
    onAsrStatus: on('asr:status'),
    onSettingsChanged: on('settings:changed'),
    onAsrChosen: on('asr:chosen'),
    onDownloadProgress: on('dl:progress'),
    onMtStatus: on('mt:status'),
    onTranslateProgress: (fn) => on('rec:translateProgress')(({ id, done, total }) => fn(id, done, total)),
    onDownloadHelp: on('dl:help'),
    onHotkey: (fn) => on('hotkey:toggle')(() => fn()),
    translateScreen: async () => {
      calls.push(['translateScreen']);
    },
  };

  const win = {
    api,
    matchMedia: () => ({ matches: true, addEventListener() {}, removeEventListener() {} }),
    setTimeout(fn, ms) {
      const id = setTimeout(() => {
        timers.delete(id);
        fn();
      }, ms);
      timers.add(id);
      return id;
    },
    clearTimeout(id) {
      timers.delete(id);
      clearTimeout(id);
    },
    setInterval(fn, ms) {
      const id = setInterval(fn, ms);
      intervals.add(id);
      return id;
    },
    clearInterval(id) {
      intervals.delete(id);
      clearInterval(id);
    },
    addEventListener(type, fn) {
      doc.addEventListener(`win:${type}`, fn);
    },
    open() {},
  };

  globalThis.window = win;
  globalThis.document = doc;
  globalThis.HTMLElement = FakeElement;
  globalThis.HTMLInputElement = FakeElement;
  globalThis.HTMLSelectElement = FakeElement;
  globalThis.HTMLButtonElement = FakeElement;
  globalThis.HTMLDialogElement = FakeElement;
  globalThis.HTMLDetailsElement = FakeElement;
  globalThis.HTMLAudioElement = FakeElement;
  globalThis.SVGElement = FakeElement;
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  globalThis.getComputedStyle = (el) => el.style;
  globalThis.requestAnimationFrame = (fn) => win.setTimeout(() => fn(performance.now()), 0);
  globalThis.cancelAnimationFrame = (id) => win.clearTimeout(id);
  globalThis.URL.createObjectURL = () => 'blob:enaga-test';
  globalThis.URL.revokeObjectURL = () => {};
  Object.defineProperty(globalThis, 'navigator', {
    value: {
      userAgent: 'Mozilla/5.0 (Macintosh)',
      clipboard: {
        async writeText(t) {
          clipboardText = t;
        },
      },
    },
    configurable: true,
  });

  await import(`../dist/renderer/app.js?boot=${++bootSeq}`);
  await flushTasks();

  return {
    doc,
    api,
    calls,
    logs,
    recordings,
    minutes,
    settings,
    setAsr(next) {
      asr = { ...asr, ...next };
      emit('asr:status', structuredClone(asr));
    },
    emit,
    listenerCount,
    getClipboard: () => clipboardText,
    cleanup() {
      for (const id of intervals) clearInterval(id);
      for (const id of timers) clearTimeout(id);
      intervals.clear();
      timers.clear();
    },
  };
}

async function flushTasks(rounds = 6) {
  for (let i = 0; i < rounds; i++) {
    await new Promise((r) => setTimeout(r, 0));
  }
}

async function waitFor(pred, timeoutMs = 1000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    await flushTasks(2);
    if (pred()) return;
    await new Promise((r) => setTimeout(r, 15));
  }
  await flushTasks(2);
}

test('recording lifecycle: start, disk trouble alert, live segment, stop with missingSec warning, and refinement', async () => {
  const ctx = await bootTestApp({ missingSec: 2 });
  try {
    // Boot automatically starts native audio listening when ASR is ready
    assert.deepEqual(
      ctx.calls.filter(([c]) => c === 'audioStart'),
      [['audioStart', 'system', '']],
    );
    assert.equal(ctx.listenerCount('audio:pcm'), 1);

    // Start recording
    ctx.doc.querySelector('#rec').click();
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#rec .lbl').textContent, '録音停止');
    assert.ok(ctx.calls.some(([c, src]) => c === 'begin' && src === 'system'));
    assert.equal(ctx.doc.querySelector('#rec-time').hidden, false);
    assert.match(ctx.doc.querySelector('#empty-extra').textContent, /録音と一緒に保存されます/);

    // Disk write trouble appears in #ask banner and triggers window attention, then clears on recovery
    ctx.emit('rec:trouble', { id: 'rec-1', error: 'ディスクの空きがありません' });
    assert.equal(ctx.doc.querySelector('#ask').hidden, false);
    assert.match(ctx.doc.querySelector('#ask').textContent, /録音を保存できていません/);
    assert.ok(ctx.calls.some(([c]) => c === 'attention'));

    ctx.emit('rec:trouble', { id: 'rec-1', error: null });
    assert.equal(ctx.doc.querySelector('#ask').hidden, true);
    assert.match(ctx.doc.querySelector('#toast').textContent, /また保存できるようになりました/);

    // Push speech clip; stop recording flushes the utterance into rec-1
    const speech = makeSpeechClip(1.6);
    ctx.emit('audio:pcm', { pcm: speech, raw: speech, clock: speech.length });

    ctx.doc.querySelector('#rec').click();
    await waitFor(() => ctx.calls.some(([c, id]) => c === 'replaceSegments' && id === 'rec-1'));

    assert.equal(ctx.doc.querySelector('#rec .lbl').textContent, '録音開始');
    assert.equal(ctx.doc.querySelector('#rec-time').hidden, true);
    assert.ok(ctx.calls.some(([c, id]) => c === 'end' && id === 'rec-1'));
    assert.ok(ctx.calls.some(([c, id]) => c === 'transcribeLiveSegment' && id === 'rec-1'));
    assert.ok(ctx.calls.some(([c, id]) => c === 'replaceSegments' && id === 'rec-1'), 'runs post-recording refinement');
    assert.match(ctx.doc.querySelector('#toast').textContent, /最後の00:02は保存できませんでした/);
  } finally {
    ctx.cleanup();
  }
});

test('recording failure recovery: failed capture blocks start, and failed end() leaves button usable with recovery message', async () => {
  let failCapture = true;
  const ctx = await bootTestApp({
    audioStart() {
      if (failCapture) {
        throw JSON.stringify({ code: 'busy', source: 'system', message: 'device busy' });
      }
    },
    end() {
      throw new Error('I/O failure');
    },
  });
  try {
    // Boot capture failed -> clicking record attempts startListening(), fails cleanly, re-enables #rec
    ctx.doc.querySelector('#rec').click();
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#rec').disabled, false);
    assert.equal(ctx.doc.querySelector('#rec .lbl').textContent, '録音開始');
    assert.match(ctx.doc.querySelector('#toast').textContent, /音声を取得できないため録音できません/);
    assert.equal(ctx.listenerCount('audio:pcm'), 0, 'failed capture cleans up native subscriptions');

    // Once capture works, start recording succeeds; if api.end() throws, UI recovers and explains crash repair
    failCapture = false;
    ctx.doc.querySelector('#rec').click();
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#rec .lbl').textContent, '録音停止');

    ctx.doc.querySelector('#rec').click();
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#rec').disabled, false);
    assert.equal(ctx.doc.querySelector('#rec .lbl').textContent, '録音開始');
    assert.match(ctx.doc.querySelector('#toast').textContent, /保存できた分を復元します/);
  } finally {
    ctx.cleanup();
  }
});

test('minutes: paste, find, edit, conflict with an AI app, and delete', async () => {
  const rec = (id, title) => ({
    id, title, createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-28T12:00:00Z', durationSec: 3, source: 'mic', language: 'ja',
    status: 'done', audioFile: 'audio.wav', segments: [{ start: 0, end: 1, text: 'こんにちは' }],
  });
  const ctx = await bootTestApp({ recordings: [rec('r1', '一つ目'), rec('r2', '二つ目')] });
  const $ = (sel) => ctx.doc.querySelector(sel);
  const press = async (root, label) => {
    const b = root.querySelectorAll('button').find((x) => x.textContent === label || x.title === label);
    assert.ok(b, label);
    b.click();
    await flushTasks();
  };
  const dialog = () => $('dialog.minutes-edit');
  try {
    $('#lib').click();
    await flushTasks();
    assert.equal($('.minutes'), null, 'a recording without minutes looks as before');

    await press($('#detail'), '返ってきた議事録を貼り付け…');
    dialog().querySelector('textarea').value = '# 決定\n- <img src=x onerror=alert(1)> 検収は金曜';
    await press(dialog(), '保存');
    assert.equal(dialog(), null);
    assert.deepEqual(ctx.calls.at(-1).slice(0, 2), ['saveMinutes', 'r1']);
    assert.equal($('.md').querySelector('h3').textContent, '決定');
    assert.equal($('.md').querySelector('img'), null);
    assert.match($('.md').textContent, /<img src=x/);

    $('#search').value = '検収';
    $('#search').dispatchEvent({ type: 'input' });
    assert.equal($('#list').children.length, 1);
    assert.match($('#list').textContent, /一つ目.*議事録：.*検収は金曜/);

    // An AI app saves while the user is editing: nothing is lost on either side.
    await press($('#detail'), '議事録を編集');
    dialog().querySelector('textarea').value = '書きかけ';
    ctx.minutes.r1 = 'AI の版';
    await press(dialog(), '保存');
    assert.equal(ctx.minutes.r1, 'AI の版');
    assert.equal(dialog().querySelector('textarea').value, '書きかけ');
    assert.match(dialog().querySelector('.err').textContent, /ほかのアプリ/);
    await press(dialog(), 'キャンセル');
    await press($('dialog.ask'), '捨てる');
    assert.equal(dialog(), null);

    // Coming back to the window shows what the AI app has saved.
    ctx.doc.dispatchEvent({ type: 'win:focus' });
    await flushTasks();
    assert.equal($('.md').textContent, 'AI の版');

    await press($('#detail'), '議事録を編集');
    await press(dialog(), '削除…');
    await press($('dialog.ask'), '削除');
    assert.deepEqual([ctx.minutes.r1, dialog(), $('.minutes')], [undefined, null, null]);
  } finally {
    ctx.cleanup();
  }
});

test('Delete in the history asks first, then opens the next recording', async () => {
  const rec = (id, more) => ({
    id, title: id, createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-28T12:00:00Z', durationSec: 3, source: 'mic', language: 'ja',
    status: 'done', audioFile: 'audio.wav', segments: [{ start: 0, end: 1, text: 'こんにちは' }], ...more,
  });
  const ctx = await bootTestApp({ recordings: [rec('r1'), rec('r2'), rec('r3', { status: 'transcribing' })], asr: { state: 'no-model' } });
  const $ = (sel) => ctx.doc.querySelector(sel);
  const key = async (k) => {
    ctx.doc.dispatchEvent({ type: 'keydown', key: k, preventDefault() {} });
    await flushTasks();
  };
  const removed = () => ctx.calls.filter((c) => c[0] === 'remove').map((c) => c[1]);
  try {
    await key('Delete');
    assert.ok(!$('dialog.ask'), 'nothing to delete while the captions are shown');
    $('#lib').click();
    await flushTasks();

    $('#search').focus();
    await key('Backspace');
    assert.ok(!$('dialog.ask'), 'the key edits text there');
    ctx.doc.activeElement = null;

    await key('Backspace');
    assert.match($('dialog.ask').textContent, /「r1」を削除しますか/);
    $('dialog.ask').close(); // Esc
    await flushTasks();
    assert.deepEqual(removed(), []);

    await key('Delete');
    assert.equal(ctx.doc.activeElement.textContent, '削除', 'Enter agrees');
    ctx.doc.activeElement.click();
    await flushTasks();
    assert.deepEqual(removed(), ['r1']);
    assert.equal($('#detail').querySelector('input.dtitle').value, 'r2');

    $('#list').children[1].click();
    await flushTasks();
    ctx.doc.activeElement = null;
    await key('Delete');
    assert.ok(!$('dialog.ask'), 'not while it is being transcribed');
  } finally {
    ctx.cleanup();
  }
});

test('transcribing again keeps the old text until the new one is there, and asks before replacing corrections', async () => {
  const rec = (id, more) => ({
    id, title: id, createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-28T12:00:00Z', durationSec: 2, source: 'mic', language: 'en',
    status: 'done', audioFile: 'audio.wav', segments: [{ start: 0, end: 1, text: `${id} before` }], ...more,
  });
  let fail = false;
  const ctx = await bootTestApp({
    recordings: [rec('r1'), rec('r2', { edited: true }), rec('left', { redo: { language: 'en', tries: 1 } }),
      rec('left-edited', { redo: { language: 'en', tries: 1 }, edited: true }), rec('crash', { redo: { language: 'en', tries: 5 } })],
    transcribeSegment(id, start, end) {
      assert.equal(id, '', 'nothing is stored on the way');
      if (fail) throw new Error('GPU lost');
      return [{ start, end, text: 'after' }];
    },
  });
  const $ = (sel) => ctx.doc.querySelector(sel);
  const press = async (root, label) => {
    root.querySelectorAll('button').find((x) => x.textContent === label).click();
    await flushTasks(30);
  };
  const text = (id) => ctx.recordings.get(id).segments.map((s) => s.text).join();
  const open = async (i) => { $('#list').children[i].click(); await flushTasks(); };
  try {
    // Closed in the middle of it the last time: done now, but not over corrections.
    await waitFor(() => !ctx.recordings.get('left-edited').redo && text('left') === 'after');
    assert.equal(text('left-edited'), 'left-edited before');
    assert.deepEqual(ctx.calls.filter((c) => c[0] === 'setRedo' && c[1] === 'left').map((c) => c[2]), [{ language: 'en', tries: 2 }, null]);
    assert.deepEqual([text('crash'), ctx.recordings.get('crash').redo], ['crash before', undefined], 'given up');

    $('#lib').click();
    await flushTasks();
    fail = true;
    await press($('#detail'), '再文字起こし');
    assert.equal(text('r1'), 'r1 before');
    assert.equal(ctx.recordings.get('r1').status, 'done');
    assert.match($('#detail').querySelector('.banner').textContent, /前の文字を残しています.*GPU lost/);
    fail = false;
    await press($('#detail'), '再文字起こし');
    assert.deepEqual([text('r1'), ctx.recordings.get('r1').language, $('#detail').querySelector('.banner')], ['after', 'ja', null]);

    await open(1);
    await press($('#detail'), '再文字起こし');
    await press($('dialog.ask'), 'キャンセル');
    assert.equal(text('r2'), 'r2 before');
    await press($('#detail'), '再文字起こし');
    await press($('dialog.ask'), 'やり直す');
    assert.equal(text('r2'), 'after');
  } finally {
    ctx.cleanup();
  }
});

test('several recordings are picked, transcribed again and deleted together', async () => {
  const rec = (id) => ({
    id, title: id, createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-28T12:00:00Z', durationSec: 2, source: 'mic', language: 'ja',
    status: 'done', audioFile: 'audio.wav', segments: [{ start: 0, end: 1, text: 'before' }],
  });
  const ctx = await bootTestApp({
    recordings: ['a', 'b', 'c', 'd', 'e'].map(rec),
    transcribeSegment: (_id, start, end) => [{ start, end, text: 'after' }],
  });
  const $ = (sel) => ctx.doc.querySelector(sel);
  const row = (i) => $('#list').children[i];
  const click = async (i, more = {}) => { row(i).dispatchEvent({ type: 'click', ...more }); await flushTasks(); };
  const chosen = () => $('#list').children.map((li, i) => (li.classList.contains('sel') ? i : -1)).filter((i) => i >= 0);
  const menu = async (i) => { row(i).dispatchEvent({ type: 'contextmenu', clientX: 5, clientY: 5 }); await flushTasks(); return $('.at'); };
  const press = async (root, label) => {
    root.querySelectorAll('button').find((x) => x.textContent === label).click();
    await flushTasks(40);
  };
  try {
    $('#lib').click();
    await flushTasks();
    assert.deepEqual(chosen(), [0]);
    await click(1);
    await click(3, { shiftKey: true });
    assert.deepEqual(chosen(), [1, 2, 3]);
    await click(2, { metaKey: true });
    assert.deepEqual(chosen(), [1, 3]);
    assert.match($('#detail').textContent, /2件を選択中/);

    // The menu acts on all that are picked...
    await press(await menu(3), '2件を再文字起こし');
    assert.equal($('.at'), null);
    assert.deepEqual([...ctx.recordings.values()].map((r) => r.segments[0].text), ['before', 'after', 'before', 'after', 'before']);
    await press(await menu(1), '2件を削除…');
    assert.match($('dialog.ask').textContent, /2件の録音を削除しますか/);
    await press($('dialog.ask'), '削除');
    assert.deepEqual([...ctx.recordings.keys()], ['a', 'c', 'e']);
    assert.equal($('#detail').querySelector('input.dtitle').value, 'e', 'the next one that is left');

    // ...or, elsewhere, on the one under the pointer.
    const one = await menu(0);
    assert.deepEqual(one.querySelectorAll('button').map((b) => b.textContent), ['再文字起こし', 'フォルダを開く', '削除…']);
    assert.deepEqual(chosen(), [0]);

    ctx.doc.dispatchEvent({ type: 'keydown', key: 'a', metaKey: true, preventDefault() {} });
    assert.deepEqual(chosen(), [0, 1, 2]);
    ctx.doc.dispatchEvent({ type: 'keydown', key: 'Backspace', preventDefault() {} });
    await flushTasks();
    await press($('dialog.ask'), '削除');
    assert.equal(ctx.recordings.size, 0);
    assert.match($('#detail').textContent, /録音を選んでください/);
  } finally {
    ctx.cleanup();
  }
});

test('details: date and meeting are shown, and only what changed is saved', async () => {
  const rec = {
    id: 'r1', title: '定例', createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-25T01:00:30Z', durationSec: 9, source: 'import',
    language: 'ja', status: 'done', audioFile: 'a.wav', segments: [{ start: 0, end: 1, text: 'はい' }],
  };
  const ctx = await bootTestApp({ recordings: [rec, { ...rec, id: 'r2', meeting: '週次' }] });
  const $ = (sel) => ctx.doc.querySelector(sel);
  const open = () => $('.dmeta').querySelectorAll('button').find((b) => b.getAttribute('aria-label') === '録音の情報を編集').click();
  const submit = async () => { $('dialog.details form').dispatchEvent({ type: 'submit', preventDefault() {} }); await flushTasks(); };
  try {
    $('#lib').click();
    await flushTasks();
    assert.match($('.dmeta').textContent, /2026\/12\/25/);

    open();
    assert.deepEqual($('dialog.details').querySelectorAll('option').map((o) => o.value), ['週次']);
    await submit();
    assert.equal(ctx.calls.some(([c]) => c === 'setDetails'), false, 'nothing changed');

    open();
    $('dialog.details').querySelectorAll('input')[1].value = '週次';
    await submit();
    assert.deepEqual(ctx.calls.at(-1), ['setDetails', 'r1', { meeting: '週次' }]);
    assert.equal($('dialog.details'), null);
    assert.match($('.dmeta').textContent, /週次/);
  } finally {
    ctx.cleanup();
  }
});

test('a recording that this version cannot read is listed with the reason, and offers no edits', async () => {
  const ctx = await bootTestApp({ recordings: [{
    id: 'n1', title: '未来の録音', createdAt: '2026-12-28T12:00:00Z', heldAt: '2026-12-28T12:00:00Z', durationSec: 0, source: 'import', language: '',
    status: 'error', error: 'Enaga を更新すると開けます。', unreadable: true, audioFile: '', segments: [],
  }] });
  try {
    ctx.doc.querySelector('#lib').click();
    await flushTasks();
    assert.match(ctx.doc.querySelector('#list').textContent, /未来の録音.*開けません/);
    const detail = ctx.doc.querySelector('#detail');
    assert.match(detail.querySelector('.banner').textContent, /更新すると開けます/);
    assert.equal(detail.querySelector('input'), null);
    assert.deepEqual(detail.querySelectorAll('.items button').map((b) => b.textContent), ['フォルダを開く', '削除…']);
  } finally {
    ctx.cleanup();
  }
});

test('only one menu is open at a time', async () => {
  const ctx = await bootTestApp();
  try {
    const { menu } = await import('../dist/renderer/dom.js');
    const [a, b] = [menu('', 'A', [['a', () => {}]]), menu('', 'B', [['b', () => {}]])];
    ctx.doc.body.append(a, b);
    const [listA, listB] = [a, b].map((m) => m.querySelector('.items'));
    a.querySelector('.btn').click();
    assert.equal(listA.hidden, false);
    b.querySelector('.btn').click();
    assert.deepEqual([listA.hidden, listB.hidden], [true, false]);
    b.querySelector('.btn').click();
    assert.equal(listB.hidden, true);
  } finally {
    ctx.cleanup();
  }
});

test('audio subscription cleanup & settings inputTest pauses and resumes live capture cleanly', async () => {
  const ctx = await bootTestApp();
  try {
    assert.equal(ctx.listenerCount('audio:pcm'), 1);
    assert.equal(ctx.listenerCount('audio:ended'), 1);

    // Open settings and run input test: live listener must stop, test capture subscribes, closing restores live listener
    const settingsBtn = ctx.doc.querySelector('#more-pop button[data-act="settings"]');
    settingsBtn.click();
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#settings').open, true);

    ctx.doc.querySelector('#t-toggle').click();
    await flushTasks();
    assert.equal(ctx.listenerCount('audio:pcm'), 1, 'only inputTest capture is subscribed');
    assert.equal(ctx.doc.querySelector('#t-toggle').textContent, 'テスト停止');

    const tone = new Float32Array(1600);
    tone.fill(0.2);
    ctx.emit('audio:pcm', { pcm: tone, raw: tone, clock: 1600 });

    // Stopping inputTest encodes WAV preview and resumes live listener without leaking subscriptions
    ctx.doc.querySelector('#t-toggle').click();
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#t-audio').hidden, false);
    assert.equal(ctx.doc.querySelector('#t-audio').src, 'blob:enaga-test');
    assert.equal(ctx.listenerCount('audio:pcm'), 1, 'live listener resumed cleanly with single subscription');
  } finally {
    ctx.cleanup();
  }
});

test('switching source during active recording and switching/cancelling ASR model during capture', async () => {
  const ctx = await bootTestApp();
  try {
    // Start recording on 'system', then switch source to 'mix' mid-recording
    ctx.doc.querySelector('#rec').click();
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#rec .lbl').textContent, '録音停止');

    ctx.doc.querySelector('#src-mix').click();
    await flushTasks();
    assert.equal(ctx.settings.source, 'mix');
    assert.equal(ctx.doc.querySelector('#rec .lbl').textContent, '録音停止', 'recording stays active across source switch');
    assert.equal(ctx.listenerCount('audio:pcm'), 1, 'previous capture unsubscribed before new capture started');
    assert.deepEqual(ctx.calls.filter(([c]) => c === 'audioStart').at(-1), ['audioStart', 'mix', '']);

    // Switch ASR model in settings from 'standard' -> 'nano', then click '中止' while downloading -> reverts to 'standard'
    ctx.doc.querySelector('#more-pop button[data-act="settings"]').click();
    await flushTasks();

    const modelSel = ctx.doc.querySelector('#s-asr-model');
    modelSel.value = 'nano';
    modelSel.dispatchEvent({ type: 'change' });
    await flushTasks();

    const dlg = ctx.doc.querySelector('dialog.model');
    assert.ok(dlg?.open, 'opens model change confirmation dialog');
    // Click primary confirm button ('ダウンロードして切り替え')
    dlg.querySelector('button.primary').click();
    await flushTasks();
    assert.equal(ctx.settings.asrModel, 'nano');

    // Simulate download in progress, then user clicks '中止' -> undo restores 'standard'
    ctx.emit('dl:progress', { kind: 'asr', state: 'downloading', got: 50_000_000, total: 390_000_000, bytesPerSec: 5_000_000 });
    const cancelBtn = dlg.querySelectorAll('button').find((b) => b.textContent === '中止');
    assert.ok(cancelBtn, 'shows abort button during model download');
    cancelBtn.click();
    await flushTasks();
    assert.equal(ctx.settings.asrModel, 'standard', 'aborting model switch restores active model');
    // Re-opening settings reflects the restored 'standard' model selection
    ctx.doc.querySelector('#more-pop button[data-act="settings"]').click();
    await flushTasks();
    assert.equal(modelSel.value, 'standard');
  } finally {
    ctx.cleanup();
  }
});

test('offline transcription queue isolates job failures and refineRecording skips overwrite if user edited text', async () => {
  const seenJobs = [];
  const ctx = await bootTestApp({
    transcribeSegment(id, start, end, _pcm, _lang, recordings) {
      seenJobs.push(id);
      if (id === 'imp-1') throw new Error('corrupt stream');
      const seg = { start, end, text: `transcribed ${id || 'refine'}` };
      if (id && recordings.has(id)) recordings.get(id).segments.push(seg);
      return [seg];
    },
    replaceSegments(_id, _expected, _segments, recordings) {
      // Simulate user editing the transcript while background refinement was running
      return { replaced: false, meta: structuredClone(recordings.get('rec-1')) };
    },
  });
  try {
    // Drop two files: imp-1 fails, imp-2 must still run and finish on offlineChain
    ctx.emit('file:drop', { kind: 'drop', paths: ['broken.wav', 'good.wav'] });
    await flushTasks(20);

    assert.equal(ctx.recordings.get('imp-1').status, 'error');
    assert.equal(ctx.recordings.get('imp-2').status, 'done');
    assert.ok(seenJobs.includes('imp-1') && seenJobs.includes('imp-2'));

    // Live recording refinement preserves user edits when replaceSegments returns replaced: false
    ctx.doc.querySelector('#rec').click();
    await flushTasks();
    const speech = makeSpeechClip(1.6);
    ctx.emit('audio:pcm', { pcm: speech, raw: speech, clock: speech.length });
    ctx.doc.querySelector('#rec').click();
    await waitFor(() => ctx.logs.some((l) => l.includes('refine skipped (rec-1): transcript was edited')));

    assert.ok(ctx.logs.some((l) => l.includes('refine skipped (rec-1): transcript was edited')));
  } finally {
    ctx.cleanup();
  }
});

test('settings persistence: proxy validation error, mic capture restart on processing toggle, and language-pair flip', async () => {
  const ctx = await bootTestApp({ settings: { source: 'mic', language: 'ja', translateTo: 'off' } });
  try {
    ctx.doc.querySelector('#more-pop button[data-act="settings"]').click();
    await flushTasks();

    // Invalid proxy shows inline error without closing settings; valid proxy persists
    const proxyInput = ctx.doc.querySelector('#s-proxy');
    proxyInput.value = 'bad://proxy';
    proxyInput.dispatchEvent({ type: 'change' });
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#s-proxy-err').hidden, false);
    assert.match(ctx.doc.querySelector('#s-proxy-err').textContent, /プロキシ/);

    proxyInput.value = 'http://proxy.local:8080';
    proxyInput.dispatchEvent({ type: 'change' });
    await flushTasks();
    assert.equal(ctx.doc.querySelector('#s-proxy-err').hidden, true);
    assert.equal(ctx.settings.proxy, 'http://proxy.local:8080');

    // Toggling mic noise suppression while listening on 'mic' persists setting and restarts mic capture
    const startsBefore = ctx.calls.filter(([c]) => c === 'audioStart').length;
    const nsBox = ctx.doc.querySelector('#s-mic-ns');
    nsBox.checked = false;
    nsBox.dispatchEvent({ type: 'change' });
    await flushTasks();
    assert.equal(ctx.settings.micNoiseSuppression, false);
    assert.equal(ctx.calls.filter(([c]) => c === 'audioStart').length, startsBefore + 1);

    // Selecting spoken language ('ja') as translation target flips spoken language to 'en'
    const trSel = ctx.doc.querySelector('#tr');
    trSel.value = 'ja';
    trSel.dispatchEvent({ type: 'change' });
    await flushTasks();
    assert.equal(ctx.settings.language, 'en');
    assert.equal(ctx.settings.translateTo, 'ja');
  } finally {
    ctx.cleanup();
  }
});
