// `npm run perf [-- <seconds> [<package>]]`: how smoothly the app on the connected phone draws while
// you use it, by Android's own frame times. Scroll, swipe and open pages until it is done.
//
// Judge the release build (`com.mono.mobile`, the default): development builds are much slower.
// It sees what the UI thread draws. A busy JavaScript thread shows as late answers to a tap or as
// blank rows instead, which this doesn't count.
import { execFileSync } from 'node:child_process';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const MS = 1e6;
/** Nothing has moved for so long: a pause and no dropped frames. */
const PAUSE = 250 * MS;

/** The frames in the output of `dumpsys gfxinfo <package> framestats`, times in nanoseconds. */
export function framesOf(dump) {
  const frames = [];
  for (const [, table] of dump.matchAll(/---PROFILEDATA---\s*([\s\S]*?)---PROFILEDATA---/g)) {
    const [head, ...rows] = table.trim().split(/\r?\n/);
    const names = head.split(',');
    for (const row of rows) {
      const cells = row.split(',');
      const read = (name) => (names.includes(name) ? Number(cells[names.indexOf(name)]) : 0);
      // Android marks the frames that say nothing, like the first of a window.
      if (read('Flags') !== 0) continue;
      const start = read('IntendedVsync');
      const end = read('FrameCompleted');
      if (start > 0 && end > start) frames.push({ start, end, deadline: read('FrameDeadline') });
    }
  }
  return frames;
}

/** What they add up to, only counting the time in which something moved. */
export function summary(all) {
  const frames = [...new Map(all.map((frame) => [`${frame.start}:${frame.end}`, frame])).values()].sort((a, b) => a.start - b.start);
  let moving = 0;
  let steps = 0;
  for (let at = 1; at < frames.length; at++) {
    const last = frames[at - 1];
    const gap = frames[at].start - last.start;
    // After a frame that took long the next one is late as well, which is no pause.
    if (gap <= Math.max(PAUSE, last.end - last.start + 50 * MS)) {
      moving += gap;
      steps++;
    }
  }
  const times = frames.map(({ start, end }) => (end - start) / MS).sort((a, b) => a - b);
  const part = (test) => (frames.length ? (100 * frames.filter(test).length) / frames.length : 0);
  return {
    frames: frames.length,
    fps: moving ? (steps * 1e9) / moving : 0,
    late: part(({ start, end, deadline }) => (deadline > start && deadline - start < 1e9 ? end > deadline : end - start > 16.7 * MS)),
    severe: part(({ start, end }) => end - start > 100 * MS),
    median: times[Math.floor(times.length / 2)] ?? 0,
    p99: times[Math.min(times.length - 1, Math.floor(times.length * 0.99))] ?? 0,
  };
}

async function main() {
  const seconds = Number(process.argv[2]) || 20;
  const app = process.argv[3] || 'com.mono.mobile';
  const dump = (...args) => execFileSync('adb', ['shell', 'dumpsys', 'gfxinfo', app, ...args], { encoding: 'utf8', maxBuffer: 1 << 26 });
  dump('reset');
  console.log(`Use ${app} for ${seconds} seconds…`);
  const frames = [];
  // Android only keeps the last 120 frames, which is a second.
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(400)) frames.push(...framesOf(dump('framestats')));

  const found = summary(frames);
  if (found.frames < 100) throw new Error(`Only ${found.frames} frames were drawn: is ${app} open, and did anything move?`);
  const line = (name, value, unit, good, goal) => console.log(`${good ? '✓' : '✗'} ${name.padEnd(22)}${value.toFixed(1)} ${unit}  (${goal})`);
  line('Frame rate', found.fps, 'fps', found.fps >= 55, '≥ 55');
  line('Late frames', found.late, '%', found.late < 5, '< 5');
  line('Frames over 100 ms', found.severe, '%', found.severe < 1, '< 1');
  console.log(`  ${found.frames} frames, median ${found.median.toFixed(1)} ms, 99% within ${found.p99.toFixed(1)} ms`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await main();
