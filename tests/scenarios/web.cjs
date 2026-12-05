// The app compatibility suite's web runner (ADR 0077 D2): each scenario, typed and tapped into
// the app in Chromium as a person would, with the page script as the renderer.
//
//   node tests/scenarios/web.cjs [--helix target/gate/helix] [--app app.helix] [--cwd dir]
//                                [--out dir] [--only text] [scenario.json | dir]...
//
// With no scenario, every `*.scenario.json` beside this file. `--app` runs them against another
// app than the one each names (rust-mobile runs its scenarios on the starter), and `--cwd` is
// a folder in which each start of the app gets a fresh folder for its files (by default it runs
// in its own folder). The app runs
// under `helix run --watch`, whose development routes give the runner the model
// (`/__dev/model`) and whose reload is a restart with the model kept. Screenshots of every
// `expect` go to --out. Exits non-zero when a scenario fails, or one marked `xfail` (for every
// runner, or `{"web": "why"}`) passes.
//
// Needs only `playwright` with its Chromium (`require('playwright')`). Copied unchanged into
// rust-mobile as tools/scenario-web.cjs: change it here first.

const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');
const readline = require('readline');
// Playwright where Node finds it, or beside rust-mobile's other browser tests.
const { chromium } = (() => {
  try { return require('playwright'); } catch (e) { return require(require.resolve('playwright', { paths: [path.join(__dirname, '../tests/ui')] })); }
})();

const argv = process.argv.slice(2);
const opt = (name, dflt) => { const i = argv.indexOf('--' + name); if (i < 0) return dflt; const v = argv[i + 1]; argv.splice(i, 2); return v; };
// A path is taken from where this runs (each app runs in its own folder); a bare name from PATH.
const HELIX = ((h) => (h.includes('/') ? path.resolve(h) : h))(opt('helix', 'target/gate/helix'));
const APP = opt('app', null);
const CWD = opt('cwd', null);
const OUT = opt('out', null);
const ONLY = opt('only', null);
let port = 19300 + (process.pid % 200) * 3;

function scenarioFiles() {
  const given = argv.length ? argv : [__dirname];
  const out = [];
  for (const g of given) {
    if (fs.statSync(g).isDirectory()) for (const f of fs.readdirSync(g).sort()) { if (f.endsWith('.scenario.json')) out.push(path.join(g, f)); }
    else out.push(g);
  }
  return out.filter((f) => !ONLY || path.basename(f).includes(ONLY));
}

// --- The app. ---------------------------------------------------------------------------------

function startApp(file) {
  // Each start in a folder of its own under --cwd, so files one run saved are not the next one's.
  const cwd = CWD ? fs.mkdtempSync(path.join(CWD, 'run-')) : path.dirname(file);
  const p = spawn(HELIX, ['run', '--watch', file, '--port', String(port++)], { cwd, stdio: ['ignore', 'pipe', 'pipe'] });
  const said = [];
  const url = new Promise((ok, no) => {
    for (const s of [p.stdout, p.stderr]) readline.createInterface({ input: s }).on('line', (l) => { said.push(l); const m = l.match(/http:\S+/); if (m) ok(m[0]); });
    p.on('exit', (c) => no(new Error(`the app exited (${c}):\n${said.join('\n')}`)));
  });
  url.catch(() => {});
  return { p, url, said, file };
}

// --- Finding what a person names, by the browser's own accessibility names. --------------------

const ROLES = ['button', 'link', 'tab', 'switch', 'checkbox', 'radio', 'menuitem', 'option', 'textbox', 'combobox', 'slider'];

async function locate(page, t) {
  let l;
  if (t.key) l = page.locator(`[data-key="${t.key}"]`);
  else if (t.id) l = page.locator(`[id="${t.id}"]`);
  else if (t.label) l = page.locator('input, textarea, select').and(page.getByLabel(t.label, { exact: true }));
  else if (t.name && t.role) l = page.getByRole(t.role, { name: t.name, exact: true });
  else if (t.name) l = ROLES.map((r) => page.getByRole(r, { name: t.name, exact: true })).reduce((a, b) => a.or(b));
  else if (t.role) l = page.getByRole(t.role);
  else if (t.text) l = page.getByText(t.text, { exact: true });
  else throw new Error(`a target names something: ${JSON.stringify(t)}`);
  const all = [];
  for (const x of await l.all()) if (await x.isVisible()) all.push(x);
  if (all.length === 1) return all[0];
  if (all.length > 1 && t.nth != null && t.nth < all.length) return all[t.nth];
  const text = (await page.locator('body').innerText()).replace(/\s+/g, ' ').slice(0, 300);
  throw new Error(all.length ? `${all.length} things on screen are ${JSON.stringify(t)} (say which with "nth")` : `nothing on screen is ${JSON.stringify(t)}; the screen reads: ${text}`);
}

// --- One scenario. ---------------------------------------------------------------------------

class Run {
  constructor(browser, file, sc) {
    this.browser = browser; this.file = file; this.sc = sc;
    this.appFile = APP ? path.resolve(APP) : path.resolve(path.dirname(file), sc.app);
    this.device = { width: 360, height: 780, text_scale: 1, theme: 'light', keyboard: 0, ...(sc.device || {}) };
    this.notes = []; this.skipped = []; this.shots = 0;
  }

  async start() {
    this.app = startApp(this.appFile);
    this.ctx = await this.browser.newContext({ viewport: this.viewport(), hasTouch: true, isMobile: true, deviceScaleFactor: 2, colorScheme: this.device.theme, reducedMotion: 'reduce' });
    this.page = await this.ctx.newPage();
    this.page.on('pageerror', (e) => this.notes.push(`page error: ${e.message}`));
    this.page.on('console', (m) => { if (m.type() === 'error') this.notes.push(`console: ${m.text()}`); });
    await this.page.goto(await this.app.url);
    await this.ready();
  }

  async stop() {
    if (this.ctx) await this.ctx.close().catch(() => {});
    if (this.app) this.app.p.kill();
  }

  viewport() { return { width: this.device.width, height: Math.max(100, this.device.height - (this.device.keyboard || 0)) }; }

  // The page has drawn its first screen and everything since has settled.
  async ready() {
    await this.page.waitForFunction(() => document.documentElement.dataset.version && Number(document.documentElement.dataset.version) > 0, null, { timeout: 15000 });
    await this.applyDevice();
    await this.settle();
  }

  async applyDevice() {
    await this.page.setViewportSize(this.viewport());
    await this.page.emulateMedia({ colorScheme: this.device.theme });
    // Large text: the browser's default font size, as a phone's font scale sets it.
    await this.page.evaluate((s) => { document.documentElement.style.fontSize = s === 1 ? '' : `${16 * s}px`; }, this.device.text_scale || 1);
  }

  // Until no event is waiting and no frame has arrived for a while.
  async settle() {
    let last = -1;
    for (let i = 0; i < 40; i++) {
      await this.page.waitForTimeout(60);
      const v = await this.page.evaluate(() => document.documentElement.dataset.version);
      if (v === last) return;
      last = v;
    }
  }

  async model() {
    return this.page.evaluate(async () => { const r = await fetch('/__dev/model'); return r.ok ? r.json() : null; });
  }

  async focusState() {
    return this.page.evaluate(() => {
      const a = document.activeElement;
      const field = a && (a.tagName === 'INPUT' || a.tagName === 'TEXTAREA') ? a : null;
      return { field: !!field, value: field ? field.value : null, sel: field && field.selectionStart != null ? [field.selectionStart, field.selectionEnd] : null };
    });
  }

  async tap(t) {
    const before = await this.model();
    const el = typeof t.click === 'function' ? t : await locate(this.page, t);
    const field = await el.evaluate((n) => (n.tagName === 'INPUT' && !['checkbox', 'radio', 'button', 'submit', 'range'].includes(n.type)) || n.tagName === 'TEXTAREA');
    await el.click({ timeout: 5000 });
    this.changed = undefined;
    if (field) {
      // A tap on a field puts the caret at its end, as the headless runner does.
      await el.evaluate((n) => { n.focus(); const l = n.value.length; n.setSelectionRange(l, l); });
      return;
    }
    await this.settle();
    this.changed = JSON.stringify(await this.model()) !== JSON.stringify(before);
  }

  async watchFocus() {
    // A field rebuilt under the person: focus leaves it for nothing, or for a new node.
    await this.page.evaluate(() => {
      window.__lost = [];
      const f = document.activeElement;
      if (!f || f === document.body) return;
      window.__watched = f;
      document.addEventListener('focusout', (e) => { if (e.target === window.__watched) window.__lost.push(`${e.target.tagName.toLowerCase()} ${e.target.getAttribute('aria-label') || e.target.id || ''}`.trim()); }, { capture: true, once: false });
    });
  }

  async lostFocus() {
    return this.page.evaluate(() => (window.__lost || []).splice(0));
  }

  async step(s) {
    const kind = Object.keys(s).find((k) => !['delay_ms', 'then', 'reset', 'note', 'results'].includes(k));
    const arg = s[kind];
    switch (kind) {
      case 'tap': return this.tap(arg);
      case 'type': {
        await this.watchFocus();
        await this.page.keyboard.type(arg, { delay: s.delay_ms || 0 });
        await this.settle();
        for (const l of await this.lostFocus()) this.notes.push(`focus lost: the focused field (${l}) lost the focus while typing, so its caret, selection and keyboard went with it`);
        return;
      }
      case 'key': { await this.page.keyboard.press(arg); return this.settle(); }
      case 'select': return this.page.evaluate(([a, b]) => document.activeElement.setSelectionRange(a, b), arg);
      case 'wait': return this.page.waitForTimeout(arg);
      case 'device': Object.assign(this.device, arg); await this.applyDevice(); return this.settle();
      case 'rotate': [this.device.width, this.device.height] = [this.device.height, this.device.width]; await this.applyDevice(); return this.settle();
      case 'keyboard': this.device.keyboard = arg; await this.applyDevice(); return this.settle();
      case 'back': {
        // What Android's Back does to a page in rust-mobile's shell: Escape to the topmost open
        // thing that dismisses, else the top screen's back button. A page with neither has no
        // Back to give, and the step is reported as skipped.
        const did = await this.page.evaluate(() => {
          const ds = [...document.querySelectorAll('[data-dismiss]')].filter((d) => {
            if (d.closest('[inert]')) return false;
            if (d.tagName === 'DIALOG') return d.open;
            const r = d.getBoundingClientRect();
            return r.width > 0 && r.height > 0;
          });
          if (!ds.length) {
            const bs = [...document.querySelectorAll('[data-rm-back]')].filter((b) => !b.disabled && !b.closest('[inert]'));
            if (!bs.length) return false;
            bs[bs.length - 1].click();
            return true;
          }
          const d = [...ds].reverse().find((x) => x.tagName === 'DIALOG') || ds[ds.length - 1];
          if (d.tagName === 'DIALOG') d.dispatchEvent(new Event('cancel', { cancelable: true }));
          else d.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
          return true;
        });
        if (!did) this.skipped.push('back (nothing on this page answers a system Back)');
        return this.settle();
      }
      case 'recreate': {
        this.before = await this.screen();
        await this.page.reload();
        return this.ready();
      }
      case 'restart': {
        // `--watch` restarts the app with its model when its file is saved.
        this.before = await this.screen();
        const v0 = await this.page.evaluate(() => document.documentElement.dataset.version);
        const now = new Date();
        fs.utimesSync(this.appFile, now, now);
        await this.page.waitForTimeout(3000);
        await this.page.reload();
        await this.ready();
        return v0;
      }
      case 'expect': return this.expect(arg);
      case 'each': return this.each(arg, s);
      default: throw new Error(`a step the suite does not have: \`${kind}\``);
    }
  }

  // What a person sees, for "the same screen": the text, and every field's value.
  async screen() {
    return this.page.evaluate(() => ({
      text: document.body.innerText.replace(/\s+/g, ' ').trim(),
      fields: Array.from(document.querySelectorAll('input, textarea, select')).map((f) => [f.type === 'checkbox' ? f.checked : f.value]),
      theme: document.documentElement.dataset.theme,
    }));
  }

  async expect(e) {
    const bad = [];
    const fs0 = await this.focusState();
    for (const [k, want] of Object.entries(e)) {
      if (k === 'model') {
        const m = await this.model();
        within(m, want, 'model', bad);
      } else if (k === 'focused') {
        if (want === null) { if (fs0.field) bad.push('focused: wanted nothing, a field has the focus'); }
        else {
          const el = await locate(this.page, want).catch((x) => { bad.push(`focused: ${x.message}`); return null; });
          if (el && !(await el.evaluate((n) => n === document.activeElement))) {
            const who = await this.page.evaluate(() => { const a = document.activeElement; return a ? `${a.tagName.toLowerCase()} ${a.getAttribute('aria-label') || a.id || ''}` : 'nothing'; });
            bad.push(`focused: wanted ${JSON.stringify(want)}, but ${who} has the focus`);
          }
        }
      } else if (k === 'value') {
        if (fs0.value !== want) bad.push(`value: wanted ${JSON.stringify(want)}, the focused field holds ${JSON.stringify(fs0.value)}`);
      } else if (k === 'selection') {
        if (JSON.stringify(fs0.sel) !== JSON.stringify(want)) bad.push(`selection: wanted ${JSON.stringify(want)}, it is ${JSON.stringify(fs0.sel)}`);
      } else if (k === 'visible') {
        const el = want === 'focused' ? this.page.locator(':focus') : await locate(this.page, want).catch((x) => { bad.push(`visible: ${x.message}`); return null; });
        if (el) {
          const r = await el.evaluate((n) => { const b = n.getBoundingClientRect(); return { top: b.top, bottom: b.bottom, left: b.left, right: b.right, w: innerWidth, h: innerHeight }; }).catch(() => null);
          if (!r) bad.push(`visible: ${JSON.stringify(want)} is not on screen`);
          else if (r.top < 0 || r.left < 0 || r.bottom > r.h + 0.5 || r.right > r.w + 0.5) bad.push(`visible: ${JSON.stringify(want)} is at ${Math.round(r.left)},${Math.round(r.top)}–${Math.round(r.right)},${Math.round(r.bottom)}, outside the ${r.w}×${r.h} the person can see`);
        }
      } else if (k === 'shows' || k === 'hides') {
        const text = (await this.page.locator('body').innerText()).replace(/\s+/g, ' ');
        if (text.includes(want) !== (k === 'shows')) bad.push(`${k}: ${JSON.stringify(want)}; the screen reads ${JSON.stringify(text.slice(0, 200))}`);
      } else if (k === 'theme') {
        const t = await this.page.evaluate(() => document.documentElement.dataset.theme);
        if (t !== want) bad.push(`theme: wanted ${want}, the page is ${t}`);
      } else if (k === 'screen') {
        const now = await this.screen();
        if (JSON.stringify(now) !== JSON.stringify(this.before)) bad.push(`screen: not the screen it was before (${JSON.stringify(this.before).slice(0, 160)} → ${JSON.stringify(now).slice(0, 160)})`);
      } else if (k === 'diagnostics') {
        const said = this.app.said.filter((l) => /failed|error/i.test(l));
        this.app.said.length = 0;
        const notes = this.notes.splice(0).concat(said).filter((n) => !n.startsWith('focus lost') && !want.some((w) => n.includes(w)));
        if (notes.length) bad.push(`diagnostics: ${JSON.stringify(notes)}`);
      } else if (k === 'changed') {
        if (this.changed !== want) bad.push(`changed: wanted ${want}, the last press ${this.changed === true ? 'changed the model' : this.changed === false ? 'changed nothing: no arm of `update` handled its message, or it returned the model it was given' : 'was not a press of anything that sends'}`);
      } else throw new Error(`an assertion the suite does not have: \`${k}\``);
    }
    const lost = this.notes.filter((n) => n.startsWith('focus lost'));
    this.notes = this.notes.filter((n) => !n.startsWith('focus lost'));
    bad.push(...lost);
    if (OUT) {
      fs.mkdirSync(OUT, { recursive: true });
      await this.page.screenshot({ path: path.join(OUT, `${path.basename(this.file, '.scenario.json')}-${++this.shots}.png`) });
    }
    if (bad.length) throw new Error(bad.join('\n      '));
  }

  // What a person can press: shown, enabled, and on top where it is (not under a swiped row's
  // front, or another layer).
  async pressable(which) {
    const all = await this.page.getByRole(which.role).all();
    const out = [];
    for (const l of all) {
      const name = await l.evaluate((n) => {
        if (!(n.offsetParent !== null || n.getClientRects().length) || n.disabled || n.getAttribute('aria-disabled') === 'true') return null;
        n.scrollIntoView({ block: 'center', inline: 'center' });
        const r = n.getBoundingClientRect();
        const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
        if (!top || !(n === top || n.contains(top))) return null;
        return (n.getAttribute('aria-label') || n.innerText || '').replace(/\s+/g, ' ').trim();
      });
      if (name !== null) out.push([l, name]);
    }
    return out;
  }

  // Every control on this screen, pressed in turn. With `reset`, each from the same state: the
  // steps before this one again, on a fresh app (a browser cannot hand an app a model).
  async each(which, s) {
    const count = (await this.pressable(which)).length;
    const failed = [], seen = [];
    const upTo = this.sc.steps.indexOf(s);
    for (let i = 0; i < count; i++) {
      if (s.reset && i > 0) await this.replay(upTo);
      const now = await this.pressable(which);
      if (i >= now.length) { failed.push(`control #${i + 1}: gone (${now.length} now)`); continue; }
      const [l, name] = now[i];
      seen.push(name);
      try {
        await this.tap(l);
        for (const t of s.then || []) await this.step(t);
        // What this control in particular must leave: its resulting state.
        if (s.results && s.results[name]) await this.expect(s.results[name]);
      } catch (e) { failed.push(`\`${name}\`: ${e.message.split('\n')[0]}`); }
    }
    if (s.reset) await this.replay(upTo);
    const missed = Object.keys(s.results || {}).filter((n) => !seen.includes(n));
    if (missed.length) failed.push(`\`results\` names what is not on this screen: ${JSON.stringify(missed)}`);
    if (failed.length) throw new Error(failed.join('\n      '));
  }

  async replay(upTo) {
    await this.stop();
    await this.start();
    for (const st of this.sc.steps.slice(0, upTo)) if (!st.each && !st.expect) await this.step(st);
    this.notes.length = 0;
  }
}

function within(have, want, at, bad) {
  if (want && typeof want === 'object' && !Array.isArray(want)) {
    for (const [k, v] of Object.entries(want)) within(have == null ? null : have[k], v, `${at}.${k}`, bad);
  } else if (canon(have ?? null) !== canon(want)) bad.push(`${at}: wanted ${JSON.stringify(want)}, it is ${JSON.stringify(have)}`);
}

// A value as text with its records' fields in order, so `{id, title}` equals `{title, id}`.
const canon = (v) => JSON.stringify(v, (k, x) => (x && typeof x === 'object' && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) : x));

(async () => {
  const browser = await chromium.launch();
  const failed = [];
  try {
    for (const file of scenarioFiles()) {
      const sc = JSON.parse(fs.readFileSync(file, 'utf8'));
      // `xfail`: a reason (every runner), or one per runner (`{"web": "…"}`).
      if (sc.xfail && typeof sc.xfail === 'object') sc.xfail = sc.xfail.web;
      const name = path.basename(file);
      if (sc.scenario !== 1) { failed.push(name); console.log(`FAIL  ${name}: not a version 1 scenario`); continue; }
      const run = new Run(browser, file, sc);
      let err = null;
      try {
        await run.start();
        for (const [i, st] of sc.steps.entries()) {
          try { await run.step(st); } catch (e) { throw new Error(`step ${i + 1} ${JSON.stringify(st).slice(0, 120)}: ${e.message}`); }
        }
        const logged = run.app.said.filter((l) => /update failed|error/i.test(l));
        if (logged.length) throw new Error(`the app logged: ${JSON.stringify(logged)}`);
      } catch (e) { err = e; } finally { await run.stop(); }
      const skipped = run.skipped.length ? ` (skipped: ${run.skipped.join('; ')})` : '';
      if (!err && !sc.xfail) console.log(`ok    ${name}${skipped}`);
      else if (err && sc.xfail) console.log(`xfail ${name} (${sc.xfail}):\n      ${err.message}`);
      else if (!err) { console.log(`XPASS ${name}: marked as failing (${sc.xfail}), and it passed: remove \`xfail\``); failed.push(name); }
      else { console.log(`FAIL  ${name}:\n      ${err.message}`); failed.push(name); }
    }
  } finally { await browser.close(); }
  console.log(failed.length ? `${failed.length} scenario(s) failed: ${failed.join(', ')}` : 'ok: every scenario passed');
  process.exit(failed.length ? 1 : 0);
})().catch((e) => { console.error('scenarios: ' + e.message); process.exit(1); });
