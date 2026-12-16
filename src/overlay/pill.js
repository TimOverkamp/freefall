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

const MAX_CHARS = 120; // ~2 lines at 13px in the pill

let state = /** @type {AgentState} */ ('idle');
let agentText = '';
let heard = '';
let heardFinal = false;
let error = '';
/** @type {{reason: string, action: Action} | null} */
let pending = null;

function newTask() {
  agentText = '';
  error = '';
}

function render() {
  pill.dataset.state = state;
  stateEl.textContent = stateLabel(state);

  const gated = state === 'confirm' && pending !== null;
  gate.hidden = !gated;
  ask.hidden = gated;

  let text = '';
  let tone = '';
  if (gated && pending) {
    text = `${pending.reason}: ${describeAction(pending.action)}`;
    tone = 'attention';
  } else if (error) {
    [text, tone] = [error, 'error'];
  } else if (state === 'listening' && heard && !heardFinal) {
    [text, tone] = [heard, 'muted'];
  } else if (agentText) {
    text = agentText;
  } else if (heard) {
    [text, tone] = [heard, 'muted'];
  } else if (state === 'idle') {
    [text, tone] = ['Speak or type a command.', 'muted'];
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
    case 'confirm':
      pending = { reason: e.reason, action: e.action.tool === 'ask_confirm' ? e.action.pending_action : e.action };
      approve.disabled = cancel.disabled = false;
      break;
    case 'error':
      error = e.message;
      break;
    default:
      return;
  }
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
  render();
  try {
    await invoke('submit_text', { text });
  } catch (err) {
    error = errorText(err);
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
    render();
  }
}
approve.addEventListener('click', () => answer(true));
cancel.addEventListener('click', () => answer(false));

render();
