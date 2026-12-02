import { expect, it } from 'vitest';
import path from 'node:path';
import { compareFrames, createTraces, outsideProject } from './terminal-reference.mjs';
it('generates identical byte chunks and checkpoints for both consumers', () => {
  const traces = createTraces({lines: 12, cases: 2});
  expect(traces).toEqual(createTraces({lines: 12, cases: 2}));
  const chunks = traces[1].steps.slice(0, traces[1].steps.findIndex(s => s[0] === 'snap')).filter(s => s[0] === 'hex').map(s => Buffer.from(s[1], 'hex'));
  expect(chunks.slice(0, 2).map(b => b.toString('hex'))).toEqual(['e4', 'b8ad']);
  expect(chunks.slice(2, 7).map(b => b.length)).toEqual([1, 2, 7, 31, 257]);
  expect(chunks[7].length).toBeLessThanOrEqual(4096);
  expect(Buffer.concat(chunks).toString('utf8')).toMatch(/REF_END_1$/);
  const stream = traces[1].steps.filter(s => s[0] === 'hex').map(s => Buffer.from(s[1], 'hex'));
  const text = Buffer.concat(stream).toString('utf8');
  expect(text).toContain('REF_1_11 中文 e\u0301');
  expect(text).toContain('W'.repeat(120) + '中文');
  expect(text).not.toContain('\ufffd');
  expect(chunks.some(chunk => { try { new TextDecoder('utf-8', {fatal: true}).decode(chunk); return false; } catch { return true; } })).toBe(true);
  expect(text).toContain('REF_END_1');
  expect(traces[1].steps.filter(s => s[0] === 'snap')).toHaveLength(4);
});
it('bounds corpus growth and includes enough rows to cross the old history limit', () => {
  for (const options of [{lines: 0}, {lines: 12001}, {cases: 0}, {cases: 9}, {lines: 1.5}]) expect(() => createTraces(options)).toThrow();
  const [t] = createTraces({cases: 1});
  const text = Buffer.concat(t.steps.filter(s => s[0] === 'hex').map(s => Buffer.from(s[1], 'hex'))).toString('utf8');
  expect(text).toContain('REF_0_10079 ');
});
it('rejects any cell, cursor, scroll or case-count difference', () => {
  const frame = {lines: [[['中', 2]]], cursor: [1, 1], offset: 4};
  const native = [{name: 'case', frames: [frame]}];
  expect(compareFrames(native, structuredClone(native))).toEqual({cases: 1, frames: 1});
  for (const key of ['lines', 'cursor', 'offset']) {
    const other = structuredClone(native); other[0].frames[0][key] = null;
    expect(() => compareFrames(native, other)).toThrow();
  }
  expect(() => compareFrames(native, [])).toThrow();
  expect(() => compareFrames([], [])).toThrow();
  expect(() => compareFrames([...native, ...native], [...native, ...native])).toThrow();
});
it('keeps diagnostics outside the repository, including sibling path names', () => {
  const root = path.resolve('project');
  expect(outsideProject(root, root)).toBe(false);
  expect(outsideProject(path.join(root, 'tmp'), root)).toBe(false);
  expect(outsideProject(root + '-evidence', root)).toBe(true);
});
