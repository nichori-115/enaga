// Recording session lifecycle (optional layer on top of live captions) and offline transcription / refinement queue.
import type { Api, RecordingMeta, Redo, Segment, Settings } from './types.js';
import type { JobProgress } from './status.js';
import { decodeToMono16k, SR } from './audio.js';
import { $, fmtTime, toast } from './dom.js';
import { segmentAll } from './segmenter.js';
import { atPauses, otherSpeaker, speakerChanges, splitAtChanges, type Turn } from './speakers.js';
import { recognizeJoined, type Piece } from './utterance.js';

/** A recording that ends the app each time must not do so for ever. */
const MAX_TRIES = 5;

export interface RecState {
  meta: RecordingMeta;
  startSample: number;
  trouble?: string;
  pending: number;
  failed: string | null;
  liveOk: boolean;
}

export interface RecordingDeps {
  api: Api;
  getSettings: () => Settings;
  asrReady: () => boolean;
  getSample: () => number;
  getAhead: () => number;
  isListening: () => boolean;
  clearUserPaused: () => void;
  startListening: () => Promise<boolean>;
  resetJoinerForRecording: () => void;
  flushAndRestartSegmenter: () => void;
  getRecordings: () => RecordingMeta[];
  getView: () => 'live' | 'library';
  showView: (v: 'live' | 'library') => void;
  refreshList: () => Promise<void>;
  renderList: () => void;
  refreshDetail: (id: string) => Promise<void>;
  renderStatus: () => void;
  renderAsk: () => void;
}

export function createRecordingController(deps: RecordingDeps) {
  let rec: RecState | null = null;
  const jobs = new Map<string, JobProgress>();
  let offlineChain: Promise<void> = Promise.resolve();

  const recordedSec = () => (rec ? Math.max(0, deps.getSample() - rec.startSample) / SR : 0);

  /** Who speaks when in a finished recording; empty when that is off or not possible. */
  async function speakersOf(pcm: Float32Array): Promise<Turn[]> {
    if (!deps.getSettings().splitSpeakers || !deps.api.speakers) return [];
    try {
      const step = SR * 10;
      for (let i = 0; ; i += step) {
        const last = i + step >= pcm.length;
        const u = await deps.api.speakers('file', pcm.subarray(i, i + step), i === 0, last);
        if (!u || last) return u?.turns ?? [];
      }
    } catch (e) {
      deps.api.log(`speaker detection failed: ${String((e as Error)?.message ?? e)}`);
      return [];
    }
  }

  async function loadMono16kForRecording(id: string): Promise<Float32Array> {
    if (deps.api.decodeAudioMono16k) {
      try { return await deps.api.decodeAudioMono16k(id); } catch { /* fall back to WebAudio decoder */ }
    }
    return decodeToMono16k(await deps.api.readAudio(id));
  }

  /** Recognizes the whole recording in long pieces (more context per clip than the live captions had). */
  async function recognizeAll(id: string, lang: string, storeIn: string, onPiece: () => unknown): Promise<Segment[]> {
    const pcm = await loadMono16kForRecording(id);
    if (storeIn) await deps.api.setDuration(id, pcm.length / SR);
    const turns = await speakersOf(pcm);
    const segs = splitAtChanges(segmentAll(pcm), atPauses(speakerChanges(turns), pcm));
    const job = jobs.get(id)!;
    job.total = segs.length;
    return recognizeJoined(
      segs,
      lang,
      (s) => deps.api.transcribeSegment(storeIn, s.start, s.end, s.pcm, lang),
      () => {
        job.done++;
        deps.renderStatus();
        return onPiece();
      },
      (b: Piece, s: number, e: number) => otherSpeaker(turns, b, s, e),
    );
  }

  /**
   * Transcribes a recording in its turn. Text that is there already stays in place until the new one is complete, and
   * for good if that fails, finds nothing, or the user edits the text in the meantime.
   * `auto`: nobody asked for it, so text corrected by hand is never replaced. `resumed`: the pass that the end of the
   * app has interrupted.
   */
  function transcribe(id: string, auto: boolean, label: string, resumed?: Redo): Promise<void> {
    if (jobs.has(id)) return Promise.resolve();
    const lang = resumed?.language ?? deps.getSettings().language;
    jobs.set(id, { done: 0, total: 0, label: '順番待ち' });
    deps.renderStatus();
    // Noted at once: what is waiting goes on after a restart, and edits made while it waits are noticed.
    const noted = deps.api.setRedo(id, { language: lang, tries: (resumed?.tries ?? 0) + 1 });
    noted.catch(() => {});
    const run = offlineChain.then(async () => {
      let was: RecordingMeta | null = null;
      try {
        was = await noted;
        jobs.get(id)!.label = label;
        deps.renderStatus();
        const unfinished = was.status === 'pending' || was.status === 'transcribing';
        if (!was.segments.length) {
          await deps.api.clearSegments(id, lang);
          await deps.refreshDetail(id);
          await recognizeAll(id, lang, id, () => deps.refreshDetail(id));
          await deps.api.setStatus(id, 'done');
          return;
        }
        if (auto && was.edited) {
          deps.api.log(`refine skipped (${id}): transcript was edited`);
          if (unfinished) await deps.api.setStatus(id, 'done');
          return;
        }
        await deps.refreshDetail(id);
        const out = await recognizeAll(id, lang, '', () => deps.renderList());
        const { replaced } = out.length
          ? await deps.api.replaceSegments(id, was.segments.map((s) => s.text), out, lang)
          : { replaced: false };
        if (replaced || unfinished) await deps.api.setStatus(id, 'done');
        if (replaced) return;
        if (out.length) deps.api.log(`refine skipped (${id}): transcript was edited during the pass`);
        if (!auto) toast(out.length ? '途中で文字が直されたため、差し替えませんでした' : '音声が検出されませんでした。前の文字を残しています', 6000);
      } catch (e) {
        const why = (e as Error).message, kept = !!was?.segments.length;
        deps.api.log(`transcription failed (${id}): ${why}`);
        await deps.api.setStatus(id, kept && was!.status === 'done' ? 'done' : 'error', why).catch(() => {});
        toast(`文字起こし${kept ? 'のやり直し' : ''}に失敗しました${kept ? '。前の文字を残しています' : ''}: ${why}`, 6000);
      } finally {
        await deps.api.setRedo(id, null).catch(() => {});
        jobs.delete(id);
        await deps.refreshDetail(id).catch(() => {});
        await deps.refreshList().catch(() => {});
        deps.renderStatus();
      }
    });
    offlineChain = run.catch(() => {});
    return run;
  }

  /** What the user asks for: new recordings, and those to be done again. */
  const transcribeRecording = (id: string) => transcribe(id, false, '文字起こし中');

  /** Second pass over a finished live recording. */
  const refineRecording = (id: string) => transcribe(id, true, '精度を上げています');

  /** Recordings made before the model existed, and those the app was closed on, get processed as soon as possible. */
  function processPending() {
    if (!deps.asrReady()) return;
    for (const r of deps.getRecordings()) {
      if (r.unreadable || r.id === rec?.meta.id) continue;
      if (r.redo && r.redo.tries >= MAX_TRIES) {
        void deps.api.setStatus(r.id, r.segments.length ? 'done' : 'error', '途中で何度もアプリが終了しました').then(() => deps.api.setRedo(r.id, null));
        continue;
      }
      if (r.redo || r.status === 'pending' || r.status === 'transcribing') {
        void transcribe(r.id, true, r.segments.length ? '精度を上げています' : '文字起こし中', r.redo);
      }
    }
  }

  async function startRecording() {
    const btn = $('#rec');
    btn.setAttribute('disabled', '');
    try {
      if (!deps.isListening()) {
        deps.clearUserPaused();
        if (!(await deps.startListening())) {
          toast('音声を取得できないため録音できません', 5000);
          return;
        }
      }
      const { meta, clock } = await deps.api.begin(deps.getSettings().source);
      // No flush here: the utterance in progress joins the recording instead of being cut in half.
      deps.resetJoinerForRecording();
      rec = { meta, startSample: clock + deps.getAhead(), pending: 0, failed: null, liveOk: deps.asrReady() };
      btn.classList.add('on');
      btn.title = btn.querySelector('.lbl')!.textContent = '録音停止';
      if (deps.getView() !== 'live') deps.showView('live');
      deps.renderAsk();
    } catch (e) {
      toast('録音を開始できません: ' + ((e as Error).message || e), 6000);
    } finally {
      btn.removeAttribute('disabled');
      deps.renderStatus();
    }
  }

  async function stopRecording() {
    const r = rec!;
    const btn = $('#rec');
    btn.setAttribute('disabled', '');
    try {
      deps.flushAndRestartSegmenter(); // the last utterance still belongs to the recording
      rec = null;
      btn.classList.remove('on');
      btn.title = btn.querySelector('.lbl')!.textContent = '録音開始';
      deps.renderStatus();
      deps.renderAsk();
      const id = r.meta.id;
      let missing = '';
      try {
        const { missingSec } = await deps.api.end(id);
        if (missingSec >= 1) missing = `録音の最後の${fmtTime(missingSec)}は保存できませんでした。ディスクの空きを確認してください`;
        if (missing) toast(missing, 15000);
      } catch (e) {
        toast(`録音を最後まで保存できませんでした（${(e as Error)?.message ?? e}）。空きを作ってアプリを開き直すと、保存できた分を復元します`, 15000);
        return;
      }
      if (r.liveOk) {
        await deps.api.setStatus(id, 'transcribing');
        while (r.pending > 0) await new Promise((res) => setTimeout(res, 150));
        await deps.api.setStatus(id, r.failed ? 'error' : 'done', r.failed ?? undefined);
        // Live captions are cut short for speed; redo the whole recording with longer segments.
        if (!r.failed) void refineRecording(id);
      } else if (deps.asrReady()) {
        void transcribeRecording(id);
      }
      await deps.refreshList();
      if (missing) toast(missing, 15000);
      else toast('録音を保存しました（フォルダのアイコンから開けます）');
    } finally {
      btn.removeAttribute('disabled');
      deps.renderStatus();
    }
  }

  async function toggleRecording() {
    return rec ? stopRecording() : startRecording();
  }

  function onRecTrouble({ id, error }: { id: string; error: string | null }) {
    if (rec?.meta.id !== id) return;
    rec.trouble = error ?? undefined;
    if (error) void deps.api.attention?.();
    else toast('録音をまた保存できるようになりました', 5000);
    deps.renderAsk();
  }

  return {
    getRec: () => rec,
    getJobs: () => jobs,
    recordedSec,
    toggleRecording,
    startRecording,
    stopRecording,
    onRecTrouble,
    transcribeRecording,
    refineRecording,
    processPending,
  };
}
