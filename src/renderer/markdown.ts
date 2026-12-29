// Shows the Markdown that AI apps write in minutes. Everything becomes text in elements made here: HTML in the
// source stays visible as text, and links are written out, as following one would leave the app.
import { h } from './dom.js';

const INLINE = /\*\*([^\n]{1,1000}?)\*\*|`([^`\n]{1,1000})`|!?\[([^\]\n]{1,300})\]\(([^)\s]{1,2000})\)|<br\s?\/?>/g;

function inline(text: string): (Node | string)[] {
  const out: (Node | string)[] = [];
  let from = 0;
  for (const m of text.matchAll(INLINE)) {
    if (m.index > from) out.push(text.slice(from, m.index));
    from = m.index + m[0].length;
    if (m[1]) out.push(h('strong', {}, ...inline(m[1])));
    else if (m[2]) out.push(h('code', {}, m[2]));
    else if (m[3]) out.push(m[3] === m[4] ? m[3] : `${m[3]}（${m[4]}）`);
    else out.push(h('br'));
  }
  if (from < text.length) out.push(text.slice(from));
  return out;
}

/** Lines of one paragraph stay apart, as they are in the source. */
const lines = (rows: string[]) => rows.flatMap((r, i) => (i ? [h('br'), ...inline(r)] : inline(r)));

const cells = (row: string) =>
  row.trim().replace(/\\\|/g, '\0').replace(/^\|/, '').replace(/\|$/, '').split('|').map((c) => c.trim().replace(/\0/g, '|'));

const FENCE = /^\s*(```|~~~)/;
const HEADING = /^(#{1,6})\s+(.*)$/;
const RULE = /^\s*([-*_])(?:\s*\1){2,}\s*$/;
const ITEM = /^(\s*)([-*+・]|\d{1,9}[.)])\s+(.*)$/;
const QUOTE = /^\s*>\s?/;
const isTable = (src: string[], i: number) => {
  const under = src[i + 1] ?? '';
  return src[i].includes('|') && under.includes('|') && under.includes('-') && /^[\s|:-]+$/.test(under);
};
const starts = (src: string[], i: number) =>
  !src[i].trim() || FENCE.test(src[i]) || HEADING.test(src[i]) || RULE.test(src[i]) || ITEM.test(src[i]) || QUOTE.test(src[i]) || isTable(src, i);

export function markdown(text: string): HTMLElement[] {
  const src = text.split('\n');
  const out: HTMLElement[] = [];
  let i = 0;
  while (i < src.length) {
    const line = src[i], head = HEADING.exec(line);
    if (!line.trim()) {
      i++;
    } else if (FENCE.test(line)) {
      const from = ++i;
      while (i < src.length && !FENCE.test(src[i])) i++;
      out.push(h('pre', {}, src.slice(from, i++).join('\n')));
    } else if (head) {
      out.push(h(head[1].length === 1 ? 'h3' : head[1].length === 2 ? 'h4' : 'h5', {}, ...inline(head[2])));
      i++;
    } else if (RULE.test(line)) {
      out.push(h('hr'));
      i++;
    } else if (isTable(src, i)) {
      const row = (r: string, tag: 'th' | 'td') => h('tr', {}, ...cells(r).map((c) => h(tag, {}, ...inline(c))));
      const rows = [row(line, 'th')];
      for (i += 2; i < src.length && src[i].includes('|'); i++) rows.push(row(src[i], 'td'));
      out.push(h('div', { class: 'scroll' }, h('table', {}, ...rows)));
    } else if (QUOTE.test(line)) {
      const rows: string[] = [];
      for (; i < src.length && QUOTE.test(src[i]); i++) rows.push(src[i].replace(QUOTE, ''));
      out.push(h('blockquote', {}, ...lines(rows)));
    } else if (ITEM.test(line)) {
      // Lists that are open, from the outermost to the innermost.
      const open: { indent: number; list: HTMLElement; last: HTMLElement }[] = [];
      for (; i < src.length; i++) {
        const m = RULE.test(src[i]) ? null : ITEM.exec(src[i]);
        if (!m) {
          // More of the item above, indented under it.
          if (!/^\s+\S/.test(src[i]) || starts(src, i)) {
            if (!src[i].trim() && ITEM.test(src[i + 1] ?? '')) continue;
            break;
          }
          open[open.length - 1].last.append(h('br'), ...inline(src[i].trim()));
          continue;
        }
        const indent = m[1].replace(/\t/g, '    ').length, ordered = /\d/.test(m[2]);
        while (open.length > 1 && indent < open[open.length - 1].indent) open.pop();
        const body = m[3].replace(/^\[ \]\s/, '☐ ').replace(/^\[[xX]\]\s/, '☑ ');
        const li = h('li', {}, ...inline(body));
        const top = open[open.length - 1];
        if (!top || indent > top.indent + 1) {
          const list = ordered ? h('ol', { start: parseInt(m[2]) }) : h('ul');
          if (top) top.last.append(list);
          else out.push(list);
          open.push({ indent, list, last: li });
        } else {
          if (top.list.tagName !== (ordered ? 'OL' : 'UL') && open.length === 1) break;
          top.last = li;
        }
        open[open.length - 1].list.append(li);
      }
    } else {
      const from = i++;
      while (i < src.length && !starts(src, i)) i++;
      out.push(h('p', {}, ...lines(src.slice(from, i))));
    }
  }
  return out;
}
