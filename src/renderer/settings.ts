// Settings dialog, ASR model switching dialog, and interactive audio input test.
import type { Api, AsrStatus, DlState, MtStatus, Settings } from './types.js';
import type { LivePerfTracker } from './liveperf.js';
import {
  Capture,
  type CaptureSource,
  type MicProcessing,
  TestAudioBuffer,
  classifyCaptureError,
  encodeWav,
  listMics,
} from './audio.js';
import { $, gb, h, toast } from './dom.js';
import { mcpPrompt } from './prompt.js';
import { asrModelLabel, asrModelSize } from './modellabel.js';
import { DL_CANCELLED, isStuck, pct, progressText } from './status.js';

type ModelChoice = 'auto' | 'standard' | 'nano';
const MODEL_NAME = { standard: '標準モデル', nano: '軽量 nano モデル' } as const;
const MODEL_SIZE = { standard: '約 1.7GB', nano: '約 390MB' } as const;

export interface SettingsDeps {
  api: Api;
  getSettings: () => Settings;
  setSettingsState: (s: Settings) => void;
  getAsr: () => AsrStatus;
  setAsrState: (s: AsrStatus) => void;
  getMt: () => MtStatus;
  getDls: () => Record<DlState['kind'], DlState>;
  asrReady: () => boolean;
  micProcessing: () => MicProcessing;
  isRecording: () => boolean;
  isListening: () => boolean;
  isUserPaused: () => boolean;
  startListening: () => Promise<boolean>;
  stopListening: () => Promise<void>;
  startSpeakers: () => void;
  setSource: (src: CaptureSource) => Promise<void>;
  renderBar: () => void;
  renderStatus: () => void;
  renderLive: () => void;
  showDownloadHelp: (kind: DlState['kind']) => void;
  livePerf: LivePerfTracker;
}

export function createSettingsController(deps: SettingsDeps) {
  let modelDialog: { update(chosen?: boolean): void } | null = null;

  const inputTest = {
    cap: null as Capture | null,
    runId: 0,
    running: false,
    starting: false,
    source: 'system' as CaptureSource,
    buf: new TestAudioBuffer(),
    timer: 0,
    startedAt: 0,
    heardSpeech: false,
    pausedListener: false,
    audioUrl: null as string | null,
    dotClass: '',
    message: 'テストしたい音声ソースを選んで「テスト開始」を押してください。',
  };

  /** Ask before downloading another speech model, then show how far it is. `apply` starts it, `undo` goes back.
   *  Resolves to false when nothing was changed. The download goes on when the dialog is closed. */
  function changeModel(
    title: string,
    detail: string,
    yes: string,
    done: (chosen: boolean) => boolean,
    apply: () => Promise<unknown>,
    undo: () => Promise<unknown>,
  ): Promise<boolean> {
    return new Promise((resolve) => {
      let started = false, applied = false, stopped = false, chosen = false;
      const text = h('p', { class: 'muted' }, detail), fill = h('i', {}), bar = h('div', { class: 'dlprogress', hidden: true }, fill);
      const head = h('h2', {}, title), row = h('div', { class: 'row end' });
      const box = h('dialog', { class: 'ask model' }, h('div', { class: 'dlg' }, head, bar, text, row));
      const button = (label: string, onclick: () => unknown, cls = '') => h('button', { type: 'button', class: cls, onclick }, label);
      let shown = '';
      const buttons = (kind: string, ...b: HTMLElement[]) => { if (shown !== kind) { shown = kind; row.replaceChildren(...b); } };
      const stop = async () => { stopped = true; box.close(); await undo(); };
      const run = async () => {
        started = true;
        update();
        try { await apply(); applied = true; update(); }
        catch (e) { text.textContent = `切り替えられませんでした: ${(e as Error).message || e}`; buttons('failed', button('閉じる', () => box.close())); }
      };
      const update = (c = false) => {
        chosen ||= c;
        if (!started || !box.open) return;
        const d = deps.getDls().asr;
        if (applied && done(chosen)) { box.close(); return; }
        const loading = d.state === 'downloading' || d.state === 'retrying';
        bar.hidden = false;
        fill.style.width = `${d.state === 'done' ? 100 : loading ? pct(d) : 0}%`;
        if (d.state === 'error' && applied) {
          head.textContent = 'ダウンロードできませんでした';
          text.textContent = d.error ?? 'ネットワークを確認してください。';
          buttons('error', button('中止', stop), button('対処方法', () => deps.showDownloadHelp('asr')), button('再試行', () => deps.api.dlStart('asr'), 'primary'));
          return;
        }
        head.textContent = loading ? 'モデルをダウンロードしています' : 'モデルを準備しています';
        text.textContent = loading ? `${progressText(d)}\n終わると自動で切り替わります。閉じても裏で続きます。` : '読み込みや速さの測定をしています…';
        if (loading && isStuck(d)) buttons('stuck', button('中止', stop), button('対処方法', () => deps.showDownloadHelp('asr')), button('閉じて裏で続ける', () => box.close(), 'primary'));
        else buttons('progress', button('中止', stop), button('閉じて裏で続ける', () => box.close(), 'primary'));
      };
      buttons('confirm', button('キャンセル', () => box.close()), button(yes, run, 'primary'));
      box.addEventListener('close', () => { box.remove(); modelDialog = null; resolve(started && !stopped); });
      modelDialog = { update };
      document.body.append(box);
      box.showModal();
    });
  }

  /** The model picked in the settings. Going back to the model in use needs no download and no question. */
  async function pickAsrModel(want: ModelChoice, save: (p: Partial<Settings>) => Promise<void>) {
    const asr = deps.getAsr();
    const using = asr.state === 'no-model' ? null : asrModelSize(asr.modelPath);
    const apply = async () => {
      await save(want === 'auto' ? { asrAuto: true } : { asrModel: want });
      deps.livePerf.reset();
      deps.renderLive();
    };
    if (deps.getSettings().modelPath || (want !== 'auto' && want === using)) {
      await apply();
    } else {
      // Without a model to go back to, stopping only stops the download.
      const undo = () => (using ? save({ asrModel: using }) : deps.api.dlCancel('asr'));
      await changeModel(
        want === 'auto' ? 'この PC に合うモデルを自動で選びますか？' : `${MODEL_NAME[want]}に切り替えますか？`,
        want === 'auto'
          ? `速さを測って選びます。必要なモデルだけをダウンロードします（標準 ${MODEL_SIZE.standard}、軽量 nano ${MODEL_SIZE.nano}）。`
          : `${MODEL_SIZE[want]}をダウンロードします。${using ? '終わるまでは今のモデルで字幕を続け、切り替わった後に今のモデルを削除します。' : ''}`,
        want === 'auto' ? '自動で選ぶ' : 'ダウンロードして切り替え',
        (chosen) => {
          const cur = deps.getAsr();
          return want === 'auto' ? chosen : cur.state !== 'no-model' && asrModelSize(cur.modelPath) === want;
        },
        apply,
        undo,
      );
    }
    const s = deps.getSettings();
    ($('#s-asr-model') as HTMLSelectElement).value = s.asrAuto ? 'auto' : s.asrModel;
  }

  function renderSettingsStatus() {
    const settings = deps.getSettings();
    const asr = deps.getAsr();
    const mt = deps.getMt();
    const dls = deps.getDls();
    const ms = document.getElementById('m-status');
    if (ms) {
      const d = dls.asr;
      ms.textContent = asr.state === 'no-model'
        ? (d.state === 'downloading' ? `ダウンロード中 ${pct(d)}%（${gb(d.got)} / ${gb(d.total)} GB）` : 'モデルがありません')
        : `${asrModelLabel(asr.modelPath)}\n${asr.modelPath}\n状態: ${asr.state}${asr.device ? ` / ${asr.device}` : ''}${asr.error ? `\n${asr.error}` : ''}`
          + (d.state === 'downloading' ? `\n${settings.asrModel === 'nano' ? '軽量 nano' : '標準'}モデルをダウンロード中 ${pct(d)}%（終わると自動で切り替え、使わないモデルは削除）` : '')
          + (d.state === 'retrying' ? `\nダウンロード: ${progressText(d)}` : d.state === 'error' && d.error !== DL_CANCELLED ? `\nダウンロードできませんでした: ${d.error ?? ''}` : '');
    }
    const ts = document.getElementById('t-status');
    if (ts) {
      const d = dls.mt;
      ts.textContent = mt.state === 'off' ? 'オフ（上部の「翻訳」で言語を選ぶと有効になります）'
        : d.state === 'downloading' ? `ダウンロード中 ${pct(d)}%`
        : mt.state === 'no-model' ? 'モデルがありません'
        : `${mt.modelPath}\n状態: ${mt.state}${mt.gpu ? ` / ${mt.gpu}` : ''}${mt.error ? `\n${mt.error}` : ''}\nライセンス: Apache-2.0（Tencent Hy-MT3）`;
    }
  }

  async function refreshMicList(selectedId = deps.getSettings().micDeviceId) {
    const micSel = $('#s-mic') as HTMLSelectElement;
    micSel.replaceChildren(h('option', { value: '' }, '既定のマイク'));
    try {
      for (const d of await listMics()) {
        if (d.deviceId !== 'default') micSel.append(h('option', { value: d.deviceId }, d.label || 'マイク'));
      }
    } catch { /* ignore */ }
    micSel.value = selectedId;
  }

  function clearInputTestAudio() {
    const audio = $('#t-audio') as HTMLAudioElement;
    audio.pause();
    audio.removeAttribute('src');
    audio.hidden = true;
    if (inputTest.audioUrl) {
      URL.revokeObjectURL(inputTest.audioUrl);
      inputTest.audioUrl = null;
    }
  }

  function renderInputTest() {
    const btn = $('#t-toggle') as HTMLButtonElement;
    const applyBtn = $('#t-apply') as HTMLButtonElement;
    const srcSel = $('#t-source') as HTMLSelectElement;
    srcSel.value = inputTest.source;
    btn.disabled = inputTest.starting;
    btn.textContent = inputTest.running ? 'テスト停止' : inputTest.starting ? '開始中…' : 'テスト開始';
    btn.classList.toggle('primary', !inputTest.running);
    applyBtn.hidden = inputTest.source === deps.getSettings().source;
    $('#t-dot').className = `sdot ${inputTest.dotClass}`;
    $('#t-msg').textContent = inputTest.message;
    if (!inputTest.running) {
      $('#t-meter i').style.width = '0%';
      $('#t-peak').textContent = '0%';
    }
  }

  function tickInputTest() {
    if (!inputTest.running || !inputTest.cap) return;
    const lvl = Math.min(100, Math.round(Math.sqrt(inputTest.cap.level) * 110));
    $('#t-meter i').style.width = `${lvl}%`;
    $('#t-peak').textContent = `${lvl}%`;
    if (inputTest.cap.level > 0.008) inputTest.heardSpeech = true;
    if (inputTest.heardSpeech) {
      inputTest.dotClass = 'ok';
      inputTest.message = '音声を検出しています（テスト停止で再生確認できます）';
    } else if (Date.now() - inputTest.startedAt > 3000) {
      inputTest.dotClass = 'warn';
      inputTest.message = inputTest.source === 'mic'
        ? '音声が検出されません。マイクのミュートやデバイス選択を確認してください。'
        : inputTest.source === 'mix'
          ? '音声が検出されません。マイクまたは PC の再生状態を確認してください。'
          : '音声が検出されません。PC で音声を再生し、既定の再生デバイスになっているか確認してください。';
    } else {
      inputTest.dotClass = 'warn';
      inputTest.message = '入力を確認しています… 声を出すか PC で音声を再生してください。';
    }
    $('#t-dot').className = `sdot ${inputTest.dotClass}`;
    $('#t-msg').textContent = inputTest.message;
  }

  async function startInputTest() {
    if (inputTest.running || inputTest.starting) return;
    if (deps.isRecording()) {
      inputTest.dotClass = 'warn';
      inputTest.message = '録音中は入力テストを開始できません（録音停止後に実行してください）。';
      renderInputTest();
      return;
    }
    const runId = ++inputTest.runId;
    inputTest.starting = true;
    inputTest.heardSpeech = false;
    inputTest.buf.clear();
    clearInputTestAudio();
    inputTest.dotClass = 'warn';
    inputTest.message = '入力テストを開始しています…';
    renderInputTest();

    const src = inputTest.source;
    const usesSystem = src === 'system' || src === 'mix';
    try {
      if (deps.isListening()) {
        inputTest.pausedListener = true;
        await deps.stopListening();
      }
      if (usesSystem && deps.api.platform === 'darwin') {
        const access = await deps.api.screenAccess();
        if (access === 'denied' || access === 'restricted') {
          const permErr = new Error('macOS の「画面とシステムオーディオの収録」で Enaga を許可してください（許可した後はアプリの再起動が必要です）');
          permErr.name = 'NotAllowedError';
          throw permErr;
        }
      }
      const cap = new Capture((pcm) => { inputTest.buf.push(pcm); });
      cap.onEnded = () => {
        if (inputTest.cap === cap) void stopInputTest({ overrideMsg: '音声入力が途中で終了しました。', overrideDot: 'err' });
      };
      await cap.start(src, deps.getSettings().micDeviceId, deps.api.platform, deps.micProcessing());
      if (inputTest.runId !== runId) {
        await cap.stop();
        return;
      }
      inputTest.cap = cap;
      inputTest.running = true;
      inputTest.startedAt = Date.now();
      if (src === 'mic' || src === 'mix') void refreshMicList();
      clearInterval(inputTest.timer);
      inputTest.timer = window.setInterval(tickInputTest, 80);
      tickInputTest();
    } catch (e) {
      if (inputTest.runId === runId) {
        const info = classifyCaptureError(e, src === 'mic' ? 'mic' : 'system', deps.api.platform);
        inputTest.dotClass = 'err';
        inputTest.message = info.message;
      }
      if (inputTest.pausedListener) {
        inputTest.pausedListener = false;
        if (!deps.isUserPaused() && deps.asrReady()) void deps.startListening();
      }
    } finally {
      if (inputTest.runId === runId) inputTest.starting = false;
      renderInputTest();
    }
  }

  async function stopInputTest(opts: { overrideMsg?: string; overrideDot?: string; keepPaused?: boolean } = {}) {
    inputTest.runId++;
    inputTest.starting = false;
    clearInterval(inputTest.timer);
    const cap = inputTest.cap;
    inputTest.cap = null;
    inputTest.running = false;
    await cap?.stop();

    if (inputTest.buf.length > 0) {
      clearInputTestAudio();
      const wav = encodeWav(inputTest.buf.toFloat32Array());
      inputTest.audioUrl = URL.createObjectURL(new Blob([wav as BlobPart], { type: 'audio/wav' }));
      const audio = $('#t-audio') as HTMLAudioElement;
      audio.src = inputTest.audioUrl;
      audio.hidden = false;
    }

    if (opts.overrideMsg) {
      inputTest.dotClass = opts.overrideDot ?? 'warn';
      inputTest.message = opts.overrideMsg;
    } else if (inputTest.buf.length > 0) {
      inputTest.dotClass = inputTest.heardSpeech ? 'ok' : 'warn';
      inputTest.message = inputTest.heardSpeech
        ? 'テスト完了：音声を検出しました（下のプレイヤーで再生確認できます）。'
        : 'テスト完了：有効な音声は検出されませんでした（再生またはデバイス設定を確認してください）。';
    } else {
      inputTest.dotClass = '';
      inputTest.message = 'テストを停止しました。';
    }
    renderInputTest();

    if (inputTest.pausedListener && !opts.keepPaused) {
      inputTest.pausedListener = false;
      if (!deps.isUserPaused() && deps.asrReady()) void deps.startListening();
    }
  }

  const pages = ['general', 'test', 'outside', 'more', 'models'] as const;
  function selectPage(page: typeof pages[number]) {
    if (page !== 'test' && !$('#s-test').hidden) {
      if (inputTest.running || inputTest.starting) void stopInputTest();
      if (inputTest.audioUrl) ($('#t-audio') as HTMLAudioElement).pause();
    }
    for (const key of pages) {
      $('#s-' + key).hidden = key !== page;
      $('#tab-' + key).setAttribute('aria-pressed', String(key === page));
    }
  }

  async function openSettings(details = false) {
    const settings = deps.getSettings();
    selectPage(details ? 'more' : 'general');
    ($('#s-proxy') as HTMLInputElement).value = settings.proxy;
    $('#s-proxy-err').hidden = true;
    const backendSel = $('#s-backend') as HTMLSelectElement;
    backendSel.value = backendSel.querySelector(`option[value="${settings.backend}"]`) ? settings.backend : 'auto';
    ($('#s-asr-model') as HTMLSelectElement).value = settings.asrAuto ? 'auto' : settings.asrModel;
    ($('#s-threads') as HTMLInputElement).value = String(settings.threads);
    ($('#s-speakers') as HTMLInputElement).checked = settings.splitSpeakers;
    const outside = await deps.api.outsideInfo?.();
    $('#tab-outside').hidden = !outside;
    $('#s-outside-no').hidden = !outside?.forbidden;
    ($('#s-outside-on') as HTMLInputElement).checked = settings.outsideAccess && !outside?.forbidden;
    ($('#s-outside-on') as HTMLInputElement).disabled = !!outside?.forbidden;
    $('#s-outside-how').hidden = !settings.outsideAccess || !!outside?.forbidden;
    await refreshMicList();
    ($('#s-mic-ns') as HTMLInputElement).checked = settings.micNoiseSuppression;
    ($('#s-mic-agc') as HTMLInputElement).checked = settings.micAutoGain;
    $('#s-audio-note').textContent = deps.api.platform === 'darwin'
      ? '「両方」は会議向けで、PC音声を優先し自分が話していない間のマイク音声を自動カットします。macOS では「画面とシステムオーディオの収録」の許可が必要です。'
      : '「PC音声」は既定の再生デバイスから直接取り込みます。「両方」は会議向けで、PC音声を優先し自分が話していない間のマイク音声を自動カットします。';
    inputTest.source = settings.source;
    inputTest.dotClass = '';
    inputTest.message = 'テストしたい音声ソースを選んで「テスト開始」を押してください。';
    clearInputTestAudio();
    renderInputTest();
    renderSettingsStatus();
    ($('#settings') as HTMLDialogElement).showModal();
    deps.api.asrDevices().then((d) => ($('#devices').textContent = d.join('\n')));
  }

  function bindSettings() {
    for (const page of pages) {
      $('#tab-' + page).addEventListener('click', () => selectPage(page));
    }
    const save = async (p: Partial<Settings>) => {
      deps.setSettingsState(await deps.api.setSettings(p));
      deps.setAsrState(await deps.api.asrStatus());
      renderSettingsStatus();
      deps.renderStatus();
    };
    $('#s-asr-model').addEventListener('change', async (e) => {
      await pickAsrModel((e.target as HTMLSelectElement).value as ModelChoice, save);
    });
    $('#s-backend').addEventListener('change', (e) => save({ backend: (e.target as HTMLSelectElement).value as Settings['backend'] }));
    $('#s-threads').addEventListener('change', (e) => save({ threads: Math.max(0, parseInt((e.target as HTMLInputElement).value) || 0) }));
    // Enter would close the settings, and with them the message about a wrong address.
    $('#s-proxy').addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); (e.target as HTMLElement).blur(); } });
    $('#s-proxy').addEventListener('change', async (e) => {
      const input = e.target as HTMLInputElement, err = $('#s-proxy-err');
      err.hidden = true;
      try { await save({ proxy: input.value }); input.value = deps.getSettings().proxy; }
      catch (x) { err.textContent = (x as Error).message || String(x); err.hidden = false; }
    });
    $('#s-outside-on').addEventListener('change', async (e) => {
      await save({ outsideAccess: (e.target as HTMLInputElement).checked });
      $('#s-outside-how').hidden = !deps.getSettings().outsideAccess;
    });
    const copyForMcp = async (text: (command: string) => string, then: string) => {
      const { command } = await deps.api.outsideInfo!();
      // Opened from the disk image, it would be gone once that is ejected.
      if (/^\/Volumes\/|\/AppTranslocation\//.test(command)) {
        toast('先に Enaga を「アプリケーション」フォルダに入れて、そこから開き直してください', 8000);
        return;
      }
      await navigator.clipboard.writeText(text(command));
      toast(then, 6000);
    };
    $('#s-outside-ask').addEventListener('click', () => copyForMcp(mcpPrompt, 'コピーしました。つなぎたい AI アプリに貼り付けて送ってください'));
    $('#s-outside-copy').addEventListener('click', () => copyForMcp(
      (command) => JSON.stringify({ mcpServers: { enaga: { command, args: ['mcp'] } } }, null, 2),
      'コピーしました。すでに MCP の設定があるときは、enaga の部分だけを足してください',
    ));
    $('#s-speakers').addEventListener('change', async (e) => {
      await save({ splitSpeakers: (e.target as HTMLInputElement).checked });
      deps.startSpeakers();
    });
    // A mic setting only takes effect when capture restarts: restart whichever mic capture is running.
    const saveMic = async (p: Partial<Settings>) => {
      await save(p);
      const src = deps.getSettings().source;
      if (inputTest.running && (inputTest.source === 'mic' || inputTest.source === 'mix')) {
        await stopInputTest({ keepPaused: true });
        await startInputTest();
      } else if ((src === 'mic' || src === 'mix') && deps.isListening()) {
        await deps.stopListening();
        await deps.startListening();
      }
    };
    $('#s-mic').addEventListener('change', (e) => saveMic({ micDeviceId: (e.target as HTMLSelectElement).value }));
    $('#s-mic-ns').addEventListener('change', (e) => saveMic({ micNoiseSuppression: (e.target as HTMLInputElement).checked }));
    $('#s-mic-agc').addEventListener('change', (e) => saveMic({ micAutoGain: (e.target as HTMLInputElement).checked }));
    $('#t-source').addEventListener('change', async (e) => {
      inputTest.source = (e.target as HTMLSelectElement).value as CaptureSource;
      renderInputTest();
      if (inputTest.running) {
        await stopInputTest({ keepPaused: true });
        await startInputTest();
      }
    });
    $('#t-toggle').addEventListener('click', () => (inputTest.running ? stopInputTest() : startInputTest()));
    $('#t-apply').addEventListener('click', async () => {
      if (inputTest.running || inputTest.pausedListener) {
        deps.setSettingsState(await deps.api.setSettings({ source: inputTest.source }));
        deps.renderBar();
        renderInputTest();
      } else {
        await deps.setSource(inputTest.source);
        renderInputTest();
      }
      toast('音声ソースを切り替えました');
    });
    $('#t-audio').addEventListener('play', () => { if (inputTest.running) void stopInputTest(); });
    $('#settings').addEventListener('close', () => {
      clearInputTestAudio();
      if (inputTest.running || inputTest.starting || inputTest.pausedListener) void stopInputTest();
    });
    $('#m-pick').addEventListener('click', async () => {
      if (await deps.api.pickModel()) {
        deps.setSettingsState(await deps.api.getSettings());
        deps.setAsrState(await deps.api.asrStatus());
        renderSettingsStatus();
        deps.renderStatus();
      }
    });
    $('#m-dir').addEventListener('click', () => deps.api.openModelsDir());
    $('#m-dl').addEventListener('click', () => deps.api.dlStart('asr', true));
  }

  return {
    openSettings,
    bindSettings,
    renderSettingsStatus,
    updateModelDialog: (chosen?: boolean) => modelDialog?.update(chosen),
    isModelDialogOpen: () => modelDialog !== null,
  };
}
