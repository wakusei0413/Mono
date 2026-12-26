/**
 * The tab whose first screen is to be made next, or `null` when all are there: the neighbours, which a
 * swipe can reach, then the current one, which the swipe back needs as well, then the others.
 */
export function nextToMake(current: number, count: number, made: number[]): number | null {
  const distance = (tab: number) => (tab === current ? 1.5 : Math.abs(tab - current));
  let next: number | null = null;
  for (let tab = 0; tab < count; tab++) {
    if (!made.includes(tab) && (next === null || distance(tab) < distance(next))) next = tab;
  }
  return next;
}

/**
 * The tab a finger that lets go sends the view to. `goal` is the one it was on its way to when the finger took
 * it, so that quick swipes add up; `moved` and `flick` are directions, 1 towards the later tabs. A flick back
 * to where the finger came from is no change; without a flick a third of the way decides.
 */
export function landing(pos: number, goal: number, moved: number, flick: number, count: number): number {
  'worklet';
  const off = pos - goal;
  const by = flick ? (flick === moved ? flick : 0) : Math.trunc(off + (Math.sign(off) * 2) / 3);
  return Math.max(0, Math.min(count - 1, goal + by));
}
