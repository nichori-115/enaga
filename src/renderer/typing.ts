// Shows the newest caption as if it were being typed. Recognition delivers text in lumps and revises it:
// new characters are typed, characters already on screen are corrected in place.

const MIN_CPS = 24;            // characters per second when there is little to catch up on
const CATCH_UP_SEC = 0.5;      // a longer backlog is typed fast enough to finish in about this time

const QUEUE_SEC = 6;           // ... and several lines in about this time
const MAX_WAITING = 8;         // lines

/** On a slow PC several sentences are recognized at once. They take turns: each line starts when the one before it
 *  has been typed. A single new line never waits. */
export class LineQueue {
  private at: number | null = null;      // the newest line on screen
  private busy = false;

  /** How many of `lines` to show now, and how much of the last one was already on screen.
   *  `shownOf` tells how many characters of a line are on screen. */
  next(lines: { at: number; text: string; seen?: number }[], shownOf: (at: number) => number): { count: number; seen?: number } {
    const end = lines.length - 1;
    const show = (i: number, seen = lines[i]?.seen) => {
      this.at = lines[i]?.at ?? null;
      if (i === end) this.busy = false;
      return { count: i + 1, seen };
    };
    if (this.at === null || end < 0) return show(end);
    const at = this.at;
    let i = lines.findIndex((l) => l.at === at), seen: number | undefined;
    let over = 0;                        // characters shown beyond the end of line i: they are part of the next lines
    if (i >= 0) { const n = shownOf(at); over = n === Infinity ? 0 : n - lines[i].text.length; }
    else while (i < end && lines[i + 1].at < at) i++;
    if (end - i > MAX_WAITING) { i = end - MAX_WAITING; over = 0; }
    while (i < end) {
      if (i >= 0 && !lines[i].text) { this.busy = true; break; }     // its words are still to come
      if (over < 0 && (this.busy || end - i > 1)) { this.busy = true; break; }
      seen = Math.max(lines[i + 1].seen ?? 0, over - 1);
      i++;
      over = seen - lines[i].text.length;
      if (over < 0) { this.busy = i < end; break; }
    }
    return i < 0 ? { count: 0 } : show(i, seen ?? lines[i].seen);
  }
}

export class Typewriter {
  private key: number | null = null;
  private full = '';
  private n = 0;

  /** Set the text of the line identified by `key`; `seen` characters of a new line were
   *  already on screen elsewhere. Returns the part to show now. */
  set(key: number, text: string, seen = 0): string {
    if (key !== this.key) { this.key = key; this.n = seen; }
    this.full = text;
    this.n = Math.min(this.n, text.length);
    return this.shown();
  }

  /** Advance by `sec`; returns the part to show now. `waiting` characters are to be typed on later lines. */
  step(sec: number, waiting = 0): string {
    const left = this.full.length - this.n;
    const cps = Math.max(MIN_CPS, left / CATCH_UP_SEC, (left + waiting) / QUEUE_SEC);
    if (left > 0) this.n = Math.min(this.full.length, this.n + sec * cps);
    return this.shown();
  }

  /** Characters shown of the line `key`; all of them unless it is the line being typed. */
  shownOf(key: number): number { return key === this.key ? Math.floor(this.n) : Infinity; }

  get done(): boolean { return this.n >= this.full.length; }

  private shown(): string {
    let n = Math.floor(this.n);
    const c = this.full.charCodeAt(n - 1);
    if (c >= 0xd800 && c <= 0xdbff) n++;          // do not cut a surrogate pair in half
    return this.full.slice(0, n);
  }
}
