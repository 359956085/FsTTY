import { EventEmitter } from 'node:events';
import { afterEach, expect, it, vi } from 'vitest';
import { runWindowsFixture } from './windows-fixture-process.mjs';

afterEach(() => vi.useRealTimers());

function childFixture() {
  const child = new EventEmitter();
  child.kill = vi.fn(() => {
    queueMicrotask(() => child.emit('close', null, 'SIGTERM'));
    return true;
  });
  return child;
}

it('gives a slow-created process the full run budget and cancels its startup timer', async () => {
  vi.useFakeTimers();
  const child = childFixture();
  let offset = 0;
  const initial = Date.now();
  const result = runWindowsFixture('fixture', [], {
    now: () => Date.now() - initial + offset,
    spawnProcess: () => { offset = 11_000; return child; },
  });
  child.emit('spawn');
  await vi.advanceTimersByTimeAsync(9_999);
  expect(child.kill).not.toHaveBeenCalled();
  child.emit('close', 0, null);
  expect(await result).toMatchObject({ error: undefined, status: 0, spawnMs: 11_000, runMs: 9_999 });
  expect(vi.getTimerCount()).toBe(0);
});

it('rejects excessive creation time instead of silently extending startup', async () => {
  vi.useFakeTimers();
  const child = childFixture();
  let current = 0;
  const result = runWindowsFixture('fixture', [], {
    now: () => current,
    spawnProcess: () => { current = 20_001; return child; },
  });
  expect(await result).toMatchObject({ error: { code: 'ETIMEDOUT', phase: 'startup' }, runMs: null });
  expect(child.kill).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBe(0);
});

it('kills a running fixture at the unchanged ten-second deadline and waits for close', async () => {
  vi.useFakeTimers();
  const child = childFixture();
  const result = runWindowsFixture('fixture', [], { spawnProcess: () => child });
  child.emit('spawn');
  await vi.advanceTimersByTimeAsync(9_999);
  expect(child.kill).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(await result).toMatchObject({ error: { code: 'ETIMEDOUT', phase: 'run' }, signal: 'SIGTERM' });
  expect(child.kill).toHaveBeenCalledTimes(1);
});

it('preserves launch errors and nonzero exit codes', async () => {
  const child = childFixture();
  const result = runWindowsFixture('fixture', [], { spawnProcess: () => child });
  const error = Object.assign(new Error('missing executable'), { code: 'ENOENT' });
  child.emit('error', error);
  child.emit('close', -1, null);
  expect(await result).toMatchObject({ error, status: -1 });
  const exited = childFixture();
  const exit = runWindowsFixture('fixture', [], { spawnProcess: () => exited });
  exited.emit('spawn');
  exited.emit('close', 7, null);
  expect(await exit).toMatchObject({ error: undefined, status: 7 });
});

it('reaps an actual nonresponsive child and reports an actual child failure', async () => {
  const hung = await runWindowsFixture(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { timeout: 250 });
  expect(hung.error).toMatchObject({ code: 'ETIMEDOUT', phase: 'run' });
  expect(hung.status === 0).toBe(false);
  const failed = await runWindowsFixture(process.execPath, ['-e', 'process.exit(7)']);
  expect(failed.error).toBeUndefined();
  expect(failed.status).toBe(7);
});
