import test from 'node:test';
import assert from 'node:assert/strict';
import {
  desktopToCss,
  desktopToFrame,
  actionTarget,
  describeAction,
  waterfall,
  tail,
  levelFraction,
  vadSpans,
  stateLabel,
} from './logic.js';

test('desktopToCss maps physical desktop px into a scaled window', () => {
  assert.deepEqual(desktopToCss(2120, 300, { x: 1920, y: 0 }, 1.25), { x: 160, y: 240 });
  assert.deepEqual(desktopToCss(-500, 100, { x: -1280, y: 0 }, 1), { x: 780, y: 100 });
});

test('desktopToFrame maps into the downscaled frame of one monitor', () => {
  assert.deepEqual(desktopToFrame(2880, 540, [1920, 0, 1920, 1080], 1280, 720), { x: 640, y: 360 });
});

test('actionTarget resolves points, rects and pending confirms', () => {
  assert.deepEqual(actionTarget({ tool: 'click', x: 1, y: 2, button: 'left', count: 1 }), {
    kind: 'point',
    x: 1,
    y: 2,
  });
  const ring = {
    tool: /** @type {const} */ ('annotate'),
    shape: /** @type {const} */ ('ring'),
    bounds: { x: 1, y: 2, w: 3, h: 4 },
    label: 'Save',
  };
  assert.deepEqual(actionTarget(ring), { kind: 'rect', shape: 'ring', x: 1, y: 2, w: 3, h: 4, label: 'Save' });
  assert.deepEqual(
    actionTarget({ tool: 'ask_confirm', reason: 'r', pending_action: { tool: 'scroll', x: 5, y: 6, dx: 0, dy: 3 } }),
    { kind: 'point', x: 5, y: 6 },
  );
  assert.equal(actionTarget({ tool: 'hotkey', keys: ['ctrl', 's'] }), null);
});

test('describeAction mirrors the Rust wording', () => {
  assert.equal(describeAction({ tool: 'click', x: 10, y: 20, button: 'left', count: 1 }), 'left click x1 at (10, 20)');
  assert.equal(describeAction({ tool: 'hotkey', keys: ['ctrl', 's'] }), 'press ctrl+s');
});

test('waterfall stacks stages sequentially', () => {
  const { total, rows } = waterfall([
    ['STT', 100],
    ['TTFT', 300],
    ['Act', 0],
  ]);
  assert.equal(total, 400);
  assert.deepEqual(
    rows.map((r) => [r.offsetPct, r.widthPct]),
    [
      [0, 25],
      [25, 75],
      [100, 0],
    ],
  );
  assert.deepEqual(waterfall([]), { total: 0, rows: [] });
});

test('tail keeps the end of the text at a word boundary', () => {
  assert.equal(tail('short  text\n', 40), 'short text');
  assert.equal(tail('the quick brown fox jumps over the lazy dog', 15), '…the lazy dog');
});

test('levelFraction uses a -60 dB floor', () => {
  assert.equal(levelFraction(0), 0);
  assert.equal(levelFraction(1), 1);
  assert.ok(Math.abs(levelFraction(0.001)) < 1e-9);
  assert.ok(Math.abs(levelFraction(0.0316) - 0.5) < 0.01);
});

test('vadSpans clips to the window and drops stale segments', () => {
  const spans = vadSpans(
    [
      { start: 0, end: 1000 },
      { start: 9000, end: 12000 },
      { start: 18000, end: null },
    ],
    20000,
    10000,
  );
  assert.deepEqual(spans, [
    { leftPct: 0, widthPct: 20 },
    { leftPct: 80, widthPct: 20 },
  ]);
});

test('stateLabel title-cases known states', () => {
  assert.equal(stateLabel('confirm'), 'Confirm');
  assert.equal(stateLabel('weird'), 'weird');
});
