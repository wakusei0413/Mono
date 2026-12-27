/**
 * How things that a finger moves behave, after Apple's "Designing Fluid Interfaces": they go where the
 * finger was throwing them, and give way less and less past their end. All in the unit of the caller.
 */

/** How far something thrown at `velocity` (per second) still glides, as a scroll view would. */
export function project(velocity: number, rate = 0.998): number {
  'worklet';
  return ((velocity / 1000) * rate) / (1 - rate);
}

/** What is left of the way `over` an edge; it never gets further than `size`. */
export function rubber(over: number, size: number): number {
  'worklet';
  return (over * size * 0.55) / (size + 0.55 * Math.abs(over));
}

/** `value` with soft ends: 1:1 between `min` and `max`, and `size` at the most beyond them. */
export function soft(value: number, min: number, max: number, size: number): number {
  'worklet';
  if (value < min) return min + rubber(value - min, size);
  if (value > max) return max + rubber(value - max, size);
  return value;
}

/**
 * The end, 0 or 1, that something let go at `value` belongs to. Faster than `flick` the direction alone
 * decides; slower, the end nearest to where it would have come to rest.
 */
export function endOf(value: number, velocity: number, flick: number): 0 | 1 {
  'worklet';
  if (Math.abs(velocity) > flick) return velocity > 0 ? 1 : 0;
  return value + project(velocity) > 0.5 ? 1 : 0;
}

/** On its way between 0 and 1, so that a finger can catch it. Its last bit already counts as arrived. */
export function under(value: number): boolean {
  'worklet';
  return value > 0.03 && value < 0.97;
}
