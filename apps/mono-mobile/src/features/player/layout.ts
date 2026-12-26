import { tuning } from '../../tuning';

export const MINI = tuning.mini;
export const MINI_COVER = 43;
export const HEADER = 56;
/** The cover above the lyrics, and its place there. */
export const SONG_COVER = 48;
export const SONG = { left: 24, top: 10 };
export const META = 84;
/** The progress bar and the buttons, without the space between them. */
export const CONTROLS = 124;
/** The stage of the crystal around the cover, times what it draws beyond that (`CRYSTAL_STAGE`, `OVERSCAN` in Kotlin). */
export const CRYSTAL_SCALE = 1.45 * 1.15;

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
  from: { x: number; y: number };
  song: { x: number; y: number };
  stage: number;
};

/**
 * Pure layout calculation for the player overlay and cover flight.
 * Clamps `cover` to at least 120dp so compact split-screen heights never yield negative sizes or NaN.
 */
export function computePlayerLayout(size: ViewportSize, insets: Insets): PlayerLayout {
  const { width, height } = size;
  const maxByHeight = height - insets.top - insets.bottom - 340;
  const cover = Math.max(120, Math.min(width * tuning.cover, maxByHeight));
  const inset = (width - cover) / 2;
  const free = Math.max(0, height - insets.top - insets.bottom - HEADER - cover - META - CONTROLS);
  const { room } = tuning;
  const coverTop = insets.top + HEADER + free * room.cover;
  const metaTop = coverTop + cover + free * room.title;
  const seekTop = metaTop + META + free * room.seek;
  const miniTop = height - insets.bottom - tuning.nav - 4 - MINI;
  const from = { x: 16, y: miniTop + (MINI - MINI_COVER) / 2 };
  const song = { x: SONG.left, y: insets.top + SONG.top };
  const stage = cover * CRYSTAL_SCALE;
  return { cover, inset, free, coverTop, metaTop, seekTop, miniTop, from, song, stage };
}
