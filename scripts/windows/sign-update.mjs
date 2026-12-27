// Run on a clean signing host. Only the final Authenticode-signed installer
// and the release's version and public keys cross the build boundary.
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto';
import { createReadStream, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const directory = process.argv[2];
const version = readFileSync('version.txt', 'utf8').trim();
if (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version)) {
  throw new Error('Expected a stable desktop version');
}
const file = `Ripcord-${version}-windows-x64-setup.exe`;
const installer = join(directory, file);
const { size } = statSync(installer);
if (!size || size > 256 * 1024 * 1024) throw new Error('Invalid installer size');
const hash = createHash('sha512');
for await (const chunk of createReadStream(installer)) hash.update(chunk);
const sha512 = hash.digest('hex');
const notes = process.env.UPDATE_NOTES ?? '';
if (Buffer.byteLength(notes) > 16 * 1024) throw new Error('Release notes exceed 16 KiB');
const payload = [
  'ripcord-rs-windows-x64-v1',
  `version=${version}`,
  `file=${file}`,
  `sha512=${sha512}`,
  `notes-sha256=${createHash('sha256').update(notes).digest('hex')}`,
].join('\n');

const key = createPrivateKey(process.env.DESKTOP_UPDATE_SIGNING_KEY);
if (key.asymmetricKeyType !== 'ed25519') throw new Error('Expected an Ed25519 key');
const { x } = createPublicKey(key).export({ format: 'jwk' });
// Match Rust str::lines(): a single trailing newline is optional, spaces are not.
const pins = readFileSync('crates/desktop/update-keys.txt', 'utf8').replace(/\r?\n$/, '').split(/\r?\n/);
if (!pins.every(pin => /^[0-9a-f]{64}$/.test(pin)) || !pins.includes(Buffer.from(x, 'base64url').toString('hex'))) {
  throw new Error('The release must pin the signing key');
}
const signature = sign(null, Buffer.from(payload), key).toString('hex');
writeFileSync(join(directory, 'windows-x64.json'), JSON.stringify({ version, file, sha512, notes, signature }) + '\n');
