// `npm start`: the live version. Every saved file shows on the phone at once.
import { spawn } from 'node:child_process';
import address from './address.js';

spawn(process.execPath, ['node_modules/expo/bin/cli', 'start', '--dev-client', ...process.argv.slice(2)], {
  stdio: 'inherit',
  // Otherwise the phone may be sent to the address of a proxy's network.
  env: { REACT_NATIVE_PACKAGER_HOSTNAME: address, ...process.env },
})
  .on('exit', (code) => process.exit(code ?? 0));
