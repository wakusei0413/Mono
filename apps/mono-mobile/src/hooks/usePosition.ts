import { useEffect, useState } from 'react';
import type { Player } from '../types/core';
import { positionOf, untilNextSecond } from '../utils/playback';

/** The position for texts, which is told once per second; everything that moves reads the clock itself. */
export function usePosition(player: Player, visible: boolean): number {
  const [now, setNow] = useState(() => player.at);
  const running = visible && player.state === 'PLAYING';
  useEffect(() => {
    if (!running) return;
    let timer: ReturnType<typeof setTimeout>;
    const tick = () => {
      const at = Date.now();
      setNow(at);
      timer = setTimeout(tick, untilNextSecond(positionOf(player, at), player.speed));
    };
    // At once: it may have been out of sight for a while.
    timer = setTimeout(tick, 0);
    return () => clearTimeout(timer);
  }, [running, player]);
  return positionOf(player, Math.max(now, player.at));
}
