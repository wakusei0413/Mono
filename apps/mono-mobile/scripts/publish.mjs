// `npm run publish`: builds the JavaScript half and serves it in the home network until
// Ctrl+C. In the app: Settings → Live update → Check now. Nothing is compiled or installed.
//
// Updates are signed. The key stays on this computer (MONO_OTA_KEY, by default
// ~/.mono/ota-keys/private-key.pem); the app only runs what fits certs/certificate.pem.
import { execSync } from 'node:child_process';
import { createHash, createSign } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { homedir } from 'node:os';
import { fileURLToPath } from 'node:url';

const PORT = 8790;
const root = fileURLToPath(new URL('..', import.meta.url));
const key = readFileSync(process.env.MONO_OTA_KEY ?? `${homedir()}/.mono/ota-keys/private-key.pem`);
const run = (command, stdio) => execSync(command, { cwd: root, stdio, encoding: 'utf8' });

run('npx expo export --platform android --output-dir dist', 'inherit');
const config = JSON.parse(run('npx expo config --json --type public', ['ignore', 'pipe', 'ignore']));
const { android } = JSON.parse(readFileSync(`${root}dist/metadata.json`)).fileMetadata;

/** Only these files are served, by the names they were given here. */
const files = new Map();
const types = { png: 'image/png', jpg: 'image/jpeg', ttf: 'font/ttf', json: 'application/json' };
const add = (path, ext, type) => {
  const data = readFileSync(`${root}dist/${path}`);
  const sha = createHash('sha256').update(data);
  const hash = sha.copy().digest('base64url');
  files.set(`/${hash}`, { data, type });
  return { hash, key: createHash('md5').update(data).digest('hex'), contentType: type, fileExtension: ext && `.${ext}`, path: `/${hash}` };
};
const launch = add(android.bundle, undefined, 'application/javascript');
const assets = android.assets.map(({ path, ext }) => add(path, ext, types[ext] ?? 'application/octet-stream'));
const id = launch.hash && createHash('sha256').update([launch, ...assets].map(({ hash }) => hash).join()).digest('hex')
  .replace(/^(.{8})(.{4})(.{4})(.{4})(.{12}).*/, '$1-$2-$3-$4-$5');
const createdAt = new Date().toISOString();

const manifest = (host) => {
  const at = ({ path, ...asset }) => ({ ...asset, url: `http://${host}${path}` });
  return JSON.stringify({ id, createdAt, runtimeVersion: config.runtimeVersion, launchAsset: at(launch), assets: assets.map(at), metadata: {}, extra: { expoClient: config } });
};

createServer((request, response) => {
  const say = (status, headers, body) => response.writeHead(status, headers).end(body);
  const file = files.get(request.url);
  console.log(new Date().toLocaleTimeString(), request.socket.remoteAddress, file ? 'file' : request.url);
  if (file) return say(200, { 'content-type': file.type, 'cache-control': 'public, max-age=31536000, immutable' }, file.data);
  const { 'expo-platform': platform, 'expo-runtime-version': runtime, 'expo-current-update-id': now, host } = request.headers;
  if (request.url !== '/manifest' || platform !== 'android') return say(404, {});
  const common = { 'expo-protocol-version': '1', 'expo-sfv-version': '0', 'cache-control': 'private, max-age=0' };
  // An app with an older native half needs a new installation first.
  if (runtime !== config.runtimeVersion || now === id) return say(204, common);
  const body = manifest(host);
  const signature = createSign('RSA-SHA256').update(body, 'utf8').sign(key, 'base64');
  say(200, { ...common, 'content-type': 'application/expo+json', 'expo-signature': `sig="${signature}", keyid="main", alg="rsa-v1_5-sha256"` }, body);
}).listen(PORT, () => console.log(`\n${id}\n${config.updates.url.replace('/manifest', '')}  (Ctrl+C stops)`));
