import test from 'node:test';
import assert from 'node:assert/strict';
import { areaOf, copyText } from '../dist/renderer/screentext.js';

test('a dragged area is given in parts of the screen, in any direction', () => {
  assert.deepEqual(areaOf({ x: 500, y: 400 }, { x: 100, y: 100 }, { w: 1000, h: 800 }), [0.1, 0.125, 0.5, 0.5]);
  assert.equal(areaOf({ x: 5, y: 5 }, { x: 8, y: 300 }, { w: 1000, h: 800 }), null);
});

test('copies text with or without the original, and tables as cells', () => {
  const blocks = [{ cells: [['At risk']], tr: [['リスクあり']] }, { cells: [['42 %']] }, { cells: [['Due', 'Owner'], ['Nov 8', 'IT']], tr: [['期限', '担当'], ['11月8日', 'IT']] }];
  assert.equal(copyText(blocks, 'tr'), 'リスクあり\n\n42 %\n\n期限\t担当\n11月8日\tIT');
  assert.ok(copyText(blocks, 'both').startsWith('At risk\nリスクあり\n\n42 %\n\nDue\tOwner\nNov 8\tIT\n期限'));
});
