// Layout worker for the MindSpace graph. Versioned by request generation;
// the client terminates stale workers instead of letting old results win.
/* global self */
import { computeGraphLayout } from './graph-layout.mjs';

self.onmessage = event => {
  const message = event?.data;
  if (!message || message.type !== 'layout') return;
  try {
    const result = computeGraphLayout(message.input, message.options ?? {});
    const positions = Float64Array.from(result.positions);
    self.postMessage({
      type: 'result',
      generation: message.generation,
      result: { ...result, positions },
    }, [positions.buffer]);
  } catch (error) {
    self.postMessage({
      type: 'error',
      generation: message.generation,
      error: String(error?.message ?? error),
    });
  }
};