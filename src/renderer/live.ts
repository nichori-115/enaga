// Live audio capture subscription, VAD segmentation, partial previews, speaker turn splitting,
// simultaneous translation queue, idle watch, and live caption rendering.
import type { Api, AsrStatus, DlState, MtStatus, Settings } from './types.js';
import type { RecState } from './recording.js';
import type { ListenerSnapshot } from './status.js';
import { Capture, type CaptureSource, type MicProcessing, classifyCaptureError, SR } from './audio.js';
import { CaptionView, type Row } from './captionview.js';
import { $, gb, h, ICON, svg, toast } from './dom.js';
import { IdleWatch, type Idle } from './idle.js';
import { LivePerfTracker } from './liveperf.js';
import { Segmenter } from './segmenter.js';
import { otherSpeaker, speakerChanges, SpeakerTrack } from './speakers.js';
import { isStuck, pct, progressText } from './status.js';
import { continueText, endedSentences, type Piece, type Spoken, UtteranceJoiner, withLead } from './utterance.js';

interface Caption {
  at: number;
  text: string;
  tr?: string;
  pending?: boolean;
  rev?: number;
  room?: number; // rows it may take; the rest of the utterance is shown right after them
  wait?: { recId: string; start: number; end: number; lang: string }; // recognized, not translated yet
}

const MAX_TR_WAITING = 6; // one stretch of speech can end several sentences at once
const ROW = 1e-3; // rows of one utterance differ by this much in `at`, which identifies them

const clock = (ms: number) => new Date(ms).toLocaleTimeString('ja-JP', { hour: '2-digit', minute: '2-digit' });
const continueLine = (a: string, b: string) => (/[\x21-\x7e]$/.test(a) ? `${a} ${b}` : a + b);
/** Speech in progress stays on one row until it is certain where a sentence ends. */
const oneLine = (said: Spoken[]) => said.map((s) => s.text.replace(/\n/g, ' ')).reduce(continueLine);

export interface LiveDeps {
  api: Api;
  getSettings: () => Settings;
  setSettingsState: (s: Settings) => void;
  getAsr: () => AsrStatus;
  setAsrState: (s: AsrStatus) => void;
  getMt: () => MtStatus;
  getDls: () => Record<DlState['kind'], DlState>;
  asrReady: () => boolean;
  srcName: () => string;
  micProcessing: () => MicProcessing;
  getRec: () => RecState | null;
  recordedSec: () => number;
  stopRecording: () => Promise<void>;
  getView: () => 'live' | 'library';
  setSource: (src: CaptureSource) => Promise<void>;
  renderStatus: () => void;
  syncStatusOnTick: (now: number) => void;
  renderSettingsStatus: () => void;
  showDownloadHelp: (kind: DlState['kind']) => void;
}

export function createLiveController(deps: LiveDeps) {
  const listener = {
    cap: null as Capture | null,
    seg: null as Segmenter | null,
    running: false,
    starting: false,
    userPaused: false,
    sample: 0,
    ahead: 0, // `ahead`: samples counted here but not by the backend's clock
    pending: 0,
    error: '',
    timer: 0,
    needsPermission: false,
    retryTimer: 0,
    retries: 0,
    onSpeakers: false, // "mix" hears the PC audio through the mic as well
  };

  const idle = new IdleWatch(Date.now());
  const livePerf = new LivePerfTracker();
  let resting = false; // stopped by itself; goes on as soon as the user is back
  let asking: Idle = null;
  let speakerNoticeClosed = false; // until the app is started again
  let captions: Caption[] = [];
  // Provisional text of the utterance still being spoken (re-transcribed about once a second).
  let partial: { id: number; at: number; start: number; text: string; said: Spoken[]; seen?: number } | null = null;
  let partialBusy = false;
  let lastEnded: Piece | null = null; // the sentence finished last while speech went on
  let endedRows = 0; // set while a segment is handed over that ends with a finished sentence
  let partialLen = 0;
  let previewedTo = 0; // seconds: how far the previews have read

  const track = new SpeakerTrack(
    (pcm, first) => deps.api.speakers!('live', pcm, first, false),
    splitAtSpeakers,
    (why) => deps.api.log(`speaker detection stopped: ${why}`),
  );
  // Segments cut mid-sentence are recognized again together with what came before and replace that caption.
  const joiner = new UtteranceJoiner(undefined, (before, start, end) => otherSpeaker(track.turns, before, start, end));
  let speakerCut = false; // set while a segment is handed over that ends where another person begins
  let openCaption: Caption | null = null;
  let translating = false;
  let captionView: CaptionView | null = null;
  let segBase = 0;
  let lastSkipLogAt = 0;

  function renderLive() {
    const settings = deps.getSettings();
    // Words that continue an unfinished sentence are previewed on that sentence's own line.
    const cont = partial && openCaption && captions[captions.length - 1] === openCaption && joiner.wouldJoin(partial.start, settings.language)
      ? partial.text : '';
    const last = partial && !cont ? -1 : captions.length - 1;
    // Sentences known to be over are on lines of their own and get a row each.
    const rows = (c: Caption, cls: string, latest: boolean): Row[] => {
      const parts = c.text.split('\n');
      return parts.map((text, k) => ({
        at: c.at + k * ROW, time: clock(c.at), text, cls,
        tr: k === parts.length - 1 ? c.tr : undefined, latest: latest && k === parts.length - 1,
      }));
    };
    const all = captions.flatMap((c, i) => cont && i === last
      ? rows({ ...c, text: continueText(c.text, cont) }, ' partial', true)
      : rows(c, c.pending ? ' settling' : '', i === last));
    if (partial && !cont) all.push({ at: partial.at, time: clock(partial.at), text: partial.text, cls: ' partial', latest: true, seen: partial.seen });
    // The minute is shown once, not on every line.
    for (let i = all.length - 1; i > 0; i--) if (all[i].time === all[i - 1].time) all[i].time = '';
    captionView ??= new CaptionView($('#captions'));
    captionView.render(all, settings.translateTo !== 'off');
    const hasContent = captions.length > 0 || !!partial;
    renderCapError(hasContent);
    renderCapNotice(hasContent);
    renderEmpty(hasContent);
  }

  function renderCapError(hasContent: boolean) {
    const box = $('#cap-err');
    if (!hasContent || !listener.error) { box.hidden = true; box.replaceChildren(); return; }
    box.hidden = false;
    box.replaceChildren(
      h('span', {}, `${deps.srcName()}の音声を取得できません: ${listener.error}`),
      listener.needsPermission
        ? h('button', { class: 'btn', onclick: () => deps.api.openScreenSettings() }, 'システム設定を開く')
        : h('button', { class: 'btn', onclick: () => { listener.userPaused = false; listener.retries = 0; void startListening(); } }, '再試行'),
    );
  }

  async function switchToNano() {
    deps.setSettingsState(await deps.api.setSettings({ asrModel: 'nano' }));
    deps.setAsrState(await deps.api.asrStatus());
    livePerf.reset();
    deps.renderSettingsStatus();
    deps.renderStatus();
    renderLive();
    toast('軽量 nano モデルを取得しています（終わると自動で切り替わります）', 5000);
  }

  function showNotice(box: HTMLElement, kind: string, text: string, [label, act]: [string, () => void], close: () => void) {
    // Avoid replacing children while already visible so clicks on the buttons are not dropped mid-render.
    if (!box.hidden && box.dataset.kind === kind) return;
    box.dataset.kind = kind;
    box.hidden = false;
    box.replaceChildren(
      h('span', {}, text),
      h('button', { class: 'btn primary', onclick: act }, label),
      h('button', { class: 'btn', onclick: () => { close(); renderLive(); } }, '閉じる'),
    );
  }

  function renderCapNotice(hasContent: boolean) {
    const box = $('#cap-notice');
    const settings = deps.getSettings();
    const asr = deps.getAsr();
    const dls = deps.getDls();
    const live = hasContent && listener.running && !listener.error;
    if (live && listener.onSpeakers && settings.source === 'mix' && !speakerNoticeClosed) {
      showNotice(box, 'speakers', 'スピーカーの音がマイクにも入っています。マイクだけにすると、二重に録れるのを防げます。',
        ['マイクだけにする', () => void deps.setSource('mic')], () => { speakerNoticeClosed = true; });
      return;
    }
    const show = live && livePerf.shouldSuggestNano({
      asrModel: settings.asrModel,
      explicitModelPath: settings.modelPath,
      loadedModelPath: asr.modelPath,
      downloadingAsr: dls.asr.state === 'downloading',
      isCpuBackend: !asr.backend || /^cpu/i.test(asr.backend),
      translateEnabled: settings.translateTo !== 'off',
    });
    if (!show) { box.hidden = true; box.replaceChildren(); return; }
    showNotice(box, 'nano', '処理が追いつかず字幕が遅れています。軽量な Nano モデル（約4倍速い）に切り替えると改善します。',
      ['Nano に切り替え', () => void switchToNano()], () => livePerf.dismissNano());
  }

  function renderEmpty(hasContent: boolean) {
    const box = $('#empty');
    box.hidden = hasContent;
    if (hasContent) return;
    const settings = deps.getSettings();
    const d = deps.getDls().asr;
    const icon = $('#empty-icon'), text = $('#empty-text'), extra = $('#empty-extra');
    extra.replaceChildren();
    if (!deps.asrReady() && d.state === 'retrying' && isStuck(d)) {
      icon.replaceChildren(svg(ICON.warn));
      text.textContent = '音声認識モデルをダウンロードできません';
      extra.append(h('div', { class: 'sub' }, progressText(d)), h('button', { class: 'btn', onclick: () => deps.showDownloadHelp('asr') }, '対処方法'));
    } else if (!deps.asrReady() && d.state !== 'error') {
      icon.replaceChildren(svg(ICON.download));
      text.textContent = '初回セットアップ中：音声認識モデルをダウンロードしています';
      extra.append(
        h('div', { class: 'bigbar' }, h('i', { style: `width:${pct(d)}%` })),
        h('div', { class: 'num' }, d.total ? `${gb(d.got)} / ${gb(d.total)} GB · ${(d.bytesPerSec / 1e6).toFixed(1)} MB/s` : '接続しています…'),
        h('div', { class: 'sub' }, `初回だけ・約 ${settings?.asrModel === 'nano' ? '390MB' : '1.7GB'}。終わると自動で字幕が始まります。録音は今すぐでもできます（文字起こしは後で自動）。`));
    } else if (!deps.asrReady()) {
      icon.replaceChildren(svg(ICON.warn));
      text.textContent = '音声認識モデルを取得できませんでした';
      extra.append(h('div', { class: 'sub' }, d.error ?? 'ネットワークを確認してください。'),
        h('button', { class: 'btn', onclick: () => deps.showDownloadHelp('asr') }, '対処方法'),
        h('button', { class: 'btn', onclick: () => deps.api.dlStart('asr') }, '再試行'));
    } else if (listener.error) {
      icon.replaceChildren(svg(ICON.warn));
      text.textContent = `${deps.srcName()}の音声を取得できません`;
      extra.append(h('div', { class: 'sub' }, listener.error),
        listener.needsPermission
          ? h('button', { class: 'btn', onclick: () => deps.api.openScreenSettings() }, 'システム設定を開く')
          : h('button', { class: 'btn', onclick: () => { listener.userPaused = false; listener.retries = 0; void startListening(); } }, '再試行'));
    } else if (!listener.running) {
      icon.replaceChildren(svg(ICON.caption));
      text.textContent = resting ? '使われていないため、字幕を休んでいます。' : '一時停止中です。';
      extra.append(h('button', { class: 'btn', onclick: () => { listener.userPaused = false; void startListening(); } }, '再開'));
    } else {
      icon.replaceChildren(svg(ICON.caption));
      text.textContent = `${deps.srcName()}の音声を待っています。`;
      const shortcut = deps.api.platform === 'darwin' ? '⌘⌥R' : 'Ctrl+Alt+R';
      const hint = deps.getRec() ? '録音中です。話した内容は、ここに字幕で出て、録音と一緒に保存されます。' : settings.source === 'mic'
        ? `字幕は保存されません。残したいときは「録音開始」 · ${shortcut}`
        : settings.source === 'mix'
          ? `会議向け：PC音声を優先し、自分が話していない間の周囲の音は自動でカットします。残したいときは「録音開始」 · ${shortcut}`
          : `PC で再生中の音声（動画・会議など）を自動で文字起こしします。残したいときは「録音開始」 · ${shortcut}`;
      extra.append(h('div', { class: 'sub' }, hint));
    }
  }

  function renderAsk() {
    const box = $('#ask');
    const rec = deps.getRec();
    if (rec?.trouble) {
      box.hidden = false;
      box.replaceChildren(
        h('span', {}, `録音を保存できていません（${rec.trouble}）。空きを作ってください。約10分ぶんまでは覚えておき、書けるようになったら続きから保存します。`),
        h('button', { class: 'btn', onclick: () => void deps.api.reveal(rec.meta.id) }, 'フォルダを開く'));
      return;
    }
    box.hidden = !asking;
    if (!asking) { box.replaceChildren(); return; }
    const meeting = asking === 'ask-meeting';
    const goOn = () => {
      if (deps.getRec()) idle.goesOn(deps.recordedSec());
      idle.used(Date.now());
      asking = null;
      renderAsk();
    };
    box.replaceChildren(
      h('span', {}, meeting ? `録音が${Math.floor(deps.recordedSec() / 60)}分になりました。会議は終わりましたか？（止めるまで録音は続きます）` : 'まだ字幕を使っていますか？ 操作がなければ、5分後に休みます。'),
      ...(meeting ? [h('button', { class: 'btn primary', onclick: () => { if (deps.getRec()) void deps.stopRecording(); asking = null; renderAsk(); } }, '録音を停止')] : []),
      h('button', { class: 'btn', onclick: goOn }, '続ける'),
    );
  }

  /** Stops listening when nobody needs it, and asks before stopping something that is in sight. */
  function checkIdle(now: number) {
    const was = asking;
    const rec = deps.getRec();
    asking = idle.check({ at: now, hidden: document.hidden, recordedSec: rec ? deps.recordedSec() : null });
    if (asking === 'rest') {
      deps.api.log(`captions rest (${document.hidden ? 'hidden' : 'unused'})`);
      asking = null;
      resting = true;
      void stopListening();
    } else if (asking && !was) {
      void deps.api.attention?.();
    }
    if (asking !== was) renderAsk();
  }

  /** Any sign of the user: a question about unused captions is answered, and resting ones go on. */
  function userIsHere() {
    if (document.hidden) return;
    idle.used(Date.now());
    if (resting && !listener.running && !listener.userPaused) void startListening();
  }

  /** Seconds of the utterance in progress that no preview has read yet. */
  function unread(): number {
    const cur = listener.seg?.current();
    if (!cur) return 0;
    const from = segBase + cur.id / SR;
    return from + cur.pcm.length / SR - Math.max(from, previewedTo);
  }

  /** The speaker is still talking but the first `n` sentences are over: make them final (and translated) now. */
  function finishSentences(n: number, said: Spoken[]) {
    const seg = listener.seg!, p = partial!;
    const cut = said[n].start, before = seg.current()!;
    partial = { ...p, text: said.slice(0, n).map((s) => s.text).join('\n') };
    endedRows = n;
    const done = seg.splitAt(cut);
    endedRows = 0;
    const cur = seg.current();
    if (done) {
      const from = Math.round(said[n - 1].start * SR), to = cur ? cur.id - before.id : before.pcm.length;
      lastEnded = { start: segBase + (before.id + from) / SR, end: segBase + (before.id + to) / SR, pcm: before.pcm.slice(from, to) };
    }
    if (!done || !cur) { partial = done ? null : p; return; }
    // The sentence being spoken keeps its row on screen.
    const rest = said.slice(n).map((s) => ({ ...s, start: s.start - cut, end: s.end - cut }));
    partial = { id: cur.id, at: captions[captions.length - 1].at + n * ROW, start: segBase + cur.id / SR, text: oneLine(rest), said: rest, seen: oneLine(rest).length };
    partialLen = 0;
  }

  /** Re-transcribe the utterance in progress so words show up while they are being said.
   *  At most one request in flight; skipped when final captions are waiting or CPU is near saturation. */
  function livePreview() {
    if (partialBusy || deps.getAsr().state !== 'ready') return;
    if (!livePerf.allowPartial(listener.pending, Date.now())) return;
    const cur = listener.seg?.current();
    if (!cur || cur.speechSec < 0.4) return;
    if (partial && partial.id !== cur.id) { partial = null; partialLen = 0; }
    if (cur.pcm.length - partialLen < SR * 0.5) return; // wait for ~0.5 s of new audio
    const lang = deps.getSettings().language;
    // Before showing words on the line of the sentence before, know that they come from the same person.
    const from = segBase + cur.id / SR;
    if (track.on && !partial && track.processed < from + 0.9 && joiner.wouldJoin(from, lang)) return;
    partialBusy = true;
    partialLen = cur.pcm.length;
    const at = Date.now() - (cur.pcm.length / SR) * 1000;
    const led = withLead(lastEnded, segBase + cur.id / SR, cur.pcm);
    deps.api.transcribePartial(led.pcm, lang, led.lead)
      .then((said) => {
        // Ignore late results once that utterance has been finalized.
        if (!said?.length || listener.seg?.current()?.id !== cur.id) return;
        const heard = cur.pcm.length / SR, startFrom = segBase + cur.id / SR;
        const rare = startFrom + heard - Math.max(startFrom, previewedTo) > 2;
        const ended = rare || partial ? endedSentences(rare ? null : partial!.said, said, heard) : 0;
        previewedTo = startFrom + heard;
        partial = { id: cur.id, at: partial?.at ?? at, start: segBase + cur.id / SR, text: oneLine(said), said };
        if (ended) finishSentences(ended, said);
        renderLive();
      })
      .catch(() => {})
      .finally(() => { partialBusy = false; });
  }

  /** Another person has begun to speak without a pause: what was said before is a caption of its own. */
  function splitAtSpeakers() {
    for (const at of speakerChanges(track.turns)) {
      const cur = listener.seg?.current();
      if (!cur) return;
      const start = segBase + cur.id / SR;
      if (at < start + 0.8 || at > start + cur.pcm.length / SR) continue;
      if (partial) {
        const said = partial.said.filter((s, i) => !i || s.start < at - start - 0.3);
        if (said.length) partial = { ...partial, text: oneLine(said) };
      }
      speakerCut = true;
      listener.seg!.splitAt(at - start);
      speakerCut = false;
    }
  }

  function startSpeakers() {
    if (deps.getSettings().splitSpeakers && deps.api.speakers && listener.running) {
      track.start(listener.sample / SR);
    } else {
      track.stop();
    }
  }

  function newSegmenter() {
    const base = listener.sample / SR;
    previewedTo = 0;
    segBase = base;
    lastEnded = null;
    joiner.reset();
    openCaption = null;
    listener.seg = new Segmenter((s, e, pcm) => onSegment(base + s, base + e, pcm), true);
  }

  function tick() {
    $('#smeter i').style.width = `${Math.min(100, Math.sqrt(listener.cap?.level ?? 0) * 110)}%`;
    const now = Date.now();
    deps.syncStatusOnTick(now);
    checkIdle(now);
    livePreview();
    if (listener.seg) listener.seg.hurry = unread() > 4;
    settleCaptions();
  }

  /** Recording, speech detection and speakers use the clean sound; words are recognized from the raw one. */
  function onPcm(pcm: Float32Array, raw: Float32Array, sampleClock?: number) {
    listener.sample += pcm.length;
    if (sampleClock !== undefined) listener.ahead = listener.sample - sampleClock;
    listener.seg?.push(pcm, raw);
    track.push(pcm);
  }

  /** Whether the caption can no longer grow: its sentence ended, or the speaker stopped or moved on. */
  function isFinal(c: Caption): boolean {
    if (c.pending) return false;
    if (c !== openCaption || !listener.running) return true;
    const speaking = listener.seg?.current();
    // Speech is noticed slightly after it starts, so allow for some that has just begun.
    const next = speaking ? segBase + speaking.id / SR : listener.sample / SR - 0.3;
    return !joiner.wouldJoin(next, deps.getSettings().language);
  }

  /** Translate finished captions one at a time, in the order they were spoken. */
  function settleCaptions() {
    if (translating) return;
    const settings = deps.getSettings();
    const target = settings.translateTo;
    const ready = captions.filter((c) => c.wait && isFinal(c));
    if (target === 'off' || deps.getMt().state === 'no-model') {
      for (const c of ready) c.wait = undefined;
      return;
    }
    // Too slow to translate everything: leave out the oldest rather than fall further behind.
    while (ready.length > MAX_TR_WAITING) {
      ready.shift()!.wait = undefined;
      livePerf.recordMtSkipped(Date.now());
    }
    const c = ready[0];
    if (!c) return;
    // They take turns on the CPU. Finding where sentences end goes first, or several would show up at once.
    if (/^cpu/i.test(deps.getAsr().backend ?? '') && unread() > 2.5 && livePerf.allowPartial(listener.pending, Date.now()) && !partialBusy) return;
    const { recId, start, end, lang } = c.wait!;
    c.wait = undefined;
    if (target === lang) return;
    const rev = c.rev;
    translating = true;
    deps.api.translateLive(recId, start, end, c.text, lang, target)
      .then((res) => {
        if (res.status !== 'ok') { livePerf.recordMtSkipped(Date.now()); return; }
        livePerf.recordMtOk(Date.now());
        if (deps.getSettings().translateTo === target && c.rev === rev) c.tr = res.tr;
      })
      .catch(() => {})
      .finally(() => {
        translating = false;
        deps.renderStatus();
        if (deps.getView() === 'live') renderLive();
        settleCaptions();
      });
  }

  function onSegment(segStart: number, segEnd: number, segPcm: Float32Array) {
    if (!deps.asrReady()) return;
    const settings = deps.getSettings();
    const rec = deps.getRec();
    // Recognizing audio twice needs headroom: the slower the PC, the shorter the sentences rejoined, down to none.
    const maxSec = livePerf.rejoinMaxSec(listener.pending);
    if (maxSec) joiner.setMaxSec(maxSec);
    else { joiner.reset(); openCaption = null; }
    const { joined, piece } = joiner.add({ start: segStart, end: segEnd, pcm: segPcm }, settings.language, endedRows > 0 || speakerCut);
    const { start, end, pcm } = piece;
    const at = Date.now() - (listener.sample / SR - start) * 1000;
    const r = rec && rec.liveOk ? rec : null;
    const off = r ? r.startSample / SR : 0;
    const lang = settings.language;
    listener.pending++;
    if (r) r.pending++;
    // Keep the preview text on screen (dimmed) until the final transcript replaces it.
    const continued = joined && openCaption && captions.includes(openCaption) ? openCaption : null;
    const entry: Caption = continued ?? { at: partial?.at ?? at, text: '' };
    entry.text = continueText(entry.text, partial?.text ?? '');
    entry.pending = true;
    const waitBefore = entry.wait;
    entry.wait = undefined;
    entry.tr = undefined;
    const rev = entry.rev = (entry.rev ?? 0) + 1; // results for an older, shorter version are ignored
    entry.room = endedRows || undefined;
    openCaption = endedRows || speakerCut ? null : entry;
    partial = null;
    partialLen = 0;
    if (!continued) captions.push(entry);
    if (captions.length > 500) captions.splice(0, captions.length - 500);
    renderLive();
    const before = continued?.text ?? '';
    const drop = () => {
      if (entry.rev !== rev) return;
      if (before) { entry.pending = false; entry.wait = waitBefore; return; }
      const i = captions.indexOf(entry);
      if (i >= 0) captions.splice(i, 1);
    };
    const recId = r ? r.meta.id : '';
    const led = withLead(lastEnded, start, pcm);
    deps.api.transcribeLiveSegment(recId, Math.max(0, start - off), Math.max(0, end - off), led.pcm, lang, led.lead)
      .then((res) => {
        if (res.status === 'skipped') {
          const now = Date.now();
          livePerf.recordAsrSkipped(now);
          if (now - lastSkipLogAt > 10_000) { lastSkipLogAt = now; deps.api.log('live asr skipped (backlog)'); }
          // Remove empty placeholders so stale dots never pile up; keep any preview text already shown.
          if (entry.rev === rev) { if (!entry.text || before) drop(); else entry.pending = false; }
          return;
        }
        livePerf.recordAsrOk(res.audioSec, res.runMs, res.waitMs, Date.now());
        if (res.status === 'empty') { drop(); return; }
        joiner.recognized(piece, res.segments);
        if (entry.rev !== rev) return; // already being redone with the rest of the sentence
        const lines = res.segments.map((s, k): Caption => ({
          at: entry.at + k * ROW, text: s.text, wait: { recId, start: s.start, end: s.end, lang },
        }));
        while (entry.room && lines.length > entry.room) {
          const extra = lines.pop()!, l = lines[lines.length - 1];
          l.text = continueLine(l.text, extra.text);
          l.wait!.end = extra.wait!.end;
        }
        Object.assign(entry, lines[0], { pending: false });
        const i = captions.indexOf(entry);
        if (i >= 0) captions.splice(i + 1, 0, ...lines.slice(1));
        if (openCaption === entry && lines.length > 1) openCaption = lines[lines.length - 1];
        settleCaptions();
      })
      .catch((e) => { drop(); if (r) r.failed = (e as Error).message; })
      .finally(() => { listener.pending--; if (r) r.pending--; deps.renderStatus(); renderLive(); });
  }

  /** The OS ended the stream mid-way (sleep, device change, sharing stopped): restart automatically. */
  async function onCaptureEnded(cap: Capture) {
    if (listener.cap !== cap) return;
    deps.api.log(`capture ended (${deps.getSettings().source})`);
    await stopListening();
    if (!listener.userPaused) {
      listener.retries = 0;
      setTimeout(() => void startListening(), 500);
    }
  }

  async function startListening(): Promise<boolean> {
    if (listener.running) return true;
    if (listener.starting) return false;
    resting = false;
    idle.used(Date.now());
    listener.starting = true;
    listener.error = '';
    listener.needsPermission = false;
    clearTimeout(listener.retryTimer);
    deps.renderStatus();
    const settings = deps.getSettings();
    const src = settings.source;
    const usesSystem = src === 'system' || src === 'mix';
    try {
      if (usesSystem && deps.api.platform === 'darwin') {
        const access = await deps.api.screenAccess();
        if (access === 'denied' || access === 'restricted') {
          const permErr = new Error('macOS の「画面とシステムオーディオの収録」で Enaga を許可してください（許可した後はアプリの再起動が必要です）');
          permErr.name = 'NotAllowedError';
          throw permErr;
        }
      }
      const cap = new Capture(onPcm);
      cap.onEnded = () => void onCaptureEnded(cap);
      await cap.start(src, settings.micDeviceId, deps.api.platform, deps.micProcessing());
      listener.cap = cap;
      listener.running = true;
      listener.onSpeakers = false;
      listener.retries = 0;
      newSegmenter();
      startSpeakers();
      clearInterval(listener.timer);
      listener.timer = window.setInterval(tick, 100);
      return true;
    } catch (e) {
      const raw = e as Error;
      const info = classifyCaptureError(e, src === 'mic' ? 'mic' : 'system', deps.api.platform);
      listener.needsPermission = info.needsPermission;
      listener.error = info.message;
      deps.api.log(`capture start failed (${src}/${info.code}): ${raw.name}: ${raw.message}`);
      // Transient failures (device busy, OS hiccup) recover on their own; permission/config errors need the user.
      if (info.retryable && !listener.needsPermission && !listener.userPaused && listener.retries < 5) {
        listener.retries++;
        listener.retryTimer = window.setTimeout(() => {
          if (!listener.running && !listener.userPaused) void startListening();
        }, 3000 * listener.retries);
      }
      return false;
    } finally {
      listener.starting = false;
      deps.renderStatus();
      renderLive();
      // Starting can wait on a permission prompt; apply a pause or source switch made meanwhile.
      if (listener.userPaused && listener.running) void stopListening();
      else if (!listener.userPaused && deps.getSettings().source !== src) void stopListening().then(() => startListening());
    }
  }

  async function stopListening() {
    const cap = listener.cap;
    listener.cap = null;
    listener.running = false;
    partial = null;
    partialLen = 0;
    clearInterval(listener.timer);
    deps.api.clearLiveMt().catch(() => {});
    await cap?.stop();
    listener.seg?.flush();
    listener.seg = null;
    track.stop();
    settleCaptions();
    deps.renderStatus();
    renderLive();
  }

  async function pauseListening() {
    if (deps.getRec()) {
      toast('録音中は一時停止できません');
      return;
    }
    listener.userPaused = true;
    await stopListening();
  }

  function resumeListening(resetRetries = false) {
    listener.userPaused = false;
    if (resetRetries) listener.retries = 0;
    void startListening();
  }

  return {
    livePerf,
    getSnapshot: (): ListenerSnapshot => ({
      running: listener.running,
      starting: listener.starting,
      needsPermission: listener.needsPermission,
      error: listener.error,
      pending: listener.pending,
      resting,
    }),
    getSample: () => listener.sample,
    getAhead: () => listener.ahead,
    isRunning: () => listener.running,
    isUserPaused: () => listener.userPaused,
    clearUserPaused: () => { listener.userPaused = false; },
    resetRetries: () => { listener.retries = 0; },
    hasContent: () => captions.length > 0 || !!partial,
    isSpeakerTrackOn: () => track.on,
    markSpeakersHeard: () => {
      if (listener.running) {
        listener.onSpeakers = true;
        renderLive();
      }
    },
    clearCaptions: () => {
      captions = [];
      partial = null;
      deps.api.clearLiveMt().catch(() => {});
      renderLive();
    },
    resetJoinerForRecording: () => {
      joiner.reset();
      openCaption = null;
    },
    flushAndRestartSegmenter: () => {
      listener.seg?.flush();
      newSegmenter();
    },
    startSpeakers,
    startListening,
    stopListening,
    pauseListening,
    resumeListening,
    userIsHere,
    renderLive,
    renderAsk,
  };
}
