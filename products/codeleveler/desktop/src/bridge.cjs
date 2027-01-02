const { spawn } = require('node:child_process');
const { createInterface } = require('node:readline');

// Bounded backoff: the first reconnect is immediate enough to feel automatic,
// later attempts stay sparse, and the list ends so a broken install stops
// instead of polling forever. The renderer offers a manual retry at that point.
const DEFAULT_RETRY_DELAYS = [500, 1000, 2000, 4000, 8000, 15000, 30000, 30000];

class Bridge {
  constructor(binary, options = {}) {
    this.binary = binary;
    this.onEvent = options.onEvent ?? (() => {});
    this.onMindspaceState = options.onMindspaceState ?? (() => {});
    this.knowledgeRuntime = { state: 'unverified' };
    this.onState = options.onState ?? (() => {});
    this.retryDelays = options.retryDelaysMs ?? DEFAULT_RETRY_DELAYS;
    // The production argv is fixed. Tests inject a peer script here instead of
    // wrapping the interpreter in a shell shim, which Windows cannot spawn.
    this.args = options.args ?? ['desktop-bridge'];
    this.env = options.env ?? process.env;
    this.pending = new Map(); this.nextId = 0;
    this.child = null; this.connectedChild = null; this.retryTimer = null;
    this.closed = false; this.everConnected = false; this.attempt = 0;
    // Two independent facts. `bridgeState` is this process channel; runtime
    // state is what the child proved about the runtime (handshake + a real
    // operation). A live child never implies a usable runtime.
    this.bridgeState = 'starting';
    this.runtimeState = { state: 'unverified' };
    this.spawn();
  }

  state(state, extra = {}) {
    const changed = this.bridgeState !== state;
    this.bridgeState = state;
    if (changed) {
      if (state !== 'connected') this.knowledgeRuntime = { state: 'unverified' };
      this.onMindspaceState(this.mindspaceStatus());
    }
    this.current = {
      event: 'connection',
      state,
      ...extra,
      runtime: this.runtimeState,
    };
    try { this.onState(this.current); } catch { /* a UI listener must not break transport */ }
  }

  mindspaceStatus() {
    return { event: 'connection', state: this.bridgeState, runtime: this.knowledgeRuntime };
  }

  status() {
    return this.current ?? {
      event: 'connection',
      state: this.closed ? 'closed' : 'connecting',
      runtime: this.runtimeState,
    };
  }

  /** Apply a runtime-plane fact emitted by the child bridge. */
  applyRuntime(runtime) {
    if (!runtime || typeof runtime !== 'object') return;
    // A state transition is a fresh fact: fields that belonged to the previous
    // state (a failure, an attempt count, a message) must not leak into it.
    // Same-state updates merge, so a reconnect attempt can add its counter.
    this.runtimeState = runtime.state && runtime.state !== this.runtimeState.state
      ? { ...runtime }
      : { ...this.runtimeState, ...runtime };
    this.state(this.closed ? 'closed' : 'connected');
  }

  spawn() {
    this.retryTimer = null;
    if (this.closed) return;
    // A new child has attached to no runtime yet. Readiness has to be
    // re-proven by this bridge process before the UI may call it ready.
    this.runtimeState = { state: 'unverified' };
    let child;
    try {
      // Windows cannot CreateProcess a .cmd/.bat directly; development shims use
      // a batch wrapper, while the packaged/source runtime is always a PE exe.
      let program = this.binary;
      let argv = this.args;
      let verbatim = false;
      if (process.platform === 'win32' && /\.(cmd|bat)$/i.test(program)) {
        const quoted = [program, ...argv].map(part => `"${String(part).replaceAll('"', '\\"')}"`).join(' ');
        program = process.env.ComSpec || 'cmd.exe';
        argv = ['/d', '/s', '/c', `"${quoted}"`];
        verbatim = true;
      }
      child = spawn(program, argv, { stdio: ['pipe', 'pipe', 'pipe'], env: this.env, windowsHide: true, windowsVerbatimArguments: verbatim });
    } catch (error) { this.lost(null, error); return; }
    this.child = child;
    child.stderr.on('data', data => process.stderr.write(data));
    const lines = createInterface({ input: child.stdout });
    lines.on('line', line => {
      if (this.child !== child) return;
      let frame; try { frame = JSON.parse(line); } catch { this.drop(child, new Error('Runtime bridge returned invalid JSON')); return; }
      this.markConnected(child);
      if (frame.event) {
        // Connection-plane facts are the child's proof about the runtime.
        // They are merged into the one status the renderer reads, not
        // forwarded as opaque runtime events.
        if (frame.event === 'mindspace_connection' && frame.runtime) {
          this.knowledgeRuntime = frame.runtime;
          this.onMindspaceState(this.mindspaceStatus());
          return;
        }
        if (frame.event === 'connection' && frame.runtime) { this.applyRuntime(frame.runtime); return; }
        this.onEvent(frame); return;
      }
      const pending = this.pending.get(String(frame.id));
      if (!pending) return;
      this.pending.delete(String(frame.id)); clearTimeout(pending.timer);
      if (frame.ok) pending.resolve(frame.result);
      else {
        const error = new Error(frame.error?.message ?? 'Runtime request failed');
        error.kind = frame.error?.kind; error.code = frame.error?.code; error.state = frame.error?.state; error.nextStep = frame.error?.next_step;
        pending.reject(error);
      }
    });
    child.on('error', error => { if (this.child === child) this.lost(child, error); });
    child.on('exit', (code, signal) => { if (this.child === child) this.lost(child, new Error(`Runtime bridge disconnected (${signal ?? code})`)); });
    // A fresh child speaks only when asked. The probe proves the pipe before
    // `connected` is reported, which is also what triggers session restore.
    this.request('ping').catch(() => {});
  }

  markConnected(child) {
    if (this.connectedChild === child) return;
    this.connectedChild = child;
    const resumed = this.everConnected;
    this.everConnected = true;
    this.attempt = 0;
    this.state('connected', { resumed });
  }

  // A live child that violates the protocol is not trustworthy. Kill it, then
  // use the same bounded respawn path instead of leaving a half-dead pipe.
  drop(child, error) {
    try { child.kill(); } catch { /* already gone */ }
    this.lost(child, error);
  }

  lost(child, error) {
    if (child !== null && this.child !== child) return;
    this.child = null; this.connectedChild = null;
    this.runtimeState = { state: 'unverified' };
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      const failure = new Error(error?.message ?? 'Runtime bridge disconnected');
      // A request already written to the pipe may have reached the runtime
      // before the process died; one that never got that far definitely did not.
      failure.kind = pending.sent ? 'outcome_unknown' : 'not_sent';
      if (error?.code) failure.code = error.code;
      pending.reject(failure);
    }
    this.pending.clear();
    if (this.closed) return;
    this.state('disconnected', { message: error?.message ?? 'Runtime bridge disconnected' });
    this.schedule();
  }

  schedule() {
    const delay = this.retryDelays[this.attempt];
    if (delay === undefined) {
      this.state('failed', { attempt: this.attempt, message: '无法连接 Runtime，请重试' });
      return;
    }
    this.attempt += 1;
    this.state('reconnecting', { attempt: this.attempt, retry_in_ms: delay });
    this.retryTimer = setTimeout(() => this.spawn(), delay);
  }

  /**
   * The user-visible retry. A dead child is respawned; a live child performs a
   * real runtime re-handshake and re-watch, so this is never a timer reset or
   * a UI-only status change.
   */
  async reconnect(method = 'reconnect_runtime') {
    if (this.closed) {
      const error = new Error('Desktop is closing'); error.kind = 'closed';
      throw error;
    }
    if (!this.child) {
      if (this.retryTimer) { clearTimeout(this.retryTimer); this.retryTimer = null; }
      this.attempt = 0;
      this.spawn();
      return { ok: true };
    }
    return this.request(method);
  }

  request(method, params = {}) {
    if (this.closed) {
      const error = new Error('Desktop is closing'); error.kind = 'closed';
      return Promise.reject(error);
    }
    const child = this.child;
    if (!child || child.stdin.destroyed) {
      const error = new Error('Runtime bridge is reconnecting; the request was not sent');
      error.kind = 'not_sent';
      return Promise.reject(error);
    }
    const id = String(++this.nextId);
    return new Promise((resolve, reject) => {
      // A timeout is uncertain delivery, never a successful task or automatic retry.
      const timer = setTimeout(() => {
        this.pending.delete(id);
        const error = new Error('Runtime request timed out; delivery may have occurred. Refresh before sending again.');
        error.kind = 'outcome_unknown';
        reject(error);
      }, 45000);
      const pending = { resolve, reject, timer, sent: false };
      this.pending.set(id, pending);
      try {
        child.stdin.write(JSON.stringify({ id, method, params }) + '\n', error => {
          if (!error) { pending.sent = true; return; }
          clearTimeout(timer); this.pending.delete(id);
          const failure = new Error(error.message); failure.kind = 'not_sent';
          reject(failure);
        });
      } catch (error) {
        clearTimeout(timer); this.pending.delete(id);
        const failure = new Error(error.message); failure.kind = 'not_sent';
        reject(failure);
      }
    });
  }

  close() {
    if (this.closing) return this.closing;
    this.closed = true;
    if (this.retryTimer) { clearTimeout(this.retryTimer); this.retryTimer = null; }
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      const error = new Error('Desktop closed'); error.kind = 'closed';
      pending.reject(error);
    }
    this.pending.clear();
    const child = this.child;
    this.child = null; this.connectedChild = null;
    if (!child) return (this.closing = Promise.resolve());
    try { child.stdin.end(); } catch { /* already gone */ }
    this.closing = new Promise(resolve => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve();
      // Allow a graceful browser shutdown (profile flush) to finish before the
      // bridge process is force-killed.
      const timer = setTimeout(() => { try { child.kill(); } catch { /* gone */ } resolve(); }, 12000);
      child.once('exit', () => { clearTimeout(timer); resolve(); });
    });
    return this.closing;
  }
}
module.exports = { Bridge };
