import test from 'node:test';
import assert from 'node:assert/strict';
import { Segmenter } from '../dist/renderer/segmenter.js';
import { UtteranceJoiner, endedSentences, withLead, continueText, endsSentence, recognizeJoined } from '../dist/renderer/utterance.js';
import { LivePerfTracker } from '../dist/renderer/liveperf.js';

const piece = (start, end, v = 0.1) => ({ start, end, pcm: new Float32Array(Math.round((end - start) * 16000)).fill(v) });
const said = (text, start = 0, end = 1) => [{ text, start, end }];

test('a full stop alone does not make a Japanese fragment a sentence', () => {
  assert.equal(endsSentence('小川代表はきのう、党に所属する議員18人のうち。', 'ja'), false);
  assert.equal(endsSentence('本年をもって解党することにいたしたい。', 'ja'), false);
  assert.equal(endsSentence('導入しました。', 'ja'), true);
  assert.equal(endsSentence('どうしますか？', 'ja'), true);
  assert.equal(endsSentence('Researchers have found that', 'en'), false);
  assert.equal(endsSentence('They left.', 'en'), true);
  assert.equal(endsSentence('議員18人のうち。', 'auto'), false);
  assert.equal(endsSentence('They left.', 'auto'), true);
});

test('an unfinished sentence is joined with the pause kept as silence', () => {
  const j = new UtteranceJoiner();
  const a = j.add(piece(0, 2), 'ja');
  assert.equal(a.joined, false);
  j.recognized(a.piece, said('党に所属する議員18人のうち。'));
  const b = j.add(piece(2.5, 4), 'ja');
  assert.equal(b.joined, true);
  assert.deepEqual([b.piece.start, b.piece.end, b.piece.pcm.length], [0, 4, 64000]);
  assert.equal(b.piece.pcm[36000], 0);
  assert.ok(b.piece.pcm[41000] > 0);
});

test('a finished sentence, a long pause, a language change or the length cap starts a new caption', () => {
  const start = (text, end = 2) => { const j = new UtteranceJoiner(); j.recognized(j.add(piece(0, end), 'ja').piece, said(text)); return j; };
  assert.equal(start('終わりました。').add(piece(2.3, 4), 'ja').joined, false);
  assert.equal(start('議員のうち。').add(piece(3.5, 4), 'ja').joined, false);
  assert.equal(start('議員のうち。').add(piece(2.3, 4), 'en').joined, false);
  assert.equal(start('議員のうち。', 14).add(piece(14.2, 29), 'ja').joined, false);
});

test('audio whose recognition has not finished is covered again; late results are ignored', () => {
  const j = new UtteranceJoiner();
  const a = j.add(piece(0, 2), 'ja');
  const b = j.add(piece(2.3, 4), 'ja');
  assert.equal(b.joined, true);
  j.recognized(b.piece, said('議員のうち。'));
  j.recognized(a.piece, said('終わりました。'));
  assert.equal(j.wouldJoin(4.3, 'ja'), true);
});

test('preview text continues the sentence', () => {
  assert.equal(continueText('議員のうち。', '14人から'), '議員のうち14人から');
  assert.equal(continueText('It would close.', 'by next year'), 'It would close by next year');
  assert.equal(continueText('', 'abc'), 'abc');
});

test('the rejoined length follows the measured speed and one redo stays within about 2 s', () => {
  const at = (rtf) => { const p = new LivePerfTracker(); for (let i = 0; i < 3; i++) p.recordAsrOk(4, rtf * 4000, 0); return p.rejoinMaxSec(0); };
  assert.equal(new LivePerfTracker().rejoinMaxSec(0), 10);        // not measured yet
  assert.equal(at(0.02), 28);
  assert.ok(Math.abs(at(0.2) - 10) < 1e-6);
  assert.equal(at(0.4), 0);
  for (let rtf = 0.01; rtf < 1.5; rtf += 0.01) assert.ok(at(rtf) * rtf <= 2 + 1e-6);
  assert.equal(new LivePerfTracker().rejoinMaxSec(2), 0);         // captions already waiting
});

test('a shorter limit starts a new caption sooner', () => {
  const j = new UtteranceJoiner();
  j.setMaxSec(8);
  j.recognized(j.add(piece(0, 5), 'ja').piece, said('議員18人のうち。'));
  assert.equal(j.add(piece(5.3, 7.5), 'ja').joined, true);
  assert.equal(j.add(piece(7.8, 9), 'ja').joined, false);
});

test('a recording is recognized sentence by sentence', async () => {
  const texts = ['議員18人のうち。', '議員18人のうち14人が離党しました。', null, '次の話題です。'];
  const seen = [];
  const out = await recognizeJoined([piece(0, 9), piece(9.5, 12), piece(12.5, 13), piece(13.5, 15)], 'ja', async (p) => {
    seen.push([p.start, p.end]);
    const text = texts.shift();
    return text ? said(text, p.start, p.end) : [];
  });
  assert.deepEqual(seen, [[0, 9], [0, 12], [12.5, 13], [13.5, 15]]);
  assert.deepEqual(out.map((s) => s.text), ['議員18人のうち14人が離党しました。', '次の話題です。']);
});

test('finished sentences are let go; only the last one is recognized again with what follows', () => {
  const j = new UtteranceJoiner();
  const a = j.add(piece(10, 24), 'en');
  j.recognized(a.piece, [
    { text: 'Chips went to China.', start: 10, end: 20 },
    { text: "We're going to have full coverage.", start: 20, end: 24 },
  ]);
  const b = j.add(piece(24, 28), 'en');             // 18 s in all, but only 8 s are still open
  assert.equal(b.joined, true);
  assert.deepEqual([b.piece.start, b.piece.end, b.piece.pcm.length], [20, 28, 128000]);
});

test('sentences of a recording replace only the unfinished one', async () => {
  const results = [
    [{ text: 'One is done.', start: 0, end: 5 }, { text: 'Two goes.', start: 5, end: 9 }],
    [{ text: 'Two goes on here.', start: 5, end: 11 }, { text: 'Three is done.', start: 11, end: 14 }],
  ];
  const out = await recognizeJoined([piece(0, 9), piece(9.1, 14)], 'en', async () => results.shift());
  assert.deepEqual(out.map((s) => s.text), ['One is done.', 'Two goes on here.', 'Three is done.']);
});

test('sentences are over once the next one has begun and two previews agree', () => {
  const s = (text, start, end) => ({ text, start, end });
  const a = [s('It fell.', 0, 2), s('We', 2, 2.4)];
  assert.equal(endedSentences([], a, 2.6), 0);
  assert.equal(endedSentences(a, [s('It fell!', 0, 2), s('We think so', 2, 3)], 3), 1);
  assert.equal(endedSentences(a, [s('It felt.', 0, 2), s('We think so', 2, 3)], 3), 0);
  assert.equal(endedSentences(a, [s('It fell, we think so', 0, 3)], 3), 0);
  assert.equal(endedSentences(a, [s('It fell.', 0, 2), s('We', 2, 2.2)], 2.2), 0);
});

test('a segment known to end a sentence is not joined with the next, but may finish an earlier one', () => {
  const j = new UtteranceJoiner();
  j.recognized(j.add(piece(0, 2), 'ja').piece, said('議員のうち。'));
  assert.equal(j.add(piece(2.2, 4), 'ja', true).joined, true);
  assert.equal(j.add(piece(4, 6), 'ja').joined, false);
});

test('an utterance in progress can be split without losing audio', () => {
  const out = [];
  const seg = new Segmenter((start, end, pcm) => out.push({ start, end, n: pcm.length }), true);
  const tone = Float32Array.from({ length: 16000 * 4.5 }, (_, i) => (i < 24000 ? 0 : 0.2 * Math.sin(i / 5)));
  seg.push(tone);
  const before = seg.current();
  assert.equal(seg.splitAt(1.2), true);
  const after = seg.current();
  assert.equal(out[0].n + after.pcm.length, before.pcm.length);
  assert.equal(after.id, before.id + 19200);
  assert.equal(seg.splitAt(60), false);
  seg.flush();
  assert.equal(out[1].start, out[0].end);
});

test('the finished sentence is put in front only of the audio right after it', () => {
  const before = { start: 0, end: 2, pcm: new Float32Array(32000).fill(1) }, pcm = new Float32Array(16000).fill(2);
  const led = withLead(before, 2, pcm);
  assert.equal(led.lead, 32000);
  assert.deepEqual([led.pcm.length, led.pcm[0], led.pcm[32000]], [48000, 1, 2]);
  assert.deepEqual(withLead(before, 3, pcm), { pcm, lead: 0 });
  assert.deepEqual(withLead(null, 2, pcm), { pcm, lead: 0 });
});

test('speech is looked for in the clean sound, but the segments contain the raw one', () => {
  const clean = Float32Array.from({ length: 16000 * 4 }, (_, i) => (i > 16000 && i < 40000 ? 0.1 * Math.sin(i / 5) : 0));
  const raw = Float32Array.from({ length: clean.length }, (_, i) => i);    // each sample tells its place
  const out = [];
  const seg = new Segmenter((start, end, pcm) => out.push({ start, end, pcm }), true);
  for (let i = 0; i < clean.length; i += 700) seg.push(clean.subarray(i, i + 700), raw.subarray(i, i + 700));
  seg.flush();
  assert.equal(out.length, 1);
  const from = Math.round(out[0].start * 16000);
  assert.ok(from < 16000 && out[0].end > 2.5 && out[0].end < 3);
  assert.ok(out[0].pcm.every((v, i) => v === from + i));
});

test('when previews are rare, a sentence is over once enough was said after it', () => {
  const s = (text, start, end) => ({ text, start, end });
  const now = [s('One.', 0, 2), s('Two.', 2, 4), s('Three', 4, 5)];
  assert.equal(endedSentences(null, now, 5), 2);
  assert.equal(endedSentences(null, now, 4.8), 1);
  assert.equal(endedSentences(null, [s('One.', 0, 2)], 5), 0);
});

test('in a hurry, nonstop speech is cut where it is quietest and no audio is lost', () => {
  const cut = (hurry) => {
    const out = [];
    const seg = new Segmenter((start, end, pcm) => out.push({ start, end, n: pcm.length }), true);
    seg.hurry = hurry;
    // Syllables of 240 ms with no pause between them.
    const loud = (i) => (i < 16000 ? 0 : 0.002 + 0.2 * Math.sin((Math.PI * (i - 16000)) / 3840) ** 2);
    seg.push(Float32Array.from({ length: 16000 * 25 }, (_, i) => loud(i) * Math.sin(i / 5)));
    seg.flush();
    return out;
  };
  const pieces = cut(true);
  assert.ok(pieces.length >= 3);
  assert.ok(Math.max(...cut(false).map((p) => p.end - p.start)) > 10);
  assert.ok(pieces.every((p) => p.end - p.start <= 8.1), JSON.stringify(pieces));
  pieces.slice(1).forEach((p, i) => {
    assert.ok(Math.abs(p.start - pieces[i].end) < 1e-6);
    const at = (p.start * 16000 - 16000) % 3840;
    assert.ok(at <= 480 || at >= 3360, `cut in the middle of a syllable at ${p.start}`);
  });
});
