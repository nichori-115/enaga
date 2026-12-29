// Tauri v2 IPC bridge exposing `window.api` (compatible with Enaga's Api interface + native audio capture).
import type {
  Api,
  AsrStatus,
  DlState,
  LiveSegmentResult,
  LiveTranslateResult,
  MicDeviceItem,
  MtStatus,
  RecStatus,
  RecordingMeta,
  Segment,
  Settings,
} from './types.js';

interface TauriGlobal {
  core: {
    invoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  };
  event: {
    listen<T = unknown>(
      event: string,
      handler: (ev: { payload: T }) => void,
    ): Promise<() => void>;
  };
  webview?: {
    getCurrentWebview(): {
      onDragDropEvent(
        handler: (ev: { payload: { type: string; paths?: string[] } }) => void,
      ): Promise<() => void>;
    };
  };
}

declare global {
  interface Window {
    __TAURI__?: TauriGlobal;
  }
}

export function f32ToBase64(pcm: Float32Array): string {
  const bytes = new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength);
  return u8ToBase64(bytes);
}

export function base64ToF32(b64: string): Float32Array {
  const u8 = base64ToU8(b64);
  return new Float32Array(u8.buffer, u8.byteOffset, Math.floor(u8.byteLength / 4));
}

export function u8ToBase64(bytes: Uint8Array): string {
  let bin = '';
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) {
    bin += String.fromCharCode(...bytes.subarray(i, i + step));
  }
  return btoa(bin);
}

export function base64ToU8(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function detectPlatform(): string {
  const ua = navigator.userAgent.toLowerCase();
  if (ua.includes('mac')) return 'darwin';
  if (ua.includes('win')) return 'win32';
  return 'linux';
}

function makeListener<T>(tauri: TauriGlobal, eventName: string, fn: (payload: T) => void): () => void {
  let disposed = false;
  let unlisten: (() => void) | null = null;
  tauri.event
    .listen<T>(eventName, (ev) => {
      if (!disposed) fn(ev.payload);
    })
    .then((u) => {
      if (disposed) u();
      else unlisten = u;
    })
    .catch(() => {});
  return () => {
    disposed = true;
    unlisten?.();
  };
}

export function ensureApi(): Api {
  if (window.api) return window.api;
  const tauri = window.__TAURI__;
  if (!tauri) {
    throw new Error('Tauri IPC runtime is not available');
  }
  // A failed Rust command rejects with a plain string; callers read `message`.
  const inv = <T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> =>
    tauri.core.invoke<T>(cmd, args).catch((e: unknown) => {
      throw e instanceof Error ? e : new Error(String(e));
    });

  const api: Api = {
    platform: detectPlatform(),
    isNativeAudio: true,

    getSettings: () => inv<Settings>('settings_get'),
    setSettings: (patch) => inv<Settings>('settings_set', { patch }),
    asrStatus: () => inv<AsrStatus>('asr_status'),
    asrLoad: () => inv<AsrStatus>('asr_load'),
    asrDevices: () => inv<string[]>('asr_devices'),
    pickModel: () => inv<string | null>('asr_pick_model'),
    openModelsDir: () => inv<void>('asr_open_models_dir'),
    dlState: (kind) => inv<DlState>('dl_state', { kind }),
    dlStart: (kind, again) => inv<void>('dl_start', { kind, again }),
    dlOpenInBrowser: (kind) => inv<void>('dl_open_in_browser', { kind }),
    dlCancel: (kind) => inv<void>('dl_cancel', { kind }),
    mtStatus: () => inv<MtStatus>('mt_status'),
    mtSetTarget: (to, accepted) => inv<Settings>('mt_set_target', { to, accepted }),
    clearLiveMt: () => inv<void>('mt_clear_live'),
    pin: () => inv<boolean>('win_pin'),
    attention: () => inv<void>('win_attention'),
    screenAccess: () => inv<string>('sys_screen_access'),
    openScreenSettings: () => inv<void>('sys_open_screen_settings'),
    log: (line) => {
      void inv('app_log', { line }).catch(() => {});
    },

    translateRecording: (id) => inv<RecordingMeta>('rec_translate', { id }),
    translateLive: (id, start, end, text, language, to) =>
      inv<LiveTranslateResult>('mt_live', { id, start, end, text, language, to }),
    transcribeLiveSegment: (id, start, end, pcm, language, lead = 0) =>
      inv<LiveSegmentResult>('asr_live_segment', {
        id,
        start,
        end,
        pcmB64: f32ToBase64(pcm),
        lead,
        language,
      }),
    transcribeSegment: (id, start, end, pcm, language) =>
      inv<Segment[]>('asr_segment', {
        id,
        start,
        end,
        pcmB64: f32ToBase64(pcm),
        language,
      }),
    transcribePartial: (pcm, language, lead = 0) =>
      inv('asr_partial', {
        pcmB64: f32ToBase64(pcm),
        lead,
        language,
      }),

    speakers: (source, pcm, first, last) => inv('spk_feed', { source, pcmB64: f32ToBase64(pcm), first, last }),
    list: () => inv<RecordingMeta[]>('rec_list'),
    get: (id) => inv<RecordingMeta>('rec_get', { id }),
    begin: (source) => inv('rec_begin', { source }),
    end: (id) => inv('rec_end', { id }),
    setStatus: (id, status: RecStatus, error?: string) =>
      inv<RecordingMeta>('rec_set_status', { id, status, error }),
    setDuration: (id, sec) => inv<RecordingMeta>('rec_set_duration', { id, sec }),
    clearSegments: (id, language) => inv<RecordingMeta>('rec_clear_segments', { id, language }),
    rename: (id, title) => inv<RecordingMeta>('rec_rename', { id, title }),
    updateSegment: (id, index, text) =>
      inv<RecordingMeta>('rec_update_segment', { id, index, text }),
    setRedo: (id, redo) => inv<RecordingMeta>('rec_set_redo', { id, redo }),
    replaceSegments: (id, expected, segments, language) =>
      inv<{ replaced: boolean; meta: RecordingMeta }>('rec_replace_segments', {
        id,
        expected,
        segments,
        language,
      }),
    remove: (id) => inv<void>('rec_delete', { id }),
    minutes: () => inv<Record<string, string>>('rec_minutes'),
    saveMinutes: (id, text, base) => inv<string>('rec_save_minutes', { id, text, base }),
    setDetails: (id, details) => inv<RecordingMeta>('rec_set_details', { id, details }),
    deleteMinutes: (id) => inv<void>('rec_delete_minutes', { id }),
    deleteSlide: (id, index) => inv<RecordingMeta>('rec_delete_slide', { id, index }),
    omitSlides: (id, omit) => inv<RecordingMeta>('rec_omit_slides', { id, omit }),
    readAudio: async (id) => base64ToU8(await inv<string>('rec_read_audio', { id })),
    decodeAudioMono16k: async (id) => base64ToF32(await inv<string>('rec_decode_audio', { id })),
    importDialog: () => inv<RecordingMeta[]>('rec_import'),
    importPaths: (paths) => inv<RecordingMeta[]>('rec_import_paths', { paths }),
    importFiles: async (_files) => [],
    exportText: (id, fmt) => inv<string | null>('rec_export', { id, fmt }),
    exportAudio: (id) => inv<string | null>('rec_export_audio', { id }),
    text: (id, fmt) => inv<string>('rec_text', { id, fmt }),
    outsideInfo: () => inv('outside_info'),
    reveal: (id) => inv<void>('rec_reveal', { id }),

    audioListMics: () => inv<MicDeviceItem[]>('audio_list_mics'),
    audioStart: (source, micDeviceId) => inv<void>('audio_start', { source, micDeviceId }),
    audioStop: () => inv<void>('audio_stop'),
    onAudioPcm: (fn) =>
      makeListener<[string, string, number]>(tauri, 'audio:pcm', ([clean, raw, clock]) => {
        const pcm = base64ToF32(clean);
        if (pcm.length) fn(pcm, raw ? base64ToF32(raw) : pcm, clock);
      }),
    onRecTrouble: (fn) => makeListener(tauri, 'rec:trouble', fn),
    onAudioEnded: (fn) => makeListener<unknown>(tauri, 'audio:ended', () => fn()),
    onSpeakersHeard: (fn) => makeListener<unknown>(tauri, 'audio:speakers', () => fn()),
    onFileDrop: (fn) => {
      let disposed = false;
      let unlisten: (() => void) | null = null;
      const wv = tauri.webview?.getCurrentWebview();
      if (wv) {
        wv.onDragDropEvent((ev) => {
          if (disposed) return;
          const p = ev.payload;
          if (p.type === 'enter' || p.type === 'over') fn('hover', []);
          else if (p.type === 'leave') fn('cancel', []);
          else if (p.type === 'drop') fn('drop', p.paths ?? []);
        })
          .then((u) => {
            if (disposed) u();
            else unlisten = u;
          })
          .catch(() => {});
      }
      return () => {
        disposed = true;
        unlisten?.();
      };
    },

    onAsrStatus: (fn) => makeListener<AsrStatus>(tauri, 'asr:status', fn),
    onSettingsChanged: (fn) => makeListener(tauri, 'settings:changed', fn),
    onAsrChosen: (fn) => makeListener(tauri, 'asr:chosen', fn),
    onDownloadProgress: (fn) => makeListener<DlState>(tauri, 'dl:progress', fn),
    onMtStatus: (fn) => makeListener<MtStatus>(tauri, 'mt:status', fn),
    onTranslateProgress: (fn) =>
      makeListener<{ id: string; done: number; total: number }>(
        tauri,
        'rec:translateProgress',
        (p) => fn(p.id, p.done, p.total),
      ),
    translateScreen: () => inv<void>('ocr_start'),
    onDownloadHelp: (fn) => makeListener(tauri, 'dl:help', fn),
    onHotkey: (fn) => makeListener<unknown>(tauri, 'hotkey:toggle', () => fn()),
  };

  // Sync exact OS platform asynchronously if needed
  void inv<string>('get_platform')
    .then((p) => {
      api.platform = p;
    })
    .catch(() => {});

  window.api = api;
  return api;
}
