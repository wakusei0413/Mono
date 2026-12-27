import { NativeModule, requireNativeModule } from 'expo';
import { PixelRatio } from 'react-native';
import type {
  Appearance,
  FileDetails,
  LanguageKey,
  Look,
  Loudness,
  Quality,
  Route,
  SearchTab,
  Track,
} from '../types/core';
import { resolveCachedCoverUrl } from '../utils/imageCache';

/** Complete typed contract for `MonoModule.call(name, JSON.stringify(args))`. */
export type CoreCommandMap = {
  togglePlay: [];
  play: [];
  pause: [];
  next: [];
  previous: [];
  seek: [positionMs: number];
  cycleRepeatMode: [];
  open: [route: Route];
  refresh: [];
  loadMoreHome: [];
  loadMorePage: [route: Route];
  setSearchTab: [tab: SearchTab];
  setSearchSource: [provider: string | null];
  loadMoreSearch: [];
  playPage: [route: Route, trackId: string | null];
  playPageInOrder: [route: Route, order: number[], start: number];
  setChartSource: [provider: string];
  shufflePage: [route: Route];
  playSearchResult: [keyword: string, track: Track];
  playTracks: [tracks: Track[], start: number];
  playNext: [track: Track];
  playSimilar: [track: Track];
  playQueueIndex: [index: number];
  removeFromQueue: [index: number];
  moveInQueue: [from: number, to: number];
  clearQueue: [];
  undoClearQueue: [];
  toggleLike: [track: Track];
  toggleCollect: [route: Route];
  loadMoreComments: [];
  toggleCommentLike: [commentId: string];
  toggleTranslation: [];
  toggleRomaji: [];
  adjustLyricOffset: [deltaMs: number];
  setQuality: [quality: Quality];
  setSpeed: [speed: number];
  setSleepMinutes: [minutes: number];
  sleepAfterTrack: [];
  suggest: [keyword: string];
  playWhenReady: [route: Route];
  postComment: [content: string];
  addToPlaylist: [playlistId: string, track: Track];
  removeFromPlaylist: [provider: string, playlistId: string, trackId: string];
  createPlaylist: [provider: string, name: string, track: Track | null];
  createHybrid: [name: string, track: Track | null];
  addToHybrid: [id: string, track: Track];
  removeFromHybrid: [id: string, track: Track];
  renamePlaylist: [route: Route, name: string];
  deletePlaylist: [route: Route];
  importEq: [text: string];
  setEqPerDevice: [on: boolean];
  setPreferLocal: [on: boolean];
  playOnline: [];
  scanLoudness: [];
  clearRecent: [];
  setMotion: [on: boolean];
  setVisualEffects: [on: boolean];
  setAutoplay: [on: boolean];
  setCrossfadeMs: [ms: number];
  setLoudness: [loudness: Loudness];
  setEqEnabled: [on: boolean];
  setEqPreamp: [db: number];
  setEqBand: [index: number, db: number];
  applyEqPreset: [id: string];
  setExclusive: [on: boolean];
  switchProfile: [provider: string, id: string];
  removeProfile: [provider: string, id: string];
  setLocalFolders: [folders: string[]];
  rescanLocal: [];
  setCacheLimitMb: [mb: number];
  clearCache: [];
  checkUpdate: [];
  downloadUpdate: [];
  setNightlyUpdates: [on: boolean];
  setAutoCheckUpdates: [on: boolean];
  setAutoDownloadUpdates: [on: boolean];
  setPluginEnabled: [id: string, on: boolean];
  removePlugin: [id: string, withData: boolean];
  restorePlugin: [id: string];
  findPlugin: [from: string, updateOf: string | null];
  pluginSearchSeen: [];
  installPlugin: [];
};

export type CoreCommandName = keyof CoreCommandMap;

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
  /** A short vibration, see `haptics.ts`; not in older apps. */
  haptic?(kind: string): void;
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
  /** The interface shows and runs; otherwise the one before it returns. Not in older apps. */
  interfaceWorks?(): void;
  /** Whether the installer opened; else Android asks first whether Mono may install apps. */
  installUpdate(path: string): boolean;
  cacheSize(): Promise<number>;
  musicFolders(): Promise<{ path: string; songs: number }[]>;
  signIn(provider: string): void;
  /** A copy of the file the user picks, or null. */
  pickPlugin(): Promise<string | null>;
  /** Whether the platform's verification page was completed. */
  verify(url: string): Promise<boolean>;
}

export const native = requireNativeModule<MonoNative>('Mono');

const nativeCoverUrl = (url: string, px: number) => native.coverUrl(url, px);

/** Bound wrappers so callers can pass callbacks safely without losing `this` on the JSI object. */
export const coverAt = (url: string | null | undefined, size: number): string | null =>
  url ? resolveCachedCoverUrl(url, PixelRatio.getPixelSizeForLayoutSize(size), nativeCoverUrl) : null;

export const prepareCover = (url: string, round: boolean, crystalDp: number | null) => {
  native.prepare?.(url, round, crystalDp);
};

export const setAppearance = (name: Appearance) => native.setAppearance(name);
export const setWallpaperColors = (on: boolean) => native.setWallpaperColors(on);
export const readLanguage = () => native.language();
export const setLanguage = (key: LanguageKey) => native.setLanguage(key);
export const readEqPresets = () => native.eqPresets();
export const relativeTime = (ms: number) => native.relativeTime(ms);
export const fileSize = (bytes: number) => native.fileSize(bytes);
export const pinyin = (texts: string[]) => native.pinyin(texts);
export const readFileDetails = (id: string) => native.fileDetails(id);
export const today = () => native.today();
export const version = () => native.version();
export const interfaceWorks = () => native.interfaceWorks?.();
export const installUpdate = (path: string) => native.installUpdate(path);
export const readCacheSize = () => native.cacheSize();
export const readMusicFolders = () => native.musicFolders();
export const openSignIn = (provider: string) => native.signIn(provider);
export const pickPlugin = () => native.pickPlugin();
export const openVerify = (url: string) => native.verify(url);
