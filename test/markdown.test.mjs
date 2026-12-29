import test from 'node:test';
import assert from 'node:assert/strict';
import { markdown } from '../dist/renderer/markdown.js';

const escape = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;');
class El {
  constructor(tag) { this.tagName = tag.toUpperCase(); this.kids = []; }
  append(...k) { this.kids.push(...k); }
  toString() {
    const t = this.tagName.toLowerCase();
    return `<${t}>${this.kids.map((k) => (typeof k === 'string' ? escape(k) : String(k))).join('')}</${t}>`;
  }
}
const show = (text) => {
  globalThis.document = { createElement: (t) => new El(t) };
  try { return markdown(text).join(''); } finally { delete globalThis.document; }
};

test('shows the Markdown that AI apps write in minutes', () => {
  assert.equal(show('# 定例\n## 概要\n一行目\n二行目\n\n---'), '<h3>定例</h3><h4>概要</h4><p>一行目<br></br>二行目</p><hr></hr>');
  assert.equal(show('- **決定**: `A`\n  - 詳細\n- [ ] 宿題\n\n1. 一\n2. 二'),
    '<ul><li><strong>決定</strong>: <code>A</code><ul><li>詳細</li></ul></li><li>☐ 宿題</li></ul><ol><li>一</li><li>二</li></ol>');
  assert.equal(show('| 内容 | 担当 |\n|---|:-:|\n| a\\|b<br>c | 未定 |\n終わり'),
    '<div><table><tr><th>内容</th><th>担当</th></tr><tr><td>a|b<br></br>c</td><td>未定</td></tr></table></div><p>終わり</p>');
  assert.equal(show('> 引用\n```\n# そのまま\n```'), '<blockquote>引用</blockquote><pre># そのまま</pre>');
});

test('HTML stays text and links are only written out', () => {
  assert.equal(show('<script>alert(1)</script>'), '<p>&lt;script>alert(1)&lt;/script></p>');
  assert.equal(show('[資料](javascript:x) ![絵](http://example.com/a.png)'), '<p>資料（javascript:x） 絵（http://example.com/a.png）</p>');
});

test('ends on any input, and soon', () => {
  const t0 = performance.now();
  for (const s of ['*', '**a', '[', '`', '- ', '|', '|-', '> ', '```\n', '#', '- a\n\n', '1. a\n - b\n', '|\n|-|\n', '  x\n- y\n']) show(s.repeat(30000 / s.length));
  assert.ok(performance.now() - t0 < 5000);
});
