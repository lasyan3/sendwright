// Writes THIRD-PARTY-LICENSES.txt: crates linked into the Windows and Linux builds, then the libraries of assets/js.
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';

const args = ['metadata', '--format-version', '1', '--locked', '--filter-platform', 'x86_64-pc-windows-msvc',
  '--filter-platform', 'x86_64-unknown-linux-gnu'];
const meta = JSON.parse(execFileSync('cargo', args, { maxBuffer: 1 << 28, encoding: 'utf8' }));
const nodes = new Map(meta.resolve.nodes.map(n => [n.id, n]));
const reached = new Set();
const visit = id => {
  if (reached.has(id)) return;
  reached.add(id);
  // `kind: null` is a normal dependency; build and dev ones are not shipped.
  for (const d of nodes.get(id).deps) if (d.dep_kinds.some(k => k.kind === null)) visit(d.pkg);
};
visit(meta.resolve.root);

const licenseFiles = dir => readdirSync(dir, { withFileTypes: true, recursive: true })
  .filter(e => e.isFile() && /^(licen[sc]e|copying|notice|copyright|unlicense)([-._].*)?$/i.test(e.name) && !/\.(rs|py|js|json|toml)$/i.test(e.name))
  .map(e => join(e.parentPath, e.name)).sort();

const line = '='.repeat(80);
const list = [], texts = new Map(), missing = [];
const crates = meta.packages.filter(p => reached.has(p.id) && p.id !== meta.resolve.root)
  .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
for (const p of crates) {
  const label = `${p.name} ${p.version}`, dir = dirname(p.manifest_path), files = licenseFiles(dir);
  list.push(`${label} | ${p.license ?? 'see license file'} | ${p.repository ?? `https://crates.io/crates/${p.name}`}`);
  if (!files.length) missing.push(`${label} | ${p.license} | ${p.authors.join(', ') || 'authors not stated'}`);
  for (const f of files) {
    const text = readFileSync(f, 'utf8').replace(/\r\n/g, '\n').trim();
    if (!texts.has(text)) texts.set(text, []);
    texts.get(text).push(`${label} (${relative(dir, f).replaceAll('\\', '/')})`);
  }
}
writeFileSync('THIRD-PARTY-LICENSES.txt', [
  'Third-party software included in Sendwright (Windows and Linux builds).\n',
  `${line}\nRust crates: name | license | source\n${line}\n`, list.join('\n'),
  `\n${line}\nCrates published without a license file: name | license | authors\n${line}\n`, missing.join('\n'), '',
  ...[...texts].map(([text, users]) => `${line}\n${users.join('\n')}\n${line}\n\n${text}\n`),
  `${line}\nJavaScript libraries (assets/js)\n${line}\n`, readFileSync('assets/js/LICENSES.txt', 'utf8'),
].join('\n'));
console.log(`${crates.length} crates, ${texts.size} texts, ${missing.length} without a license file`);
