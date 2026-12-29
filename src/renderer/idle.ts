// When to ask whether anybody still needs the captions or the recording, and when to stop listening.
// Silence costs next to nothing; recognizing speech that nobody reads does.
const MIN = 60_000;
export const HIDDEN_MS = 10 * MIN;
export const UNUSED_MS = 60 * MIN;
export const ANSWER_MS = 5 * MIN;
export const RECORD_ASK_SEC = 3600;

export interface Now { at: number; hidden: boolean; recordedSec: number | null }
/** 'rest': stop listening. The questions stay until they are answered. */
export type Idle = 'rest' | 'ask-captions' | 'ask-meeting' | null;

export class IdleWatch {
  private usedAt: number;
  private hiddenAt: number | null = null;
  private recording = false;
  private nextAsk = RECORD_ASK_SEC;

  constructor(now: number) { this.usedAt = now; }

  /** The user did something in the window, or started listening. */
  used(now: number): void { this.usedAt = now; }

  /** The meeting goes on: ask again an hour later. */
  goesOn(recordedSec: number): void { this.nextAsk = recordedSec + RECORD_ASK_SEC; }

  check({ at, hidden, recordedSec }: Now): Idle {
    if (recordedSec !== null) {
      if (!this.recording) { this.recording = true; this.nextAsk = RECORD_ASK_SEC; }
      this.hiddenAt = null;
      this.usedAt = at;
      return recordedSec >= this.nextAsk ? 'ask-meeting' : null;   // never stops by itself
    }
    this.recording = false;
    this.hiddenAt = hidden ? this.hiddenAt ?? at : null;
    if (this.hiddenAt !== null && at - this.hiddenAt >= HIDDEN_MS) return 'rest';
    const unused = at - this.usedAt;
    return unused >= UNUSED_MS + ANSWER_MS ? 'rest' : unused >= UNUSED_MS ? 'ask-captions' : null;
  }
}
