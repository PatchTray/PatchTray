// Makes the files of a GitHub release out of the two packages from package.ps1. See README.md.
//
//   node release.mjs check <tag>                 stops if this version cannot be published
//   node release.mjs make <packages> <release>   signs the setup for updates and writes the feed
//   node release.mjs verify <release>            checks those files the way the app does
//   node release.mjs notes                       prints the text of the release
//
// It has no dependencies on purpose: it sees the key that every installed copy trusts.
import {
  createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomBytes, scryptSync, sign, verify,
} from 'node:crypto';
import { copyFileSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const REPOSITORY = 'PatchTray/PatchTray';
/** Installed copies since 0.4.2 ask this address for this entry. Neither may ever change. */
const FEED = `https://github.com/${REPOSITORY}/releases/latest/download/latest.json`;
const PLATFORM = 'windows-x86_64';
/** The website links to the newest release's file with this name. */
const STABLE_NAME = 'PatchTraySetup.exe';
/** The app shows no more than this, see MAX_NOTES in src-rune/updates.rs. */
const MAX_NOTES = 4000;

const repo = (path) => fileURLToPath(new URL(`../../${path}`, import.meta.url));
const setupName = (version) => `PatchTray-${version}-windows-x64-setup.exe`;
const zipName = (version) => `PatchTray-${version}-windows-x64-portable.zip`;
const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

// --- Version and notes ---------------------------------------------------------------------------

export function packageVersion(manifest) {
  const version = /^\[package\][^[]*?^version\s*=\s*"([^"]+)"/m.exec(manifest)?.[1];
  if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(version ?? '')) throw new Error(`Cargo.toml has no usable version: ${version}`);
  return version;
}

/** Whether a version without a suffix is newer than another one. */
export function isNewer(version, than) {
  const [a, b] = [version, than].map((text) => text.split('.').map(Number));
  const at = a.findIndex((part, i) => part !== b[i]);
  return at >= 0 && a[at] > b[at];
}

/** The text below `## <heading>` in RELEASE_NOTES.md, or nothing. */
export function section(markdown, heading) {
  const lines = markdown.replaceAll('\r\n', '\n').split('\n');
  const start = lines.indexOf(`## ${heading}`);
  if (start < 0) return '';
  const length = lines.slice(start + 1).findIndex((line) => /^##? /.test(line));
  return lines.slice(start + 1, length < 0 ? undefined : start + 1 + length).join('\n').trim();
}

/** The notes of a version. Until it has some, those of the next one: enough for a rehearsal. */
function notesFor(version, markdown) {
  const notes = section(markdown, version) || section(markdown, 'Next version');
  if (!notes) throw new Error(`RELEASE_NOTES.md has nothing under "## ${version}".`);
  return notes;
}

/** Release notes without Markdown, for the app. It shows plain text. */
export function plain(markdown) {
  const text = markdown
    .replace(/\n(?!\n|#|\s*[-*] )\s*/g, (gap, at, all) => (all[at - 1] === '\n' ? '\n' : ' ')) // wrapped lines
    .replace(/^#+ +/gm, '')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/<(https?:[^>]+)>/g, '$1')
    .replace(/\*\*|`/g, '');
  return text.length > MAX_NOTES ? `${text.slice(0, MAX_NOTES - 1)}…` : text;
}

/** Everything that would make a finished build useless, so that it stops before the long part. */
export async function check(tag, { manifest, markdown, token, get = fetch }) {
  const version = packageVersion(manifest);
  if (tag !== `v${version}`) throw new Error(`The tag is ${tag}, but Cargo.toml has version ${version}.`);
  if (!section(markdown, version)) throw new Error(`RELEASE_NOTES.md has nothing under "## ${version}".`);

  const headers = { 'user-agent': 'PatchTray-release', ...(token && { authorization: `Bearer ${token}` }) };
  const released = await get(`https://api.github.com/repos/${REPOSITORY}/releases/tags/${tag}`, { headers });
  if (released.ok) throw new Error(`${tag} is published already. Use a new version.`);
  if (released.status !== 404) throw new Error(`GitHub answered ${released.status} to the question about ${tag}.`);

  // A version with a suffix becomes a pre-release, which the feed's address never leads to.
  if (version.includes('-')) return version;
  // Without the token: installed copies have none either.
  const feed = await get(FEED);
  if (!feed.ok) throw new Error(`${FEED} answered ${feed.status}, so installed copies cannot read it.`);
  const current = (await feed.json()).version;
  if (!isNewer(version, current)) throw new Error(`${version} is not newer than ${current}, the current release.`);
  return version;
}

// --- Signatures in minisign's format, as Tauri's updater introduced them ------------------------------

const text64 = (base64) => Buffer.from(base64.trim(), 'base64').toString('utf8');
const PKCS8 = Buffer.from('302e020100300506032b657004220420', 'hex');
const SPKI = Buffer.from('302a300506032b6570032100', 'hex');
const rawPublic = (key) => createPublicKey(key).export({ format: 'der', type: 'spki' }).subarray(SPKI.length);

/** libsodium's choice of scrypt parameters for the limits that a key file records. */
function scryptCost(operations, memory) {
  const r = 8;
  const ops = Math.max(32768, operations);
  const small = ops < memory / 32;
  const limit = small ? ops / (r * 4) : memory / (r * 128);
  let log = 1;
  while (log < 63 && 2 ** log <= limit / 2) log += 1;
  const N = 2 ** log;
  return { N, r, p: small ? 1 : Math.floor(Math.min(0x3fffffff, Math.floor(ops / 4 / N)) / r), maxmem: 256 * N * r };
}

/** Reads the secret key that `tauri signer generate` wrote: a minisign key file inside base64. */
export function readSecretKey(encoded, password) {
  const file = Buffer.from(text64(encoded).split('\n')[1] ?? '', 'base64');
  if (file.length !== 158 || file.toString('latin1', 0, 2) !== 'Ed') throw new Error('The update key is not a minisign secret key.');
  // The key's number, its seed, its public half and a checksum.
  const secret = Buffer.from(file.subarray(54));
  if (file.toString('latin1', 2, 4) === 'Sc') {
    const cost = scryptCost(Number(file.readBigUInt64LE(38)), Number(file.readBigUInt64LE(46)));
    const mask = scryptSync(password, file.subarray(6, 38), secret.length, cost);
    mask.forEach((byte, i) => { secret[i] ^= byte; });
  }
  const key = createPrivateKey({ key: Buffer.concat([PKCS8, secret.subarray(8, 40)]), format: 'der', type: 'pkcs8' });
  if (!rawPublic(key).equals(secret.subarray(40, 72))) throw new Error('The password does not fit the update key.');
  return { id: secret.subarray(0, 8), key, public: rawPublic(key) };
}

/** Reads packaging/rune/updates/publisher.pub, which the app has built in. */
export function readPublicKey(text) {
  const bytes = Buffer.from(text.split('\n')[1] ?? '', 'base64');
  if (bytes.length !== 42 || bytes.toString('latin1', 0, 2) !== 'Ed') throw new Error('This is not a minisign public key.');
  return { id: bytes.subarray(2, 10), public: bytes.subarray(10) };
}

function throwawayKey() {
  const { privateKey } = generateKeyPairSync('ed25519');
  return { id: randomBytes(8), key: privateKey, public: rawPublic(privateKey) };
}

/** Signs a file together with its name, which has the version in it. */
export function signFile({ id, key }, bytes, name, seconds) {
  const signature = sign(null, createHash('blake2b512').update(bytes).digest(), key);
  const comment = `timestamp:${seconds}\tfile:${name}`;
  const both = sign(null, Buffer.concat([signature, Buffer.from(comment)]), key);
  return Buffer.from([
    'untrusted comment: signature from the PatchTray update key',
    Buffer.concat([Buffer.from('ED'), id, signature]).toString('base64'),
    `trusted comment: ${comment}`,
    both.toString('base64'),
    '',
  ].join('\n')).toString('base64');
}

export function verifyFile(signer, bytes, name, encoded) {
  const [, first = '', trusted = '', second = ''] = text64(encoded).split('\n');
  const signature = Buffer.from(first, 'base64');
  const comment = trusted.replace(/^trusted comment: /, '');
  const key = createPublicKey({ key: Buffer.concat([SPKI, signer.public]), format: 'der', type: 'spki' });
  const good = signature.length === 74 && signature.toString('latin1', 0, 2) === 'ED'
    && signature.subarray(2, 10).equals(signer.id)
    && comment.split('\t').includes(`file:${name}`)
    && verify(null, createHash('blake2b512').update(bytes).digest(), key, signature.subarray(10))
    && verify(null, Buffer.concat([signature.subarray(10), Buffer.from(comment)]), key, Buffer.from(second, 'base64'));
  if (!good) throw new Error(`The update signature of ${name} is not valid for this key.`);
}

// --- The files of a release ----------------------------------------------------------------------

/** Checks SHA256SUMS.txt and that it lists exactly these files. */
function checkSums(folder, names) {
  const lines = readFileSync(join(folder, 'SHA256SUMS.txt'), 'utf8').trim().split('\n');
  const expected = [...names].sort().map((name) => `${sha256(readFileSync(join(folder, name)))}  ${name}`);
  if (lines.sort((a, b) => (a.slice(66) < b.slice(66) ? -1 : 1)).join('\n') !== expected.join('\n')) {
    throw new Error(`SHA256SUMS.txt does not match the files in ${folder}.`);
  }
}

export function make(packages, release, { version, notes, signer, now = new Date() }) {
  const [setup, zip] = [setupName(version), zipName(version)];
  checkSums(packages, [setup, zip]);
  mkdirSync(release); // A folder that exists may hold files of another version.
  for (const name of [setup, zip]) copyFileSync(join(packages, name), join(release, name));
  copyFileSync(join(packages, setup), join(release, STABLE_NAME));

  const signature = signFile(signer, readFileSync(join(release, setup)), setup, Math.floor(now / 1000));
  writeFileSync(join(release, `${setup}.sig`), signature);
  writeFileSync(join(release, 'latest.json'), `${JSON.stringify({
    version,
    notes: plain(notes),
    pub_date: now.toISOString(),
    platforms: { [PLATFORM]: { signature, url: `https://github.com/${REPOSITORY}/releases/download/v${version}/${setup}` } },
  }, null, 2)}\n`);

  const sums = readdirSync(release).sort().map((name) => `${sha256(readFileSync(join(release, name)))}  ${name}\n`);
  writeFileSync(join(release, 'SHA256SUMS.txt'), sums.join(''));
  verifyRelease(release, { version, signer });
}

export function verifyRelease(release, { version, signer }) {
  const [setup, zip] = [setupName(version), zipName(version)];
  const files = [setup, `${setup}.sig`, zip, STABLE_NAME, 'latest.json'];
  const found = readdirSync(release).sort().join(', ');
  if (found !== [...files, 'SHA256SUMS.txt'].sort().join(', ')) throw new Error(`The release has the wrong files: ${found}`);
  checkSums(release, files);

  const installer = readFileSync(join(release, setup));
  if (!installer.equals(readFileSync(join(release, STABLE_NAME)))) throw new Error(`${STABLE_NAME} is not ${setup}.`);
  const feed = JSON.parse(readFileSync(join(release, 'latest.json'), 'utf8'));
  const entry = feed.platforms[PLATFORM];
  if (feed.version !== version || entry.url !== `https://github.com/${REPOSITORY}/releases/download/v${version}/${setup}`) {
    throw new Error(`latest.json does not lead to ${setup}.`);
  }
  if (entry.signature !== readFileSync(join(release, `${setup}.sig`), 'utf8')) throw new Error(`latest.json has another signature than ${setup}.sig.`);
  verifyFile(signer, installer, setup, entry.signature);
}

// --- Command line --------------------------------------------------------------------------------

async function main([command, ...args]) {
  const manifest = readFileSync(repo('Cargo.toml'), 'utf8');
  const markdown = readFileSync(repo('RELEASE_NOTES.md'), 'utf8');
  const version = packageVersion(manifest);
  const publisher = readPublicKey(readFileSync(repo('packaging/rune/updates/publisher.pub'), 'utf8'));
  const { UPDATE_KEY: key, UPDATE_KEY_PASSWORD: password = '', GH_TOKEN: token } = process.env;

  if (command === 'check' && args.length === 1) {
    console.log(`PatchTray ${await check(args[0], { manifest, markdown, token })} can be published.`);
  } else if (command === 'make' && (args.length === 2 || (args.length === 3 && args[2] === '--throwaway-key'))) {
    const rehearsal = args.length === 3;
    if (!rehearsal && !key) throw new Error('UPDATE_KEY is not set. --throwaway-key does without, for a rehearsal.');
    const signer = rehearsal ? throwawayKey() : readSecretKey(key, password);
    if (!rehearsal && !signer.public.equals(publisher.public)) throw new Error('UPDATE_KEY is not the key that installed copies trust.');
    make(args[0], args[1], { version, notes: notesFor(version, markdown), signer });
    console.log(`Made the files of PatchTray ${version}${rehearsal ? ', signed with a throwaway key that no copy trusts' : ''}.`);
  } else if (command === 'verify' && args.length === 1) {
    verifyRelease(args[0], { version, signer: publisher });
    console.log(`The files of PatchTray ${version} are complete, and installed copies accept the update.`);
  } else if (command === 'notes' && args.length === 0) {
    console.log(notesFor(version, markdown));
  } else {
    throw new Error(`Usage: node ${basename(import.meta.url)} check <tag> | make <packages> <release> [--throwaway-key] | verify <release> | notes`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main(process.argv.slice(2)).catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
