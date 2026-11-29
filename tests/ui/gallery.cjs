// The component gallery, driven in Chromium (ADR 0055 Phase 2's exit criterion).
//
//   node tests/ui/gallery.cjs [--helix target/gate/helix] [--out target/ui] [--port 18620]
//
// Starts `examples/apps/gallery.helix`, opens the link it prints, and walks every component
// through its states — checking each with axe-core in light AND dark, and checking the
// behaviour the components promise: keyboard paths, focus return, live regions, the
// virtualised table, motion turned off under reduced motion. Screenshots of each state land
// in --out. Exits non-zero on any axe violation or failed check.
//
// Needs `playwright` (with its Chromium) and `axe-core` resolvable from here: in CI,
// `npm install --no-save playwright axe-core && npx playwright install chromium`.

const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');
const readline = require('readline');
const { chromium } = require('playwright');

const arg = (name, dflt) => { const i = process.argv.indexOf('--' + name); return i > 0 ? process.argv[i + 1] : dflt; };
const HELIX = arg('helix', 'target/gate/helix');
const OUT = arg('out', 'target/ui');
const PORT = Number(arg('port', '18620'));
const AXE = fs.readFileSync(require.resolve('axe-core/axe.min.js'), 'utf8');

const failures = [];
const check = (ok, what) => { console.log((ok ? '  ok   ' : '  FAIL ') + what); if (!ok) failures.push(what); };

// One app per pass: an app's model is shared by every page connected to it, so a second
// pass against the same process would start from wherever the first one left it.
async function start(port) {
  const app = spawn(HELIX, ['run', 'examples/apps/gallery.helix', '--port', String(port)], { stdio: ['ignore', 'ignore', 'pipe'] });
  const url = await new Promise((resolve, reject) => {
    const rl = readline.createInterface({ input: app.stderr });
    rl.on('line', (l) => { const m = l.match(/http:\S+/); if (m) resolve(m[0]); else console.error(l); });
    app.on('exit', (c) => reject(new Error('the gallery exited with ' + c)));
  });
  return { app, url };
}

async function main() {
  fs.mkdirSync(OUT, { recursive: true });
  const browser = await chromium.launch();
  try {
    for (const [k, motion] of ['no-preference', 'reduce'].entries()) {
      const { app, url } = await start(PORT + k);
      try { await session(browser, url, motion); } finally { app.kill(); }
    }
    const { app, url } = await start(PORT + 2);
    try { await protocol(browser, url); await hooks(browser, url); await touch(browser, url); } finally { app.kill(); }
  } finally {
    await browser.close();
  }
  if (failures.length) { console.log(`\n${failures.length} failed:\n  ` + failures.join('\n  ')); process.exit(1); }
  console.log('\nall checks passed');
}

async function session(browser, url, motion) {
  console.log(`\n— reduced motion: ${motion}`);
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 }, reducedMotion: motion });
  const p = await ctx.newPage();
  const errors = [];
  p.on('pageerror', (e) => errors.push(e.message));
  p.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  let frames = 0;
  const frame = async () => { frames += 1; await p.waitForFunction((n) => Number(document.documentElement.dataset.version) >= n, frames); };
  // At rest means NO animation running — not "after a fixed wait". A state is only judged once
  // it has arrived: mid-transition, text can already be light while its card is still white,
  // and axe rightly calls that unreadable. A fixed 60 ms passed locally and failed on CI's
  // slower runner, where even reduced motion's 0.01 ms transitions finish a frame or two later.
  const settle = async () => {
    await p.waitForTimeout(30);
    // A loading shimmer runs forever by design; "at rest" means every animation that ENDS has.
    await p.waitForFunction(() => document.getAnimations().every((a) => a.playState !== 'running' || a.effect.getTiming().iterations === Infinity), null, { timeout: 5000 });
    await p.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  };
  const shot = (name) => motion === 'reduce' ? null : p.screenshot({ path: path.join(OUT, name + '.png'), fullPage: name.endsWith('page') });
  async function axe(state) {
    await settle();
    await p.addScriptTag({ content: AXE });
    const r = await p.evaluate(async () => (await window.axe.run(document, { resultTypes: ['violations'] })).violations
      .map((v) => `${v.id} (${v.impact}): ${v.nodes.slice(0, 3).map((n) => n.target.join(' ')).join(' | ')}`));
    check(r.length === 0, `axe: no violations — ${state}${r.length ? '\n         ' + r.join('\n         ') : ''}`);
  }
  const post = async (fn) => { await fn(); await frame(); await settle(); };

  await p.goto(url);
  await frame();
  await settle();

  for (const theme of ['light', 'dark']) {
    if (theme === 'dark') await post(() => p.click('#dark'));
    check(await p.evaluate(() => document.documentElement.dataset.theme) === theme, `theme is ${theme}`);
    await axe(`${theme}, at rest`);
    await shot(`gallery-${theme}-page`);

    // A submit with nothing filled in shows every error, tied to its field.
    await post(() => p.click('button[type=submit]'));
    const described = await p.getAttribute('#name', 'aria-describedby');
    check(described === 'name-error' && await p.getAttribute('#name', 'aria-invalid') === 'true', `${theme}: an invalid field is described by its error`);
    await axe(`${theme}, form errors showing`);
    await shot(`gallery-${theme}-errors`);
    await post(() => p.click('[data-click="reset"]'));

    // The menu: opening it focuses its first item; arrows move; Escape closes it and gives
    // focus back to its button.
    await post(() => p.click('#actions-button'));
    check(await p.evaluate(() => document.activeElement.getAttribute('role')) === 'menuitem', `${theme}: an opened menu focuses its first item`);
    await p.keyboard.press('ArrowDown');
    check(await p.evaluate(() => document.activeElement.textContent) === 'Rename', `${theme}: ArrowDown moves through the menu`);
    await axe(`${theme}, menu open`);
    await shot(`gallery-${theme}-menu`);
    await post(() => p.keyboard.press('Escape'));
    await p.waitForTimeout(250);
    check(await p.evaluate(() => !document.querySelector('[role=menu]:not([aria-hidden=true])')), `${theme}: Escape closes the menu`);
    check(await p.evaluate(() => document.activeElement.id) === 'actions-button', `${theme}: focus returns to the menu button`);

    // The dialog: modal, labelled, closes on Escape, focus returns to what opened it.
    await p.focus('[data-click="open-dialog"]');
    await post(() => p.keyboard.press('Enter'));
    check(await p.evaluate(() => document.getElementById('confirm-delete').open), `${theme}: the dialog opens`);
    check(await p.evaluate(() => document.getElementById('confirm-delete').contains(document.activeElement)), `${theme}: focus moves into the dialog`);
    await axe(`${theme}, dialog open`);
    await shot(`gallery-${theme}-dialog`);
    await post(() => p.keyboard.press('Escape'));
    await p.waitForTimeout(250);
    check(await p.evaluate(() => !document.getElementById('confirm-delete').open), `${theme}: Escape closes the dialog`);
    check(await p.evaluate(() => document.activeElement.dataset.click) === 'open-dialog', `${theme}: focus returns to the button that opened the dialog`);
  }

  // Nested corners (ADR 0056): a list inside a card is the card's nested surface, and its rows
  // nest inside the LIST, never rounder than it. (They once took a card-radius list's corner:
  // 18 px rows in an 8 px list.)
  const nested = await p.evaluate(() => [...document.querySelectorAll('.card .list')].filter((l) => parseFloat(getComputedStyle(l).paddingTop) > 0 && l.querySelector('.li'))
    .map((l) => { const s = getComputedStyle(l); return { label: l.getAttribute('aria-label'), r: parseFloat(s.borderTopLeftRadius), pad: parseFloat(s.paddingTop), row: parseFloat(getComputedStyle(l.querySelector('.li')).borderTopLeftRadius) }; }));
  check(nested.length >= 2 && nested.every((n) => n.row === Math.max(4, n.r - n.pad)), `the rows of a list in a card nest inside it (${nested.map((n) => `${n.label}: list ${n.r}px, rows ${n.row}px`).join('; ')})`);

  // Icons are the icon set's, never a character drawn by whatever font the platform has (a
  // "⧉", "✕" or "▾" is a different shape in every font, or a missing-glyph box).
  const glyphs = await p.evaluate(() => [...document.querySelectorAll('.btn.icon, .caret, .glyph')]
    .filter((e) => e.classList.contains('glyph') || !e.querySelector('svg') || e.textContent.trim() !== '').map((e) => e.getAttribute('aria-label') || e.textContent.trim()));
  check(glyphs.length === 0, `every icon button and caret draws an icon, not a text glyph${glyphs.length ? ` (${glyphs.join(', ')})` : ''}`);

  // A select's arrow is the chevron every other menu carries, drawn with strokes: each of its
  // two gradients is a band across a square's diagonal, clear at both ends (it was a filled
  // triangle: each gradient a half-square, clear at one end only).
  const arrow = await p.evaluate(() => getComputedStyle(document.querySelector('select.input')).backgroundImage.split('linear-gradient(').slice(1));
  check(arrow.length === 2 && arrow.every((g) => g.split('rgba(0, 0, 0, 0)').length - 1 === 2 && /^\d+deg, rgba\(0, 0, 0, 0\)/.test(g)), `a select's arrow is a stroked chevron (${arrow.map((g) => g.slice(0, 40)).join(' | ')})`);

  // Tabs: arrow keys select; only the selected tab is tabbable; panels are labelled.
  await p.focus('#settings-tab-account');
  await post(() => p.keyboard.press('ArrowRight'));
  check(await p.getAttribute('#settings-tab-preferences', 'aria-selected') === 'true', 'ArrowRight selects the next tab');
  check(await p.evaluate(() => document.activeElement.id) === 'settings-tab-preferences', 'focus follows the selected tab');
  check(await p.evaluate(() => [...document.querySelectorAll('[role=tab]')].filter((t) => t.tabIndex === 0).length) === 1, 'one tab is in the Tab order');
  await post(() => p.keyboard.press('End'));
  check(await p.getAttribute('#settings-tab-about', 'aria-selected') === 'true', 'End selects the last tab');

  // A switch and a slider send typed values, and the model's answer comes back.
  await post(() => p.click('#settings-tab-preferences'));
  await post(() => p.click('#notify'));
  check(await p.evaluate(() => document.getElementById('notify').checked) === false, 'the switch toggles');
  await post(() => p.fill('.slider', '80'));
  check(await p.evaluate(() => document.querySelector('.progress:not(.indeterminate)').getAttribute('aria-valuenow')) === '80', 'the slider drives the progress bar');
  await axe('preferences tab');
  await post(() => p.click('#settings-tab-account'));

  // Events reach `update` in the order they happened. While one request is in flight, typing
  // is merged into the event still waiting — but only into the LAST one: typing after a submit
  // must arrive after it. (Merging into any waiting `name` event once moved "C", typed after
  // Submit, ahead of it, so the submit saw "ABC".) The first post is held to build the queue.
  const sent = [];
  let release;
  const held = new Promise((r) => { release = r; });
  let holding = true;
  await p.route('**/event', async (route) => {
    sent.push(JSON.parse(route.request().postData()));
    if (holding) { holding = false; await held; }
    await route.continue();
  });
  await p.click('#name');
  await p.keyboard.type('A');
  await p.keyboard.type('B');
  await p.click('button[type=submit]');
  await p.focus('#name');
  await p.keyboard.type('C');
  release();
  const until = Date.now() + 3000;
  while (sent.length < 4 && Date.now() < until) await p.waitForTimeout(50);
  await p.waitForTimeout(200);
  await p.unroute('**/event');
  const order = sent.map((e) => (e.msg === 'name' ? `name:${e.value}` : e.msg)).join(' ');
  check(order === 'name:A name:AB submit name:ABC', `typing after Submit arrives after it (${order})`);
  await frame();
  await settle();
  await post(() => p.click('[data-click="reset"]'));

  // A frame that answers an OLDER keystroke never overwrites newer typing. Frames wait for the
  // next animation frame, and the request for "rose" can finish in that wait; the frame for
  // "r" then looked like the app's own answer and the field showed "r". Holding animation
  // frames makes the race certain.
  await p.evaluate(() => { window.__held = []; window.__raf = window.requestAnimationFrame; window.requestAnimationFrame = (f) => { window.__held.push(f); return 0; }; });
  await p.focus('#name');
  await p.keyboard.type('r');
  await p.waitForTimeout(300);
  await p.keyboard.type('ose');
  await p.waitForTimeout(500);
  await p.evaluate(() => { window.requestAnimationFrame = window.__raf; for (const f of window.__held.splice(0)) f(performance.now()); });
  await p.waitForTimeout(300);
  check(await p.inputValue('#name') === 'rose', `a late frame does not undo typing (the field shows "${await p.inputValue('#name')}")`);
  await settle();
  await post(() => p.click('[data-click="reset"]'));

  // Toasts: a live region; each arrives, and leaves when dismissed.
  await post(() => p.click('[data-click="toast"].primary'));
  await post(() => p.click('[data-click="toast"].primary'));
  check(await p.evaluate(() => document.querySelectorAll('.toast').length) === 2, 'two toasts are showing');
  await axe('toasts showing');
  await shot('gallery-toasts');
  await post(() => p.click('.toast [aria-label="Dismiss"]'));
  await p.waitForTimeout(400);
  check(await p.evaluate(() => document.querySelectorAll('.toast').length) === 1, 'a dismissed toast leaves');

  // The virtualised table: scroll to row ~5000; the rows in the page are the rows in view.
  const before = await p.evaluate(() => document.querySelectorAll('#samples tbody tr:not(.pad)').length);
  await p.evaluate(() => document.getElementById('samples').scrollIntoView());
  await p.evaluate(() => { document.getElementById('samples').scrollTop = 180000; });
  await frame();
  await p.waitForTimeout(150);
  const rows = await p.evaluate(() => {
    const w = document.getElementById('samples');
    const top = w.getBoundingClientRect().top + 40;
    const at = document.elementFromPoint(w.getBoundingClientRect().left + 30, top + 10);
    const tr = at && at.closest('tr');
    return { count: document.querySelectorAll('#samples tbody tr:not(.pad)').length, index: tr && Number(tr.getAttribute('aria-rowindex')) };
  });
  check(before < 40 && rows.count < 40, `the table holds a screenful of 10,000 rows (${rows.count})`);
  // 180000 px / 36 px a row = row 5000, which is aria-rowindex 5002 (the header is row 1).
  check(rows.index >= 4998 && rows.index <= 5006, `scrolling to 180000px shows row ~5000 (shows ${rows.index})`);

  // Charts: new data moves the same nodes.
  const dot = await p.$('circle[data-key="p0"]');
  await post(() => p.click('[data-click="reshuffle"]'));
  check(await p.evaluate((d) => d.isConnected, dot), 'a reshuffled scatter moves its points, not replaces them');

  // A segmented control is a radio group: arrow keys move AND choose, focus follows.
  await p.focus('#view [aria-checked="true"]');
  await post(() => p.keyboard.press('ArrowRight'));
  check(await p.getAttribute('#view [data-value="grid"]', 'aria-checked') === 'true', 'ArrowRight chooses the next segment');
  check(await p.evaluate(() => document.activeElement.dataset.value) === 'grid', 'focus follows the chosen segment');
  // Its thumb is a shared element: chosen elsewhere, it glides there on a spring — and under
  // reduced motion it simply is there.
  await p.click('#view [data-value="board"]');
  await p.waitForSelector('#view [data-value="board"] .seg-thumb');
  const gliding = await p.evaluate(() => document.querySelector('#view .seg-thumb').getAnimations().length);
  frames = await p.evaluate(() => Number(document.documentElement.dataset.version));
  check(motion === 'reduce' ? gliding === 0 : gliding > 0, motion === 'reduce' ? 'the segmented thumb does not move under reduced motion' : 'the segmented thumb glides to its new option');
  await settle();

  // The stepper sends the new value and stops at its bounds.
  await post(() => p.click('#copies [aria-label="Increase copies"]'));
  check(await p.textContent('#copies .stepper-value') === '3', 'the stepper steps up');
  await post(() => p.click('#copies [aria-label="Increase copies"]'));
  await post(() => p.click('#copies [aria-label="Increase copies"]'));
  check(await p.evaluate(() => document.querySelector('#copies [aria-label="Increase copies"]').disabled), 'the stepper stops at its maximum');

  // A sheet: rises with focus inside it, is labelled, and Escape closes it.
  await post(() => p.click('[data-click="open-sheet"]'));
  check(await p.evaluate(() => { const d = document.getElementById('share'); return !!d && d.contains(document.activeElement); }), 'an opened sheet takes focus');
  await axe('sheet open');
  await shot('gallery-sheet');
  await post(() => p.keyboard.press('Escape'));
  check(await p.evaluate(() => !document.getElementById('share')), 'Escape closes the sheet');
  check(await p.evaluate(() => document.activeElement && document.activeElement.matches('[data-click="open-sheet"]')), 'and focus goes back to the button that opened it');

  // A toast's action: removing a row offers Undo, and Undo brings it back.
  const before_rows = await p.evaluate(() => document.querySelectorAll('[aria-label="Files"] [role=listitem]').length);
  await post(() => p.click('[data-click="remove"]'));
  await p.waitForTimeout(250);
  check(await p.evaluate(() => document.querySelectorAll('[aria-label="Files"] [role=listitem]').length) === before_rows - 1, 'removing a row removes it');
  await post(() => p.click('.toast-action'));
  await p.waitForTimeout(250);
  check(await p.evaluate(() => document.querySelectorAll('[aria-label="Files"] [role=listitem]').length) === before_rows, 'Undo on the toast brings it back');

  // --- Gestures (ADR 0057). The page drags; the app decides; the frame that answers settles
  // it. A drag here is a real mouse: pressed, moved over a few frames, let go.
  const ver = () => p.evaluate(() => Number(document.documentElement.dataset.version || 0));
  const answered = async (fn) => {
    const v = await ver();
    await fn();
    await p.waitForFunction((n) => Number(document.documentElement.dataset.version) > n, v, { timeout: 5000 }).catch(() => {});
    await settle();
    frames = await ver();
  };
  const drag = async (sel, dx, dy, ms = 180) => {
    const h = await p.$(sel);
    await h.scrollIntoViewIfNeeded();
    const b = await h.boundingBox();
    const x = b.x + b.width / 2, y = b.y + b.height / 2;
    await p.mouse.move(x, y);
    await p.mouse.down();
    for (let i = 1; i <= 12; i++) { await p.mouse.move(x + (dx * i) / 12, y + (dy * i) / 12); await p.waitForTimeout(ms / 12); }
    await p.mouse.up();
  };
  const near = (a, b, tol = 3) => Math.abs(a - b) <= tol;
  // A check of what the page shows, made once it shows it (or 3 s have passed).
  const settles = async (f, want) => {
    const end = Date.now() + 3000;
    let got = await f();
    while (got !== want && Date.now() < end) { await p.waitForTimeout(50); got = await f(); }
    return got === want;
  };

  // A divider: dragged, the pane follows; past its bounds it stops; its arrows move it too.
  const size = async () => Number(await p.getAttribute('.split-demo .split-handle', 'aria-valuenow'));
  const s0 = await size();
  await answered(() => drag('.split-demo .split-handle', 60, 0));
  check(near(await size(), s0 + 60), `dragging the divider resizes the pane (${s0} → ${await size()})`);
  check(near(await p.evaluate(() => document.querySelector('.split-demo .split-pane').getBoundingClientRect().width), await size(), 2), 'the pane is the size the divider says');
  await answered(() => drag('.split-demo .split-handle', 400, 0));
  check(await size() === 420, 'a divider stops at its maximum');
  await p.focus('.split-demo .split-handle');
  await answered(() => p.keyboard.press('ArrowLeft'));
  check(await size() === 404, 'the arrow keys move a divider 16 px');

  // A sortable list: a row dragged by its grip lands where it was let go; a nudge changes
  // nothing and leaves nothing out of place; Alt+↑ moves the focused row.
  const tasks = () => p.evaluate(() => [...document.querySelectorAll('#tasks .li-title')].map((e) => e.textContent).join(' | '));
  const first_order = await tasks();
  const rowStep = await p.evaluate(() => { const r = [...document.querySelectorAll('#tasks > [data-key]')].map((e) => e.getBoundingClientRect()); return r[1].top - r[0].top; });
  await answered(() => drag('#tasks > [data-key="design"] .drag-handle', 0, rowStep * 2 + 12));
  check(await tasks() === 'Build the gestures | Test on a phone | Design the sheet | Ship it', `a row dragged down two places lands there (${first_order} → ${await tasks()})`);
  check(await p.evaluate(() => [...document.querySelectorAll('#tasks > [data-key]')].every((e) => !e.style.translate && !e.classList.contains('hx-dragged'))), 'and every row is back in the flow');
  const unmoved = await tasks();
  await drag('#tasks > [data-key="build"] .drag-handle', 0, 10);
  await settle();
  check(await tasks() === unmoved, 'a nudge does not reorder');
  check(await p.evaluate(() => getComputedStyle(document.querySelector('#tasks > [data-key="build"]')).translate === 'none'), 'and the row springs back to its place');
  await p.focus('#tasks > [data-key="ship"] .drag-handle');
  await answered(() => p.keyboard.press('Alt+ArrowUp'));
  check(await tasks() === 'Build the gestures | Test on a phone | Ship it | Design the sheet', 'Alt+↑ moves the focused row up');
  check(await p.evaluate(() => document.activeElement.closest('[data-key]').dataset.key) === 'ship', 'and focus stays on it');
  await axe('after reordering');

  // A tree, by keyboard: ↓ moves, → opens and goes in, Enter selects, ← goes out.
  await p.focus('#files-tree-src');
  await p.keyboard.press('ArrowDown');
  check(await p.evaluate(() => document.activeElement.id) === 'files-tree-src_47_ui', '↓ moves to the next row');
  await answered(() => p.keyboard.press('ArrowRight'));
  check(await p.getAttribute('#files-tree-src_47_ui', 'aria-expanded') === 'true', '→ opens a closed row');
  await p.keyboard.press('ArrowRight');
  check(await p.evaluate(() => document.activeElement.id) === 'files-tree-src_47_ui_47_button_46_helix', '→ on an open row goes to its first child');
  await answered(() => p.keyboard.press('Enter'));
  check(await p.evaluate(() => document.body.textContent.includes('Selected: src/ui/button.helix')), 'Enter selects');
  await p.keyboard.press('ArrowLeft');
  check(await p.evaluate(() => document.activeElement.id) === 'files-tree-src_47_ui', '← goes to the parent');

  // A disclosure springs open and is reachable only when open; a popover takes focus and gives
  // it back.
  check(await p.evaluate(() => document.getElementById('gestures-body').inert), 'a closed disclosure is inert');
  await answered(() => p.click('#gestures-head'));
  check(await p.evaluate(() => !document.getElementById('gestures-body').inert) && await p.getAttribute('#gestures-head', 'aria-expanded') === 'true', 'clicked, it opens');
  await answered(() => p.click('#view-options-button'));
  check(await p.evaluate(() => document.getElementById('view-options-pop').contains(document.activeElement)), 'an opened popover takes focus');
  await axe('popover open');
  await shot('gallery-gestures');
  await answered(() => p.keyboard.press('Escape'));
  check(await p.evaluate(() => !document.getElementById('view-options-pop') && document.activeElement.id === 'view-options-button'), 'Escape closes it and gives focus back');

  // A toast thrown sideways is dismissed; one nudged springs back. Followed by its key: other
  // toasts expire on their own timer meanwhile, so a count would be a race.
  await post(() => p.click('[data-click="toast"]'));
  const newest = await p.evaluate(() => [...document.querySelectorAll('.toast')].filter((t) => !t.__gone).pop().dataset.key);
  const here = (k) => p.evaluate((k) => { const t = document.querySelector(`[data-key="${k}"]`); return !!t && !t.__gone; }, newest);
  await drag(`[data-key="${newest}"]`, 24, 0, 300);
  await settle();
  check(await here(newest), 'a toast nudged sideways stays');
  check(await p.evaluate((k) => getComputedStyle(document.querySelector(`[data-key="${k}"]`)).translate === 'none', newest), 'and springs back into place');
  await answered(() => drag(`[data-key="${newest}"]`, 220, 0, 120));
  check(!(await here(newest)), 'a toast thrown sideways is dismissed');

  // A sheet pulled down by its grabber closes; a short pull springs back.
  await post(() => p.click('[data-click="open-sheet"]'));
  await drag('#share .grabber-zone', 0, 30, 300);
  await settle();
  check(await p.evaluate(() => !!document.getElementById('share') && getComputedStyle(document.getElementById('share')).translate === 'none'), 'a short pull leaves the sheet open, in place');
  await answered(() => drag('#share .grabber-zone', 0, 260, 160));
  check(await p.evaluate(() => !document.getElementById('share')), 'a sheet pulled down closes');

  // --- Navigation and motion. A stack pushes and pops, and is swiped back from its edge; a
  // tile opens into its card (a container transform) and the tiles cascade back.
  const stackTitle = () => p.evaluate(() => { const t = document.querySelector('#mail > .stack-screen.stack-top .stack-title'); return t && t.textContent; });
  await answered(async () => { const r = await p.$('#mail [data-click="open-mail"][data-value="1"]'); await r.scrollIntoViewIfNeeded(); await r.click(); });
  check(await stackTitle() === 'A bug, found', 'a row pushes its screen');
  check(await p.getAttribute('#mail .stack-back', 'aria-label') === 'Back to Inbox', 'whose back button names where it goes');
  check(await p.evaluate(() => document.querySelector('#mail > .stack-screen.stack-beneath').inert), 'and the screen beneath is inert');
  await axe('a pushed screen');
  await shot('gallery-stack');
  const width = await p.evaluate(() => document.getElementById('mail').getBoundingClientRect().width);
  await drag('#mail .stack-edge', 40, 0, 300);
  await settle();
  check(await stackTitle() === 'A bug, found', 'a short swipe from the edge springs back');
  check(await p.evaluate(() => getComputedStyle(document.querySelector('#mail > .stack-screen.stack-top')).translate === 'none' && !document.getElementById('mail').style.getPropertyValue('--drag-p')), 'and leaves nothing out of place');
  await answered(() => drag('#mail .stack-edge', width * 0.6, 0, 160));
  check(await stackTitle() === 'Inbox', 'a swipe from the edge goes back');
  await answered(() => p.click('#mail [data-click="open-mail"][data-value="0"]'));
  await answered(() => p.click('#mail .stack-back'));
  check(await stackTitle() === 'Inbox', 'the back button goes back');

  const tiles = () => p.evaluate(() => document.querySelectorAll('.albums .album-tile').length);
  await p.$eval('.albums', (e) => e.scrollIntoView({ block: 'center' }));
  const v0 = await ver();
  await p.click('.album-tile[data-value="2"]');
  await p.waitForFunction((n) => Number(document.documentElement.dataset.version) > n, v0);
  const morphing = await p.evaluate(() => { const g = document.querySelector('.hx-ghosts'); return { ghost: !!g && g.children.length > 0, clip: document.querySelector('.album-open').getAnimations().some((a) => a.effect.getKeyframes().some((k) => k.clipPath)) }; });
  if (motion === 'reduce') check(!morphing.ghost && !morphing.clip, 'reduced motion: the card simply appears');
  else check(morphing.ghost && morphing.clip, 'a tile opens into its card: clipped open, the tile fading as a ghost');
  await settle();
  await p.waitForTimeout(400);
  check(await p.evaluate(() => !document.querySelector('.hx-ghosts') || document.querySelector('.hx-ghosts').children.length === 0), 'and the ghost is gone after');
  check(await tiles() === 0 && await p.evaluate(() => !!document.querySelector('.album-open')), 'the card replaces the grid');
  await axe('an album open');
  const v1 = await ver();
  await p.click('.album-open [aria-label="Close Forest"]');
  await p.waitForFunction((n) => Number(document.documentElement.dataset.version) > n, v1);
  const delays = await p.evaluate(() => [...document.querySelectorAll('.album-tile')].map((t) => Math.max(0, ...t.getAnimations().map((a) => a.effect.getTiming().delay || 0))));
  if (motion !== 'reduce') check(delays.length === 4 && delays.every((d, i) => i === 0 || d > delays[i - 1]), `tiles arriving together cascade (${delays.join(', ')} ms)`);
  await settle();
  frames = await ver();
  check(await tiles() === 4, 'closing brings the tiles back');

  // --- Rich interactions: swipe actions, a carousel, a board with a bin, symbols, charts.
  const rowOpen = (k) => p.evaluate((k) => document.querySelector(`[data-key="swipe-${k}"]`).classList.contains('open'), k);
  await p.$eval('.swipe-list', (e) => e.scrollIntoView({ block: 'center' }));
  // A closed row's actions are not drawn at all: under the row they showed through its
  // anti-aliased edge as a coloured fringe.
  const actionsShown = (k) => p.evaluate((k) => getComputedStyle(document.querySelector(`[data-key="swipe-${k}"] .swipe-actions`)).opacity, k);
  check(await actionsShown('n1') === '0' && await actionsShown('n3') === '0', 'a closed row hides its actions (no colour fringe at its edge)');
  await answered(() => drag('[data-key="swipe-n1"] .swipe-fg', -20, 0, 300));
  check(!(await rowOpen('n1')), 'a row nudged toward the start stays closed');
  await answered(() => drag('[data-key="swipe-n1"] .swipe-fg', -150, 0, 160));
  check(await rowOpen('n1'), 'a row swiped toward the start opens on its actions');
  check(await p.evaluate(() => { const r = document.querySelector('[data-key="swipe-n1"]'); const a = r.querySelector('.swipe-actions').getBoundingClientRect(), f = r.querySelector('.swipe-fg').getBoundingClientRect(); return f.right <= a.left + 2; }), 'and its actions are uncovered');
  check(await actionsShown('n1') === '1', 'and shown');
  await answered(() => p.click('[data-key="swipe-n1"] .swipe-fg'));
  check(!(await rowOpen('n1')), 'a tap on an open row closes it');
  await answered(() => drag('[data-key="swipe-n2"] .swipe-fg', -150, 0, 160));
  await answered(() => p.click('[data-key="swipe-n2"] .swipe-act.danger'));
  check(await p.evaluate(() => !document.querySelector('[data-key="swipe-n2"]')), 'an action on an open row runs it');
  await p.focus('[data-key="swipe-n3"] .swipe-act.accent');
  await p.waitForTimeout(400);
  check(await p.evaluate(() => { const r = document.querySelector('[data-key="swipe-n3"]'); return r.querySelector('.swipe-fg').getBoundingClientRect().right <= r.querySelector('.swipe-act.accent').getBoundingClientRect().left + 2; }), 'focus on an action uncovers it');
  check(await actionsShown('n3') === '1', 'and shows it: Tab still reaches a hidden action');
  await p.focus('#tour-track');

  const dots = () => p.evaluate(() => [...document.querySelectorAll('.carousel-dot')].map((d) => (d.getAttribute('aria-current') === 'true' ? 1 : 0)).join(''));
  check(await p.evaluate(() => document.querySelector('[data-scroll-target="tour-track"][data-scroll-step="-1"]').disabled), "a carousel's previous button is off at the first slide");
  await p.click('[data-scroll-target="tour-track"][data-scroll-step="1"]');
  check(await settles(dots, '0100'), 'next moves one slide, and its dot is current');
  check(await settles(() => p.evaluate(() => document.body.textContent.includes('Showing slide 2 of 4')), true), 'and the app is told which slide shows');
  await p.click('[data-scroll-target="tour-track"][data-scroll-index="3"]');
  check(await settles(dots, '0001'), 'a dot goes to its slide');
  frames = await ver();

  const column = (id) => p.evaluate((id) => [...document.querySelectorAll(`[data-reorder-group="plan"][data-value="${id}"] > [data-key]`)].map((e) => e.dataset.key).join(','), id);
  const carry = async (from, to, during) => {
    const a = await (await p.$(from)).boundingBox();
    const b = await (await p.$(to)).boundingBox();
    const x0 = a.x + a.width / 2, y0 = a.y + a.height / 2, x1 = b.x + b.width / 2, y1 = b.y + b.height - 6;
    await p.mouse.move(x0, y0);
    await p.mouse.down();
    for (let i = 1; i <= 14; i++) { await p.mouse.move(x0 + ((x1 - x0) * i) / 14, y0 + ((y1 - y0) * i) / 14); await p.waitForTimeout(20); }
    if (during) await during();
    await p.mouse.up();
  };
  await p.$eval('#plan', (e) => e.scrollIntoView({ block: 'center' }));
  await answered(() => carry('[data-key="c2"]', '[data-reorder-group="plan"][data-value="doing"]'));
  check(await column('doing') === 'c3,c2' && await column('todo') === 'c1', `a card dragged into another column lands there (todo ${await column('todo')}, doing ${await column('doing')})`);
  check(await p.evaluate(() => [...document.querySelectorAll('[data-reorder-group="plan"] > [data-key]')].every((e) => !e.style.translate)), 'and every card is back in the flow');
  await p.focus('[data-key="c3"]');
  await answered(() => p.keyboard.press('Alt+ArrowRight'));
  check((await column('done')).split(',').includes('c3'), `Alt+→ moves a card to the next column (${await column('done')})`);
  check(await p.evaluate(() => document.activeElement.dataset.key) === 'c3', 'and focus goes with it');
  await answered(() => carry('[data-key="c1"]', '.bin', async () => {
    check(await p.evaluate(() => document.querySelector('.bin').classList.contains('hx-drop-over')), 'a drop target lights up under a dragged card');
  }));
  check(await p.evaluate(() => !document.querySelector('[data-key="c1"]')), 'a card let go over the bin is removed');
  await axe('after the board and the swipes');

  const bell = await p.$('[data-click="bell"]');
  await bell.scrollIntoViewIfNeeded();
  const v2 = await ver();
  await bell.click();
  await p.waitForFunction((n) => Number(document.documentElement.dataset.version) > n, v2);
  const playing = await p.evaluate(() => document.querySelector('[data-click="bell"] .sym').getAnimations().length > 0);
  check(motion === 'reduce' ? !playing : playing, motion === 'reduce' ? 'reduced motion: a symbol does not move' : 'a symbol bounces when it is pressed');
  await settle();
  frames = await ver();

  // A chart read by pointing at it, and from the keyboard.
  const chart = await p.$('svg.chart[aria-label="Signal and trend over time"]');
  await chart.scrollIntoViewIfNeeded();
  const bands = await chart.$$('.band');
  check(bands.length > 5, `a line chart has a band per point (${bands.length})`);
  const bb = await (await bands[5].$('.band-hit')).boundingBox();
  await p.mouse.move(bb.x + bb.width / 2, bb.y + bb.height / 2);
  await p.waitForTimeout(300);
  check(await bands[5].evaluate((b) => getComputedStyle(b.querySelector('.chart-tip')).opacity === '1'), 'pointing at it shows the values there');
  await p.mouse.move(5, 5);
  await bands[0].focus();
  await p.keyboard.press('ArrowRight');
  check(await p.evaluate(() => { const a = document.activeElement; return a.classList.contains('band') && a === a.parentNode.querySelectorAll(':scope > .band')[1]; }), '→ moves to the next point');
  check(await p.evaluate(() => (document.activeElement.getAttribute('aria-label') || '').includes('signal')), 'and each point says its values');

  // --- Utility classes (ADR 0060): Tailwind's names, Tailwind's sizes, the design's tokens.
  const plan = await p.$('section[aria-label="Utility classes"] .group:nth-child(2)');
  await plan.scrollIntoViewIfNeeded();
  await settle();
  check(await plan.evaluate((e) => getComputedStyle(e).paddingTop) === '24px', 'a utility is Tailwind’s size (p-6 is 24 px)');
  // `rounded-card` is the design's card corner: the radius AND the corner shape of std.ui's own
  // cards — and it follows the design's corner tokens, as the components do, when a design
  // sets them (a smooth corner, with the radius scaled to keep its softness).
  check(await plan.evaluate((e) => { const c = (x) => { const s = getComputedStyle(x); return `${s.borderTopLeftRadius} ${s.cornerTopLeftShape}`; }; return c(e) === c(document.querySelector('.card')); }), 'a token utility has the corners of std.ui’s cards (rounded-card)');
  const designed = await plan.evaluate((e) => {
    const grid = e.parentElement;
    grid.style.setProperty('--corner', 'superellipse(2)');
    grid.style.setProperty('--smooth', '1.5');
    const s = getComputedStyle(e), r = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--r-card'));
    const got = { shape: s.cornerTopLeftShape, radius: s.borderTopLeftRadius, want: `${r * 1.5}px` };
    grid.style.removeProperty('--corner');
    grid.style.removeProperty('--smooth');
    return got;
  });
  check(designed.shape === 'superellipse(2)' && designed.radius === designed.want, `and follows the design’s corner tokens (${designed.shape}, ${designed.radius})`);
  // `smooth:` gives any radius the smooth corner where the browser draws one, scaled 1.35 to keep
  // its softness; the plain radius beside it is Tailwind's circle.
  const swatches = await p.evaluate(() => ['plain', 'smooth'].map((k) => { const s = getComputedStyle(document.getElementById(`corner-${k}`)); return `${s.borderTopLeftRadius} ${s.cornerTopLeftShape}`; }));
  check(swatches[0] === '20px superellipse(1)' && swatches[1] === '27px superellipse(1.5)', `smooth:rounded-[20px] is a smooth corner, rounded-[20px] a round one (${swatches.join(' vs ')})`);
  check(await p.evaluate(() => getComputedStyle(document.querySelector('section[aria-label="Utility classes"] .grid')).gridTemplateColumns.split(' ').length) === 3, 'md:grid-cols-3 lays out three columns at this width');
  check(await p.evaluate(() => getComputedStyle(document.querySelector('.btn.outlined') || document.body).outlineStyle !== 'solid'), 'a component class never collides with a utility (the outlined button has no outline)');
  if (motion !== 'reduce') {
    const y0 = (await plan.boundingBox()).y;
    await plan.hover();
    await p.waitForTimeout(700);
    check(y0 - (await plan.boundingBox()).y >= 3, 'hover:-translate-y-1 lifts the card on its spring');
    await p.mouse.move(5, 5);
  }
  await axe('the utility-class card');

  // Every material passes in both modes; the page restyles live when the design changes.
  for (const mat of ['glass', 'tonal', 'hybrid']) {
    const card0 = await p.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--card-bg'));
    await post(() => p.click(`#material [data-value="${mat}"]`));
    if (mat !== 'hybrid') check(await p.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--card-bg')) !== card0 || mat === 'tonal', `the ${mat} material restyles the page`);
    for (let k = 0; k < 2; k++) {
      const theme = await p.evaluate(() => document.documentElement.dataset.theme);
      await axe(`${mat}, ${theme}`);
      // A board's card is raised from its column: lighter than it in the dark too, where a
      // raised surface is a lighter one (it was the darker of the two).
      const lift = await p.evaluate(() => {
        const rgba = (c) => { const n = c.match(/[\d.]+/g).map(Number); return { r: n[0], g: n[1], b: n[2], a: n.length > 3 ? n[3] : 1 }; };
        const lin = (v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; };
        const lum = (c) => 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
        const card = document.querySelector('.board-card'), col = rgba(getComputedStyle(card.closest('.board-col')).backgroundColor), fg = rgba(getComputedStyle(card).backgroundColor);
        const over = { r: fg.r * fg.a + col.r * (1 - fg.a), g: fg.g * fg.a + col.g * (1 - fg.a), b: fg.b * fg.a + col.b * (1 - fg.a) };
        return { card: lum(over), col: lum(col) };
      });
      check(lift.card > lift.col, `${mat}, ${theme}: a board card is lighter than its column (${lift.card.toFixed(3)} vs ${lift.col.toFixed(3)})`);
      if (mat === 'glass') await shot(`gallery-glass-${theme}`);
      await post(() => p.click('#dark'));
    }
  }

  check(errors.length === 0, `no page errors (${errors.join('; ')})`);
  await ctx.close();
}

// The frame protocol (docs/frames.md): a frame the page cannot read is never applied, not even
// in part. The page's subscription is answered here instead of by the app, with one frame each
// time: one it reads, one with an operation it does not know, one of a version it does not.
async function protocol(browser, url) {
  console.log('\n— the frame protocol');
  const replace = { op: 'replace', path: [], node: ['p', [['id', 'replaced']], ['replaced']] };
  const cases = [
    ['a frame it reads', { v: 1, theme: 'light', ops: [replace] }, null],
    ['an operation it does not know', { v: 1, theme: 'light', ops: [replace, { op: 'swap', path: [] }] }, '"swap"'],
    ['a version it does not read', { v: 2, theme: 'light', ops: [replace] }, 'version 2'],
    ['a frame without a version', { theme: 'light', ops: [replace] }, 'version undefined'],
    ['a theme that is not light or dark', { v: 1, theme: '"><b>', ops: [replace] }, 'theme is'],
  ];
  for (const [what, frame, why] of cases) {
    const ctx = await browser.newContext();
    const p = await ctx.newPage();
    const logged = [];
    p.on('console', (m) => { if (m.type() === 'error') logged.push(m.text()); });
    let posted = 0;
    await p.route('**/events', (r) => r.fulfill({ status: 200, headers: { 'Content-Type': 'text/event-stream' }, body: 'data: ' + JSON.stringify(frame) + '\n\n' }));
    // An event, not the environment report every page sends as it loads.
    await p.route('**/event', (r) => { if (JSON.parse(r.request().postData()).msg != null) posted += 1; return r.fulfill({ status: 204, body: '' }); });
    await p.goto(url);
    if (why == null) {
      await p.waitForSelector('#replaced', { timeout: 10000 });
      check(await p.evaluate(() => document.documentElement.dataset.stopped === undefined), `${what}: applied`);
    } else {
      // Stopped, or (the bug this guards against) applied as far as it was understood.
      await p.waitForFunction(() => document.documentElement.dataset.stopped !== undefined || document.getElementById('replaced'), null, { timeout: 10000 });
      const stopped = await p.evaluate(() => document.documentElement.dataset.stopped ?? '(not stopped)');
      check(stopped.includes(why), `${what}: the page stops and says so (${stopped})`);
      check(await p.evaluate(() => !document.getElementById('replaced')), `${what}: nothing of the frame is applied`);
      check(logged.some((l) => l.includes(why)), `${what}: the error is logged by name`);
      check(await p.evaluate(() => document.getElementById('root').inert), `${what}: the stale screen takes no input`);
      await p.evaluate(() => { const b = document.querySelector('[data-click]'); if (b) b.click(); });
      await p.waitForTimeout(200);
      check(posted === 0, `${what}: no event is sent after it`);
    }
    await ctx.close();
  }
  // A stylesheet is read only when its hash is not the one the page holds.
  const sha = (t) => require('crypto').createHash('sha256').update(t).digest('hex');
  const ctx = await browser.newContext();
  const p = await ctx.newPage();
  const same = { v: 1, theme: 'light', ops: [replace], css: '/* a */', css_hash: sha('/* a */') };
  const body = [same, { ...same, ops: [], css: '/* another text, the same hash */' }].map((f) => 'data: ' + JSON.stringify(f) + '\n\n').join('');
  await p.route('**/events', (r) => r.fulfill({ status: 200, headers: { 'Content-Type': 'text/event-stream' }, body }));
  await p.goto(url);
  await p.waitForSelector('#replaced', { timeout: 10000 });
  await p.waitForTimeout(300);
  const st = await p.evaluate(() => { const e = document.getElementById('hx-style'); return [e.textContent, e.dataset.hash]; });
  check(st[0] === '/* a */' && st[1] === sha('/* a */'), `a sheet is replaced by a new hash and skipped for the same one (${st[0].slice(0, 40)})`);
  await ctx.close();
}

// The runtime hooks are public: markup that is not std.ui's gets their behaviour from the same
// documented attributes, with none of std.ui's classes. One frame of plain markup, and what the
// page does with it.
async function hooks(browser, url) {
  console.log('\n— runtime hooks on plain markup');
  const ctx = await browser.newContext({ viewport: { width: 800, height: 600 } });
  const p = await ctx.newPage();
  const posted = [];
  const span = (id, tab) => ['span', [['id', id], ['data-roving', 'true'], ['tabindex', tab]], [id]];
  const node = ['div', [], [
    ['div', [['id', 'menu'], ['data-onscreen', 'true'], ['style', 'position: fixed; left: 2000px; top: 10px; width: 120px; height: 20px']], ['menu']],
    ['div', [], [span('r0', '0'), span('r1', '-1'), span('r2', '-1')]],
    ['ul', [['role', 'tree']], [
      ['li', [['id', 'item'], ['role', 'treeitem'], ['aria-expanded', 'false'], ['tabindex', '0']], [
        ['div', [['data-tree-select', 'true'], ['data-click', 'select']], [
          ['span', [['data-tree-toggle', 'true'], ['data-click', 'toggle']], ['>']], 'Folder']],
      ]],
    ]],
  ]];
  const frame = { v: 1, theme: 'light', ops: [{ op: 'replace', path: [], node }] };
  await p.route('**/events', (r) => r.fulfill({ status: 200, headers: { 'Content-Type': 'text/event-stream' }, body: 'data: ' + JSON.stringify(frame) + '\n\n' }));
  await p.route('**/event', (r) => { const ev = JSON.parse(r.request().postData()); if (ev.msg != null) posted.push(ev.msg); return r.fulfill({ status: 204, body: '' }); });
  await p.goto(url);
  await p.waitForSelector('#item', { timeout: 10000 });
  await p.waitForTimeout(100);
  check(await p.evaluate(() => document.getElementById('menu').getBoundingClientRect().right <= innerWidth), 'data-onscreen keeps a node inside the window');
  await p.focus('#r0');
  await p.keyboard.press('ArrowRight');
  check(await p.evaluate(() => document.activeElement.id === 'r1' && document.getElementById('r1').tabIndex === 0 && document.getElementById('r0').tabIndex === -1), 'data-roving: → moves the focus and the tab stop');
  await p.keyboard.press('End');
  check(await p.evaluate(() => document.activeElement.id === 'r2'), 'data-roving: End goes to the last');
  await p.focus('#item');
  await p.keyboard.press('ArrowRight');
  await p.keyboard.press('Enter');
  await p.waitForTimeout(200);
  check(posted.join(' ') === 'toggle select', `data-tree-toggle opens a closed item on →, data-tree-select selects on Enter (${posted.join(' ')})`);
  await ctx.close();
}

// A touch screen: where the pointer is a finger, controls are at least 44 px tall — in the
// light AND in the dark, whose tokens are set by a more specific rule than `:root` (a rule on
// `:root` alone held only in the light) — and in a part of the page with its own design. A
// capsule stays a capsule at the taller height.
async function touch(browser, url) {
  console.log('\n— a touch screen (pointer: coarse)');
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 }, hasTouch: true });
  const p = await ctx.newPage();
  await p.goto(url);
  await p.waitForFunction(() => Number(document.documentElement.dataset.version) >= 1);
  check(await p.evaluate(() => matchMedia('(pointer: coarse)').matches), 'the pointer is coarse');
  // A part of the page in its own design: compact controls (32 px), capsules.
  await p.evaluate(() => document.body.insertAdjacentHTML('beforeend', '<div id="touch-scope" class="hx-scope" style="--l-ctl-h: 32px; --d-ctl-h: 32px; --l-r-ctl: 999px; --d-r-ctl: 999px; --l-r-ctl-px: 16px; --d-r-ctl-px: 16px"><button type="button" class="btn">Scoped</button></div>'));
  for (const theme of ['light', 'dark']) {
    if (theme === 'dark') {
      await p.click('#dark');
      await p.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
    }
    const s = await p.evaluate(() => {
      const box = (sel) => document.querySelector(sel).getBoundingClientRect();
      const scoped = document.querySelector('#touch-scope .btn');
      return { btn: box('[data-click="toast"].primary').height, icon: box('[aria-label="Copy link"]').height, field: box('#name').height,
        scoped: scoped.getBoundingClientRect().height, corner: getComputedStyle(scoped).borderTopLeftRadius };
    });
    check(s.btn >= 44 && s.icon >= 44 && s.field >= 44, `${theme}: a button, an icon button and a field are at least 44 px tall (${s.btn}, ${s.icon}, ${s.field})`);
    check(s.scoped >= 44 && s.corner === `${s.scoped / 2}px`, `${theme}: so is a scoped design's button, and its capsule stays a capsule (${s.scoped} px, corner ${s.corner})`);
  }
  await ctx.close();
}

main().catch((e) => { console.error(e); process.exit(1); });
