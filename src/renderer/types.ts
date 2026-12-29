export type RecStatus = 'recording' | 'pending' | 'transcribing' | 'done' | 'error';
export interface Segment { start: number; end: number; text: string; tr?: string; trLang?: string }
/** Text read from the screen during a recording, `at` seconds after its start. */
export interface Slide { at: number; blocks: { cells: string[][]; tr?: string[][] }[] }
/** `tries`: how often it was begun. */
export interface Redo { language: string; tries: number }
export interface RecordingMeta {
  id: string; title: string; createdAt: string; durationSec: number;
  /** When the meeting took place; `createdAt` is when the recording was added. */
  heldAt: string;
  /** The name that recordings of the same meeting share. */
  meeting?: string;
  source: 'mic' | 'system' | 'mix' | 'import'; audioFile: string; language: string;
  status: RecStatus; error?: string; segments: Segment[];
  slides?: Slide[]; omitSlides?: boolean;
  /** The text has been corrected by hand since it was recognized. */
  edited?: boolean;
  /** To be transcribed again: still set at the start of the app if it was closed in between. */
  redo?: Redo;
  /** This version of the app cannot read or change it; `error` says why. */
  unreadable?: boolean;
}
/** What is left out stays as it is; "" removes a name. */
export interface Details { heldAt?: string; meeting?: string }
export interface Settings {
  modelPath: string; asrModel: 'standard' | 'nano'; asrAuto: boolean; language: string; backend: 'auto' | 'cpu' | 'vulkan' | 'cuda' | 'metal';
  threads: number; liveTranscribe: boolean; micDeviceId: string;
  micNoiseSuppression: boolean; micAutoGain: boolean; source: 'mic' | 'system' | 'mix';
  translateTo: string; mtModelPath: string; translateAccepted: boolean; splitSpeakers: boolean;
  proxy: string; outsideAccess: boolean;
}
export interface AsrStatus {
  state: 'no-model' | 'idle' | 'loading' | 'ready' | 'error';
  modelPath: string | null; backend?: string; device?: string; error?: string;
}
export type ModelKind = 'asr' | 'mt' | 'spk' | 'ocr' | 'ocrfind';
export interface DlState { kind: ModelKind; state: 'idle' | 'downloading' | 'retrying' | 'done' | 'error'; got: number; total: number; bytesPerSec: number; error?: string; detail?: string; attempt?: number }
export interface MtStatus { state: 'off' | 'no-model' | 'idle' | 'loading' | 'ready' | 'error'; modelPath: string | null; gpu?: string; error?: string }
export type LiveSegmentResult =
  | { status: 'ok'; segments: Segment[]; waitMs: number; runMs: number; audioSec: number }
  | { status: 'empty'; waitMs: number; runMs: number; audioSec: number }
  | { status: 'skipped' };
export type LiveTranslateResult =
  | { status: 'ok'; tr: string; trLang: string; waitMs: number; runMs: number }
  | { status: 'skipped' };
export interface MicDeviceItem { deviceId: string; label: string }
type Fmt = 'txt' | 'txt-ts' | 'md' | 'srt';
export interface Api {
  platform: string;
  isNativeAudio?: boolean;
  getSettings(): Promise<Settings>;
  setSettings(p: Partial<Settings>): Promise<Settings>;
  asrStatus(): Promise<AsrStatus>;
  asrLoad(): Promise<AsrStatus>;
  asrDevices(): Promise<string[]>;
  pickModel(): Promise<string | null>;
  openModelsDir(): Promise<void>;
  dlState(kind: ModelKind): Promise<DlState>;
  dlStart(kind: ModelKind, again?: boolean): Promise<void>;
  dlOpenInBrowser(kind: ModelKind): Promise<void>;
  dlCancel(kind: ModelKind): Promise<void>;
  mtStatus(): Promise<MtStatus>;
  mtSetTarget(to: string, accepted?: boolean): Promise<Settings>;
  clearLiveMt(): Promise<void>;
  pin(): Promise<boolean>;
  /** Draws attention to the app without bringing it to the front. */
  attention?(): Promise<void>;
  screenAccess(): Promise<string>;
  openScreenSettings(): Promise<void>;
  log(line: string): void;
  translateRecording(id: string): Promise<RecordingMeta>;
  translateLive(id: string, start: number, end: number, text: string, language: string, to: string): Promise<LiveTranslateResult>;
  /** `lead`: how many samples at the start of `pcm` are the sentence before, given as context only. */
  transcribeLiveSegment(id: string, start: number, end: number, pcm: Float32Array, language: string, lead?: number): Promise<LiveSegmentResult>;
  transcribeSegment(id: string, start: number, end: number, pcm: Float32Array, language: string): Promise<Segment[]>;
  transcribePartial(pcm: Float32Array, language: string, lead?: number): Promise<{ text: string; start: number; end: number }[] | null>;
  /** The next audio of a stream; answers who has spoken when, or null without the speaker model. */
  speakers?(source: 'live' | 'file', pcm: Float32Array, first: boolean, last: boolean): Promise<{ turns: { speaker: number; start: number; end: number }[]; processed: number } | null>;
  list(): Promise<RecordingMeta[]>;
  get(id: string): Promise<RecordingMeta>;
  /** `clock`: how many samples had been captured when it began. */
  begin(source: Settings['source']): Promise<{ meta: RecordingMeta; clock: number }>;
  end(id: string): Promise<{ meta: RecordingMeta; missingSec: number }>;
  /** A recording cannot be written any more, or (without `error`) can again. */
  onRecTrouble?(fn: (t: { id: string; error: string | null }) => void): () => void;
  setStatus(id: string, s: RecStatus, error?: string): Promise<RecordingMeta>;
  setDuration(id: string, sec: number): Promise<RecordingMeta>;
  clearSegments(id: string, language: string): Promise<RecordingMeta>;
  rename(id: string, title: string): Promise<RecordingMeta>;
  updateSegment(id: string, index: number, text: string): Promise<RecordingMeta>;
  /** `null`: nothing is left to be done again. */
  setRedo(id: string, redo: Redo | null): Promise<RecordingMeta>;
  replaceSegments(id: string, expected: string[], segments: Segment[], language: string): Promise<{ replaced: boolean; meta: RecordingMeta }>;
  remove(id: string): Promise<void>;
  /** All saved minutes (Markdown), by the id of their recording. */
  minutes(): Promise<Record<string, string>>;
  /** `base`: the minutes as they were when the user began to edit; fails if they have changed since. Answers what was saved. */
  saveMinutes(id: string, text: string, base: string | null): Promise<string>;
  setDetails(id: string, details: Details): Promise<RecordingMeta>;
  deleteMinutes(id: string): Promise<void>;
  deleteSlide(id: string, index: number): Promise<RecordingMeta>;
  /** Leave the slides out of everything that is copied or exported. */
  omitSlides(id: string, omit: boolean): Promise<RecordingMeta>;
  readAudio(id: string): Promise<Uint8Array>;
  decodeAudioMono16k?(id: string): Promise<Float32Array>;
  importDialog(): Promise<RecordingMeta[]>;
  importPaths?(paths: string[]): Promise<RecordingMeta[]>;
  importFiles(files: File[]): Promise<RecordingMeta[]>;
  exportText(id: string, fmt: Fmt): Promise<string | null>;
  exportAudio(id: string): Promise<string | null>;
  text(id: string, fmt: Fmt): Promise<string>;
  reveal(id: string): Promise<void>;
  outsideInfo?(): Promise<{ forbidden: boolean; command: string }>;
  audioListMics?(): Promise<MicDeviceItem[]>;
  audioStart?(source: Settings['source'], micDeviceId: string): Promise<void>;
  audioStop?(): Promise<void>;
  /** `raw` is the same moment before noise suppression, `clock` the samples captured so far. */
  onAudioPcm?(fn: (pcm: Float32Array, raw: Float32Array, clock: number) => void): () => void;
  onAudioEnded?(fn: () => void): () => void;
  /** In "mix", the PC audio is coming back through the mic: the user listens on speakers. */
  onSpeakersHeard?(fn: () => void): () => void;
  onFileDrop?(fn: (kind: 'hover' | 'cancel' | 'drop', paths: string[]) => void): () => void;
  onAsrStatus(fn: (s: AsrStatus) => void): () => void;
  onSettingsChanged?(fn: (s: Settings) => void): () => void;
  onAsrChosen?(fn: (c: { model: 'standard' | 'nano'; nanoMs: number | null; standardMs: number | null }) => void): () => void;
  onDownloadProgress(fn: (p: DlState) => void): () => void;
  onMtStatus(fn: (s: MtStatus) => void): () => void;
  onTranslateProgress(fn: (id: string, done: number, total: number) => void): () => void;
  onHotkey(fn: () => void): () => void;
  /** Translates a part of the screen, in a window of its own. */
  translateScreen?(): Promise<void>;
  /** Another window asks to explain why a model cannot be downloaded. */
  onDownloadHelp?(fn: (kind: ModelKind) => void): () => void;
}
declare global { interface Window { api: Api } }
