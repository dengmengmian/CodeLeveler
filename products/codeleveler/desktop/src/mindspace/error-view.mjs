// Diagnostic sink for runtime/transport details. The primary user-facing copy
// comes from errors.mjs (structured codes); raw diagnostics stay in this
// bounded in-memory log and console only, never in ordinary UI surfaces.
const MAX_DIAGNOSTICS = 100;

export function recordDiagnostic(scope, detail) {
  const text = String(detail ?? '').trim();
  if (!text) return;
  const entry = { at: new Date().toISOString(), scope: String(scope ?? 'mindspace'), detail: text.slice(0, 4096) };
  try {
    const log = globalThis.__levelerDiagnostics ?? (globalThis.__levelerDiagnostics = []);
    log.push(entry);
    if (log.length > MAX_DIAGNOSTICS) log.splice(0, log.length - MAX_DIAGNOSTICS);
  } catch { /* diagnostic buffer unavailable */ }
  try { console.debug('[mindspace-diagnostic]', entry.scope, entry.detail); } catch { /* console unavailable */ }
}

export function appendTechnicalDetail(_container, detail) {
  recordDiagnostic('mindspace', detail);
}
