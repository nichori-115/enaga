// Looks for personal information in what leaves this PC: tracked files, the Git history and built packages.
//   node scripts/audit-private.mjs                 tracked files
//   node scripts/audit-private.mjs --history       every commit, message, author and file on all branches and tags
//   node scripts/audit-private.mjs --range A..B    the same for some commits
//   node scripts/audit-private.mjs <path>...       built files, folders, .dmg and .zip
// What to look for beyond the patterns below is known only on this PC and must not be committed: the name of the user
// account, the Git identity, and the lines of `private-terms` in the .git folder (or ENAGA_PRIVATE_TERMS), which Git
// itself never uploads. Hits do not print the term, as build logs are public.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const git = (args, input) => execFileSync('git', args, { input, maxBuffer: 2 ** 31 - 1 });
const text = (args) => git(args).toString('utf8');

/** People and machines that may be named: build machines, placeholders. */
const ANYONE = /^(runner|runneradmin|runneruser|shared|public|default|user|username|name|you|me|example|x)$/i;
const PATTERNS = [
  ['home folder', /(?:\/Users\/|\/home\/|[A-Z]:\\{1,2}Users\\{1,2})([A-Za-z0-9][\w.-]*)/g, (m) => !ANYONE.test(m[1]) && !m.input.startsWith('actions-runner', m.index + m[0].length + 1)],
  ['private key', /-----BEGIN [A-Z ]*PRIVATE KEY-----\s+[A-Za-z0-9+/]/g],
  ['access token', /\b(?:gh[pousr]_[A-Za-z0-9]{36}|github_pat_\w{40}|hf_[A-Za-z0-9]{34}|sk-[A-Za-z0-9_-]{40}|AKIA[A-Z0-9]{16})/g],
];
const EMAIL = /[\w.+-]+@[\w-]+(?:\.[\w-]+)*\.[a-z]{2,}/gi;
const EMAIL_OK = /@[23]x\.png$|@(?:users\.noreply\.github\.com|(?:[\w-]+\.)*example\.(?:com|org|net))$|^(?:noreply@github\.com|noreply@anthropic\.com|cursoragent@cursor\.com|git@github\.com)$/i;

/** Bytes as one character each, so that text files and binaries are searched alike. */
const bytes = (s, encoding = 'utf8') => Buffer.from(s, encoding).toString('latin1');
const escape = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** `words`: terms that may be part of an ordinary word, like many account names. The others count anywhere: compiled
 *  programs hold their texts one after another, without a gap. */
export function finder(terms, words = []) {
  const known = [...terms, ...words].map((term) => {
    const edge = words.includes(term);
    // Windows programs hold text as UTF-16 too.
    const plain = escape(bytes(term)), wide = escape(bytes(term, 'utf16le'));
    return new RegExp(edge ? `(?<![A-Za-z0-9])${plain}(?![A-Za-z0-9])|${wide}` : `${plain}|${wide}`, 'gi');
  });
  /** What is wrong with `data`: [kind, how often]. `written`: by people, so e-mail addresses count. */
  return (data, written = false) => {
    const s = Buffer.isBuffer(data) ? data.toString('latin1') : bytes(data);
    const out = [];
    const add = (kind, n) => { if (n) out.push([kind, n]); };
    known.forEach((re, i) => add(`private term ${i + 1}`, [...s.matchAll(re)].length));
    for (const [kind, re, counts = () => true] of PATTERNS) add(kind, [...s.matchAll(re)].filter(counts).length);
    if (written) add('e-mail address', [...s.matchAll(EMAIL)].filter((m) => !EMAIL_OK.test(m[0])).length);
    return out;
  };
}

export function privateTerms() {
  const config = (...key) => { try { return text(['config', ...key]).trim(); } catch { return ''; } };
  const file = path.resolve(text(['rev-parse', '--git-common-dir']).trim(), 'private-terms');
  const own = `${process.env.ENAGA_PRIVATE_TERMS ?? ''}\n${fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : ''}`
   .split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith('#'));
  // The global address is used wherever a new clone does not set its own.
  const emails = [config('user.email'), config('--global', 'user.email')].filter((e) => !EMAIL_OK.test(e));
  const long = (t) => t.length >= 3 && !ANYONE.test(t);
  return { terms: [...new Set([...own, ...emails])].filter(long), words: [os.userInfo().username].filter((t) => long(t) && !own.includes(t)) };
}

const isText = (b) => !b.subarray(0, 8000).includes(0);

function* filesUnder(p) {
  if (fs.lstatSync(p).isSymbolicLink()) return;
  if (fs.statSync(p).isDirectory()) for (const f of fs.readdirSync(p)) yield* filesUnder(path.join(p, f));
  else yield p;
}

function auditBuilt(p, find, report) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'audit-'));
  try {
    let root = p;
    if (p.endsWith('.dmg')) {
      execFileSync('hdiutil', ['attach', '-nobrowse', '-readonly', '-mountpoint', tmp, p], { stdio: 'ignore' });
      root = tmp;
    } else if (p.endsWith('.zip')) {
      execFileSync('tar', ['-xf', path.resolve(p), '-C', tmp]);
      root = tmp;
    }
    let n = 0;
    for (const f of filesUnder(root)) {
      n++;
      const name = root === p ? f : `${p}: ${path.relative(root, f)}`;
      report(name, [...find(path.basename(f)), ...find(fs.readFileSync(f))]);
    }
    return n;
  } finally {
    if (p.endsWith('.dmg')) execFileSync('hdiutil', ['detach', tmp], { stdio: 'ignore' });
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

function auditTracked(find, report) {
  const files = text(['ls-files', '-z']).split('\0').filter((f) => f && fs.existsSync(f) && fs.lstatSync(f).isFile());
  for (const f of files) {
    const b = fs.readFileSync(f);
    report(f, [...find(f), ...find(b, isText(b) && !f.endsWith('package-lock.json'))]);
  }
  return files.length;
}

function auditHistory(revs, find, report) {
  const commits = text(['log', '--format=%H%x00%an%x00%ae%x00%cn%x00%ce%x00%B%x01', ...revs]).split('\x01').map((c) => c.trim()).filter(Boolean);
  for (const c of commits) {
    const [id, ...rest] = c.split('\0');
    report(`commit ${id.slice(0, 10)} (author or message)`, find(rest.join('\n'), true));
  }
  const names = new Map();
  for (const l of text(['rev-list', '--objects', ...revs]).split('\n')) {
    const i = l.indexOf(' ');
    if (i > 0 && l.length > i + 1) names.set(l.slice(0, i), l.slice(i + 1));
  }
  const all = git(['cat-file', '--batch', '--buffer'], [...names.keys()].join('\n') + '\n');
  for (let at = 0; at < all.length;) {
    const end = all.indexOf(10, at);
    const [id, type, size] = all.toString('latin1', at, end).split(' ');
    const b = all.subarray(end + 1, end + 1 + Number(size));
    at = end + 2 + Number(size);
    if (type !== 'blob') continue;
    const f = names.get(id);
    report(`${f} (object ${id.slice(0, 10)})`, [...find(f), ...find(b, isText(b) && !f.endsWith('package-lock.json'))]);
  }
  return commits.length;
}

function main(args) {
  const { terms, words } = privateTerms(), find = finder(terms, words);
  let bad = 0;
  const report = (where, hits) => {
    for (const [kind, n] of hits) { bad++; console.error(`${where}: ${kind}${n > 1 ? ` (${n} times)` : ''}`); }
  };
  const said = [];
  const range = args.indexOf('--range');
  if (range >= 0) said.push(`${auditHistory(args.splice(range, 2)[1].split(' '), find, report)} commits`);
  if (args.includes('--history')) {
    said.push(`${auditHistory(['--branches', '--tags', '--remotes'], find, report)} commits`);
    for (const l of text(['for-each-ref', 'refs/tags', '--format=%(refname:short) %(taggername) %(taggeremail) %(contents)']).split('\n')) report('tag', find(l, true));
    args.splice(args.indexOf('--history'), 1);
  }
  for (const p of args) said.push(`${auditBuilt(p, find, report)} files in ${p}`);
  if (!said.length) said.push(`${auditTracked(find, report)} tracked files`);
  console.log(`Personal information: ${bad ? `${bad} places` : 'none found'} in ${said.join(', ')}; ${terms.length + words.length} private terms known.`);
  if (bad) process.exit(1);
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) main(process.argv.slice(2));
