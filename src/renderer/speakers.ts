// Starts a new caption when another person begins to speak. The backend says who speaks when; this decides which
// of those moments divide the text.
import type { Piece } from './utterance.js';

const SR = 16000;
export interface Turn { speaker: number; start: number; end: number }
export interface SpeakerUpdate { turns: Turn[]; processed: number }

/** Shorter speech ("うん", "Right.") in the middle of what somebody says does not divide it. */
const MIN_TURN_SEC = 0.7;
const FEED_SEC = 0.25;
const MAX_BEHIND_SEC = 6;

/** When another person takes over. `turns` are in the order they began and may overlap. */
export function speakerChanges(turns: Turn[]): number[] {
  const out: number[] = [];
  let cur: number | null = null, curEnd = 0;
  let next = null as { speaker: number; at: number; sec: number } | null;
  for (const t of turns) {
    if (cur === null || t.speaker === cur) { cur = t.speaker; curEnd = Math.max(curEnd, t.end); next = null; continue; }
    const from = Math.max(t.start, curEnd);                   // talking over somebody is not taking over
    if (t.end <= from) continue;
    if (!next || next.speaker !== t.speaker) next = { speaker: t.speaker, at: (from + curEnd) / 2, sec: 0 };
    next.sec += t.end - from;
    if (next.sec < MIN_TURN_SEC) continue;
    out.push(next.at);
    cur = t.speaker; curEnd = t.end; next = null;
  }
  return out;
}

/** Who speaks most between two moments; null when hardly anybody does (or it is not known yet). */
export function mainSpeaker(turns: Turn[], from: number, to: number): number | null {
  const sec = new Map<number, number>();
  for (const t of turns) {
    const d = Math.min(t.end, to) - Math.max(t.start, from);
    if (d > 0) sec.set(t.speaker, (sec.get(t.speaker) ?? 0) + d);
  }
  const [best] = [...sec].sort((a, b) => b[1] - a[1]);
  return best && best[1] >= 0.2 ? best[0] : null;
}

/** Whether what is said from `start` on comes from somebody else than the end of `before`. */
export function otherSpeaker(turns: Turn[], before: { start: number; end: number }, start: number, end: number): boolean {
  const a = mainSpeaker(turns, Math.max(before.start, before.end - 2.5), before.end);
  const b = mainSpeaker(turns, start, Math.max(end, start + 1.5));
  return a !== null && b !== null && a !== b;
}

/** Moves each change to the nearest pause: the times are not exact, and a cut inside a word spoils both halves.
 *  A change with no pause near it is left out; sentences still divide the text there. */
export function atPauses(changes: number[], pcm: Float32Array): number[] {
  const loud = (sec: number) => {
    const mid = Math.round(sec * SR), from = Math.max(0, mid - SR / 20), to = Math.min(pcm.length, mid + SR / 20);
    let s = 0;
    for (let i = from; i < to; i++) s += pcm[i] * pcm[i];
    return to > from ? Math.sqrt(s / (to - from)) : 0;
  };
  return changes.flatMap((at) => {
    const around: number[] = [];
    for (let i = -80; i < 80; i++) around.push(loud(at + i / 20));
    const speech = around.sort((a, b) => a - b)[96];
    let best = at, least = Infinity;
    for (let i = -40; i <= 40; i++) {
      const e = loud(at + i / 50) * (1 + Math.abs(i) / 160);
      if (e < least) { least = e; best = at + i / 50; }
    }
    return least < speech * 0.3 ? [best] : [];
  });
}

/** Cut pieces of a finished recording where the speaker changes. */
export function splitAtChanges(pieces: Piece[], changes: number[]): Piece[] {
  return pieces.flatMap((p) => {
    const out: Piece[] = [];
    let start = p.start;
    for (const at of [...changes.filter((c) => c > p.start && c < p.end), p.end]) {
      if (at !== p.end && (at - start < 0.5 || p.end - at < 0.5)) continue;
      out.push({ start, end: at, pcm: p.pcm.slice(Math.round((start - p.start) * SR), at === p.end ? undefined : Math.round((at - p.start) * SR)) });
      start = at;
    }
    return out;
  });
}

/** Passes live audio to the backend in order, one request at a time, and keeps the latest answer. Times are in
 *  seconds on the same clock as `base`. */
export class SpeakerTrack {
  turns: Turn[] = [];
  processed = 0;
  on = false;
  private waiting: Float32Array[] = [];
  private waitingLen = 0;
  private busy = false;
  private first = true;
  private run = 0;
  private base = 0;

  constructor(
    private send: (pcm: Float32Array, first: boolean) => Promise<SpeakerUpdate | null>,
    private onUpdate: () => void,
    private onStop: (reason: string) => void,
  ) {}

  start(base: number): void {
    this.stop();
    this.on = true; this.first = true; this.base = base; this.processed = base;
  }

  stop(): void { this.run++; this.on = false; this.turns = []; this.waiting = []; this.waitingLen = 0; }

  push(pcm: Float32Array): void {
    if (!this.on) return;
    this.waiting.push(pcm);
    this.waitingLen += pcm.length;
    this.next();
  }

  private next(): void {
    if (this.busy || !this.on || this.waitingLen < FEED_SEC * SR) return;
    const behind = this.waitingLen / SR;
    if (behind > MAX_BEHIND_SEC && !this.first) { this.stop(); this.onStop(`too slow (${behind.toFixed(1)}s behind)`); return; }
    const pcm = new Float32Array(this.waitingLen);
    let o = 0;
    for (const w of this.waiting) { pcm.set(w, o); o += w.length; }
    this.waiting = []; this.waitingLen = 0;
    const { run, base, first } = this;
    this.first = false; this.busy = true;
    this.send(pcm, first)
      .then((u) => {
        if (run !== this.run) return;
        if (!u) { this.stop(); return; }                       // no model (yet)
        this.turns = u.turns.map((t) => ({ speaker: t.speaker, start: t.start + base, end: t.end + base }));
        this.processed = u.processed + base;
        this.onUpdate();
      })
      .catch((e) => { if (run === this.run) { this.stop(); this.onStop(String((e as Error)?.message ?? e)); } })
      .finally(() => { this.busy = false; this.next(); });
  }
}
