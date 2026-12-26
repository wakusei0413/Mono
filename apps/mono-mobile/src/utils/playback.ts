import type { Player } from '../types/core';

export const isActive = (player?: Player | null): boolean =>
  player?.state === 'PLAYING' || player?.state === 'LOADING';

/** Milliseconds in which a line of `pixels` for `duration` ms grows by one, within reason. */
export const progressStep = (duration: number, pixels: number): number =>
  duration > 0 && pixels > 0 ? Math.min(1000, Math.max(100, duration / pixels)) : 1000;

/** Milliseconds until the texts show another second. */
export const untilNextSecond = (positionMs: number, speed: number): number =>
  Math.max(50, Math.ceil((1000 - (positionMs % 1000)) / (speed > 0 ? speed : 1)));

export function positionOf(player: Player, now: number): number {
  'worklet';
  if (player.state !== 'PLAYING') return player.positionMs;
  const at = player.positionMs + Math.max(0, now - player.at - player.startsInMs) * player.speed;
  return player.durationMs > 0 ? Math.min(at, player.durationMs) : at;
}
