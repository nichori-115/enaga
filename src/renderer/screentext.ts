// Pure parts of translating the screen.
import type { ModelKind, Segment, Slide } from './types.js';

export interface Block { cells: string[][]; tr?: string[][] }
export interface ScreenView {
  phase: '' | 'reading' | 'model' | 'translating' | 'done' | 'error' | 'permission';
  model?: ModelKind; blocks: Block[]; to: string; error?: string;
  /** Read during a recording, so it can be put into it; `kept`: it was. */
  canKeep?: boolean; kept?: boolean;
}

/** Segments and slides of a recording in order of time, each with its index. */
export function inOrder(segments: Segment[], slides: Slide[]): ({ segment: Segment; i: number } | { slide: Slide; i: number })[] {
  const out: ReturnType<typeof inOrder> = [];
  let n = 0;
  segments.forEach((segment, i) => {
    for (; n < slides.length && slides[n].at <= segment.start; n++) out.push({ slide: slides[n], i: n });
    out.push({ segment, i });
  });
  for (; n < slides.length; n++) out.push({ slide: slides[n], i: n });
  return out;
}

/** The dragged area as parts of the screen, or null if it was hardly more than a click. */
export function areaOf(a: { x: number; y: number }, b: { x: number; y: number }, screen: { w: number; h: number }): [number, number, number, number] | null {
  if (Math.abs(a.x - b.x) < 8 || Math.abs(a.y - b.y) < 8) return null;
  return [Math.min(a.x, b.x) / screen.w, Math.min(a.y, b.y) / screen.h, Math.max(a.x, b.x) / screen.w, Math.max(a.y, b.y) / screen.h];
}

const rows = (cells: string[][]) => cells.map((r) => r.join('\t')).join('\n');

/** Text for the clipboard; tables can be pasted into a spreadsheet. */
export function copyText(blocks: Block[], what: 'both' | 'tr'): string {
  return blocks
    .map((b) => (what === 'both' && b.tr ? `${rows(b.cells)}\n${rows(b.tr)}` : rows(b.tr ?? b.cells)))
    .join('\n\n');
}
