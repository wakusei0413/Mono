import { native } from './module';

/**
 * What the hand feels, at the moment the eye sees it. Only where something snaps, is picked up or is
 * decided: felt everywhere it would mean nothing.
 * - `tick`: past a step, like a row that makes way;
 * - `snap`: far enough that letting go now does something;
 * - `lift` and `drop`: picked up, and put down;
 * - `confirm`: done.
 */
export type Feel = 'tick' | 'snap' | 'lift' | 'drop' | 'confirm';

/** The system leaves it out if the user has switched touch feedback off. Not in older apps. */
export const feel = (kind: Feel) => native.haptic?.(kind);
