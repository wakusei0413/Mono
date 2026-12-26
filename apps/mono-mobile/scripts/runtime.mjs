// Names the native half of the app: the interface of a release only runs on the same one.
// It is a hash of everything that is compiled into the app besides the interface, as git sees
// it (so line endings don't matter), changes that aren't committed included.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const NATIVE = [
  'Cargo.toml',
  'Cargo.lock',
  'rust-toolchain.toml',
  'crates',
  'design',
  'apps/mono-mobile/app.json',
  'apps/mono-mobile/package-lock.json',
  'apps/mono-mobile/assets',
  'apps/mono-mobile/modules',
  'apps/mono-mobile/plugins',
  // Not compiled into the app.
  ':(exclude,glob)crates/*/examples/**',
  ':(exclude,glob)crates/*/tests/**',
  ':(exclude,glob)**/*.md',
];

const root = fileURLToPath(new URL('../../..', import.meta.url));

export function runtime() {
  const folder = mkdtempSync(join(tmpdir(), 'mono-runtime-'));
  try {
    const index = join(folder, 'index');
    const git = (...args) =>
      execFileSync('git', args, {
        cwd: root,
        encoding: 'utf8',
        maxBuffer: 1 << 28,
        stdio: ['ignore', 'pipe', 'ignore'],
        env: { ...process.env, GIT_INDEX_FILE: index },
      });
    copyFileSync(resolve(root, execFileSync('git', ['rev-parse', '--git-path', 'index'], { cwd: root, encoding: 'utf8' }).trim()), index);
    git('add', '--all', '--', ...NATIVE);
    // The letter keeps Android from reading it as a number.
    return `r${createHash('sha256').update(git('ls-files', '--stage', '--', ...NATIVE)).digest('hex').slice(0, 16)}`;
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) process.stdout.write(runtime());
