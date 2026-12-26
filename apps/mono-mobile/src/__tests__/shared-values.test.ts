import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

// React Compiler takes `x.value` in a callback for something the rendering depends on: every render then
// waits for the UI thread to read it, and callbacks and effects are made anew whenever it has changed.
test('shared values are read with get(), not .value', () => {
  const src = join(__dirname, '..');
  const found = readdirSync(src, { recursive: true, encoding: 'utf8' })
    .filter((file) => /\.tsx?$/.test(file) && !file.startsWith('__tests__'))
    .filter((file) => /(?<!next\(\))\.value\b/.test(readFileSync(join(src, file), 'utf8')));
  expect(found).toEqual([]);
});
