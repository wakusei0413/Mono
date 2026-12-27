import { useWindowDimensions } from 'react-native';

/** From here on a screen has room for things beside each other: a tablet, or a phone unfolded. */
export const WIDE = 700;
/** Settings and the like get no wider than this: their two ends would lie too far apart. */
const READABLE = 720;
/** Roughly the width of a cover in a wall. */
const COVER = 190;

export const useWide = (): boolean => useWindowDimensions().width >= WIDE;

/** What stays free on both sides of a page of settings. */
export const useMargin = (): number => Math.max(0, (useWindowDimensions().width - READABLE) / 2);

/** How many covers stand beside each other. */
export function useAbreast(): number {
  const { width } = useWindowDimensions();
  return width >= WIDE ? Math.floor(width / COVER) : 2;
}
