import { test } from 'node:test';
import assert from 'node:assert/strict';
import { atPauses, speakerChanges, otherSpeaker, splitAtChanges, SpeakerTrack } from '../dist/renderer/speakers.js';

const t = (speaker, start, end) => ({ speaker, start, end });

test('a caption is divided where another person takes over', () => {
  assert.deepEqual(speakerChanges([t(1, 0, 5), t(2, 5.2, 10), t(1, 10, 12)]), [5.1, 10]);
  assert.deepEqual(speakerChanges([]), []);
});

test('short replies and talking over somebody do not divide it', () => {
  assert.deepEqual(speakerChanges([t(1, 0, 5), t(2, 5, 5.3), t(1, 5.4, 9)]), []);
  assert.deepEqual(speakerChanges([t(1, 0, 8), t(2, 3, 5)]), []);
  // Broken into short turns, it still counts once it adds up.
  assert.deepEqual(speakerChanges([t(1, 0, 5), t(2, 5, 5.3), t(2, 5.5, 6.2)]), [5]);
});

test('sentences of different people are not joined', () => {
  const turns = [t(1, 0, 5), t(2, 5.4, 8)];
  assert.equal(otherSpeaker(turns, { start: 0, end: 5.2 }, 5.2, 8), true);
  assert.equal(otherSpeaker(turns, { start: 0, end: 2 }, 2.2, 4), false);
  assert.equal(otherSpeaker(turns, { start: 0, end: 5.2 }, 9, 10), false);      // unknown
});

test('pieces of a recording are cut at the changes without losing audio', () => {
  const p = { start: 10, end: 14, pcm: new Float32Array(64000) };
  const out = splitAtChanges([p], [5, 10.2, 12, 13.8]);
  assert.deepEqual(out.map((x) => [x.start, x.end, x.pcm.length]), [[10, 12, 32000], [12, 14, 32000]]);
});

test('a change of speaker is moved to the pause next to it, and left out where nobody pauses', () => {
  const pcm = Float32Array.from({ length: 16000 * 20 }, (_, i) => (i % 2 ? 0.2 : -0.2));
  pcm.fill(0, 16000 * 5.4, 16000 * 5.7);
  const out = atPauses([5, 12], pcm);
  assert.equal(out.length, 1);
  assert.ok(out[0] > 5.4 && out[0] < 5.7, String(out[0]));
});

test('live audio goes out in order, one request at a time, on the clock of the captions', async () => {
  const sent = []; let updates = 0, answer;
  const track = new SpeakerTrack((pcm, first) => { sent.push([pcm.length, first]); return new Promise((r) => { answer = r; }); }, () => updates++, () => {});
  track.push(new Float32Array(8000));
  assert.equal(sent.length, 0);
  track.start(100);
  track.push(new Float32Array(8000)); track.push(new Float32Array(3000)); track.push(new Float32Array(3000));
  assert.deepEqual(sent, [[8000, true]]);
  answer({ turns: [t(1, 0.1, 0.4)], processed: 0.4 });
  await new Promise((r) => setTimeout(r));
  assert.deepEqual(sent, [[8000, true], [6000, false]]);
  assert.equal(track.processed, 100.4);
  assert.equal(track.turns[0].start, 100.1);
  track.stop(); answer({ turns: [], processed: 9 });
  await new Promise((r) => setTimeout(r));
  assert.equal(updates, 1);
});
