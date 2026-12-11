// Spike 2 baseline: the same eight-person call against today's server (the v2.8.0
// macOS arm64 release binary, which embeds its mediasoup worker). Peers are headless
// Chromium pages running mediasoup-client (peer.ts). Samples RSS of the server and
// its worker. Run from the repo root: nix develop -c bun rust/spikes/livekit/baseline/run.ts
// Environment: OUT, IDLE_SECS [60], STEADY_SECS [180], PARTICIPANTS [8], SHARERS [2].
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { chromium } from '@playwright/test';
import { createServer } from 'vite';

const BINARY_URL = 'https://github.com/jonocairns/ripcord/releases/download/v2.8.0/sharkord-macos-arm64';
const BINARY_SHA256 = '4032f92212dc683814452cb34293b78eabde1c2d0154d1ee0cd73419d3d5ff92';
const PORT = 4994;
const WEBRTC_PORT = 40004;
const PAGE_PORT = 5194;

const here = import.meta.dirname;
const root = path.resolve(here, '../../../..');
const work = path.join(root, '.amp/in/bun-baseline');
const out = path.resolve(root, process.env.OUT ?? `.amp/in/runs/bun-${Date.now()}`);
const idleSecs = Number(process.env.IDLE_SECS ?? 60);
const steadySecs = Number(process.env.STEADY_SECS ?? 180);
const participants = Number(process.env.PARTICIPANTS ?? 8);
const sharers = Number(process.env.SHARERS ?? 2);
fs.mkdirSync(out, { recursive: true });
const t0 = performance.now();
const log: string[] = [];
const note = (line: string) => {
	const entry = `${((performance.now() - t0) / 1000).toFixed(3).padStart(8)}s ${line}`;
	console.error(entry);
	log.push(entry);
};
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

// The pinned release binary, checked against GitHub's published digest.
const binary = path.join(work, 'sharkord-macos-arm64');
const sha256 = (file: string) => createHash('sha256').update(fs.readFileSync(file)).digest('hex');
if (!fs.existsSync(binary) || sha256(binary) !== BINARY_SHA256) {
	note('downloading sharkord v2.8.0');
	fs.mkdirSync(work, { recursive: true });
	const response = await fetch(BINARY_URL);
	if (!response.ok) throw new Error(`download failed: ${response.status}`);
	fs.writeFileSync(binary, Buffer.from(await response.arrayBuffer()));
	if (sha256(binary) !== BINARY_SHA256) throw new Error('sharkord binary checksum mismatch');
	fs.chmodSync(binary, 0o755);
}

// A fresh data directory: on macOS the server keeps its data under $HOME.
const home = path.join(work, 'home');
fs.rmSync(home, { recursive: true, force: true });
fs.mkdirSync(home, { recursive: true });
const serverLog = fs.openSync(path.join(out, 'server.log'), 'w');
const server = Bun.spawn([binary], {
	cwd: home,
	env: {
		...process.env,
		HOME: home,
		SHARKORD_PORT: String(PORT),
		SHARKORD_WEBRTC_PORT: String(WEBRTC_PORT),
		SHARKORD_WEBRTC_IPV4_BIND_ADDRESS: '127.0.0.1',
		SHARKORD_WEBRTC_IPV4_ANNOUNCED_ADDRESS: '127.0.0.1',
		SHARKORD_WEBRTC_IPV6_ENABLED: 'false',
		SHARKORD_AUTOUPDATE: 'false',
		RIPCORD_CLIENT_ERROR_REPORTING_SENTRY_DSN: '',
		RIPCORD_SERVER_ERROR_REPORTING_SENTRY_DSN: '',
	},
	stdout: serverLog,
	stderr: serverLog,
});
const stop = () => server.kill();
process.on('exit', stop);
const base = `http://127.0.0.1:${PORT}`;
for (let i = 0; ; i++) {
	if (
		await fetch(`${base}/healthz`).then(
			(r) => r.ok,
			() => false,
		)
	)
		break;
	if (i > 600) throw new Error('server never became healthy');
	await sleep(100);
}
const childPids = () =>
	Bun.spawnSync(['pgrep', '-P', String(server.pid)])
		.stdout.toString()
		.split(/\s+/)
		.filter(Boolean)
		.map(Number);
note(`server pid ${server.pid}, children ${childPids().join(',')}`);

type Sample = { secs: number; phase: string; serverKb: number; workerKb: number; serverCpu: number; workerCpu: number };
const samples: Sample[] = [];
let phase = 'idle';
const ps = (pid: number | undefined): [number, number] => {
	if (!pid) return [0, 0];
	const [rss, cpu] = Bun.spawnSync(['ps', '-o', 'rss=,%cpu=', '-p', String(pid)])
		.stdout.toString()
		.trim()
		.split(/\s+/);
	return [Number(rss) || 0, Number(cpu) || 0];
};
const sampler = setInterval(() => {
	const [serverKb, serverCpu] = ps(server.pid);
	const workers = childPids();
	let [workerKb, workerCpu] = [0, 0];
	for (const pid of workers) {
		const [kb, cpu] = ps(pid);
		workerKb += kb;
		workerCpu += cpu;
	}
	samples.push({ secs: (performance.now() - t0) / 1000, phase, serverKb, workerKb, serverCpu, workerCpu });
}, 1000);
const setPhase = (name: string) => {
	phase = name;
	note(`phase ${name}`);
};

setPhase('idle');
await sleep(idleSecs * 1000);

// Log in from here, outside the browsers, honouring the per-IP login rate limit.
setPhase('join');
const peers: { n: number; role: string; token: string }[] = [];
for (let n = 0; n < participants; n++) {
	for (;;) {
		const response = await fetch(`${base}/login`, {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ identity: `spike-peer-${n}`, password: 'spike-baseline-only' }),
		});
		if (response.status === 429) {
			const wait = Number(response.headers.get('Retry-After') ?? 5);
			note(`login rate limited, waiting ${wait}s`);
			await sleep(wait * 1000);
			continue;
		}
		if (!response.ok) throw new Error(`login ${n}: ${response.status} ${await response.text()}`);
		const { token } = (await response.json()) as { token: string };
		peers.push({ n, role: n < sharers ? 'sharer' : 'voice', token });
		break;
	}
}

const vite = await createServer({
	root: here,
	configFile: false,
	logLevel: 'warn',
	server: { host: '127.0.0.1', port: PAGE_PORT, strictPort: true, fs: { allow: [root] } },
});
await vite.listen();
const browser = await chromium.launch({
	headless: true,
	args: [
		'--autoplay-policy=no-user-gesture-required',
		'--disable-audio-output',
		'--disable-background-timer-throttling',
		'--disable-renderer-backgrounding',
		'--disable-backgrounding-occluded-windows',
	],
});
type PeerState = {
	userId: number;
	received: { key: string; bytes: number; frames: number; width: number; height: number; energy: number }[];
	sentBytes: number;
	layers: unknown[];
};
const pages = [];
const joinStarted = performance.now();
for (const peer of peers) {
	const page = await (await browser.newContext()).newPage();
	page.on('pageerror', (error) => note(`peer ${peer.n}: ${error.message}`));
	const query = new URLSearchParams({ server: base, token: peer.token, role: peer.role, n: String(peer.n) });
	await page.goto(`http://127.0.0.1:${PAGE_PORT}/?${query}`);
	await page.waitForFunction(() => Reflect.has(window, 'spikePeer'), undefined, { timeout: 60_000 });
	pages.push({ ...peer, page });
}
const state = (page: (typeof pages)[number]['page']): Promise<PeerState> =>
	page.evaluate(() => Reflect.get(window, 'spikePeer').state());
const states = async () => Promise.all(pages.map((p) => state(p.page)));

let ids = (await states()).map((s) => s.userId);
const expected = (index: number) =>
	pages.flatMap((other, j) => (j === index ? [] : [`${other.role === 'sharer' ? 'screen' : 'audio'}:${ids[j]}`]));
for (;;) {
	const now = await states();
	ids = now.map((s) => s.userId);
	const missing = now.flatMap((s, i) =>
		expected(i).filter((key) => !s.received.some((r) => r.key === key && (r.frames > 0 || r.energy > 0))),
	);
	if (missing.length === 0) break;
	if (performance.now() - joinStarted > 120_000) throw new Error(`media never flowed: ${missing.join(' ')}`);
	await sleep(250);
}
const joinMs = performance.now() - joinStarted;
note(`all tracks flowing ${joinMs.toFixed(0)} ms after the first page opened`);

setPhase('warmup');
await sleep(15_000);
const before = await states();
setPhase('steady');
const steadyStart = performance.now();
await sleep(steadySecs * 1000);
const after = await states();
const secs = (performance.now() - steadyStart) / 1000;
setPhase('after-steady');
const workers = childPids();
const lsof = Bun.spawnSync(['lsof', '-nP', '-a', '-p', [server.pid, ...workers].join(','), '-i']).stdout.toString();
fs.writeFileSync(path.join(out, 'ports-in-call.txt'), lsof);

const videoFps: number[] = [];
const sizes: Record<string, number> = {};
let audioPairs = 0;
let silentPairs = 0;
after.forEach((s, i) => {
	for (const key of expected(i)) {
		const now = s.received.find((r) => r.key === key);
		const then = before[i]?.received.find((r) => r.key === key);
		if (!now) continue;
		if (key.startsWith('screen')) {
			videoFps.push((now.frames - (then?.frames ?? 0)) / secs);
			sizes[`${now.width}x${now.height}`] = (sizes[`${now.width}x${now.height}`] ?? 0) + 1;
		} else {
			audioPairs++;
			if (now.energy - (then?.energy ?? 0) <= 0) silentPairs++;
		}
	}
});
videoFps.sort((a, b) => a - b);
const screenSend = pages
	.map((p, i) => ({ p, i }))
	.filter(({ p }) => p.role === 'sharer')
	.map(({ p, i }) => ({
		peer: p.n,
		mbps: Number(((((after[i]?.sentBytes ?? 0) - (before[i]?.sentBytes ?? 0)) * 8) / secs / 1e6).toFixed(2)),
		layers: after[i]?.layers,
	}));

clearInterval(sampler);
const stats = (values: number[]) => {
	const sorted = [...values].sort((a, b) => a - b);
	const mean = sorted.reduce((a, b) => a + b, 0) / sorted.length;
	return {
		min: sorted[0],
		median: sorted[Math.floor(sorted.length / 2)],
		mean: Math.round(mean * 10) / 10,
		max: sorted[sorted.length - 1],
	};
};
const mb = (kb: number) => Math.round((kb / 1024) * 10) / 10;
const summarize = (name: string) => {
	const rows = samples.filter((s) => s.phase === name);
	return {
		samples: rows.length,
		combined_rss_mb: stats(rows.map((s) => mb(s.serverKb + s.workerKb))),
		server_rss_mb: stats(rows.map((s) => mb(s.serverKb))),
		worker_rss_mb: stats(rows.map((s) => mb(s.workerKb))),
		server_cpu_pct: stats(rows.map((s) => s.serverCpu)),
		worker_cpu_pct: stats(rows.map((s) => s.workerCpu)),
	};
};
const summary = {
	server: 'sharkord v2.8.0 release binary (macos-arm64) with its embedded mediasoup worker',
	join_to_all_media_ms: Math.round(joinMs),
	rss_idle: summarize('idle'),
	rss_steady: summarize('steady'),
	steady_received: {
		video_pairs: videoFps.length,
		video_fps_min: videoFps[0],
		video_fps_median: videoFps[Math.floor(videoFps.length / 2)],
		video_sizes: sizes,
		audio_pairs: audioPairs,
		audio_pairs_silent: silentPairs,
	},
	screen_send: screenSend,
	log,
};
fs.writeFileSync(
	path.join(out, 'rss.csv'),
	`secs,phase,server_kb,worker_kb,server_cpu,worker_cpu\n${samples
		.map((s) => `${s.secs.toFixed(1)},${s.phase},${s.serverKb},${s.workerKb},${s.serverCpu},${s.workerCpu}`)
		.join('\n')}\n`,
);
fs.writeFileSync(path.join(out, 'summary.json'), JSON.stringify(summary, null, 2));
console.log(JSON.stringify(summary, null, 2));
await browser.close();
await vite.close();
stop();
process.exit(0);
