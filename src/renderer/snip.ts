// Covers one screen with a still picture of it, to choose the area to translate.
import { areaOf } from './screentext.js';

const invoke = window.__TAURI__!.core.invoke;
const el = (id: string) => document.getElementById(id)!;
const area = el('area');
let from: { x: number; y: number } | null = null;

const done = (a: [number, number, number, number] | null) => void invoke('snip_done', { area: a });

addEventListener('pointerdown', (e) => {
  if (e.button !== 0) return done(null);
  from = { x: e.clientX, y: e.clientY };
  document.body.setPointerCapture(e.pointerId);
});
addEventListener('pointermove', (e) => {
  if (!from) return;
  const x = Math.min(from.x, e.clientX), y = Math.min(from.y, e.clientY);
  el('shade').style.display = el('tip').style.display = 'none';
  area.style.cssText = `display:block;left:${x - 2}px;top:${y - 2}px;width:${Math.abs(e.clientX - from.x)}px;height:${Math.abs(e.clientY - from.y)}px`;
});
addEventListener('pointerup', (e) => {
  if (!from) return;
  const a = areaOf(from, { x: e.clientX, y: e.clientY }, { w: innerWidth, h: innerHeight });
  from = null;
  if (a) return done(a);
  // Only a click: start over.
  area.style.display = 'none';
  el('shade').style.display = el('tip').style.display = 'block';
});
addEventListener('contextmenu', (e) => e.preventDefault());
addEventListener('keydown', (e) => { if (e.key === 'Escape') done(null); });

try {
  const data = await invoke<ArrayBuffer>('snip_picture');
  const [w, h] = new Uint32Array(data, 0, 2) as unknown as [number, number];
  const c = el('screen') as HTMLCanvasElement;
  c.width = w;
  c.height = h;
  c.getContext('2d')!.putImageData(new ImageData(new Uint8ClampedArray(data, 8), w, h), 0, 0);
  await invoke('snip_ready');
} catch (e) {
  void invoke('app_log', { line: `screen chooser: ${String(e)}` });
  done(null);
}
