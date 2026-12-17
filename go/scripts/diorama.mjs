// Renders the docs page's clips and stills from raw recordings, by driving headless Chrome through scripts/diorama.html.
// Usage: node scripts/diorama.mjs WORKDIR NAME... writes WORKDIR/out-NAME/ as numbered 2x PNG frames, or WORKDIR/out-NAME.png for a still.
// WORKDIR holds the recordings from scripts/clips.sh: one folder of frames per recording, and one PNG per still.
// Needs only Node 22 or later, for its built-in WebSocket, and Google Chrome.
import { spawn } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const rate = 25;

const up = (a, b, z = 80) => [[a, 0], [a + 0.45, z], [b, z], [b + 0.35, 0]];
// A shot plays a recording from second `from` on a window at one side of the frame. diorama.html slides it there from the previous shot's side.
const shot = (src, from, dur, side, sc, extra = {}) => ({ src, from, dur, side, sc, ...extra });
// A still for the page. `face` turns the window a little towards the text beside it on the page.
const still = (src, face, lifts) => ({ src, dur: 1, side: 'center', sc: 0.86, th: { right: 6, left: -6 }[face], ph: 3, lifts });

const R = {
	need: [24, 211, 1406, 288],
	dialog: [381, 300, 1059, 645],
	bar: [10, 848, 1430, 894],
	newTiles: [489, 574, 1406, 712],
	started: [10, 812, 1430, 840],
	note: [572, 206, 1440, 283],
	divider: [272, 228, 1440, 314],
	themes: [497, 228, 1117, 400],
	ops: [462, 360, 1114, 620],
	hosts: [462, 318, 1114, 505],
	rewind: [272, 128, 1440, 166],
};
const intro = 0.52;

const clips = {
	intro: [
		{ card: true, tag: 'Run as many agents as you like.', dur: 2.6 },
		shot('wall', 0.4, 3.6, 'right', intro, { head: 'Whoever needs you is <i>on top</i>.', lifts: [{ r: R.need, z: up(1.1, 2.6) }] }),
		shot('wall', 3.6, 4.4, 'left', intro, { head: 'Answer it <i>from the wall</i>.', lifts: [{ r: R.dialog, z: up(1.0, 2.2, 70), grow: 2400 }] }),
		shot('swarm', 0.6, 8.5, 'right', intro, { head: 'Say what you want <i>done</i>.', lifts: [{ r: R.bar, z: up(1.1, 4.3, 70), ring: 'work' }, { r: R.newTiles, z: up(6.9, 7.8), ring: 'work' }] }),
		shot('session', 1.8, 4.6, 'left', intro, { head: 'See what is <i>new</i> since you looked.', lifts: [{ r: R.divider, z: up(1.2, 3.4, 70), ring: 'work' }] }),
		{ src: 'still-operators', dur: 4.4, side: 'right', sc: intro, head: 'Hand work to <i>someone who remembers</i>.', lifts: [{ r: R.ops, z: up(1.2, 3.2, 70), ring: 'work' }] },
		{ card: true, tag: 'Run as many agents as you like.', dur: 3.4, out: 99 },
	],
	// The last shot dissolves back to the first frame, so the loop has no visible cut.
	interface: [
		shot('ui', 2.0, 3.6, 'center', 0.8, { lifts: [{ r: R.themes, z: up(0.6, 2.6, 60), ring: 'work' }] }),
		shot('ui', 5.4, 5.6, 'center', 0.8),
		shot('ui', 2.0, 0.8, 'center', 0.8, { hold: true }),
	],
	'shot-wall': [still('still-wall', 'right', [{ r: R.need, z: 50 }])],
	'shot-dispatcher': [still('swarm/00250', 'left', [{ r: R.newTiles, z: 40, ring: 'work', grow: 2400 }, { r: R.started, z: 50, ring: 'work', grow: 2400 }])],
	'shot-new': [still('session/00075', 'right', [{ r: R.divider, z: 50, ring: 'work' }])],
	'shot-session': [still('still-session', 'left', [{ r: R.rewind, z: 50, ring: 'work' }])],
	'shot-changes': [still('changes/00140', 'right', [{ r: R.note, z: 50, ring: 'work' }])],
	'shot-operators': [still('still-operators', 'left', [{ r: R.ops, z: 50, ring: 'work' }])],
	'shot-hosts': [still('still-hosts', 'left', [{ r: R.hosts, z: 50, ring: 'work' }])],
};

class CDP {
	constructor(url) {
		this.id = 0;
		this.wait = new Map();
		this.events = [];
		this.ws = new WebSocket(url);
		this.ws.onmessage = (m) => {
			const d = JSON.parse(m.data);
			if (d.id && this.wait.has(d.id)) {
				const [ok, bad] = this.wait.get(d.id);
				this.wait.delete(d.id);
				d.error ? bad(new Error(d.error.message)) : ok(d.result);
			} else if (d.method) this.events.push(d.method);
		};
		this.open = new Promise((ok, bad) => { this.ws.onopen = ok; this.ws.onerror = bad; });
	}
	send(method, params = {}) {
		const id = ++this.id;
		this.ws.send(JSON.stringify({ id, method, params }));
		return new Promise((ok, bad) => this.wait.set(id, [ok, bad]));
	}
	async eval(expression) {
		const r = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
		if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
		return r.result.value;
	}
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const [work, ...names] = process.argv.slice(2);
if (!work || names.length === 0) {
	console.error('usage: node scripts/diorama.mjs WORKDIR NAME...');
	process.exit(2);
}
const chrome = process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
const profile = mkdtempSync(join(tmpdir(), 'diorama-'));
const proc = spawn(chrome, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run',
	'--no-default-browser-check', '--hide-scrollbars', '--allow-file-access-from-files', 'about:blank'], { stdio: 'ignore' });
try {
	let port;
	for (let i = 0; i < 100 && !port; i++) {
		const f = join(profile, 'DevToolsActivePort');
		if (existsSync(f)) port = readFileSync(f, 'utf8').split('\n')[0];
		else await sleep(100);
	}
	if (!port) throw new Error('Chrome did not start');
	const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
	const cdp = new CDP(targets.find((t) => t.type === 'page').webSocketDebuggerUrl);
	await cdp.open;
	await cdp.send('Page.enable');
	await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 2, mobile: false });
	await cdp.send('Page.navigate', { url: pathToFileURL(join(here, 'diorama.html')).href });
	for (let i = 0; i < 100 && !cdp.events.includes('Page.loadEventFired'); i++) await sleep(50);
	await cdp.eval('document.fonts.ready.then(() => true)');
	for (const name of names) {
		const shots = clips[name];
		if (!shots) throw new Error(`no clip named ${name}`);
		await cdp.eval(`window.S = ${JSON.stringify({ work: pathToFileURL(resolve(work)).href, shots })}`);
		const still = name.startsWith('shot-');
		const n = still ? 1 : Math.round(shots.reduce((a, s) => a + s.dur, 0) * rate);
		const out = join(work, `out-${name}`);
		if (!still) {
			rmSync(out, { recursive: true, force: true });
			mkdirSync(out, { recursive: true });
		}
		for (let i = 0; i < n; i++) {
			await cdp.eval(`frame(${still ? 0.5 : i / rate})`);
			const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
			writeFileSync(still ? `${out}.png` : join(out, `${String(i).padStart(5, '0')}.png`), Buffer.from(data, 'base64'));
		}
		console.log(`${name}: ${n} frame${n === 1 ? '' : 's'}`);
	}
	cdp.ws.close();
} finally {
	proc.kill();
	await new Promise((r) => (proc.exitCode === null ? proc.once('exit', r) : r()));
	rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
}
