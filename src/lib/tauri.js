// Thin access to the global Tauri API (withGlobalTauri) and the `ff` event stream.

export const invoke = window.__TAURI__.core.invoke;

/** @param {(e: FFEvent) => void} handler */
export function onEvent(handler) {
  return window.__TAURI__.event.listen('ff', (e) => handler(/** @type {FFEvent} */ (e.payload)));
}

/** @param {unknown} err */
export function errorText(err) {
  return err instanceof Error ? err.message : String(err);
}
