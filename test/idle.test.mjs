import test from 'node:test';
import assert from 'node:assert/strict';
import { IdleWatch } from '../dist/renderer/idle.js';

const min = (n) => n * 60_000;
const live = (m, hidden = false) => ({ at: min(m), hidden, recordedSec: null });
const rec = (m, sec, hidden = false) => ({ at: min(m), hidden, recordedSec: sec });

test('captions rest when nobody can see them', () => {
  const w = new IdleWatch(0);
  assert.equal(w.check(live(1, true)), null);
  assert.equal(w.check(live(10, true)), null);
  assert.equal(w.check(live(10.5, false)), null);      // looked at again: starts over
  assert.equal(w.check(live(11, true)), null);
  assert.equal(w.check(live(20.9, true)), null);
  assert.equal(w.check(live(21, true)), 'rest');
});

test('captions left alone in sight are asked about first', () => {
  const w = new IdleWatch(0);
  assert.equal(w.check(live(59)), null);
  assert.equal(w.check(live(60)), 'ask-captions');
  w.used(min(61));
  assert.equal(w.check(live(62)), null);
  assert.equal(w.check(live(121)), 'ask-captions');
  assert.equal(w.check(live(126)), 'rest');
});

test('a recording is asked about every hour and never stopped', () => {
  const w = new IdleWatch(0);
  assert.equal(w.check(rec(1, 1, true)), null);
  assert.equal(w.check(rec(59, 3599, true)), null);
  assert.equal(w.check(rec(60, 3600, true)), 'ask-meeting');
  assert.equal(w.check(rec(300, 18000, true)), 'ask-meeting');
  w.goesOn(18000);
  assert.equal(w.check(rec(301, 18060)), null);
  assert.equal(w.check(rec(360, 21600)), 'ask-meeting');
  assert.equal(w.check(live(361, true)), null);         // afterwards the clocks start over
  assert.equal(w.check(rec(362, 5)), null);
});
