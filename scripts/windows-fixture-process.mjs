import { spawn } from 'node:child_process';
import { performance } from 'node:perf_hooks';

// Windows process creation may itself block the caller. Keep that cost out of
// the fixture's run deadline, while still rejecting excessive startup latency.
export function runWindowsFixture(executable, args, {
  startupTimeout = 20_000,
  timeout = 10_000,
  spawnProcess = spawn,
  now = () => performance.now(),
} = {}) {
  return new Promise(resolve => {
    const started = now();
    let child;
    try {
      child = spawnProcess(executable, args, { windowsHide: false });
    } catch (error) {
      resolve({ error, status: null, signal: null, spawnMs: now() - started });
      return;
    }
    const spawnMs = now() - started;
    let error;
    let timer;
    let running = false;
    let runStarted;
    const expire = phase => {
      if (error) return;
      error = Object.assign(new Error(`Windows fixture ${phase} timed out`), {
        code: 'ETIMEDOUT', phase, executable, args, spawnMs, elapsedMs: now() - started,
      });
      // ChildProcess retains the owned process handle; never kill by a guessed PID.
      child.kill();
    };
    child.stdout?.resume();
    child.stderr?.resume();
    child.once('error', failure => { error ??= failure; });
    child.once('spawn', () => {
      clearTimeout(timer);
      if (error) return;
      if (now() - started >= startupTimeout) {
        expire('startup');
        return;
      }
      running = true;
      runStarted = now();
      timer = setTimeout(() => expire('run'), timeout);
    });
    child.once('close', (status, signal) => {
      clearTimeout(timer);
      resolve({ error, status, signal, spawnMs, runMs: running ? now() - runStarted : null });
    });
    if (spawnMs >= startupTimeout) expire('startup');
    else timer = setTimeout(() => expire('startup'), startupTimeout - spawnMs);
  });
}
