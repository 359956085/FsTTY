import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { spawnSync } from 'node:child_process';
import { build } from 'vite';
import { replayBrowser } from './terminal-reference-browser.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export function createTraces({lines = 10080, cases = 8} = {}) {
  if (!Number.isInteger(lines) || lines < 1 || lines > 12000 || !Number.isInteger(cases) || cases < 1 || cases > 8)
    throw new Error('Reference limits: 1..12000 lines, 1..8 sequential cases');
  return Array.from({length: cases}, (_, index) => {
    // Force one UTF-8 scalar across packets before clearing the transient prefix.
    const steps = [['hex', 'e4'], ['hex', 'b8ad']], parts = [Buffer.from('\x1b[2J\x1b[H')];
    for (let row = 0; row < lines; row++) {
      const text = (index % 2 ? '中文 e\u0301 ' : 'ASCII ') + (row % 7 === 0 ? 'W'.repeat(120) + '中文 ' : '');
      parts.push(Buffer.from('\x1b[' + (31 + row % 6) + 'mREF_' + index + '_' + row + ' ' + text + '0123456789012345678901234567890123456789\x1b[0m\r\n'));
    }
    parts.push(Buffer.from('REF_END_' + index));
    const bytes = Buffer.concat(parts), sizes = [1, 2, 7, 31, 257, 4096];
    let offset = 0, chunk = 0;
    while (offset < bytes.length) {
      const end = Math.min(bytes.length, offset + sizes[chunk++ % sizes.length]);
      steps.push(['hex', bytes.subarray(offset, end).toString('hex')]); offset = end;
    }
    steps.push(['snap'], ['scroll', 17], ['snap'], ['scroll', -17]);
    // Exercise primary/alternate preservation after the history cap has been reached.
    for (const data of ['\x1b[?1049hALT_' + index + '\r\n中文', '\x1b[?1049l']) {
      steps.push(['hex', Buffer.from(data).toString('hex')], ['snap']);
    }
    return {name: 'stream-' + index, cols: 100, rows: 30, steps};
  });
}
export function compareFrames(native, browser) {
  assert(Array.isArray(native) && native.length > 0, 'Reference must contain cases');
  assert.equal(new Set(native.map(t => t.name)).size, native.length, 'Reference case names must be unique');
  assert(native.every(t => typeof t.name === 'string' && t.name && Array.isArray(t.frames) && t.frames.length > 0), 'Reference cases must contain frames');
  assert.deepEqual(browser, native, 'xterm production runtime and registry SDK reference frames');
  return {cases: native.length, frames: native.reduce((n, t) => n + t.frames.length, 0)};
}
export function outsideProject(directory, project = root) {
  const relative = path.relative(project, path.resolve(directory));
  return relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative);
}
function run(binary, args, output) {
  const temporary = path.join(path.dirname(output), 'child-temp');
  fs.mkdirSync(temporary, {recursive: true});
  const child = spawnSync(binary, args, {encoding: 'utf8', maxBuffer: 96 * 1024 * 1024, timeout: 180000, windowsHide: true, env: {...process.env, TEMP: temporary, TMP: temporary}});
  fs.writeFileSync(output + '.stdout', child.stdout || '');
  fs.writeFileSync(output + '.stderr', child.stderr || '');
  if (child.error || child.status !== 0) throw new Error('Reference process failed: ' + (child.error?.message || child.status));
  return child.stdout;
}
export async function main(args) {
  const flags = new Map();
  for (let i = 0; i < args.length; i += 2) {
    if (!['--out', '--browser', '--native-runner'].includes(args[i]) || !args[i + 1]) throw new Error('Expected --out --browser --native-runner');
    if (flags.has(args[i])) throw new Error('Duplicate argument');
    flags.set(args[i], args[i + 1]);
  }
  for (const k of ['--out', '--browser', '--native-runner']) if (!flags.has(k) || !path.isAbsolute(flags.get(k))) throw new Error(k + ' requires an absolute path');
  const out = path.resolve(flags.get('--out'));
  if (!outsideProject(out) || fs.existsSync(out)) throw new Error('Use a fresh directory outside the project');
  fs.mkdirSync(out, {recursive: true});
  if (!outsideProject(fs.realpathSync(out), fs.realpathSync(root))) throw new Error('Output resolves inside the project');
  const traces = createTraces(), corpus = path.join(out, 'traces.json');
  fs.writeFileSync(corpus, JSON.stringify(traces));
  const entry = path.join(out, 'entry.mjs');
  fs.writeFileSync(entry, 'import {installTerminalRuntime} from ' + JSON.stringify(path.join(root, 'src/features/sessions/terminalRuntime.ts').replaceAll('\\', '/')) + '; (' + replayBrowser.toString() + ')(' + JSON.stringify(traces) + ', installTerminalRuntime).then(data => {const bytes = new TextEncoder().encode(JSON.stringify(data)); const chunks = []; for(let i=0;i<bytes.length;i+=32768) chunks.push(String.fromCharCode(...bytes.subarray(i,i+32768))); document.getElementById("result").textContent=btoa(chunks.join(""));}).catch(e => {document.getElementById("result").textContent="ERROR " + e.stack;});');
  const built = await build({configFile: false, root, publicDir: false, envFile: false, logLevel: 'silent', cacheDir: path.join(out, 'vite-cache'),
    build: {write: false, minify: false, lib: {entry, name: 'FsTTYReference', formats: ['iife']}, rollupOptions: {output: {inlineDynamicImports: true}}}});
  const bundles = Array.isArray(built) ? built : [built];
  const bundle = bundles.flatMap(b => b.output).find(file => file.type === 'chunk')?.code;
  if (!bundle) throw new Error('Reference bundle missing');
  const html = path.join(out, 'reference.html'), css = fs.readFileSync(path.join(root, 'node_modules/@xterm/xterm/css/xterm.css'), 'utf8');
  fs.writeFileSync(html, '<!doctype html><meta charset="utf-8"><style>' + css + '</style><body><pre id="result"></pre><script>' + bundle.replace(/<\/script/gi, '<\\/script') + '</script>');
  const profile = path.join(out, 'browser-profile');
  const dom = run(flags.get('--browser'), ['--headless=new', '--disable-extensions', '--disable-background-networking', '--disable-component-update', '--no-first-run', '--no-default-browser-check', '--user-data-dir=' + profile, '--virtual-time-budget=120000', '--dump-dom', pathToFileURL(html).href], path.join(out, 'browser'));
  const match = dom.match(/<pre id="result">([^<]*)<\/pre>/);
  if (!match?.[1] || match[1].startsWith('ERROR')) throw new Error('Browser reference incomplete: ' + (match?.[1]?.slice(0, 800) || 'no result'));
  const browser = JSON.parse(Buffer.from(match[1], 'base64').toString('utf8'));
  const native = JSON.parse(run(flags.get('--native-runner'), [corpus], path.join(out, 'native')));
  fs.writeFileSync(path.join(out, 'browser.json'), JSON.stringify(browser));
  fs.writeFileSync(path.join(out, 'native.json'), JSON.stringify(native));
  const hashes = Object.fromEntries([corpus, flags.get('--native-runner'), flags.get('--browser'), path.join(root, 'src/features/sessions/terminalRuntime.ts')].map(p => [p, createHash('sha256').update(fs.readFileSync(p)).digest('hex')]));
  fs.writeFileSync(path.join(out, 'provenance.json'), JSON.stringify({hashes, node: process.version,
    xterm: JSON.parse(fs.readFileSync(path.join(root, 'node_modules/@xterm/xterm/package.json'), 'utf8')).version,
    scope: 'Sequential byte/parser/buffer correctness through FsTTY xterm runtime and supplied SDK reference executable. Virtual time: no wall-clock performance, UI, memory, transport or eight-concurrent-session claim.'}, null, 2));
  const result = compareFrames(native, browser);
  fs.writeFileSync(path.join(out, 'result.json'), JSON.stringify({passed: true, ...result}, null, 2));
  console.log(JSON.stringify(result));
}
if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main(process.argv.slice(2));
