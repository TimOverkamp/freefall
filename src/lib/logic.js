// Pure helpers shared by the overlay, pill and dev windows. No DOM: importable by `bun test`.

/** @type {Record<AgentState, string>} */
export const STATE_LABELS = {
  idle: 'Idle',
  listening: 'Listening',
  thinking: 'Thinking',
  acting: 'Acting',
  paused: 'Paused',
  confirm: 'Confirm',
};

/** @param {string} state */
export function stateLabel(state) {
  return STATE_LABELS[/** @type {AgentState} */ (state)] ?? state;
}

/**
 * Physical desktop px → CSS px inside a window at physical `pos` with DPI `scale`.
 * @param {number} x @param {number} y
 * @param {{x: number, y: number}} pos @param {number} scale
 */
export function desktopToCss(x, y, pos, scale) {
  return { x: (x - pos.x) / scale, y: (y - pos.y) / scale };
}

/**
 * Physical desktop px → pixel coordinates in a frame captured from `screen` ([x, y, w, h])
 * and downscaled to `width`×`height`.
 * @param {number} x @param {number} y
 * @param {[number, number, number, number]} screen
 * @param {number} width @param {number} height
 */
export function desktopToFrame(x, y, screen, width, height) {
  const [sx, sy, sw, sh] = screen;
  return { x: ((x - sx) * width) / sw, y: ((y - sy) * height) / sh };
}

/**
 * Where an action lands: a point for input actions, a rect for annotations.
 * `ask_confirm` resolves to its pending action.
 * @param {Action} a
 * @returns {{kind: 'point', x: number, y: number} | {kind: 'rect', shape: string, x: number, y: number, w: number, h: number, label: string} | null}
 */
export function actionTarget(a) {
  switch (a.tool) {
    case 'click':
    case 'scroll':
      return { kind: 'point', x: a.x, y: a.y };
    case 'annotate':
      return { kind: 'rect', shape: a.shape, ...a.bounds, label: a.label };
    case 'ask_confirm':
      return actionTarget(a.pending_action);
    default:
      return null;
  }
}

/**
 * Short human-readable action, mirroring `Action::describe` in Rust.
 * @param {Action} a
 * @returns {string}
 */
export function describeAction(a) {
  switch (a.tool) {
    case 'annotate':
      return `annotate "${a.label}"`;
    case 'click':
      return `${a.button} click x${a.count} at (${a.x}, ${a.y})`;
    case 'type_text':
      return `type "${a.text}"`;
    case 'scroll':
      return `scroll (${a.dx}, ${a.dy}) at (${a.x}, ${a.y})`;
    case 'hotkey':
      return `press ${a.keys.join('+')}`;
    case 'wait':
      return `wait ${a.ms} ms`;
    case 'ask_confirm':
      return `confirm: ${a.reason} (${describeAction(a.pending_action)})`;
    case 'done':
      return `done: ${a.summary}`;
  }
}

/**
 * Sequential stages → bar geometry in percent of the total.
 * @param {[string, number][]} stages
 */
export function waterfall(stages) {
  const total = stages.reduce((sum, [, ms]) => sum + Math.max(0, ms), 0);
  let at = 0;
  const rows = stages.map(([name, raw]) => {
    const ms = Math.max(0, raw);
    const row = { name, ms, offsetPct: total ? (at / total) * 100 : 0, widthPct: total ? (ms / total) * 100 : 0 };
    at += ms;
    return row;
  });
  return { total, rows };
}

/**
 * Last `max` characters of `text`, cut at a word boundary and marked with an ellipsis.
 * @param {string} text @param {number} max
 */
export function tail(text, max) {
  const t = text.replace(/\s+/g, ' ').trim();
  if (t.length <= max) return t;
  const cut = t.slice(t.length - max);
  const space = cut.indexOf(' ');
  return '…' + (space > 0 && space < 24 ? cut.slice(space + 1) : cut);
}

/**
 * Mic RMS (0..1) → meter fill 0..1 on a -60..0 dBFS scale, so speech actually moves the bar.
 * @param {number} rms
 */
export function levelFraction(rms) {
  if (!(rms > 0)) return 0;
  const db = 20 * Math.log10(rms);
  return Math.min(1, Math.max(0, (db + 60) / 60));
}

/**
 * Speaking segments (ms timestamps, `end` null while ongoing) → percent spans of the
 * window `[now - windowMs, now]`, dropping ones that ended before it.
 * @param {{start: number, end: number | null}[]} segments
 * @param {number} now @param {number} windowMs
 */
export function vadSpans(segments, now, windowMs) {
  const from = now - windowMs;
  return segments
    .filter((s) => (s.end ?? now) > from)
    .map((s) => {
      const start = Math.max(s.start, from);
      const end = s.end ?? now;
      return { leftPct: ((start - from) / windowMs) * 100, widthPct: ((end - start) / windowMs) * 100 };
    });
}
