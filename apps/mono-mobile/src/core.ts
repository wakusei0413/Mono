import { NativeModule, requireNativeModule } from 'expo';
import { useSyncExternalStore } from 'react';

/** The records of `crates/mono-ffi`; enums arrive as their names. */
export type Track = {
  provider: string; id: string; name: string; alias: string | null; artists: string;
  artistList: { id: string; name: string }[];
  album: string; albumId: string; coverUrl: string | null; durationMs: number; vip: boolean; likeKey: string;
};
export type Route =
  | { type: 'Home' | 'Recent' | 'Charts' | 'Library' }
  | { type: 'Daily' | 'Radio' | 'Liked'; provider: string }
  | { type: 'Playlist' | 'Album' | 'Artist' | 'Chart'; provider: string; id: string }
  /** A playlist of Mono itself, with songs of any platform. */
  | { type: 'Hybrid'; id: string }
  | { type: 'Search'; keyword: string };
export type Status = { type: 'Loading' } | { type: 'Ready' } | { type: 'Failed'; error: string; verifyUrl: string | null };
export type Card = {
  route: Route; id: string; title: string; subtitle: string; coverUrl: string | null; trackCount: number; playCount: string | null;
};
export type Quality = 'STANDARD' | 'HIGHER' | 'LOSSLESS' | 'HI_RES';
export type Player = {
  track: Track | null;
  state: 'IDLE' | 'LOADING' | 'PLAYING' | 'PAUSED' | 'ENDED' | 'FAILED';
  positionMs: number; startsInMs: number; durationMs: number; speed: number;
  /** When `positionMs` was true, on the clock of `Date.now()`. */
  at: number;
  repeatMode: 'ALL' | 'ONE' | 'SHUFFLE';
  quality: Quality | null; substitute: string | null; likeCount: string | null;
};
export type Trend = { type: 'Up' | 'Down'; by: number } | { type: 'Same' | 'New' } | { type: 'Surge'; percent: number };
/** What a page knows about the song at `index`. */
export type Note = { index: number; /** Percent heard. */ progress: number | null; trend: Trend | null };
export type Page = {
  route: Route; status: Status; title: string; subtitle: string; coverUrl: string | null; tracks: Track[];
  collected: boolean | null; owned: boolean; /** Can be renamed and deleted. */ editable: boolean; notes: Note[]; albums: Card[]; loadingMore: boolean; canLoadMore: boolean;
};
export type Library = { provider: string; liked: Card | null; created: Card[]; collected: Card[]; albums: Card[]; artists: Card[] };
export type SearchTab = 'TRACKS' | 'PLAYLISTS' | 'ALBUMS' | 'ARTISTS';
export type SearchSection = {
  provider: string; name: string; status: Status; tracks: Track[]; cards: Card[]; loadingMore: boolean; canLoadMore: boolean;
};
export type Comment = {
  id: string; nickname: string; avatarUrl: string | null; content: string; timeMs: number;
  likedCount: number; liked: boolean; location: string | null; replyTo: string | null;
};
export type Account = {
  provider: string; name: string; user: { nickname: string; avatarUrl: string | null } | null;
  profiles: { id: string; nickname: string; avatarUrl: string | null; active: boolean }[];
  expired: boolean; hasDaily: boolean; hasRadio: boolean; hasSavedAlbums: boolean;
  /** The logo as SVG text. */ icon: string; /** A song's web page, with `{id}` and `{key}` (the like key) to fill in. */ trackUrl: string | null;
};
export type Loudness = 'OFF' | 'TRACK' | 'ALBUM';
export type Exclusive =
  | { type: 'Off' | 'Opening' | 'NoDac' | 'OldSystem' | 'Unsupported' }
  | { type: 'Active'; sampleRate: number; bits: number; bitPerfect: boolean };
/** The way of the current song from its file to the output. */
export type Signal = {
  format: string | null; sampleRate: number | null; bits: number | null; bitrateKbps: number | null; channels: number | null;
  outputRate: number | null; outputFormat: string | null; resampled: boolean; bitPerfect: boolean; gainDb: number | null;
  /** The file that plays instead of the online song. */ takeover: string | null;
};
export type FileDetails = {
  path: string; format: string; sampleRate: number | null; bits: number | null; channels: number | null; bitrateKbps: number | null;
  size: number; trackGainDb: number | null; albumGainDb: number | null;
};
export type LanguageKey = 'auto' | 'zh-CN' | 'en';
export type Sound = {
  speed: number; crossfadeMs: number; loudness: Loudness; eqOn: boolean; eqPreset: string | null; eqPreampDb: number;
  eqBands: { freqHz: number; gainDb: number }[]; exclusive: Exclusive;
  eqPerDevice: boolean; /** What plays the music now. */ device: string | null; signal: Signal;
};
export type Settings = {
  quality: Quality; trackQualities: Quality[]; autoplay: boolean; /** Not told by an app older than these. */ motion?: boolean; visualEffects?: boolean; showTranslation: boolean; showRomaji: boolean;
  sleepMinutes: number | null; sleepAfterTrack: boolean; cacheLimitMb: number; preferLocal: boolean; sound: Sound;
};
export type Palette = {
  dark: boolean;
  heart: string; accent: string; onAccent: string; chosen: string; onChosen: string; indicator: string; onIndicator: string;
  canvas: string; elevated: string; surface: string; border: string; foreground: string; muted: string;
  controlRadius: number; coverRadius: number;
};
export type Appearance = 'System' | 'Light' | 'Dark';
export type Look = { appearance: Appearance; wallpaper: boolean; wallpaperSupported: boolean; light: Palette; dark: Palette };
export type States = {
  player: Player;
  queue: { tracks: Track[]; index: number };
  /** The `likeKey` of every liked song. */
  liked: Set<string>;
  /** An endless feed mixing every platform's recommendations. */
  home: {
    platforms: string[]; loading: boolean; daily: { provider: string; tracks: Track[] }[];
    items: { provider: string; card: Card | null; track: Track | null }[]; loadingMore: boolean; canLoadMore: boolean;
    failed: { provider: string; status: Status }[];
  };
  libraries: Record<string, Library>;
  /** By `routeKey`. */
  pages: Map<string, Page>;
  charts: { provider: string; platforms: string[]; status: Status; charts: Card[] };
  /** Titled parts of the current song. */
  chapters: { startMs: number; title: string }[];
  search: { source: string | null; keyword: string; tab: SearchTab; sections: SearchSection[] } | null;
  suggestions: { keyword: string; items: string[] };
  comments: { status: Status; total: number; hot: Comment[]; latest: Comment[]; hasMore: boolean; loadingMore: boolean };
  accounts: Account[];
  /** The platform that goes first where one has to. */
  source: string | null;
  local: { all: Route; folders: string[]; trackCount: number; scanning: boolean } | null;
  settings: Settings | null;
  lyricOffset: number;
  /** Null while they load. */
  hasLyrics: boolean | null;
  look: Look;
};

declare class MonoNative extends NativeModule<{
  state(event: { name: string; value: unknown }): void;
  message(event: { text: string; isError: boolean }): void;
}> {
  start(): Promise<void>;
  /** `args` is a JSON array. */
  call(name: string, args: string): void;
  coverUrl(url: string, px: number): string;
  look(): Look;
  /** Draws the head of a page that is about to open; not in older apps. */
  prepare?(url: string, round: boolean, crystalDp: number | null): void;
  setAppearance(name: Appearance): void;
  setWallpaperColors(on: boolean): void;
  eqPresets(): { id: string; name: string }[];
  relativeTime(ms: number): string;
  fileSize(bytes: number): string;
  language(): { chosen: LanguageKey; chinese: boolean };
  setLanguage(key: LanguageKey): void;
  /** Each text in full pinyin, a line break, and its initials. */
  pinyin(texts: string[]): string[];
  fileDetails(id: string): Promise<FileDetails | null>;
  today(): string;
  version(): string;
  cacheSize(): Promise<number>;
  musicFolders(): Promise<{ path: string; songs: number }[]>;
  signIn(provider: string): void;
  /** Whether the platform's verification page was completed. */
  verify(url: string): Promise<boolean>;
}

export const native = requireNativeModule<MonoNative>('Mono');

export const routeKey = (route: Route) => Object.values(route).sort().join('\n');

const KEPT_PAGES = 30;
const states: Partial<States> = { look: native.look(), pages: new Map(), liked: new Set() };
const listeners = new Map<string, Set<() => void>>();

/** What arrives in another form than the app reads it. */
const receive: Record<string, (value: unknown) => unknown> = {
  liked: (keys) => new Set(keys as string[]),
  // Only the pages that changed; the others keep their identity.
  pages: (changed) => {
    const pages = new Map(states.pages);
    for (const page of changed as Page[]) {
      const key = routeKey(page.route);
      pages.delete(key);
      pages.set(key, page);
    }
    return new Map([...pages].slice(-KEPT_PAGES));
  },
};

native.addListener('state', ({ name, value }) => {
  (states as Record<string, unknown>)[name] = receive[name]?.(value) ?? value;
  listeners.get(name)?.forEach((notify) => notify());
});

/** Commands from before the core runs wait for it. */
let waiting: (() => void)[] | null = [];
native.start().then(() => {
  const commands = waiting ?? [];
  waiting = null;
  commands.forEach((command) => command());
});

/** The latest value of a state of the core, or a part of it: then only changes of that part render again. */
export function useCore<K extends keyof States>(name: K): States[K] | undefined;
export function useCore<K extends keyof States, T>(name: K, part: (state: States[K] | undefined) => T): T;
export function useCore<K extends keyof States, T>(name: K, part?: (state: States[K] | undefined) => T) {
  return useSyncExternalStore(
    (notify) => {
      const all = listeners.get(name) ?? new Set();
      listeners.set(name, all.add(notify));
      return () => all.delete(notify);
    },
    () => (part ? part(states[name]) : states[name]),
  );
}

/** Whether things move, and whether covers are crystals. */
export const useMotion = () => useCore('settings', (settings) => settings?.motion !== false);
export const useVisualEffects = () => useCore('settings', (settings) => settings?.visualEffects !== false);

export const current = <K extends keyof States>(name: K) => states[name];

/** Commands of the core, see `MonoModule.call`. */
export const call = (name: string, ...args: unknown[]) => {
  const run = () => native.call(name, JSON.stringify(args));
  if (waiting) waiting.push(run);
  else run();
};

export const isActive = (player?: Player) => player?.state === 'PLAYING' || player?.state === 'LOADING';

export function positionOf(player: Player, now: number): number {
  'worklet';
  if (player.state !== 'PLAYING') return player.positionMs;
  const at = player.positionMs + Math.max(0, now - player.at - player.startsInMs) * player.speed;
  return player.durationMs > 0 ? Math.min(at, player.durationMs) : at;
}

/** Platform keys of the core. */
export const LOCAL = 'local';
/** Stands for the playlists of Mono itself. */
export const HYBRID = 'mono';
const known = (id: string) => id !== '' && id !== '0';
export const artistsOf = (track: Track) => track.artistList.filter(({ id }) => known(id));
export const albumOf = (track: Track): Route | null => (known(track.albumId) ? { type: 'Album', provider: track.provider, id: track.albumId } : null);
export const providerOf = (route: Route) => ('provider' in route ? route.provider : null);
