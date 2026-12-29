import test from 'node:test';
import assert from 'node:assert/strict';
import { LineQueue, Typewriter } from '../dist/renderer/typing.js';

test('types new text, corrects shown text in place, and keeps up with speech', () => {
  const t = new Typewriter();
  assert.equal(t.set(1, '配線部品の'), '');
  let s = ''; for (let i = 0; i < 60; i++) s = t.step(1 / 60);
  assert.equal(s, '配線部品の'); assert.ok(t.done);
  assert.equal(t.set(1, '配船部品の納期について'), '配船部品の');   // revised and longer
  assert.equal(t.set(1, '配線'), '配線');                           // revised and shorter
  assert.equal(t.set(2, '次の文'), '');                             // a new line starts empty
  t.set(3, 'あ'.repeat(200));
  for (let i = 0; i < 180; i++) t.step(1 / 60);
  assert.ok(t.done);                                                // 200 characters within 3 s
});

test('does not cut an emoji in half', () => {
  const t = new Typewriter(); t.set(1, '😀😀');
  for (let i = 0; i < 30; i++) assert.ok(!/[\ud800-\udbff]$/.test(t.step(1 / 60)));
});

const lines = (...texts) => texts.map((text, at) => ({ at, text }));

test('sentences that arrive together are shown one after the other', () => {
  const q = new LineQueue();
  let shown = 0;
  const count = (all) => q.next(all, () => shown).count;
  assert.equal(count(lines('')), 1);                       // three dots: something was said
  const all = lines('One.', 'Two.', 'Three.');
  assert.equal(count(all), 1);                             // the first is being typed
  assert.equal(count(all), 1);                             // drawing again does not hurry it
  shown = 4;
  assert.equal(count(all), 2);
  shown = 1;
  assert.equal(count(all), 2);                             // also when only one is left waiting
  shown = 4;
  assert.equal(count(all), 3);
});

test('a single new line does not wait for the one before it', () => {
  const q = new LineQueue();
  q.next(lines('One two'), () => 3);
  assert.equal(q.next(lines('One two three.', 'Four'), () => 3).count, 2);
});

test('text already on screen stays there when it is divided into lines', () => {
  const q = new LineQueue();
  q.next(lines('One. Two. Thr'), () => 13);
  const r = q.next(lines('One.', 'Two.', 'Three four'), () => 13);
  assert.equal(r.count, 3);
  assert.equal(r.seen, 3);
});

test('waiting lines never pile up, and older lines being dropped does not stop them', () => {
  const q = new LineQueue();
  q.next(lines('a'), () => 0);
  assert.equal(q.next(lines(...Array(30).fill('word word')), () => 0).count, 23);
  assert.equal(q.next([{ at: 40, text: 'x' }, { at: 41, text: 'y' }], () => 0).count, 1);
  assert.equal(q.next([], () => 0).count, 0);
});

test('lines after one that is still being recognized wait for it', () => {
  const q = new LineQueue();
  assert.equal(q.next(lines(''), () => 0).count, 1);
  assert.equal(q.next(lines('', ''), () => 0).count, 1);
  assert.equal(q.next(lines('One.', ''), () => 0).count, 1);
  assert.equal(q.next(lines('One.', 'Two.'), () => 4).count, 2);
});
