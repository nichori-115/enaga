// Rejoins live segments that were cut at a pause in the middle of a sentence.
// The recognizer sees each segment alone, so half a sentence is misheard and mistranslated (and always gets a
// full stop). Joining the audio and recognizing it again gives both models the whole sentence.

const SR = 16000;
interface JoinLimits { maxSec: number; maxGap: number; shortGap: number }
// maxSec bounds latency and the cost of recognizing the same audio again; maxGap comes on top of the
// ~0.6 s of silence the segmenter keeps around a cut.
const LIVE: JoinLimits = { maxSec: 28, maxGap: 1.0, shortGap: 0.4 };
const OFFLINE: JoinLimits = { maxSec: 35, maxGap: 1.5, shortGap: 0.15 };
// shortGap: a pause this short may be inside a sentence even after a full stop. Joining costs nothing visible
// when the stop was right: the text is split into sentences again.

export interface Spoken { start: number; end: number; text: string }
export interface Piece { start: number; end: number; pcm: Float32Array }

// Polite and other unambiguous endings only: plain forms (した, する, ない…) also occur before a noun or と.
const JA_END = /(です|ます|でした|ました|ません|でしょう|ましょう|ください|下さい|ですか|ますか|ませんか)[かねよ]?$/;

const isJapanese = (text: string, language: string) => language === 'ja' || (language === 'auto' && /[ぁ-んァ-ヶ]/.test(text));

/** Whether recognized text reads as a finished sentence. The model's own full stop is not evidence. */
export function endsSentence(text: string, language: string): boolean {
  const t = text.trim();
  if (/[?？!！]$/.test(t)) return true;
  if (isJapanese(t, language)) return JA_END.test(t.replace(/[。、.,\s]+$/, ''));
  return /[.。]["'”’)]?$/.test(t);
}

export class UtteranceJoiner {
  private open: Piece | null = null;
  private text: string | null = null;            // null until recognized
  private lang = '';

  /** `apart`: whether what is said from `start` on comes from another person than `before`. */
  constructor(private limits: JoinLimits = LIVE, private apart: (before: Piece, start: number, end: number) => boolean = () => false) {}

  /** Change how long a joined piece may get (live captions follow the speed of the PC). */
  setMaxSec(sec: number): void { this.limits = { ...this.limits, maxSec: sec }; }

  /** Add the next segment. `joined` means it continues the previous caption and `piece` covers both.
   *  `ended`: it is known to stop at the end of a sentence, so nothing will be joined to it. */
  add(p: Piece, language: string, ended = false): { joined: boolean; piece: Piece } {
    const prev = this.open;
    const joined = !!prev && language === this.lang && this.continues(prev, p.start, p.end, language);
    const piece = joined ? join(prev!, p) : p;
    this.open = ended ? null : piece;
    this.text = null;
    this.lang = language;
    return { joined, piece };
  }

  /** Report the sentences recognized in a piece returned by add(). Only the last one can go on, so the audio of
   *  the others is let go. Late results for an older piece are ignored. */
  recognized(piece: Piece, sentences: Spoken[]): void {
    if (this.open !== piece) return;
    const last = sentences[sentences.length - 1];
    this.text = last?.text ?? '';
    const skip = last ? last.start - sentences[0].start : 0;
    if (skip > 0) {
      this.open = { start: piece.start + skip, end: piece.end, pcm: piece.pcm.subarray(Math.round(skip * SR)) };
    }
  }

  /** Whether a segment starting at `start` would continue the open sentence (for previews). */
  wouldJoin(start: number, language: string): boolean {
    return !!this.open && language === this.lang && this.continues(this.open, start, start, language);
  }

  reset(): void { this.open = null; this.text = null; }

  private continues(prev: Piece, start: number, end: number, language: string): boolean {
    const gap = start - prev.end;
    if (gap > this.limits.maxGap || end - prev.start > this.limits.maxSec || this.apart(prev, start, end)) return false;
    if (this.text === null) return true;         // still being recognized (or dropped under load): cover it again
    if (this.text === '') return false;
    if (!endsSentence(this.text, language)) return true;
    return !isJapanese(this.text, language) && gap <= this.limits.shortGap;
  }
}

const MAX_LEAD_SEC = 10;

/** Put the finished sentence `before` in front of the audio that starts where it ends, as context for the recognizer. */
export function withLead(before: Piece | null, start: number, pcm: Float32Array): { pcm: Float32Array; lead: number } {
  if (!before || Math.abs(before.end - start) > 0.05 || before.pcm.length > MAX_LEAD_SEC * SR) return { pcm, lead: 0 };
  const all = new Float32Array(before.pcm.length + pcm.length);
  all.set(before.pcm, 0);
  all.set(pcm, before.pcm.length);
  return { pcm: all, lead: before.pcm.length };
}

const MIN_AFTER_SEC = 0.4;
const MIN_AFTER_ALONE_SEC = 1;
const plain = (t: string) => t.toLowerCase().replace(/[\p{P}\p{S}\s]/gu, '');

/** How many sentences at the start of an utterance in progress are over: another one has begun after them, and two
 *  previews in a row read them the same way. `heard` is the length of the audio behind `now`.
 *  Without `before` (previews are rare on this PC) more has to be heard after a sentence instead. */
export function endedSentences(before: Spoken[] | null, now: Spoken[], heard: number): number {
  if (!before) return now.slice(0, -1).filter((s) => heard - s.end >= MIN_AFTER_ALONE_SEC).length;
  let n = 0;
  while (n < now.length - 1 && n < before.length - 1 && plain(before[n].text) === plain(now[n].text)
    && heard - now[n].end >= MIN_AFTER_SEC) n++;
  return n;
}

/** Recognize the segments of a finished recording in order, redoing a sentence that continues in the next one.
 *  `recognize` returns nothing when nothing was heard; the earlier text is kept then. */
export async function recognizeJoined<T extends Spoken>(
  segs: Piece[], language: string, recognize: (piece: Piece) => Promise<T[]>, onDone: () => unknown = () => {},
  apart?: (before: Piece, start: number, end: number) => boolean,
): Promise<T[]> {
  const joiner = new UtteranceJoiner(OFFLINE, apart);
  const out: T[] = [];
  for (const s of segs) {
    const { joined, piece } = joiner.add(s, language);
    const r = await recognize(piece);
    joiner.recognized(piece, r);
    if (r.length && joined) out.pop();
    out.push(...r);
    await onDone();
  }
  return out;
}

/** Provisional text for a sentence that goes on: drops the full stop the model put after the first part. */
export function continueText(text: string, more: string): string {
  if (!text || !more) return text || more;
  const head = text.replace(/[。.]$/, '');
  return /[\x21-\x7e]$/.test(head) && /^[\x21-\x7e]/.test(more) ? `${head} ${more}` : head + more;
}

function join(a: Piece, b: Piece): Piece {
  const offset = Math.max(a.pcm.length, Math.round((b.start - a.start) * SR));   // keep the pause as silence
  const pcm = new Float32Array(offset + b.pcm.length);
  pcm.set(a.pcm, 0);
  pcm.set(b.pcm, offset);
  return { start: a.start, end: b.end, pcm };
}
