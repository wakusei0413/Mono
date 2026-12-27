import { createContext, useContext } from 'react';
import { Platform, useWindowDimensions } from 'react-native';

/** From here on a page has room for things beside each other: on a tablet, or a phone unfolded. */
export const WIDE = 700;
/** Settings and the like get no wider than this: their two ends would lie too far apart. */
const READABLE = 720;
/** Roughly the width of a cover in a wall. */
const COVER = 190;

/** The room of a page: how wide it is, whether a sidebar stands beside it, and what bars cover of its lower end. */
export type Room = { width: number; beside: boolean; bottom: number };
export const PageRoom = createContext<Room | null>(null);

/** A page beside a sidebar is narrower than the screen. */
export function usePageRoom(): Room {
  const screen = useWindowDimensions().width;
  return useContext(PageRoom) ?? { width: screen, beside: false, bottom: 0 };
}

export const useWide = (): boolean => usePageRoom().width >= WIDE;

/** What stays free on both sides of a page of settings. On iOS nothing: the system's title stands at the side, and its own settings line up with it. */
export function useMargin(): number {
  const { width } = usePageRoom();
  return Platform.OS === 'ios' ? 0 : Math.max(0, (width - READABLE) / 2);
}

/** How many covers stand beside each other. */
export function useAbreast(): number {
  const { width } = usePageRoom();
  return width >= WIDE ? Math.floor(width / COVER) : 2;
}
