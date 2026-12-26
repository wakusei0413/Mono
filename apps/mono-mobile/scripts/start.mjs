// `npm start`: the live version. Every saved file shows on the phone at once.
import { spawn } from 'node:child_process';
import { homedir } from 'node:os';
import address from './address.js';

const key = process.env.MONO_OTA_KEY ?? `${homedir()}/.mono/ota-keys/private-key.pem`;
spawn(process.execPath, ['node_modules/expo/bin/cli', 'start', '--dev-client', '--private-key-path', key, ...process.argv.slice(2)], {
  stdio: 'inherit',
  // Otherwise the phone may be sent to the address of a proxy's network.
  env: { REACT_NATIVE_PACKAGER_HOSTNAME: address, ...process.env },
})
  .on('exit', (code) => process.exit(code ?? 0));
