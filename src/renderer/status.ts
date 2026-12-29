// Footer status bar, model download progress bar, and download troubleshooting dialog.
import type { Api, AsrStatus, DlState, MtStatus, Settings } from './types.js';
import type { LivePerfTracker } from './liveperf.js';
import { $, fmtTime, gb, h, toast, VC_REDIST_URL } from './dom.js';

export const DL_LABEL = {
  asr: '音声認識モデル',
  mt: '翻訳モデル',
  spk: '話し手を聞き分けるモデル',
  ocrfind: '画面の文字を読むモデル（1/2）',
  ocr: '画面の文字を読むモデル（2/2）',
} as const;

export const DL_CANCELLED = 'キャンセルしました'; // download.rs

const MODEL_FILE = {
  asr: { standard: 'cohere-transcribe-2.0-Q5_K_M.gguf', nano: 'cohere-transcribe-2.0-nano-Q5_K_M.gguf' },
  mt: 'Hy-MT3-1.8B-Q4_K_M.gguf',
  spk: 'Nemotron-3-Diarization-Q8_0.gguf',
  ocr: 'inference.onnx',
  ocrfind: 'inference.onnx',
} as const;

export const pct = (d: DlState) => (d.total ? Math.floor((d.got / d.total) * 100) : 0);

/** The first failure is often over by the next attempt; from the second on, say why and what can be done. */
export const isStuck = (d: DlState) =>
  (d.state === 'error' && d.error !== DL_CANCELLED) || (d.state === 'retrying' && (d.attempt ?? 1) >= 2);

export function progressText(d: DlState): string {
  if (d.state === 'retrying') return `${d.error && isStuck(d) ? `${d.error}。` : ''}接続し直しています（${d.attempt ?? 1}回目）`;
  if (!d.total) return '接続しています…';
  const left = d.bytesPerSec > 0 ? (d.total - d.got) / d.bytesPerSec : 0;
  return `${pct(d)}% · ${gb(d.got)} / ${gb(d.total)} GB · ${(d.bytesPerSec / 1e6).toFixed(1)} MB/s`
    + (left >= 60 ? ` · 残り約${Math.round(left / 60)}分` : left > 0 ? ' · 残り1分以内' : '');
}

export interface JobProgress {
  done: number;
  total: number;
  label: string;
}

export interface ListenerSnapshot {
  running: boolean;
  starting: boolean;
  needsPermission: boolean;
  error: string;
  pending: number;
  resting: boolean;
}

export interface StatusDeps {
  api: Api;
  getSettings: () => Settings;
  getAsr: () => AsrStatus;
  getMt: () => MtStatus;
  getDls: () => Record<DlState['kind'], DlState>;
  asrReady: () => boolean;
  srcName: () => string;
  isRecording: () => boolean;
  recordedSec: () => number;
  getJobs: () => Map<string, JobProgress>;
  getListener: () => ListenerSnapshot;
  livePerf: LivePerfTracker;
  isInitialLiveSetup: () => boolean;
  isModelDialogOpen: () => boolean;
  onAfterRender: () => void;
  openSettings: (details?: boolean) => Promise<void>;
  resumeListening: (resetRetries?: boolean) => void;
  pauseListening: () => void;
}

export function createStatusController(deps: StatusDeps) {
  const helpOffered = new Set<DlState['kind']>();
  let downloadHelp: { kind: DlState['kind']; update(): void } | null = null;
  let lastLagState = false;
  let lastMtSkipState = false;

  /** Why a model cannot be downloaded, and the two ways out: the browser, or a proxy. */
  function showDownloadHelp(kind: DlState['kind']) {
    if (downloadHelp) return;
    helpOffered.add(kind);
    const dls = deps.getDls();
    const why = h('p', {}), detail = h('pre', { class: 'errdetail' }), state = h('p', { class: 'muted small' });
    const button = (label: string, onclick: () => unknown, cls = '') => h('button', { type: 'button', class: cls, onclick }, label);
    const failed = (e: unknown) => toast((e as Error).message || String(e), 6000);
    // The name in the address counts: an organisation may offer other files.
    const file = () =>
      /^URL: \S*\/([^\s/?]+)/m.exec(dls[kind].detail ?? '')?.[1]
      ?? (kind === 'asr' ? MODEL_FILE.asr[deps.getSettings().asrModel] : MODEL_FILE[kind]);
    const box: HTMLDialogElement = h('dialog', { class: 'ask help' }, h('div', { class: 'dlg' },
      h('h2', {}, `${DL_LABEL[kind]}をダウンロードできません`), why,
      h('h3', {}, '方法 1：ブラウザでダウンロードする（おすすめ）'),
      h('ol', {},
        h('li', {}, button('ブラウザでダウンロード', () => deps.api.dlOpenInBrowser(kind).catch(failed), 'primary'), h('small', {}, `Hugging Face から ${file()}`)),
        h('li', {}, button('保存先フォルダを開く', () => deps.api.openModelsDir().catch(failed)), h('small', {}, 'ダウンロードが終わったファイルをここに入れる')),
        h('li', {}, button('入れたファイルを確認', () => { state.textContent = '確認しています…'; void deps.api.dlStart(kind); }), h('small', {}, '見つかれば、そのまま使えます'))),
      state,
      h('h3', {}, '方法 2：会社や学校のネットワークなら'),
      h('p', { class: 'muted small' }, '管理者にプロキシのアドレスを聞いて入力してください。'),
      button('プロキシを設定', () => { box.close(); void deps.openSettings(true).then(() => $('#s-proxy').focus()); }),
      h('h3', {}, 'エラーの内容（検索や ChatGPT での質問に使えます）'), detail,
      h('div', { class: 'row end' },
        button('エラーをコピー', () => navigator.clipboard.writeText(detail.textContent ?? '').then(() => { state.textContent = 'エラーをコピーしました'; }, failed)),
        button('閉じる', () => box.close()))));
    const update = () => {
      const d = deps.getDls()[kind];
      if (d.state === 'done' || (d.state === 'downloading' && d.got > 0 && d.bytesPerSec > 0)) {
        box.close();
        toast(d.state === 'done' ? `${DL_LABEL[kind]}の準備ができました` : 'つながりました。ダウンロードを続けます');
        return;
      }
      if (d.error) why.textContent = `${d.error}。`;
      if (d.detail) detail.textContent = d.detail;
      if (d.state === 'error') state.textContent = '自動の再接続は止まっています。「入れたファイルを確認」を押すと、もう一度試します。';
      else if (d.state === 'retrying' && !/コピー/.test(state.textContent ?? '')) state.textContent = `裏で接続し直しています（${d.attempt ?? 1}回目）。ファイルを入れると自動で気づきます。`;
    };
    box.addEventListener('close', () => { box.remove(); downloadHelp = null; });
    downloadHelp = { kind, update };
    document.body.append(box);
    update();
    if (box.isConnected) box.showModal();
  }

  /** Every model being downloaded, on every screen. The first one has the large display of renderEmpty() instead. */
  function renderDownloads() {
    const box = $('#dlbar');
    const setup = deps.isInitialLiveSetup();
    const dls = deps.getDls();
    const rows = (['asr', 'mt', 'spk', 'ocrfind', 'ocr'] as const)
      .filter((k) => !(k === 'asr' && setup))
      .map((k) => dls[k])
      .filter((d) => d.state === 'downloading' || d.state === 'retrying' || (d.state === 'error' && d.error !== DL_CANCELLED));
    box.hidden = !rows.length;
    box.replaceChildren(...rows.map((d) => {
      const name = DL_LABEL[d.kind];
      if (d.state === 'error') {
        return h('div', { class: 'dl' }, h('span', { class: 'err' }, `${name}をダウンロードできませんでした: ${d.error ?? ''}`),
          h('a', { onclick: () => deps.api.dlStart(d.kind) }, '再試行'), h('a', { onclick: () => showDownloadHelp(d.kind) }, '対処方法'));
      }
      const more = progressText(d);
      return h('div', { class: 'dl' }, h('span', {}, `${name}をダウンロード中`),
        h('span', { class: 'track' }, h('i', { style: `width:${pct(d)}%` })), h('span', {}, more),
        isStuck(d) && h('a', { onclick: () => showDownloadHelp(d.kind) }, '対処方法'));
    }));
  }

  function renderStatus() {
    const settings = deps.getSettings();
    const asr = deps.getAsr();
    const dls = deps.getDls();
    const listener = deps.getListener();
    const dot = $('#sdot'), text = $('#stext'), time = $('#rec-time');
    time.hidden = !deps.isRecording();
    time.textContent = deps.isRecording() ? fmtTime(deps.recordedSec()) : '';
    $('#smeter').hidden = !listener.running;
    text.replaceChildren();
    const set = (cls: string, msg: string, link?: [string, () => void]) => {
      dot.className = `sdot ${cls}`;
      text.append(msg);
      if (link) text.append(h('a', { onclick: link[1] }, link[0]));
    };
    const d = dls.asr;
    if (deps.isRecording()) set('rec', '録音中');
    else if (d.state === 'downloading' && !deps.asrReady()) set('warn', `音声認識モデルを準備中 ${pct(d)}%`);
    else if (d.state === 'retrying' && !deps.asrReady()) set('warn', `接続を再試行しています（${d.attempt}回目）…`);
    else if (d.state === 'error' && !deps.asrReady()) set('err', `モデルの取得に失敗: ${d.error ?? ''}`, ['再試行', () => deps.api.dlStart('asr')]);
    else if (asr.state === 'no-model') set('err', '音声認識モデルがありません', ['ダウンロード', () => deps.api.dlStart('asr')]);
    else if (asr.state === 'loading') set('warn', 'モデルを読み込み中…');
    else if (asr.state === 'error' && /Visual C\+\+/.test(asr.error ?? '')) {
      set('err', 'Visual C++ ランタイムが必要です', ['ダウンロード', () => { window.open(VC_REDIST_URL); }]);
    }
    else if (asr.state === 'error') set('err', 'モデル読込エラー', ['詳細', () => void deps.openSettings(true)]);
    else if (listener.needsPermission) set('err', 'スピーカー音声の収録が許可されていません', ['設定を開く', () => deps.api.openScreenSettings()]);
    else if (listener.error) set('err', `${deps.srcName()}の音声を取得できません`, ['再試行', () => deps.resumeListening(true)]);
    else if (listener.starting) set('warn', '起動中…');
    else if (listener.running) {
      const [job, ...others] = deps.getJobs().values();
      const doing = job && job.label + (job.total ? ` ${job.done}/${job.total}` : '') + (others.length ? `（ほか${others.length}件）` : '');
      const now = Date.now();
      const lagging = deps.livePerf.isLagging(listener.pending, now);
      const mtSkipped = settings.translateTo !== 'off' && deps.livePerf.isMtSkippedRecently(now);
      lastLagState = lagging;
      lastMtSkipState = mtSkipped;
      if (lagging) {
        set('warn', (job ? `実行中 · 字幕が遅延中 · ${doing}` : '実行中 · 字幕が遅延中'), ['一時停止', deps.pauseListening]);
      } else if (mtSkipped) {
        set('ok', (job ? `実行中 · 認識優先中 · ${doing}` : '実行中 · 認識を優先中（一部翻訳を省略）'), ['一時停止', deps.pauseListening]);
      } else {
        set('ok', (job ? `実行中 · ${doing}` : '実行中'), ['一時停止', deps.pauseListening]);
      }
    }
    else if (listener.resting) set('', '使われていないため休止中', ['再開', () => deps.resumeListening(false)]);
    else set('', '一時停止中', ['再開', () => deps.resumeListening(false)]);

    renderDownloads();
    deps.onAfterRender();
  }

  function syncOnTick(now: number) {
    const listener = deps.getListener();
    const lagging = deps.livePerf.isLagging(listener.pending, now);
    const mtSkipped = deps.getSettings().translateTo !== 'off' && deps.livePerf.isMtSkippedRecently(now);
    if (deps.isRecording() || lagging !== lastLagState || mtSkipped !== lastMtSkipState) {
      renderStatus();
    }
  }

  function onDownloadProgress(d: DlState) {
    if (downloadHelp?.kind === d.kind) {
      downloadHelp.update();
    } else if (
      d.kind === 'asr'
      && isStuck(d)
      && !deps.asrReady()
      && !helpOffered.has('asr')
      && !deps.isModelDialogOpen()
      && !deps.isRecording()
    ) {
      // Nothing works without a speech model, so say so once unasked. For the others there is the link.
      showDownloadHelp('asr');
    }
  }

  return {
    renderStatus,
    syncOnTick,
    showDownloadHelp,
    onDownloadProgress,
  };
}
