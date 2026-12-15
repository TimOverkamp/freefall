import { invoke, onEvent, errorText } from '../lib/tauri.js';
import { actionTarget, desktopToFrame, levelFraction, stateLabel, vadSpans, waterfall } from '../lib/logic.js';

const SVG = 'http://www.w3.org/2000/svg';
const MAX_STEPS = 40;
const MAX_UTTERANCES = 30;
const MAX_STREAM_CHARS = 20000;
const VAD_WINDOW_MS = 30000;

const $ = (/** @type {string} */ id) => /** @type {HTMLElement} */ (document.getElementById(id));

/**
 * @param {string} tag
 * @param {string} [className]
 * @param {string} [text]
 */
function el(tag, className, text) {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text !== undefined) e.textContent = text;
  return e;
}

/** @param {unknown} err */
function showError(err) {
  const box = $('err');
  box.textContent = typeof err === 'string' ? err : errorText(err);
  box.hidden = false;
}

/** @param {string} cmd @param {Record<string, unknown>} [args] */
async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (err) {
    showError(err);
    return undefined;
  }
}

// ---------- Header state ----------

let state = /** @type {AgentState} */ ('idle');
function renderState() {
  $('state-chip').dataset.state = state;
  $('state').textContent = stateLabel(state);
  $('pause').textContent = state === 'paused' ? 'Resume' : 'Pause';
}

// ---------- Controls ----------

const stt = /** @type {HTMLSelectElement} */ ($('stt'));
const profile = /** @type {HTMLSelectElement} */ ($('profile'));
const guideOnly = /** @type {HTMLInputElement} */ ($('guide_only'));
const dryRun = /** @type {HTMLInputElement} */ ($('dry_run'));
const listen = $('listen');
/** @type {Settings | null} */
let settings = null;

/** @param {Settings} s */
function applySettings(s) {
  settings = s;
  stt.value = s.stt;
  if ([...profile.options].map((o) => o.value).join('\n') !== s.profiles.join('\n')) {
    profile.replaceChildren(...s.profiles.map((p) => new Option(p, p)));
  }
  profile.value = s.profile;
  guideOnly.checked = s.guide_only;
  dryRun.checked = s.dry_run;
  listen.setAttribute('aria-pressed', String(s.listening));
  listen.textContent = s.listening ? 'Stop listening' : 'Start listening';
}

/** @param {Partial<Pick<Settings, 'stt' | 'profile' | 'dry_run' | 'guide_only'>>} patch */
async function patchSettings(patch) {
  try {
    await invoke('set_settings', { patch });
  } catch (err) {
    showError(err);
    if (settings) applySettings(settings); // roll the controls back
  }
}

stt.addEventListener('change', () => patchSettings({ stt: /** @type {Settings['stt']} */ (stt.value) }));
profile.addEventListener('change', () => patchSettings({ profile: profile.value }));
guideOnly.addEventListener('change', () => patchSettings({ guide_only: guideOnly.checked }));
dryRun.addEventListener('change', () => patchSettings({ dry_run: dryRun.checked }));
listen.addEventListener('click', () => call('toggle_listening'));
$('pause').addEventListener('click', () => call(state === 'paused' ? 'resume' : 'pause'));

const cmd = /** @type {HTMLInputElement} */ ($('cmd'));
$('ask').addEventListener('submit', (ev) => {
  ev.preventDefault();
  const text = cmd.value.trim();
  if (!text) return;
  cmd.value = '';
  call('submit_text', { text });
});

$('export').addEventListener('click', async () => {
  const path = await call('export_trace');
  if (typeof path !== 'string') return;
  const out = $('export-path');
  out.textContent = `Saved to ${path}`;
  out.hidden = false;
});

// ---------- Transcript ----------

const meter = $('meter');
const meterFill = $('meter-fill');
/** @type {{start: number, end: number | null}[]} */
let segments = [];

/** @param {boolean} speaking */
function onVad(speaking) {
  const now = performance.now();
  const last = segments.at(-1);
  if (speaking && (!last || last.end !== null)) segments.push({ start: now, end: null });
  if (!speaking && last && last.end === null) last.end = now;
  $('vad').dataset.speaking = String(speaking);
  $('vad-label').textContent = speaking ? 'Speaking' : 'Silent';
}

function renderTimeline() {
  const now = performance.now();
  segments = segments.filter((s) => (s.end ?? now) > now - VAD_WINDOW_MS);
  $('timeline').replaceChildren(
    ...vadSpans(segments, now, VAD_WINDOW_MS).map((s) => {
      const span = el('span');
      span.style.left = `${s.leftPct}%`;
      span.style.width = `${s.widthPct}%`;
      return span;
    }),
  );
}
setInterval(() => {
  if (segments.length) renderTimeline();
}, 250);

/** @param {Extract<FFEvent, {type: 'transcript'}>} e */
function onTranscript(e) {
  if (!e.is_final) {
    $('partial').textContent = e.text;
    return;
  }
  $('partial').textContent = '';
  const li = el('li');
  li.append(el('p', '', e.text));
  const meta = el('div', 'meta');
  if (e.language) meta.append(el('span', '', e.language));
  if (e.latency_ms !== null) meta.append(el('span', 'mono', `${e.latency_ms} ms`));
  if (meta.childElementCount) li.append(meta);
  const list = $('utterances');
  list.prepend(li);
  while (list.childElementCount > MAX_UTTERANCES) list.lastElementChild?.remove();
}

// ---------- Frame ----------

const frameImg = /** @type {HTMLImageElement} */ ($('frame-img'));
const frameMarks = /** @type {SVGSVGElement} */ (document.querySelector('#frame-marks'));
/** Geometry of the frame currently shown. */
/** @type {Extract<FFEvent, {type: 'frame'}> | null} */
let shown = null;
/** Targets the model produced from the shown frame. */
/** @type {{action: Action, cls: string}[]} */
let targets = [];

/**
 * @param {string} tag
 * @param {Record<string, string | number>} attrs
 */
function svg(tag, attrs) {
  const node = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, String(v));
  return node;
}

function renderTargets() {
  if (!shown) return;
  const { screen, width, height } = shown;
  const arm = width / 32; // crosshair size relative to the frame, so it reads at any zoom
  frameMarks.replaceChildren(
    ...targets.flatMap(({ action, cls }) => {
      const t = actionTarget(action);
      if (!t) return [];
      const p = desktopToFrame(t.x, t.y, screen, width, height);
      if (t.kind === 'rect') {
        const q = desktopToFrame(t.x + t.w, t.y + t.h, screen, width, height);
        return [svg('rect', { class: cls, x: p.x, y: p.y, width: q.x - p.x, height: q.y - p.y, rx: 4 })];
      }
      return [
        svg('circle', { class: cls, cx: p.x, cy: p.y, r: arm * 0.6 }),
        svg('path', { class: cls, d: `M${p.x - arm} ${p.y}H${p.x + arm}M${p.x} ${p.y - arm}V${p.y + arm}` }),
      ];
    }),
  );
}

/** @param {Extract<FFEvent, {type: 'frame'}>} e */
function onFrame(e) {
  $('f-diff').textContent = e.diff.toFixed(3);
  $('f-sent').textContent = String(e.sent_count);
  $('f-skipped').textContent = String(e.skipped_count);
  if (!e.sent || !e.jpeg) return;
  shown = e;
  targets = [];
  frameImg.src = `data:image/jpeg;base64,${e.jpeg}`;
  frameImg.hidden = false;
  $('frame-empty').hidden = true;
  frameMarks.setAttribute('viewBox', `0 0 ${e.width} ${e.height}`);
  frameMarks.setAttribute('preserveAspectRatio', 'none');
  const [x, y, w, h] = e.screen;
  $('f-res').textContent = `${e.width}×${e.height}`;
  $('f-screen').textContent = `${w}×${h} at ${x},${y}`;
  renderTargets();
}

// ---------- Trace ----------

const steps = $('steps');

/**
 * One brain step. Events carry no step id, so a step starts when the agent enters `thinking`.
 * @typedef {{ root: HTMLElement, title: HTMLElement, status: HTMLElement, body: HTMLElement,
 *   reasoning: HTMLElement | null, reasoningLen: number, reply: HTMLElement | null, replyLen: number,
 *   acted: boolean, timed: boolean }} Step
 */
/** @type {Step[]} */
const history = [];
let stepCount = 0;

function newStep() {
  stepCount += 1;
  const root = el('li', 'step');
  const head = el('div', 'step-head');
  const title = el('h3', '', `Step ${stepCount}`);
  const status = el('span', 'chip', 'Thinking');
  head.append(title, status);
  const body = el('div');
  body.style.display = 'contents';
  root.append(head, body);
  steps.prepend(root);
  $('trace-empty').hidden = true;
  /** @type {Step} */
  const step = { root, title, status, body, reasoning: null, reasoningLen: 0, reply: null, replyLen: 0, acted: false, timed: false };
  history.push(step);
  if (history.length > MAX_STEPS) history.shift()?.root.remove();
  return step;
}

function current() {
  return history.at(-1) ?? newStep();
}

/** @param {Step} step @param {'reasoning' | 'reply'} kind @param {string} delta */
function stream(step, kind, delta) {
  const key = kind === 'reasoning' ? 'reasoningLen' : 'replyLen';
  if (step[key] >= MAX_STREAM_CHARS) return;
  let box = step[kind];
  if (!box) {
    box = el('p', kind);
    step[kind] = box;
    if (kind === 'reply') {
      const label = el('p', 'note', 'Reply');
      step.body.append(label, box);
    } else {
      step.body.prepend(box);
    }
  }
  const room = MAX_STREAM_CHARS - step[key];
  box.append(delta.length > room ? delta.slice(0, room) + ' …' : delta);
  step[key] += delta.length;
}

/** @param {Step} step @param {string} label @param {string} text */
function collapsible(step, label, text) {
  const d = el('details');
  d.append(el('summary', '', label), el('pre', 'mono', text));
  step.body.append(d);
}

/** @param {Step} step @param {string} text @param {string} [cls] */
function setStatus(step, text, cls = '') {
  step.status.textContent = text;
  step.status.className = `chip ${cls}`;
}

/** @param {Extract<FFEvent, {type: 'timing'}>} e */
function onTiming(e) {
  // Timing usually lands after the step's action; if the next step already opened but has
  // produced nothing yet, the numbers belong to the previous one.
  const [prev, last] = [history.at(-2), history.at(-1)];
  const step = last && !last.acted && !last.timed && prev && !prev.timed ? prev : current();
  step.timed = true;
  step.title.textContent = `Step ${e.step}`;
  const { total, rows } = waterfall(e.stages);
  const wf = el('div', 'wf');
  for (const r of rows) {
    const track = el('div', 'track');
    const bar = el('div', 'bar');
    bar.style.left = `${r.offsetPct}%`;
    bar.style.width = `${r.widthPct}%`;
    track.append(bar);
    wf.append(el('span', 'name', r.name), track, el('span', 'ms mono', `${r.ms} ms`));
  }
  wf.append(el('span', 'total', `Total ${total} ms`));
  step.body.append(wf);
}

// ---------- Event dispatch ----------

onEvent((e) => {
  switch (e.type) {
    case 'state':
      if (e.state === 'thinking' && state !== 'thinking') newStep();
      state = e.state;
      renderState();
      break;
    case 'settings':
      applySettings(e);
      break;
    case 'mic_level': {
      const f = levelFraction(e.rms);
      meterFill.style.transform = `scaleX(${f})`;
      meter.setAttribute('aria-valuenow', String(Math.round(f * 100)));
      break;
    }
    case 'vad':
      onVad(e.speaking);
      renderTimeline();
      break;
    case 'transcript':
      onTranscript(e);
      break;
    case 'frame':
      onFrame(e);
      break;
    case 'uia':
      $('uia').textContent = e.tree;
      break;
    case 'reasoning':
      stream(current(), 'reasoning', e.delta);
      break;
    case 'agent_text':
      stream(current(), 'reply', e.delta);
      break;
    case 'raw_output':
      collapsible(current(), 'Raw output', e.text);
      break;
    case 'action': {
      const step = current();
      step.acted = true;
      collapsible(step, 'Action', JSON.stringify(e.action, null, 2));
      step.body.lastElementChild?.setAttribute('open', '');
      const input = ['click', 'type_text', 'scroll', 'hotkey'].includes(e.action.tool);
      const how = input ? (e.executed ? 'Executed' : 'Not executed') : '';
      const note = [how, e.note].filter(Boolean).join(': ');
      if (note) step.body.append(el('p', 'note', note));
      if (e.action.tool === 'done') setStatus(step, 'Done', 'ok');
      else if (input) setStatus(step, e.executed ? 'Executed' : 'Intended');
      else if (e.action.tool === 'annotate') setStatus(step, 'Annotated');
      targets.push({ action: e.action, cls: e.executed ? 'hit' : 'dry' });
      renderTargets();
      break;
    }
    case 'confirm': {
      const step = current();
      step.body.append(el('p', 'gatenote', `Waiting for confirm: ${e.reason}`));
      setStatus(step, 'Confirm', 'warn');
      targets.push({ action: e.action, cls: 'gate' });
      renderTargets();
      break;
    }
    case 'tool_result': {
      const step = current();
      step.body.append(el('p', `result ${e.ok ? 'ok' : 'bad'}`, e.message || (e.ok ? 'OK' : 'Failed')));
      if (!e.ok) setStatus(step, 'Failed', 'bad');
      break;
    }
    case 'timing':
      onTiming(e);
      break;
    case 'error':
      showError(e.message);
      if (state === 'thinking' || state === 'acting') current().body.append(el('p', 'error', e.message));
      break;
  }
});

renderState();
call('get_settings').then((s) => {
  if (s) applySettings(/** @type {Settings} */ (s));
});
