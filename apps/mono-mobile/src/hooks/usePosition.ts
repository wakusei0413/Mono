import { useEffect, useState } from 'react';
import type { Player } from '../types/core';
import { positionOf } from '../utils/playback';

/** The position for texts; everything that moves reads the clock itself. */
export function usePosition(player: Player, visible: boolean): number {
  const [now, setNow] = useState(() => player.at);
  const running = visible && player.state === 'PLAYING';
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(timer);
  }, [running]);
  return positionOf(player, Math.max(now, player.at));
}

