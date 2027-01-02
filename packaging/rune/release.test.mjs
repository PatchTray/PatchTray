import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import {
  check, isNewer, make, packageVersion, plain, readPublicKey, readSecretKey, section, signFile, verifyFile, verifyRelease,
} from './release.mjs';

// A key that Tauri's signer 2.11.4 made for these tests, its password, and that signer's signature
// of INSTALLER. The real update key is of the same kind. src-rune/updates.rs has this public key too.
const KEY = 'dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5ClJXUlRZMEl5a1pjNXQ1MzU3SXdEYjJqZHF3UmM0VmxDL256eXBzczR4N3ZVNWJaSkxYZ0FBQkFBQUFBQUFBQUFBQUlBQUFBQUxJSk51eUNSMjEyVU91aEx2enAyVm9DcHZRT2ZiTEtjTEtPZDZxa0VWREhRcy9rVXBHdWNSR0hWV0N3ZHZqcVFLdEZSZkFaWm9Xb2w4RFRyZXV3TzllbmxDaTlnRXdpcXhRR1g0U09GSENISjc0YWMzTk5RMWowZkhzVkQzMFh4b0tvcyt1d0U1ODA9Cg==';
const PASSWORD = 'only for tests';
const PUBLIC_KEY = 'untrusted comment: minisign public key: 7874AA639655AEF6\nRWT2rlWWY6p0eCRsFqOYTaZr7yEOFQE8tr2FMTHz70Xhj4PQr6B6M4rg\n';
const TAURI_SIGNATURE = 'dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUMnJsV1dZNnAwZUVNalNZYWFzSWxseXBLSUtZS1hObExpTGR6ZVBsWExOR29GbS90QXZsb1BIa1VRM0k3dEp5WUpmMEMwanJzRmR3QXp5UUlZWW1reVV4SVQvSGJnRXcwPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4ODY0NzQ5CWZpbGU6UGF0Y2hUcmF5LTkuMC4wLXdpbmRvd3MteDY0LXNldHVwLmV4ZQoyeUduWFNweC9aRmRrdExiRkRCTFliWlUrUGFwaU1ETGVpR1JBWENRRnI2bzkveEsxdmM3RGlJUi9oTWZuQTNURDBLbHJEU2x1L1pFYlRFRDZIN01EUT09Cg==';
const TIME = 1798864749;
const INSTALLER = Buffer.from('example installer');
const SETUP = 'PatchTray-9.0.0-windows-x64-setup.exe';
const ZIP = 'PatchTray-9.0.0-windows-x64-portable.zip';

const signer = readSecretKey(KEY, PASSWORD);
const publisher = readPublicKey(PUBLIC_KEY);
const scratch = mkdtempSync(join(tmpdir(), 'patchtray-release-'));
after(() => rmSync(scratch, { recursive: true, force: true }));

const lines = (encoded) => Buffer.from(encoded, 'base64').toString().split('\n');
const sum = (bytes) => createHash('sha256').update(bytes).digest('hex');

test('signs in the format of the signer that the older versions trust', () => {
  assert.deepEqual(signer.public, publisher.public);
  assert.deepEqual(signer.id, publisher.id);
  const signature = signFile(signer, INSTALLER, SETUP, TIME);
  verifyFile(publisher, INSTALLER, SETUP, signature);
  verifyFile(publisher, INSTALLER, SETUP, TAURI_SIGNATURE);
  // That signer adds noise, so the signatures themselves differ. Everything around them is equal.
  const [ours, theirs] = [lines(signature), lines(TAURI_SIGNATURE)];
  assert.deepEqual(ours.map((line) => line.length).slice(1), theirs.map((line) => line.length).slice(1));
  assert.equal(ours[1].slice(0, 13), theirs[1].slice(0, 13)); // the format and the key's number
  assert.equal(ours[2], theirs[2]);
});

test('refuses a wrong password and things that are no key', () => {
  assert.throws(() => readSecretKey(KEY, 'another'), /password/);
  assert.throws(() => readSecretKey(KEY, ''), /password/);
  for (const bad of ['', 'nonsense', KEY.slice(0, 200)]) assert.throws(() => readSecretKey(bad, PASSWORD), /not a minisign secret key/);
  assert.throws(() => readPublicKey('RWT2'), /not a minisign public key/);
});

test('a signature is for one file, one name and one key', () => {
  const signature = signFile(signer, INSTALLER, SETUP, TIME);
  const refused = (...args) => assert.throws(() => verifyFile(...args), /not valid/);
  refused(publisher, Buffer.from('another installer'), SETUP, signature);
  refused(publisher, INSTALLER, 'PatchTray-8.0.0-windows-x64-setup.exe', signature);
  refused({ ...publisher, id: Buffer.alloc(8) }, INSTALLER, SETUP, signature);
  const other = signer.public.map((byte, i) => (i ? byte : byte ^ 1));
  refused({ ...publisher, public: Buffer.from(other) }, INSTALLER, SETUP, signature);
  // The name is signed too, so nobody can offer an old installer as a new one.
  const renamed = Buffer.from(lines(signature).join('\n').replace('9.0.0', '9.0.1')).toString('base64');
  refused(publisher, INSTALLER, SETUP.replace('9.0.0', '9.0.1'), renamed);
  refused(publisher, INSTALLER, SETUP, '');
});

/** What package.ps1 leaves behind, with stand-ins for both packages. */
function packages(name) {
  const folder = join(scratch, name);
  mkdirSync(folder);
  writeFileSync(join(folder, SETUP), INSTALLER);
  writeFileSync(join(folder, ZIP), 'example zip');
  writeFileSync(join(folder, 'SHA256SUMS.txt'), `${sum('example zip')}  ${ZIP}\n${sum(INSTALLER)}  ${SETUP}\n`);
  return folder;
}
const options = {
  version: '9.0.0', signer, now: new Date(TIME * 1000), notes: 'Plain text about this version.\n\n- At most 4,000\n  characters.',
};

test('a release has every file, and the feed that the app is tested with', () => {
  const release = join(scratch, 'release');
  make(packages('packages'), release, options);
  assert.deepEqual(readdirSync(release).sort(), [ZIP, SETUP, `${SETUP}.sig`, 'PatchTraySetup.exe', 'SHA256SUMS.txt', 'latest.json'].sort());
  // src-rune/updates.rs reads this example. To renew it, copy the one that this test made.
  const example = readFileSync(new URL('updates/latest.example.json', import.meta.url), 'utf8').replaceAll('\r\n', '\n');
  assert.equal(readFileSync(join(release, 'latest.json'), 'utf8'), example);
  verifyRelease(release, { version: '9.0.0', signer: publisher });
  assert.throws(() => verifyRelease(release, { version: '9.0.1', signer: publisher }), /wrong files/);
  assert.throws(() => make(join(scratch, 'packages'), release, options), /EEXIST/);
});

test('a release with a changed, missing or extra file is refused', () => {
  const from = packages('source');
  const cases = {
    'PatchTraySetup.exe': 'other bytes', [ZIP]: 'other bytes', [SETUP]: 'other bytes', 'latest.json': '{}', 'extra.exe': 'new', [`${SETUP}.sig`]: 'x',
  };
  for (const [name, text] of Object.entries(cases)) {
    const release = join(scratch, `changed ${name}`);
    make(from, release, options);
    writeFileSync(join(release, name), text);
    assert.throws(() => verifyRelease(release, { version: '9.0.0', signer: publisher }), /SHA256SUMS|wrong files/, name);
  }
  writeFileSync(join(from, SETUP), 'changed on the way');
  assert.throws(() => make(from, join(scratch, 'never'), options), /SHA256SUMS/);
  assert.throws(() => readdirSync(join(scratch, 'never')), /ENOENT/);
});

test('reads the version and the notes', () => {
  const manifest = '[workspace]\nversion = "1.0.0"\n[package]\r\nname = "patchtray"\r\nversion = "0.6.0-alpha.1"\r\n[dependencies]\nserde = { version = "1" }\n';
  assert.equal(packageVersion(manifest), '0.6.0-alpha.1');
  assert.throws(() => packageVersion('[package]\nname = "x"\n'), /no usable version/);
  const markdown = '# Release Notes\r\n\r\n## 0.6.0\r\n\r\nFirst.\r\n\r\n### More\r\n\r\nSecond.\r\n\r\n## 0.5.0\r\n\r\nOld.\r\n';
  assert.equal(section(markdown, '0.6.0'), 'First.\n\n### More\n\nSecond.');
  assert.equal(section(markdown, '0.5.0'), 'Old.');
  assert.equal(section(markdown, '0.5'), '');
});

test('the app gets the notes without Markdown', () => {
  const markdown = 'PatchTray is free, under the [GNU AGPL](LICENSE).\nThe code is at <https://example.com/a>.\n\n'
    + '### New\n\n- **No limits.** What\n  remains is `128` nodes.\n- Second\n  - Nested\n\nThe\nend.';
  assert.equal(plain(markdown), 'PatchTray is free, under the GNU AGPL. The code is at https://example.com/a.\n\n'
    + 'New\n\n- No limits. What remains is 128 nodes.\n- Second\n  - Nested\n\nThe end.');
  assert.equal(plain('x'.repeat(5000)).length, 4000);
});

test('compares versions by their numbers', () => {
  for (const [newer, older] of [['0.6.0', '0.5.7'], ['0.10.0', '0.9.9'], ['1.0.0', '0.99.99'], ['0.5.10', '0.5.9']]) {
    assert.equal(isNewer(newer, older), true);
    assert.equal(isNewer(older, newer), false);
    assert.equal(isNewer(newer, newer), false);
  }
});

test('stops a release that cannot be published', async () => {
  const feed = 'https://github.com/PatchTray/PatchTray/releases/latest/download/latest.json';
  const run = (tag, { version = '0.6.0', published = 404, current = '0.5.7', status = 200, notes = version } = {}) => {
    const asked = [];
    const get = async (url, init) => {
      asked.push([url, init?.headers?.authorization]);
      return url === feed ? { ok: status === 200, status, json: async () => ({ version: current }) } : { ok: published === 200, status: published };
    };
    return check(tag, { manifest: `[package]\nversion = "${version}"\n`, markdown: `## ${notes}\n\nText\n`, token: 'secret', get })
      .then((result) => ({ result, asked }));
  };
  const { result, asked } = await run('v0.6.0');
  assert.equal(result, '0.6.0');
  assert.deepEqual(asked, [['https://api.github.com/repos/PatchTray/PatchTray/releases/tags/v0.6.0', 'Bearer secret'], [feed, undefined]]);
  // A pre-release is never the newest release, so it may be older than that.
  assert.equal((await run('v0.5.0-beta.1', { version: '0.5.0-beta.1' })).asked.length, 1);

  await assert.rejects(run('v0.6.1'), /Cargo\.toml has version 0\.6\.0/);
  await assert.rejects(run('0.6.0'), /Cargo\.toml has version/);
  await assert.rejects(run('v0.6.0', { notes: 'Next version' }), /RELEASE_NOTES\.md has nothing/);
  await assert.rejects(run('v0.6.0', { published: 200 }), /published already/);
  await assert.rejects(run('v0.6.0', { published: 503 }), /answered 503/);
  await assert.rejects(run('v0.6.0', { current: '0.6.0' }), /not newer/);
  await assert.rejects(run('v0.6.0', { current: '0.7.0' }), /not newer/);
  await assert.rejects(run('v0.6.0', { status: 404 }), /installed copies cannot read it/);
});
