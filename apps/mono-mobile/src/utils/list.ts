import type { Card, Track } from '../types/core';

/** Covers side by side, two or on a tablet more: one row of a wall of them, so that a list can change between rows and covers. */
export type Pair = { pair: Card[] };

export const paired = (cards: Card[], abreast = 2): Pair[] => {
  const out: Pair[] = [];
  for (let at = 0; at < cards.length; at += abreast) {
    out.push({ pair: cards.slice(at, at + abreast) });
  }
  return out;
};

export const SORTS = ['default', 'title', 'album', 'duration'] as const;
export type SortKey = (typeof SORTS)[number];
export type Sort = { by: SortKey; down: boolean };
export const UNSORTED: Sort = { by: 'default', down: false };

/** Returns track indices ordered by `sort`. */
export function sortTracks(tracks: Track[], { by, down }: Sort): number[] {
  const places = tracks.map((_, at) => at);
  if (by === 'default') return places;
  const key = tracks.map(({ name, album, durationMs }) =>
    by === 'title' ? name.toLowerCase() : by === 'album' ? album.toLowerCase() : durationMs,
  );
  const compare = (a: number, b: number) => (key[a] < key[b] ? -1 : key[a] > key[b] ? 1 : 0);
  return places.sort((a, b) => (down ? compare(b, a) : compare(a, b)));
}

/** Filters pre-ordered track indices against whitespace-split search terms. */
export function filterTrackIndices(order: number[], rawWord: string, texts: string[]): number[] {
  const word = rawWord.trim().toLowerCase();
  if (!word) return order;
  const words = word.split(/\s+/);
  return order.filter((at) => {
    const haystack = texts[at];
    return haystack !== undefined && words.every((part) => haystack.includes(part));
  });
}
