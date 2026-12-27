import { tuning } from '../../tuning';

export const MINI = tuning.mini;
export const MINI_COVER = 43;
/** Its distance from the sides of the screen, and its corners. */
export const MINI_SIDE = 8;
export const MINI_RADIUS = 20;
/** It gets no wider than this, and stands in the middle of a larger screen. */
export const MINI_WIDE = 600;
export const HEADER = 56;
/** The cover gets no larger than this on a tablet. */
export const COVER_MOST = 600;
/** The cover above the lyrics, and its place there. */
export const SONG_COVER = 48;
export const SONG = { left: 24, top: 10 };
export const META = 84;
/** The progress bar and the buttons, without the space between them. */
export const CONTROLS = 124;
/** The stage of the crystal around the cover, times what it draws beyond that (`CRYSTAL_STAGE`, `OVERSCAN` in Kotlin). */
export const CRYSTAL_SCALE = 1.45 * 1.15;

/** The buttons of the page, and how far their row goes beyond the cover. */
export const BUTTONS = { mode: 48, step: 56, play: 70, queue: 48, beyond: 14 };
/** The progress bar and the times below it. */
export const SEEK = { track: 30, labels: 24 };
/** The two names in the mini player and on the page: size and height of a line, and the gap between them. */
export const NAMES = {
  mini: { title: 15, titleLine: 20, artist: 12.5, artistLine: 17, gap: 1 },
  page: { title: tuning.titleSize, titleLine: 30, artist: 13.5, artistLine: 22, gap: 8, top: 12 },
};
/** What the mini player holds, from the sides of a screen that it fills. */
export const MINI_AT = { names: 71, namesEnd: 125, play: { size: 41, right: 72 }, next: { size: 48, right: 12 } };

/**
 * Where something starts, seen from its place on the page. The names stand beside the cover at first and
 * below it at the end: `beside` is how far from its left edge, `under` how much they would be above its
 * lower edge at the start and below it at the end. `push` is how much wider the cover gets, which pushes them
 * aside until they are below.
 */
export type Flight = { x: number; y: number; scale: number; beside?: number; under?: [number, number]; push?: number };
export type Flights = Record<'header' | 'title' | 'artist' | 'likes' | 'seek' | 'mode' | 'previous' | 'play' | 'next' | 'queue', Flight>;

function smooth(part: number): number {
  'worklet';
  const at = Math.min(1, Math.max(0, part));
  return at * at * (3 - 2 * at);
}

/** How far from its place on the page something is. The names first make way for the growing cover, then line up with its left edge. */
export function offsetOf(at: number, { x, y, beside = 0, under, push = 0 }: Flight): { x: number; y: number } {
  'worklet';
  const below = smooth(at / 0.1);
  const lower = under ? below * Math.max(0, under[0] * (1 - at) - under[1] * at) : 0;
  return {
    x: (x - beside) * (1 - at) + beside * (1 - smooth((at - 0.08) / 0.34)) + push * at * (1 - below),
    y: y * (1 - at) + lower,
  };
}

/** How round the box is on its way from the mini player to the page. */
export function cornerOf(at: number): number {
  'worklet';
  return at < 1 ? MINI_RADIUS + (tuning.box.corner - MINI_RADIUS) * at : 0;
}

export type ViewportSize = { width: number; height: number };
export type Insets = { top: number; bottom: number };

export type PlayerLayout = {
  cover: number;
  inset: number;
  free: number;
  coverTop: number;
  metaTop: number;
  seekTop: number;
  miniTop: number;
  /** From the sides of the screen to the mini player. */
  side: number;
  /** The same on the right: beside a column it stands in the middle of what is left. */
  sideEnd: number;
  /** On a screen that lies: where the part beside the cover starts. */
  split: number | null;
  from: { x: number; y: number };
  song: { x: number; y: number };
  stage: number;
};

/**
 * Pure layout calculation for the player overlay and cover flight.
 * Clamps `cover` to at least 120dp so compact split-screen heights never yield negative sizes or NaN.
 */
export function computePlayerLayout(size: ViewportSize, insets: Insets, nav: number = tuning.nav, column = 0): PlayerLayout {
  const { height } = size;
  // With a column beside the pages, the cover has the left part of the page and what it plays the right one.
  const split = column > 0 ? Math.round(size.width * 0.48) : null;
  const width = split ?? size.width;
  const maxByHeight = height - insets.top - insets.bottom - 340;
  const cover = Math.max(120, Math.min(width * tuning.cover, COVER_MOST, maxByHeight));
  const inset = (width - cover) / 2;
  const free = Math.max(0, height - insets.top - insets.bottom - HEADER - cover - META - CONTROLS);
  const { room } = tuning;
  const coverTop = insets.top + HEADER + free * room.cover;
  const metaTop = coverTop + cover + free * room.title;
  const seekTop = metaTop + META + free * room.seek;
  const miniTop = height - insets.bottom - nav - 4 - MINI;
  const sideEnd = Math.max(MINI_SIDE, (size.width - column - MINI_WIDE) / 2);
  const side = column + sideEnd;
  const from = { x: side + 8, y: miniTop + (MINI - MINI_COVER) / 2 };
  const song = { x: SONG.left, y: insets.top + SONG.top };
  const stage = cover * CRYSTAL_SCALE;
  return { cover, inset, free, coverTop, metaTop, seekTop, miniTop, side, sideEnd, split, from, song, stage };
}

/**
 * The way of everything on the page out of the mini player. What belongs together moves together: the likes
 * with the names, the progress bar with the buttons below it, so that nothing crosses on the way.
 */
export function computeFlights({ width }: ViewportSize, { inset, cover, coverTop, metaTop, seekTop, miniTop, side: miniSide, sideEnd, free, from }: PlayerLayout): Flights {
  const middle = miniTop + MINI / 2;
  const row = seekTop + SEEK.track + SEEK.labels + free * tuning.room.buttons + BUTTONS.play / 2;
  const gap = (cover + 2 * BUTTONS.beyond - BUTTONS.mode - BUTTONS.queue - BUTTONS.play - 2 * BUTTONS.step) / 4;
  const side = BUTTONS.play / 2 + gap + BUTTONS.step / 2;
  const edge = side + BUTTONS.step / 2 + gap + BUTTONS.mode / 2;
  const beyond = miniSide - MINI_SIDE;
  const end = width - (sideEnd - MINI_SIDE);
  const center = inset + cover / 2;
  const play = end - MINI_AT.play.right - MINI_AT.play.size / 2;
  const next = end - MINI_AT.next.right - MINI_AT.next.size / 2;
  const y = middle - row;

  const { mini, page } = NAMES;
  const block = mini.titleLine + mini.gap + mini.artistLine;
  const miniTitle = middle - block / 2 + mini.titleLine / 2;
  const miniArtist = middle + block / 2 - mini.artistLine / 2;
  const title = metaTop + page.top + page.titleLine / 2;
  const artist = metaTop + page.top + page.titleLine + page.gap + page.artistLine / 2;
  const names = {
    x: beyond + MINI_AT.names - inset,
    beside: beyond + MINI_AT.names - from.x,
    push: cover - MINI_COVER,
    under: [from.y + MINI_COVER - (miniTitle - mini.titleLine / 2) + 4, metaTop + page.top - coverTop - cover] as [number, number],
  };
  const playScale = MINI_AT.play.size / BUTTONS.play;
  return {
    header: { x: 0, y: miniTop, scale: 1 },
    title: { ...names, y: miniTitle - title, scale: mini.title / page.title },
    artist: { ...names, y: miniArtist - artist, scale: mini.artist / page.artist },
    likes: { x: 0, y: miniTitle - title, scale: 1, under: names.under },
    seek: { x: 0, y, scale: 1 },
    // The buttons that the mini player lacks come out from under those it has.
    mode: { x: play - (center - edge), y, scale: playScale },
    previous: { x: play - (center - side), y, scale: playScale },
    play: { x: play - center, y, scale: playScale },
    next: { x: next - (center + side), y, scale: 20 / 26 },
    queue: { x: next - (center + edge), y, scale: 20 / 26 },
  };
}
