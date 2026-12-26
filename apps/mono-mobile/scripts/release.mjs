// `npm run release [-- <notes.md>]`: collects what a release offers to phones in `release/`,
// after Gradle's assembleRelease: the app, its interface alone, and the signed feed that names both.
//
// MONO_VERSION is the version, MONO_UPDATE_KEY the private key (its text, or by default
// ~/.mono/ota-keys/private-key.pem). Its public half is crates/mono-runtime/src/update-key.der.
import { execFileSync } from 'node:child_process';
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto';
import { copyFileSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const built = join(root, 'android/app/build');
const out = join(root, 'release');
const version = process.env.MONO_VERSION || JSON.parse(readFileSync(join(root, 'package.json'))).version;
const channel = `android-arm64-${version.includes('-') ? 'nightly' : 'stable'}`;
const name = `Mono-${version}-android-arm64`;

const key = createPrivateKey(process.env.MONO_UPDATE_KEY || readFileSync(`${homedir()}/.mono/ota-keys/private-key.pem`));
const known = readFileSync(join(root, '../../crates/mono-runtime/src/update-key.der'));
if (!createPublicKey(key).export({ type: 'pkcs1', format: 'der' }).equals(known)) throw new Error('The app would refuse releases signed by this key');

mkdirSync(out, { recursive: true });
// The folder itself may be watched by the development server.
for (const file of readdirSync(out)) rmSync(join(out, file));
copyFileSync(join(built, 'outputs/apk/release/app-release.apk'), join(out, `${name}.apk`));

// Exactly the interface that is in the app; React Native finds pictures next to the bundle.
const folder = join(built, 'interface');
rmSync(folder, { recursive: true, force: true });
cpSync(join(built, 'generated/res/react/release'), folder, { recursive: true, filter: (path) => !path.endsWith('raw') });
copyFileSync(join(built, 'generated/assets/react/release/index.android.bundle'), join(folder, 'index.android.bundle'));
const jar = process.env.JAVA_HOME ? join(process.env.JAVA_HOME, 'bin/jar') : 'jar';
execFileSync(jar, ['--create', '--no-manifest', '--file', join(out, `${name}-interface.zip`), '-C', folder, '.']);

const describe = (file) => {
  const data = readFileSync(join(out, file));
  return { file, size: data.length, sha256: createHash('sha256').update(data).digest('hex') };
};

/** The changes of the release page, without what only makes sense there. */
const notes = (path) =>
  path && existsSync(path)
    ? [...new Set(readFileSync(path, 'utf8').split(/\r?\n/).filter((line) => line.startsWith('- ')))]
        .slice(0, 10)
        .map((line) => line.replace(/ \(`\w+`\)$/, '').replace(/^- /, '• '))
        .join('\n')
    : '';

// As text inside of the feed, so that the signature is about exactly these bytes.
const release = JSON.stringify({
  version,
  channel,
  runtime: readFileSync(join(built, 'runtime.txt'), 'utf8'),
  notes: notes(process.argv[2]),
  app: describe(`${name}.apk`),
  interface: describe(`${name}-interface.zip`),
});
const signature = sign('RSA-SHA256', Buffer.from(release), key).toString('base64');
writeFileSync(join(out, `releases.${channel}.json`), JSON.stringify({ release, signature }));
console.log(release);
