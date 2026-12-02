/* global document */
// Browser-only acceptance entry. Uses FsTTY's actual xterm runtime, not a mock parser.
export async function replayBrowser(traces, installTerminalRuntime) {
  const results = [];
  for (const trace of traces) {
    const host = document.createElement('div');
    host.style.cssText = 'width:1000px;height:700px';
    document.body.append(host);
    const runtime = await installTerminalRuntime({
      container: host, isActive: () => true, isCancelled: () => false,
      isRemoteClipboardAllowed: () => false, isVisible: () => true,
      onClipboardWriteError: () => { throw new Error('Unexpected clipboard access'); },
      theme: 'light', terminalColorScheme: 'default', terminalFontSize: 13, fontFamily: 'consolas',
    });
    if (!runtime) throw new Error('Runtime installation cancelled');
    try {
      const term = runtime.terminal;
      term.resize(trace.cols, trace.rows);
      const frames = [];
      const ink = (cell, prefix) => cell['is' + prefix + 'Default']() ? null :
        [cell['is' + prefix + 'RGB']() ? 'rgb' : 'index', cell['get' + prefix + 'Color']()];
      const snapshot = () => {
        const buffer = term.buffer.active;
        const lines = [], wrapped = [];
        for (let y = 0; y < term.rows; y++) {
          const row = buffer.getLine(buffer.viewportY + y), cells = [];
          wrapped.push(row.isWrapped);
          for (let x = 0; x < term.cols; x++) {
            const c = row.getCell(x);
            cells.push([c.getChars() || ' ', c.getWidth(), ink(c, 'Fg'), ink(c, 'Bg'),
              !!c.isBold(), !!c.isItalic(), !!c.isUnderline(), !!c.isInverse(), !!c.isDim(), !!c.isStrikethrough()]);
          }
          lines.push(cells);
        }
        frames.push({lines, wrapped, tracking: term.modes.mouseTrackingMode,
          cursor: [buffer.cursorX, buffer.cursorY], history: buffer.baseY,
          offset: buffer.baseY - buffer.viewportY, alternate: buffer.type === 'alternate',
          selection: term.getSelection(), writes: [], osc: []});
      };
      for (const [op, a, b] of trace.steps) {
        if (op === 'hex') {
          const bytes = Uint8Array.from(a.match(/../g) || [], s => parseInt(s, 16));
          await new Promise(resolve => term.write(bytes, resolve));
        } else if (op === 'resize') term.resize(a, b);
        else if (op === 'scroll') term.scrollLines(-a);
        else if (op === 'snap') snapshot();
        else throw new Error('Unsupported reference operation: ' + op);
      }
      snapshot();
      results.push({name: trace.name, frames});
    } finally { runtime.dispose(); host.remove(); }
  }
  return results;
}
