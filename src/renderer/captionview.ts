// Draws the live captions without moving what the reader is looking at. The newest text is revised about twice a
// second and changes height each time, so: rows are updated in place, room is kept for the translation and for text
// still being typed, and once the captions have moved up they never move back down.
import { LineQueue, Typewriter } from './typing.js';

export interface Row {
  at: number;               // identifies the row
  time: string;
  text: string;             // '' = nothing recognized yet
  tr?: string;
  cls: string;
  latest: boolean;
  seen?: number;            // characters that were already on screen in another row
}

interface Drawn { el: HTMLElement; x: HTMLElement; shown: HTMLElement; rest: HTMLElement; tr: HTMLElement; row: Row | null }

const div = (cls: string, tag = 'div') => { const el = document.createElement(tag); el.className = cls; return el; };

export class CaptionView {
  private rows = new Map<number, Drawn>();
  private spacer = div('cap-spacer');
  private top = 0;                       // scroll position of the newest text; only grows
  private follow = true;                 // off while the reader looks at older captions
  private pressed = false;
  private typewriter = new Typewriter();
  private typing: Drawn | null = null;
  private queue = new LineQueue();
  private all: Row[] = [];               // including the rows whose turn has not come yet
  private roomForTranslation = false;
  private waiting = 0;                   // characters in those rows
  private frame = 0;
  private timer = 0;
  private typedAt = 0;
  private still = window.matchMedia('(prefers-reduced-motion: reduce)');

  constructor(private box: HTMLElement) {
    box.append(this.spacer);
    box.addEventListener('wheel', (e) => { if (e.deltaY < 0 && box.scrollTop > 0) this.follow = false; }, { passive: true });
    box.addEventListener('pointerdown', () => { this.pressed = true; });
    window.addEventListener('pointerup', () => { this.pressed = false; });
    box.addEventListener('scroll', () => {
      if (box.scrollTop >= this.top - 4) this.follow = true;
      else if (this.pressed) this.follow = false;          // dragging the scroll bar or a selection
    });
    new ResizeObserver(() => { this.top = 0; this.settle(true); }).observe(box);
  }

  render(all: Row[], roomForTranslation: boolean): void {
    this.all = all;
    this.roomForTranslation = roomForTranslation;
    const { count, seen } = this.still.matches ? { count: all.length, seen: undefined } : this.queue.next(all, (at) => (this.rows.get(at)?.row?.text === '' ? 0 : this.typewriter.shownOf(at)));
    const rows = all.slice(0, count);
    if (count && (count < all.length || seen)) rows[count - 1] = { ...rows[count - 1], latest: true, seen };
    this.waiting = all.slice(count).reduce((n, r) => n + r.text.length, 0);
    // Spare room while rows change: the browser would otherwise pull the captions down as soon as they get shorter.
    this.spacer.style.height = `${this.top + this.box.clientHeight}px`;
    this.box.classList.toggle('translated', roomForTranslation);
    const keep = new Set(rows.map((r) => r.at));
    let removedAbove = 0, reachedKept = false;
    for (const [at, d] of this.rows) {
      if (keep.has(at)) { reachedKept = true; continue; }
      if (!reachedKept) removedAbove += d.el.offsetHeight;
      d.el.remove();
      this.rows.delete(at);
    }
    if (!rows.length) { this.top = 0; this.follow = true; }
    else if (removedAbove) {                              // the oldest captions were dropped
      this.top = Math.max(0, this.top - removedAbove);
      this.box.scrollTo({ top: this.box.scrollTop - removedAbove, behavior: 'instant' });
    }
    this.typing = null;
    let before: ChildNode | null = this.box.firstChild;
    for (const r of rows) {
      let d = this.rows.get(r.at);
      if (!d) { d = this.create(); this.rows.set(r.at, d); }
      if (d.el === before) before = before.nextSibling; else this.box.insertBefore(d.el, before);
      this.update(d, r);
    }
    this.settle(false);
  }

  private create(): Drawn {
    const el = div('cap'), body = div(''), x = div('x'), tr = div('tr');
    const shown = div('shown', 'span'), rest = div('rest', 'span');
    el.append(div('t', 'span'), body);
    body.append(x, tr);
    return { el, x, shown, rest, tr, row: null };
  }

  private update(d: Drawn, r: Row): void {
    const old = d.row;
    d.row = r;
    const cls = `cap${r.cls}${r.latest ? ' latest' : ''}`;
    if (d.el.className !== cls) d.el.className = cls;
    if (old?.time !== r.time) d.el.firstElementChild!.textContent = r.time;
    if (d.tr.textContent !== (r.tr ?? '')) d.tr.textContent = r.tr ?? '';
    if (!old || !old.text !== !r.text) {
      d.x.classList.toggle('dots', !r.text);
      if (r.text) d.x.replaceChildren(d.shown, d.rest);
      else d.x.replaceChildren(...[0, 1, 2].map(() => document.createElement('i')));
    }
    if (!r.text) return;
    if (!r.latest || this.still.matches) { this.show(d, r.text); d.x.classList.remove('typing'); return; }
    // A preview and the caption it turns into share the same key, so typing carries on across the two.
    this.show(d, this.typewriter.set(r.at, r.text, r.seen));
    d.x.classList.toggle('typing', !this.typewriter.done);
    if (this.typewriter.done) return;
    this.typing = d;
    if (!this.frame) { this.typedAt = performance.now(); this.nextFrame(); }
  }

  /** The part not typed yet is laid out but invisible, so typing never changes the height or the line breaks. */
  private show(d: Drawn, shown: string): void {
    const rest = d.row!.text.slice(shown.length);
    if (d.shown.textContent !== shown) d.shown.textContent = shown;
    if (d.rest.textContent !== rest) d.rest.textContent = rest;
  }

  /** Frames stop while the window is covered. Lines wait for the typing, so it has to go on then as well. */
  private nextFrame(): void {
    this.frame = requestAnimationFrame(this.type);
    this.timer = window.setTimeout(() => { cancelAnimationFrame(this.frame); this.type(performance.now()); }, 250);
  }

  private type = (now: number): void => {
    this.frame = 0;
    clearTimeout(this.timer);
    const d = this.typing;
    if (!d) return;
    this.show(d, this.typewriter.step(Math.max(0, now - this.typedAt) / 1000, this.waiting));
    this.typedAt = now;
    if (this.typewriter.done) {
      d.x.classList.remove('typing');
      this.typing = null;
      if (this.rows.size < this.all.length) this.render(this.all, this.roomForTranslation);
    }
    else this.nextFrame();
  };

  /** Bring the newest text into view. When it got shorter, blank space takes its place instead. */
  private settle(instant: boolean): void {
    const { box, spacer } = this;
    if (!box.clientHeight) return;                         // not on screen
    const content = spacer.offsetTop - box.offsetTop + parseFloat(getComputedStyle(box).paddingBottom);
    const top = Math.max(this.top, Math.ceil(content - box.clientHeight));
    const blank = `${Math.max(0, top + box.clientHeight - content)}px`;
    spacer.style.height = blank;
    const moved = top !== this.top;
    this.top = top;
    if (this.follow && !this.pressed && (moved || instant)) box.scrollTo({ top, behavior: instant || this.still.matches ? 'instant' : 'smooth' });
  }
}
