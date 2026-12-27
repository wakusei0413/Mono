import { createContext, useContext } from 'react';
import { useWindowDimensions } from 'react-native';

/** From here on a page has room for things beside each other: on a tablet, or a phone unfolded. */
export const WIDE = 700;
/** Settings and the like get no wider than this: their two ends would lie too far apart. */
const READABLE = 720;
/** Roughly the width of a cover in a wall. */
const COVER = 190;

/** The room of a page: how wide it is, and whether the tabs stand in the middle of its bar or beside it. */
export type Room = { width: number; tabs: boolean; beside: boolean };
export const PageRoom = createContext<Room | null>(null);

/** A page beside a column is narrower than the screen. */
export function usePageRoom(): Room {
  const screen = useWindowDimensions().width;
  return useContext(PageRoom) ?? { width: screen, tabs: false, beside: false };
}

export const useWide = (): boolean => usePageRoom().width >= WIDE;

/** What stays free on both sides of a page of settings. */
export const useMargin = (): number => Math.max(0, (usePageRoom().width - READABLE) / 2);

/** How many covers stand beside each other. */
export function useAbreast(): number {
  const { width } = usePageRoom();
  return width >= WIDE ? Math.floor(width / COVER) : 2;
}
