import { readdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const root = join(__dirname, '../..');
const expo = createRequire(createRequire(join(root, 'package.json')).resolve('expo/package.json'));
const preset = expo.resolve('babel-preset-expo');
const babel = createRequire(preset)('@babel/core');

/** The worklets of a file, as they are handed to the UI thread in the released app. */
function worklets(filename: string, source: string): string[] {
  const { code } = babel.transformSync(source, {
    filename,
    babelrc: false,
    configFile: false,
    presets: [preset],
    envName: 'production',
    caller: { name: 'metro', bundler: 'metro', platform: 'android', isDev: false, engine: 'hermes', projectRoot: root, supportsReactCompiler: true, supportsStaticESM: true },
  });
  return [...code.matchAll(/code:\s*"((?:[^"\\]|\\.)*)"/g)].map(([, worklet]) => worklet);
}

/** React Compiler moves callbacks that use nothing of their component out of it, as `_temp`. */
const outlined = (worklet: string) => /\b_temp\d*\b/.test(worklet);

// Such a callback in a worklet is left behind on the JavaScript thread, and calling it ends the app.
test('no worklet uses a callback that React Compiler moves out of it', () => {
  const src = join(root, 'src');
  const found = readdirSync(src, { recursive: true, encoding: 'utf8' })
    .filter((file) => /\.tsx?$/.test(file) && !file.startsWith('__tests__'))
    .filter((file) => worklets(join(src, file), readFileSync(join(src, file), 'utf8')).some(outlined));
  expect(found).toEqual([]);
}, 60_000);

test('it would be noticed', () => {
  const hook = (body: string) => `
    import { useAnimatedStyle } from 'react-native-reanimated';
    export function useIt(list) {
      return useAnimatedStyle(() => { 'worklet'; ${body} return {}; });
    }`;
  const file = join(root, 'src/hooks/useIt.ts');
  expect(worklets(file, hook('list.forEach((it) => console.log(it));')).some(outlined)).toBe(true);
  const loop = worklets(file, hook('for (const it of list) console.log(it);'));
  expect(loop).toHaveLength(1);
  expect(loop.some(outlined)).toBe(false);
});
