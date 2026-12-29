import { test } from 'node:test';
import assert from 'node:assert/strict';
import { finder } from '../scripts/audit-private.mjs';

const kinds = (find, ...a) => find(...a).map(([kind]) => kind);

test('private terms are found in text and inside compiled programs', () => {
  const find = finder(['Yamadaya', '山田製作所'], ['field']);
  assert.deepEqual(kinds(find, 'by yamadaya'), ['private term 1']);
  assert.deepEqual(kinds(find, Buffer.from('0.6.0Yamadayahttps')), ['private term 1'], 'texts of a program touch');
  assert.deepEqual(kinds(find, Buffer.from('\0' + 'Yamadaya', 'utf16le')), ['private term 1']);
  assert.deepEqual(kinds(find, '山田製作所の資料'), ['private term 2']);
  // An account name that is also an ordinary word counts only on its own.
  assert.deepEqual(kinds(find, 'musicfieldorder'), []);
  assert.deepEqual(kinds(find, 'by field.'), ['private term 3']);
});

test('home folders, keys and addresses are found, build machines and placeholders are not', () => {
  const find = finder([]);
  const home = (name) => ['', 'Users', name, '.cargo'].join('/');
  assert.deepEqual(kinds(find, home('hanako')), ['home folder']);
  assert.deepEqual(kinds(find, ['C:', 'Users', 'hanako', 'x'].join('\\')), ['home folder']);
  assert.deepEqual(kinds(find, home('runner') + home('cj/actions-runner')), []);
  assert.deepEqual(kinds(find, 'ghp' + '_' + 'a'.repeat(36)), ['access token']);
  assert.deepEqual(kinds(find, 'hanako' + '@mail.test', true), ['e-mail address']);
  assert.deepEqual(kinds(find, 'icons/128x128@2x.png 1+a@users.noreply.github.com', true), []);
});
