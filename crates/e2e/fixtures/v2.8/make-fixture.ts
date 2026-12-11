// Builds db.sqlite and fixture.json in this directory by running the v2.8 Bun
// server and driving it through its own HTTP login and tRPC
// WebSocket API, so every row is written by v2.8 code.
//
// It needs a v2.8 checkout of the original ripcord repo, with its dependencies
// installed. Run it from this repo's root with Bun from that checkout's Nix shell:
//   RIPCORD_V28_DIR=/path/to/ripcord nix develop /path/to/ripcord -c bun crates/e2e/fixtures/v2.8/make-fixture.ts
//
// The server runs in development mode, so it seeds the owner account
// `ripcord`/`ripcord` and the secret token `dev`. It writes to
// the v2.8 checkout's apps/server/data, which must not exist beforehand and is removed after.

import { createHmac } from 'node:crypto';
import { copyFileSync, existsSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const fixtureDir = import.meta.dir;
const v28Dir = process.env.RIPCORD_V28_DIR;
if (!v28Dir) throw new Error('set RIPCORD_V28_DIR to a v2.8 checkout of the ripcord repo');
const serverDir = resolve(v28Dir, 'apps/server');
const dataDir = join(serverDir, 'data');
const port = 47000 + Math.floor(Math.random() * 1000);
const base = `http://127.0.0.1:${port}`;

if (existsSync(dataDir)) throw new Error(`${dataDir} exists; move it away first`);

const server = Bun.spawn(['bun', 'src/index.ts'], {
	cwd: serverDir,
	env: { ...process.env, SHARKORD_PORT: String(port), SHARKORD_WEBRTC_PORT: String(port + 1000) },
	stdout: 'ignore',
	stderr: 'inherit',
});

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

// RFC 6238 TOTP (SHA-1, 6 digits, 30 s), as the v2.8 server checks it.
const totpCode = (base32: string, offsetSteps = 0) => {
	const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
	let bits = '';
	for (const c of base32.replace(/=+$/, '')) bits += alphabet.indexOf(c).toString(2).padStart(5, '0');
	const key = Buffer.from(bits.match(/.{8}/g)!.map((b) => Number.parseInt(b, 2)));
	const counter = Buffer.alloc(8);
	counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + offsetSteps));
	const mac = createHmac('sha1', key).update(counter).digest();
	const offset = mac[19]! & 0xf;
	return String((mac.readUInt32BE(offset) & 0x7fffffff) % 1_000_000).padStart(6, '0');
};

const login = async (identity: string, password: string) => {
	const res = await fetch(`${base}/login`, {
		method: 'POST',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ identity, password }),
	});
	const body = await res.json();
	if (!res.ok || !body.token) throw new Error(`login ${identity}: ${JSON.stringify(body)}`);
	return body.token as string;
};

// A minimal tRPC v11 WebSocket client, as apps/ios/Ripcord/RPCClient.swift does it.
const connect = async (token: string) => {
	const ws = new WebSocket(`ws://127.0.0.1:${port}/?connectionParams=1`);
	const pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();
	let nextId = 1;
	ws.onmessage = (event) => {
		if (event.data === 'PING') return ws.send('PONG');
		const msg = JSON.parse(String(event.data));
		const waiter = pending.get(msg.id);
		if (!waiter) return;
		pending.delete(msg.id);
		if (msg.error) waiter.reject(new Error(JSON.stringify(msg.error)));
		else waiter.resolve(msg.result?.data);
	};
	await new Promise((r, j) => {
		ws.onopen = r;
		ws.onerror = j;
	});
	ws.send(JSON.stringify({ method: 'connectionParams', data: { token, clientInstanceId: crypto.randomUUID() } }));
	const call = (method: 'query' | 'mutation', path: string, input?: unknown) =>
		new Promise<any>((resolve, reject) => {
			const id = nextId++;
			pending.set(id, { resolve, reject });
			ws.send(JSON.stringify({ id, method, params: { path, input } }));
		});
	const { handshakeHash } = await call('query', 'others.handshake');
	await call('query', 'others.joinServer', { handshakeHash });
	return { call, close: () => ws.close() };
};

let succeeded = false;
try {
	for (let i = 0; ; i++) {
		if (i > 120) throw new Error('the v2.8 server did not become healthy');
		const ok = await fetch(`${base}/healthz`).then((r) => r.ok, () => false);
		if (ok) break;
		await sleep(500);
	}

	const users = {
		alice: { password: 'alice-v28-password' },
		bob: { password: 'bob-v28-password' },
		carol: { password: 'carol-v28-password' },
	};
	const tokens: Record<string, string> = {};
	for (const [identity, { password }] of Object.entries(users)) {
		tokens[identity] = await login(identity, password);
	}

	const owner = await connect(await login('ripcord', 'ripcord'));
	const chat = await owner.call('mutation', 'channels.add', { type: 'TEXT', name: 'fixture-chat', categoryId: 1 });
	const secret = await owner.call('mutation', 'channels.add', { type: 'TEXT', name: 'fixture-secret', categoryId: 1 });
	await owner.call('mutation', 'channels.update', { channelId: secret, private: true, topic: 'Owners only' });
	await owner.call('mutation', 'invites.add', { code: 'fixture-invite', maxUses: 5 });

	const alice = await connect(tokens.alice!);
	await alice.call('mutation', 'messages.send', { channelId: chat, content: '<p>Hello from <strong>v2.8</strong></p>', files: [] });
	alice.close();

	// Bob enables 2FA; the secret and recovery codes go into fixture.json.
	const bob = await connect(tokens.bob!);
	await bob.call('mutation', 'messages.send', { channelId: chat, content: '<p>Bob was here</p>', files: [] });
	const setup = await bob.call('mutation', 'users.totpGenerateSetup', { password: users.bob.password });
	await bob.call('mutation', 'users.totpConfirmSetup', { setupToken: setup.setupToken, code: totpCode(setup.secret) });
	bob.close();

	const carolId: number = JSON.parse(atob(tokens.carol!.split('.')[1]!)).userId;
	await owner.call('mutation', 'users.ban', { userId: carolId, reason: 'fixture ban' });
	owner.close();

	writeFileSync(
		join(fixtureDir, 'fixture.json'),
		`${JSON.stringify(
			{
				madeBy: 'make-fixture.ts against apps/server v2.8.0 in development mode',
				users: [
					{ identity: 'alice', password: users.alice.password },
					{ identity: 'bob', password: users.bob.password, totpSecret: setup.secret, recoveryCodes: setup.recoveryCodes },
					{ identity: 'carol', password: users.carol.password, bannedReason: 'fixture ban' },
				],
				seedOwner: { identity: 'ripcord', password: 'ripcord' },
				channels: ['General Text', 'General Text 2', 'General Voice', 'General Voice 2', 'fixture-chat'],
				privateChannels: ['fixture-secret'],
				invite: 'fixture-invite',
			},
			null,
			'\t',
		)}\n`,
	);
	succeeded = true;
} finally {
	server.kill('SIGTERM');
	await server.exited;
	// The server checkpoints its WAL on a clean shutdown, so db.sqlite is complete.
	if (succeeded) copyFileSync(join(dataDir, 'db.sqlite'), join(fixtureDir, 'db.sqlite'));
	rmSync(dataDir, { recursive: true, force: true });
}
console.log(`wrote ${join(fixtureDir, 'db.sqlite')}`);
