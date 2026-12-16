import { onEvent } from '../lib/tauri.js';
import { actionTarget, desktopToCss, tail } from '../lib/logic.js';

const SVG = 'http://www.w3.org/2000/svg';
const TTL_MS = 2500;
const FADE_MS = 180;

const marks = /** @type {SVGSVGElement} */ (document.querySelector('#marks'));
const labels = /** @type {HTMLElement} */ (document.getElementById('labels'));
const win = window.__TAURI__.window.getCurrentWindow();
const bubble = /** @type {HTMLElement} */ (document.getElementById('bubble'));
const bubbleText = /** @type {HTMLElement} */ (document.getElementById('bubble-text'));

/** @typedef {{ els: Element[], timer: number | undefined }} Mark */
/** @type {Set<Mark>} */
const live = new Set();
/** Marks for a pending confirm: kept until the state leaves `confirm`. */
/** @type {Set<Mark>} */
const sticky = new Set();

/**
 * @param {string} tag
 * @param {Record<string, string | number>} attrs
 */
function svg(tag, attrs) {
  const el = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, String(v));
  return el;
}

/** @param {Mark} m */
function remove(m) {
  live.delete(m);
  sticky.delete(m);
  clearTimeout(m.timer);
  for (const el of m.els) el.classList.remove('in');
  setTimeout(() => m.els.forEach((el) => el.remove()), FADE_MS + 20);
}

/** @param {Set<Mark>} set */
function clear(set) {
  for (const m of [...set]) remove(m);
}

/**
 * @param {ReturnType<typeof actionTarget>} target
 * @param {{ executed: boolean, attention: boolean, label: string }} opts
 */
async function draw(target, opts) {
  if (!target) return null;
  const [pos, scale] = await Promise.all([win.outerPosition(), win.scaleFactor()]);
  const g = svg('g', { class: 'mark' + (opts.attention ? ' attention' : '') });
  /** @type {{x: number, y: number}} where the label hangs (top-left of its anchor box bottom). */
  let anchor;
  let label = opts.label;

  if (target.kind === 'point') {
    const p = desktopToCss(target.x, target.y, pos, scale);
    if (opts.executed) {
      g.append(
        svg('circle', { class: 'frame', cx: p.x, cy: p.y, r: 22 }),
        svg('circle', { class: 'stroke', cx: p.x, cy: p.y, r: 13 }),
        svg('circle', { class: 'pip', cx: p.x, cy: p.y, r: 2.5 }),
      );
    } else {
      // Dry-run / guide-only: dashed crosshair = intended target, no input was sent.
      g.append(
        svg('circle', { class: 'dryrun', cx: p.x, cy: p.y, r: 13 }),
        svg('path', {
          class: 'dryrun',
          d: `M${p.x - 26} ${p.y}h18M${p.x + 8} ${p.y}h18M${p.x} ${p.y - 26}v18M${p.x} ${p.y + 8}v18`,
        }),
      );
    }
    anchor = { x: p.x - 13, y: p.y + 30 };
  } else {
    const a = desktopToCss(target.x, target.y, pos, scale);
    const w = target.w / scale;
    const h = target.h / scale;
    const cx = a.x + w / 2;
    const cy = a.y + h / 2;
    switch (target.shape) {
      case 'ring':
        g.append(
          svg('ellipse', { class: 'frame', cx, cy, rx: w / 2 + 16, ry: h / 2 + 16 }),
          svg('ellipse', { class: 'stroke', cx, cy, rx: w / 2 + 8, ry: h / 2 + 8 }),
        );
        anchor = { x: a.x, y: cy + h / 2 + 22 };
        break;
      case 'box':
        g.append(
          svg('rect', { class: 'frame', x: a.x - 10, y: a.y - 10, width: w + 20, height: h + 20, rx: 12 }),
          svg('rect', { class: 'stroke', x: a.x - 4, y: a.y - 4, width: w + 8, height: h + 8, rx: 8 }),
        );
        anchor = { x: a.x - 4, y: a.y + h + 16 };
        break;
      case 'arrow': {
        // Approach from the upper left, stopping just short of the target's edge.
        const tip = { x: a.x - 6, y: a.y - 6 };
        const tail = { x: tip.x - 84, y: tip.y - 64 };
        const ang = Math.atan2(tip.y - tail.y, tip.x - tail.x);
        const head = (/** @type {number} */ d) => `${tip.x - 12 * Math.cos(ang + d)} ${tip.y - 12 * Math.sin(ang + d)}`;
        g.append(
          svg('rect', { class: 'frame', x: a.x - 4, y: a.y - 4, width: w + 8, height: h + 8, rx: 8 }),
          svg('path', {
            class: 'stroke',
            d: `M${tail.x} ${tail.y}L${tip.x} ${tip.y}M${head(0.45)}L${tip.x} ${tip.y}L${head(-0.45)}`,
          }),
        );
        anchor = { x: tail.x - 40, y: tail.y - 30 };
        break;
      }
      default: // crosshair
        g.append(
          svg('circle', { class: 'frame', cx, cy, r: 20 }),
          svg('path', {
            class: 'stroke',
            d: `M${cx - 24} ${cy}h18M${cx + 6} ${cy}h18M${cx} ${cy - 24}v18M${cx} ${cy + 6}v18`,
          }),
        );
        anchor = { x: cx - 20, y: cy + 30 };
    }
    label ||= target.label;
  }

  marks.append(g);
  /** @type {Element[]} */
  const els = [g];
  if (label) {
    const chip = document.createElement('div');
    chip.className = 'label mark' + (opts.attention ? ' attention' : '');
    chip.textContent = label;
    labels.append(chip);
    chip.style.left = `${Math.max(8, Math.min(anchor.x, innerWidth - chip.offsetWidth - 8))}px`;
    chip.style.top = `${Math.max(8, Math.min(anchor.y, innerHeight - chip.offsetHeight - 8))}px`;
    els.push(chip);
  }
  requestAnimationFrame(() => els.forEach((el) => el.classList.add('in')));
  return /** @type {Mark} */ ({ els, timer: undefined });
}

let reply = '';
/** @type {number | undefined} */
let bubbleTimer;

function hideBubble() {
  clearTimeout(bubbleTimer);
  bubble.classList.remove('in');
}

/** Shows `text` in a bubble centred above the Live Pill; reading time grows with its length. */
async function showBubble(/** @type {string} */ text) {
  const pill = await window.__TAURI__.window.Window.getByLabel('pill');
  if (!pill) return;
  const [pos, scale, ppos, psize] = await Promise.all([
    win.outerPosition(),
    win.scaleFactor(),
    pill.outerPosition(),
    pill.outerSize(),
  ]);
  const anchor = desktopToCss(ppos.x + psize.width / 2, ppos.y, pos, scale);
  bubbleText.textContent = text;
  const w = bubble.offsetWidth;
  const left = Math.max(8, Math.min(anchor.x - w / 2, innerWidth - w - 8));
  bubble.style.left = `${left}px`;
  bubble.style.bottom = `${innerHeight - anchor.y + 12}px`;
  bubble.style.setProperty('--tail-x', `${anchor.x - left}px`);
  bubble.classList.add('in');
  clearTimeout(bubbleTimer);
  bubbleTimer = setTimeout(hideBubble, Math.min(20000, 5000 + text.length * 50));
}

onEvent(async (e) => {
  switch (e.type) {
    case 'agent_text':
      reply = (reply + e.delta).slice(-2000);
      await showBubble(tail(reply, 600));
      break;
    case 'transcript':
      if (e.is_final) {
        reply = '';
        hideBubble();
      }
      break;
    case 'action': {
      const target = actionTarget(e.action);
      const dry = !e.executed && e.action.tool !== 'annotate';
      const label = dry ? `Intended ${e.action.tool === 'scroll' ? 'scroll' : 'click'}` : '';
      const m = await draw(target, { executed: !dry, attention: false, label });
      if (!m) return;
      live.add(m);
      m.timer = setTimeout(() => remove(m), TTL_MS);
      break;
    }
    case 'confirm': {
      const m = await draw(actionTarget(e.action), { executed: true, attention: true, label: 'Waiting for confirm' });
      if (m) sticky.add(m);
      break;
    }
    case 'state':
      if (e.state !== 'confirm') clear(sticky);
      // On idle the last marks run out their TTL instead, so a guide-only annotate
      // followed straight by `done` stays visible long enough to be read.
      if (e.state === 'thinking' || e.state === 'paused') clear(live);
      break;
  }
});
