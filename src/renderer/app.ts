// Main window entry point: wires top-level state, toolbar controls, IPC event subscriptions, and controllers.
import type { AsrStatus, DlState, MtStatus, Settings } from './types.js';
import type { CaptureSource } from './audio.js';
import { ensureApi } from './bridge.js';
import { $, closePopup, popup, toast } from './dom.js';
import { languageAfterTargetChange, targetAfterLanguageChange } from './langpair.js';
import { createLibraryController } from './library.js';
import { createLiveController } from './live.js';
import { createRecordingController } from './recording.js';
import { createSettingsController } from './settings.js';
import { createStatusController } from './status.js';

const api = ensureApi();

let settings: Settings;
let asr: AsrStatus = { state: 'idle', modelPath: null };
let mt: MtStatus = { state: 'off', modelPath: null };
const dls: Record<DlState['kind'], DlState> = {
  spk: { kind: 'spk', state: 'idle', got: 0, total: 0, bytesPerSec: 0 },
  asr: { kind: 'asr', state: 'idle', got: 0, total: 0, bytesPerSec: 0 },
  mt: { kind: 'mt', state: 'idle', got: 0, total: 0, bytesPerSec: 0 },
  ocr: { kind: 'ocr', state: 'idle', got: 0, total: 0, bytesPerSec: 0 },
  ocrfind: { kind: 'ocrfind', state: 'idle', got: 0, total: 0, bytesPerSec: 0 },
};

const asrReady = () => asr.state !== 'no-model';
const srcName = () => (settings.source === 'mic' ? 'マイク' : settings.source === 'mix' ? 'マイク+PC音声' : 'PC音声');
const micProcessing = () => ({ noiseSuppression: settings.micNoiseSuppression, autoGainControl: settings.micAutoGain });

// ---------------- controllers ----------------
const live: ReturnType<typeof createLiveController> = createLiveController({
  api,
  getSettings: () => settings,
  setSettingsState: (s) => { settings = s; },
  getAsr: () => asr,
  setAsrState: (s) => { asr = s; },
  getMt: () => mt,
  getDls: () => dls,
  asrReady,
  srcName,
  micProcessing,
  getRec: () => recording.getRec(),
  recordedSec: () => recording.recordedSec(),
  stopRecording: () => recording.stopRecording(),
  getView: () => library.getView(),
  setSource: (src) => setSource(src),
  renderStatus: () => status.renderStatus(),
  syncStatusOnTick: (now) => status.syncOnTick(now),
  renderSettingsStatus: () => settingsCtrl.renderSettingsStatus(),
  showDownloadHelp: (kind) => status.showDownloadHelp(kind),
});

const recording: ReturnType<typeof createRecordingController> = createRecordingController({
  api,
  getSettings: () => settings,
  asrReady,
  getSample: () => live.getSample(),
  getAhead: () => live.getAhead(),
  isListening: () => live.isRunning(),
  clearUserPaused: () => live.clearUserPaused(),
  startListening: () => live.startListening(),
  resetJoinerForRecording: () => live.resetJoinerForRecording(),
  flushAndRestartSegmenter: () => live.flushAndRestartSegmenter(),
  getRecordings: () => library.getRecordings(),
  getView: () => library.getView(),
  showView: (v) => library.showView(v),
  refreshList: () => library.refreshList(),
  renderList: () => library.renderList(),
  refreshDetail: (id) => library.refreshDetail(id),
  renderStatus: () => status.renderStatus(),
  renderAsk: () => { live.renderAsk(); live.renderLive(); },
});

const library: ReturnType<typeof createLibraryController> = createLibraryController({
  api,
  getSettings: () => settings,
  getMt: () => mt,
  asrReady,
  getActiveRecordingId: () => recording.getRec()?.meta.id ?? null,
  getJobs: () => recording.getJobs(),
  transcribeRecording: (id) => recording.transcribeRecording(id),
  renderStatus: () => status.renderStatus(),
});

const status: ReturnType<typeof createStatusController> = createStatusController({
  api,
  getSettings: () => settings,
  getAsr: () => asr,
  getMt: () => mt,
  getDls: () => dls,
  asrReady,
  srcName,
  isRecording: () => recording.getRec() !== null,
  recordedSec: () => recording.recordedSec(),
  getJobs: () => recording.getJobs(),
  getListener: () => live.getSnapshot(),
  livePerf: live.livePerf,
  isInitialLiveSetup: () => !asrReady() && library.getView() === 'live' && !live.hasContent(),
  isModelDialogOpen: () => settingsCtrl.isModelDialogOpen(),
  onAfterRender: () => settingsCtrl.updateModelDialog(),
  openSettings: (details) => settingsCtrl.openSettings(details),
  resumeListening: (resetRetries) => live.resumeListening(resetRetries),
  pauseListening: () => { void live.pauseListening(); },
});

const settingsCtrl: ReturnType<typeof createSettingsController> = createSettingsController({
  api,
  getSettings: () => settings,
  setSettingsState: (s) => { settings = s; },
  getAsr: () => asr,
  setAsrState: (s) => { asr = s; },
  getMt: () => mt,
  getDls: () => dls,
  asrReady,
  micProcessing,
  isRecording: () => recording.getRec() !== null,
  isListening: () => live.isRunning(),
  isUserPaused: () => live.isUserPaused(),
  startListening: () => live.startListening(),
  stopListening: () => live.stopListening(),
  startSpeakers: () => live.startSpeakers(),
  setSource: (src) => setSource(src),
  renderBar: () => renderBar(),
  renderStatus: () => status.renderStatus(),
  renderLive: () => live.renderLive(),
  showDownloadHelp: (kind) => status.showDownloadHelp(kind),
  livePerf: live.livePerf,
});

// ---------------- top bar ----------------
function renderBar() {
  for (const [id, source] of [['sys', 'system'], ['mic', 'mic'], ['mix', 'mix']]) {
    const button = $('#src-' + id);
    button.classList.toggle('on', settings.source === source);
    button.setAttribute('aria-pressed', String(settings.source === source));
  }
  ($('#lang') as HTMLSelectElement).value = settings.language;
  ($('#tr') as HTMLSelectElement).value = settings.translateTo;
  $('#tr').parentElement!.classList.toggle('active', settings.translateTo !== 'off');
}

/** Switch live audio source (system output / mic / mic + system). Restarts capture while keeping any active recording open. */
async function setSource(src: CaptureSource) {
  if (settings.source === src) return;
  settings = await api.setSettings({ source: src });
  renderBar();
  if (live.isRunning() || recording.getRec() || (!live.isUserPaused() && asrReady())) {
    await live.stopListening();
    live.resetRetries();
    await live.startListening();
  } else {
    live.renderLive();
  }
}

const optionLabel = (sel: string, value: string) =>
  ((($(sel) as HTMLSelectElement).querySelector(`option[value="${value}"]`)?.textContent) ?? value).replace(/^→\s*/, '');

async function setTranslate(to: string) {
  const prev = settings.translateTo;
  // Translating into the language being spoken does nothing: move the spoken language instead.
  const lang = languageAfterTargetChange(settings.language, prev, to);
  if (lang) settings = await api.setSettings({ language: lang });
  settings = await api.mtSetTarget(to);
  mt = await api.mtStatus();
  renderBar();
  status.renderStatus();
  if (lang) toast(`話す言語を ${optionLabel('#lang', lang)} に切り替えました`);
  else if (to !== 'off') toast(mt.state === 'no-model' ? '翻訳モデルを取得しています（約 1.3GB・初回だけ）' : '翻訳をオンにしました');
}

async function setLanguage(lang: string) {
  const prev = settings.language;
  settings = await api.setSettings({ language: lang });
  const to = targetAfterLanguageChange(prev, lang, settings.translateTo);
  if (to) {
    settings = await api.mtSetTarget(to);
    mt = await api.mtStatus();
    toast(`翻訳先を ${optionLabel('#tr', to)} に切り替えました`);
  }
  renderBar();
  status.renderStatus();
}

// ---------------- boot ----------------
async function boot() {
  document.body.classList.add(api.platform === 'darwin' ? 'mac' : 'win');
  const dropBackend = api.platform === 'darwin' ? 'vulkan' : 'metal';
  document.querySelector(`#s-backend option[value="${dropBackend}"]`)?.remove();
  settings = await api.getSettings();
  [asr, mt, dls.asr, dls.mt, dls.spk] = await Promise.all([
    api.asrStatus(),
    api.mtStatus(),
    api.dlState('asr'),
    api.dlState('mt'),
    api.dlState('spk'),
  ]);
  renderBar();
  status.renderStatus();
  live.renderLive();

  $('#src-sys').addEventListener('click', () => void setSource('system'));
  $('#src-mic').addEventListener('click', () => void setSource('mic'));
  $('#src-mix').addEventListener('click', () => void setSource('mix'));
  $('#lang').addEventListener('change', (e) => void setLanguage((e.target as HTMLSelectElement).value));
  $('#tr').addEventListener('change', (e) => void setTranslate((e.target as HTMLSelectElement).value));
  $('#rec').addEventListener('click', () => void recording.toggleRecording());
  $('#lib').addEventListener('click', () => library.showView(library.getView() === 'library' ? 'live' : 'library'));
  const pop = $('#more-pop');
  popup($('#more'), pop);
  document.addEventListener('click', closePopup);
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape') closePopup(); });
  pop.addEventListener('click', async (e) => {
    const act = (e.target as HTMLElement).dataset.act;
    if (act === 'import') await library.afterImport(await api.importDialog());
    if (act === 'pin') $('#pin').setAttribute('aria-pressed', String(await api.pin()));
    if (act === 'settings') await settingsCtrl.openSettings();
    if (act === 'models') await api.openModelsDir();
    if (act === 'clear') live.clearCaptions();
  });
  document.addEventListener('keydown', library.onKey);
  $('#search').addEventListener('input', () => library.renderList());
  settingsCtrl.bindSettings();

  for (const e of ['pointerdown', 'pointermove', 'keydown', 'wheel', 'focus']) {
    window.addEventListener(e, live.userIsHere, { passive: true });
  }
  document.addEventListener('visibilitychange', live.userIsHere);
  window.addEventListener('focus', () => void library.syncTitleOnFocus());
  api.onRecTrouble?.((t) => recording.onRecTrouble(t));
  api.onHotkey(() => void recording.toggleRecording());
  api.onDownloadHelp?.((kind) => status.showDownloadHelp(kind));
  $('#snip').title = `画面の一部を翻訳（${api.platform === 'darwin' ? '⌘⌥T' : 'Ctrl+Alt+T'}）`;
  $('#snip').addEventListener('click', () => void api.translateScreen?.());
  api.onSpeakersHeard?.(() => live.markSpeakersHeard());
  api.onAsrStatus((s) => {
    const was = asr.state;
    const prevPath = asr.modelPath;
    asr = s;
    if (prevPath !== s.modelPath) live.livePerf.reset();
    status.renderStatus();
    if (library.getView() === 'live') live.renderLive();
    settingsCtrl.renderSettingsStatus();
    if (was === 'no-model' && s.state !== 'no-model') {
      void library.refreshList().then(() => recording.processPending());
      if (library.hasCurrent()) library.renderDetail();
      if (!live.isUserPaused()) void live.startListening();
    }
  });
  api.onSettingsChanged?.((s) => {
    settings = s;
    live.livePerf.reset();
    status.renderStatus();
    settingsCtrl.renderSettingsStatus();
  });
  api.onAsrChosen?.((c) => {
    settingsCtrl.updateModelDialog(true);
    const ms = c.model === 'standard' ? c.standardMs : c.nanoMs ?? c.standardMs;
    const speed = c.model === 'nano' && c.standardMs ? '標準モデルでは字幕が遅れるため' : `10秒の音声を${((ms ?? 0) / 1000).toFixed(1)}秒で認識`;
    toast(`この PC には${c.model === 'nano' ? '軽量 Nano' : '標準'}モデルを選びました（${speed}）`, 6000);
  });
  api.onMtStatus((s) => {
    mt = s;
    status.renderStatus();
    settingsCtrl.renderSettingsStatus();
  });
  api.onDownloadProgress((d) => {
    dls[d.kind] = d;
    status.onDownloadProgress(d);
    if (d.kind === 'spk' && d.state === 'done' && !live.isSpeakerTrackOn()) live.startSpeakers();
    status.renderStatus();
    settingsCtrl.renderSettingsStatus();
    if (d.kind === 'asr' && library.getView() === 'live') live.renderLive();
  });
  api.onTranslateProgress((id, done, total) => {
    const j = recording.getJobs().get(id);
    if (j) {
      j.done = done;
      j.total = total;
      status.renderStatus();
    }
  });

  // drag & drop import (native Tauri path drop + fallback DOM drop)
  if (api.onFileDrop && api.importPaths) {
    api.onFileDrop(async (kind, paths) => {
      if (kind === 'hover') $('#drop').hidden = false;
      else if (kind === 'cancel') $('#drop').hidden = true;
      else if (kind === 'drop') {
        $('#drop').hidden = true;
        if (paths.length && api.importPaths) await library.afterImport(await api.importPaths(paths));
      }
    });
  } else {
    let depth = 0;
    window.addEventListener('dragenter', (e) => { e.preventDefault(); depth++; $('#drop').hidden = false; });
    window.addEventListener('dragleave', () => { if (--depth <= 0) { depth = 0; $('#drop').hidden = true; } });
    window.addEventListener('dragover', (e) => e.preventDefault());
    window.addEventListener('drop', async (e) => {
      e.preventDefault();
      depth = 0;
      $('#drop').hidden = true;
      const files = [...(e.dataTransfer?.files ?? [])];
      if (files.length) await library.afterImport(await api.importFiles(files));
    });
  }
  window.addEventListener('beforeunload', (e) => {
    if (recording.getRec()) {
      e.preventDefault();
      e.returnValue = '';
    }
  });

  await library.refreshList();
  recording.processPending();
  if (asrReady()) {
    api.asrLoad().catch(() => {});
    void live.startListening(); // live captions start right away
  }
}

void boot();
