import type { Player } from '../types/core';

export const isActive = (player?: Player | null): boolean =>
  player?.state === 'PLAYING' || player?.state === 'LOADING';

export function positionOf(player: Player, now: number): number {
  'worklet';
  if (player.state !== 'PLAYING') return player.positionMs;
  const at = player.positionMs + Math.max(0, now - player.at - player.startsInMs) * player.speed;
  return player.durationMs > 0 ? Math.min(at, player.durationMs) : at;
}
