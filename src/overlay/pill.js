import { invoke, onEvent, errorText } from '../lib/tauri.js';
import { describeAction, stateLabel, tail } from '../lib/logic.js';

const $ = (/** @type {string} */ id) => /** @type {HTMLElement} */ (document.getElementById(id));
const pill = $('pill');
const stateEl = $('state');
const textEl = $('text');
const ask = /** @type {HTMLFormElement} */ ($('ask'));
const cmd = /** @type {HTMLInputElement} */ ($('cmd'));
const gate = $('gate');
const approve = /** @type {HTMLButtonElement} */ ($('approve'));
const cancel = /** @type {HTMLButtonElement} */ ($('cancel'));
const bar = $('bar');
const hold = /** @type {HTMLButtonElement} */ ($('hold'));
const mic = /** @type {HTMLButtonElement} */ ($('mic'));
const tauriWindow = window.__TAURI__.window;
const win = tauriWindow.getCurrentWindow();

const MAX_CHARS = 48; // one line at 13px in the bar; CSS ellipsis covers the rest
const BAR_H = 38; // collapsed window height (tauri.conf.json)
const OPEN_H = 74; // bar + input or Confirm row

let state = /** @type {AgentState} */ ('idle');
let agentText = '';
let heard = '';
let heardFinal = false;
let error = '';
let result = ''; // last task outcome (done summary, cancelled, paused)
let resultOk = true;
/** @type {{reason: string, action: Action} | null} */
let pending = null;
let listening = false; // mic on (Settings.listening)
let typing = false; // the user opened the input by clicking the bar
let open = false; // current window height state

/** Grows or shrinks the window upward, keeping its bottom edge (the bar) in place. */
async function setOpen(/** @type {boolean} */ want) {
  if (want === open) return;
  open = want;
  const [pos, size, scale] = await Promise.all([win.outerPosition(), win.outerSize(), win.scaleFactor()]);
  const h = Math.round((want ? OPEN_H : BAR_H) * scale);
  await win.setPosition(new tauriWindow.PhysicalPosition(pos.x, pos.y + size.height - h));
  await win.setSize(new tauriWindow.PhysicalSize(size.width, h));
}

function newTask() {
  agentText = '';
  error = '';
  result = '';
}

function render() {
  pill.dataset.state = state;
  stateEl.textContent = stateLabel(state);
  const holdLabel = state === 'paused' ? 'Resume' : 'Pause';
  hold.setAttribute('aria-label', holdLabel);
  hold.title = holdLabel;
  pill.dataset.listening = String(listening);
  const micLabel = listening ? 'Mute' : 'Unmute';
  mic.setAttribute('aria-label', micLabel);
  mic.title = micLabel;

  const gated = state === 'confirm' && pending !== null;
  gate.hidden = !gated;
  ask.hidden = gated || !typing;
  setOpen(gated || typing);

  let text = '';
  let tone = '';
  if (gated && pending) {
    text = `${pending.reason}: ${describeAction(pending.action)}`;
    tone = 'attention';
  } else if (error) {
    [text, tone] = [error, 'error'];
  } else if (state === 'listening' && heard && !heardFinal) {
    [text, tone] = [heard, 'muted'];
  } else if (heard && agentText) {
    // The reply itself is shown in full in the overlay's bubble above the pill.
    [text, tone] = [heard, 'muted'];
  } else if (agentText) {
    [text, tone] = ['Replied above', 'muted'];
  } else if (result) {
    [text, tone] = [result, resultOk ? '' : 'attention'];
  } else if (heard) {
    [text, tone] = [heard, 'muted'];
  } else if (state === 'idle') {
    [text, tone] = ['Speak, or click here to type', 'muted'];
  }
  textEl.textContent = tail(text, MAX_CHARS);
  textEl.className = tone;
  pill.dataset.tone = tone;
}

onEvent((e) => {
  switch (e.type) {
    case 'state':
      state = e.state;
      if (state !== 'confirm') pending = null;
      break;
    case 'transcript':
      if (e.is_final) newTask();
      heard = e.text;
      heardFinal = e.is_final;
      break;
    case 'agent_text':
      agentText = (agentText + e.delta).slice(-2000);
      break;
    case 'tool_result':
      [result, resultOk] = [e.message, e.ok];
      break;
    case 'confirm':
      pending = { reason: e.reason, action: e.action.tool === 'ask_confirm' ? e.action.pending_action : e.action };
      approve.disabled = cancel.disabled = false;
      break;
    case 'error':
      error = e.message;
      break;
    case 'settings':
      listening = e.listening;
      break;
    default:
      return;
  }
  invoke('get_settings')
    .then((s) => {
      listening = /** @type {Settings} */ (s).listening;
      render();
    })
    .catch(() => {});

  render();
});

ask.addEventListener('submit', async (ev) => {
  ev.preventDefault();
  const text = cmd.value.trim();
  if (!text) return;
  newTask();
  heard = text;
  heardFinal = true;
  cmd.value = '';
  typing = false;
  invoke('get_settings')
    .then((s) => {
      listening = /** @type {Settings} */ (s).listening;
      render();
    })
    .catch(() => {});

  render();
  try {
    await invoke('submit_text', { text });
  } catch (err) {
    error = errorText(err);
    invoke('get_settings')
      .then((s) => {
        listening = /** @type {Settings} */ (s).listening;
        render();
      })
      .catch(() => {});

    render();
  }
});

/** @param {boolean} approved */
async function answer(approved) {
  approve.disabled = cancel.disabled = true;
  try {
    await invoke('confirm', { approved });
  } catch (err) {
    error = errorText(err);
    approve.disabled = cancel.disabled = false;
    invoke('get_settings')
      .then((s) => {
        listening = /** @type {Settings} */ (s).listening;
        render();
      })
      .catch(() => {});

    render();
  }
}
mic.addEventListener('click', async () => {
  try {
    await invoke('toggle_listening');
  } catch (err) {
    error = errorText(err);
    invoke('get_settings')
      .then((s) => {
        listening = /** @type {Settings} */ (s).listening;
        render();
      })
      .catch(() => {});

    render();
  }
});

hold.addEventListener('click', async () => {
  try {
    await invoke(state === 'paused' ? 'resume' : 'pause');
  } catch (err) {
    error = errorText(err);
    invoke('get_settings')
      .then((s) => {
        listening = /** @type {Settings} */ (s).listening;
        render();
      })
      .catch(() => {});

    render();
  }
});

bar.addEventListener('click', (ev) => {
  // The label is the drag handle and the pause button has its own job.
  const target = /** @type {Element} */ (ev.target);
  if (target === stateEl || target.closest('.icon-btn')) return;
  typing = true;
  invoke('get_settings')
    .then((s) => {
      listening = /** @type {Settings} */ (s).listening;
      render();
    })
    .catch(() => {});

  render();
  cmd.focus();
});
cmd.addEventListener('keydown', (ev) => {
  if (ev.key !== 'Escape') return;
  typing = false;
  invoke('get_settings')
    .then((s) => {
      listening = /** @type {Settings} */ (s).listening;
      render();
    })
    .catch(() => {});

  render();
});
// Clicking back into another app closes the input again.
window.addEventListener('blur', () => {
  if (!typing || cmd.value) return;
  typing = false;
  invoke('get_settings')
    .then((s) => {
      listening = /** @type {Settings} */ (s).listening;
      render();
    })
    .catch(() => {});

  render();
});

approve.addEventListener('click', () => answer(true));
cancel.addEventListener('click', () => answer(false));

invoke('get_settings')
  .then((s) => {
    listening = /** @type {Settings} */ (s).listening;
    render();
  })
  .catch(() => {});

render();
