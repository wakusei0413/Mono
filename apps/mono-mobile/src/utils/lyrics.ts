import type { LyricLine } from '../types/core';

type Timed = Pick<LyricLine, 'startMs'>;

/** The line being sung, or -1 before the first one and for lyrics without times. */
export function lineAt(lines: Timed[], positionMs: number): number {
  if (!lines.some(({ startMs }) => startMs > 0)) return -1;
  let at = -1;
  while (at + 1 < lines.length && lines[at + 1].startMs <= positionMs) at += 1;
  return at;
}

/** How long until the next line, or null when there is none. */
export function untilNextLine(lines: Timed[], positionMs: number): number | null {
  const next = lines.find(({ startMs }) => startMs > positionMs);
  return next ? next.startMs - positionMs : null;
}
