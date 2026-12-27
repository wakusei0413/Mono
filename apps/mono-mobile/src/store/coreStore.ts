import { create } from 'zustand';
import { native, prepareCover, type CoreCommandMap, type CoreCommandName } from '../native/module';
import { PAGE_CRYSTAL } from '../native/parts';
import type { CoreStates, Page, Route, SearchState, SearchTab } from '../types/core';
import { routeKey } from '../utils/route';
import { share, shareSet } from '../utils/share';

export const KEPT_PAGES = 30;

export type CoreStoreState = Partial<CoreStates> & {
  pages: Map<string, Page>;
  liked: Set<string>;
  look: CoreStates['look'];
  searchCache: Partial<Record<SearchTab, SearchState>>;
};

const initialLook = () => native.look();

export const useCoreStore = create<CoreStoreState>()(() => ({
  look: initialLook(),
  pages: new Map<string, Page>(),
  liked: new Set<string>(),
  searchCache: {},
}));

/**
 * Transforms incoming FFI payloads into JS structures. The core sends a state as a whole; what did not
 * change in it keeps its identity, so that only the rows that did are drawn again. `null` if nothing did.
 */
function receiveState(name: string, value: unknown): Partial<CoreStoreState> | null {
  if (name === 'liked') {
    const prev = useCoreStore.getState().liked;
    const liked = shareSet(prev, value as string[]);
    return liked === prev ? null : { liked };
  }
  if (name === 'pages') {
    const prev = useCoreStore.getState().pages;
    const pages = new Map(prev);
    for (const page of value as Page[]) {
      const key = routeKey(page.route);
      pages.delete(key);
      pages.set(key, share(prev.get(key), page));
    }
    if (pages.size <= KEPT_PAGES) return { pages };
    return { pages: new Map([...pages].slice(-KEPT_PAGES)) };
  }
  if (name === 'search') {
    const prevCache = useCoreStore.getState().searchCache;
    const sent = value as SearchState | null;
    if (!sent) {
      return { search: null, searchCache: {} };
    }
    const next = share(prevCache[sent.tab], sent);
    const compatible = Object.values(prevCache).every(
      (entry) => !entry || (entry.keyword === next.keyword && entry.source === next.source),
    );
    const searchCache = compatible ? { ...prevCache, [next.tab]: next } : { [next.tab]: next };
    return { search: next, searchCache };
  }
  const prev = useCoreStore.getState()[name as keyof CoreStoreState];
  const next = share(prev, value);
  return next === prev && next !== undefined ? null : ({ [name]: next } as Partial<CoreStoreState>);
}

type QueuedCommand = { name: CoreCommandName; args: unknown[] };

let bridgeSubscription: { remove(): void } | null = null;
let starting: Promise<void> | null = null;
let started = false;
let waiting: QueuedCommand[] = [];

function flushWaiting() {
  const pending = waiting;
  waiting = [];
  for (const cmd of pending) {
    native.call(cmd.name, JSON.stringify(cmd.args));
  }
}

function ensureBridgeListener(): boolean {
  if (bridgeSubscription) return false;
  bridgeSubscription = native.addListener('state', ({ name, value }) => {
    const changed = receiveState(name, value);
    if (changed) useCoreStore.setState(changed);
  });
  return true;
}

function ensureStarted(): Promise<void> {
  if (started) return Promise.resolve();
  if (starting) return starting;
  ensureBridgeListener();
  starting = native
    .start()
    .then(() => {
      started = true;
      starting = null;
      flushWaiting();
    })
    .catch((err) => {
      // Allow subsequent commands or init calls to retry instead of hanging forever.
      starting = null;
      console.warn('mono core start failed', err);
    });
  return starting;
}

/**
 * Attaches the single native `state` event listener and starts the Rust core.
 * Safe to call repeatedly (idempotent). Returns a cleanup callback for Fast Refresh / unmount.
 */
export function initCoreBridge(): () => void {
  const reattached = ensureBridgeListener();
  if (reattached && started) {
    // Re-emit latest flows cleanly after Fast Refresh re-attaches the listener.
    native.start().catch((err) => {
      console.warn('mono core restart failed', err);
    });
  } else if (reattached && starting) {
    // A listener re-attached mid-boot replays latest flows once startup completes.
    void starting.then(() => {
      if (bridgeSubscription) {
        native.start().catch((err) => {
          console.warn('mono core restart failed', err);
        });
      }
    });
  } else {
    void ensureStarted();
  }
  return () => {
    bridgeSubscription?.remove();
    bridgeSubscription = null;
  };
}

/** Typed command dispatch to the Rust core. Queues commands until `native.start()` succeeds. */
export function dispatchCoreCommand<K extends CoreCommandName>(name: K, ...args: CoreCommandMap[K]): void {
  if (started) {
    native.call(name, JSON.stringify(args));
    return;
  }
  waiting.push({ name, args });
  void ensureStarted();
}

/** Typed command facade for every native core command. */
export const core = {
  togglePlay: () => dispatchCoreCommand('togglePlay'),
  play: () => dispatchCoreCommand('play'),
  pause: () => dispatchCoreCommand('pause'),
  next: () => dispatchCoreCommand('next'),
  previous: () => dispatchCoreCommand('previous'),
  seek: (positionMs: number) => dispatchCoreCommand('seek', positionMs),
  cycleRepeatMode: () => dispatchCoreCommand('cycleRepeatMode'),
  open: (route: Route) => dispatchCoreCommand('open', route),
  refresh: () => dispatchCoreCommand('refresh'),
  loadMoreHome: () => dispatchCoreCommand('loadMoreHome'),
  loadMorePage: (route: Route) => dispatchCoreCommand('loadMorePage', route),
  setSearchTab: (tab: CoreCommandMap['setSearchTab'][0]) => dispatchCoreCommand('setSearchTab', tab),
  setSearchSource: (provider: string | null) => dispatchCoreCommand('setSearchSource', provider),
  loadMoreSearch: () => dispatchCoreCommand('loadMoreSearch'),
  playPage: (route: Route, trackId: string | null) => dispatchCoreCommand('playPage', route, trackId),
  playPageInOrder: (route: Route, order: number[], start: number) =>
    dispatchCoreCommand('playPageInOrder', route, order, start),
  setChartSource: (provider: string) => dispatchCoreCommand('setChartSource', provider),
  shufflePage: (route: Route) => dispatchCoreCommand('shufflePage', route),
  playSearchResult: (keyword: string, track: CoreCommandMap['playSearchResult'][1]) =>
    dispatchCoreCommand('playSearchResult', keyword, track),
  playTracks: (tracks: CoreCommandMap['playTracks'][0], start: number) =>
    dispatchCoreCommand('playTracks', tracks, start),
  playNext: (track: CoreCommandMap['playNext'][0]) => dispatchCoreCommand('playNext', track),
  playSimilar: (track: CoreCommandMap['playSimilar'][0]) => dispatchCoreCommand('playSimilar', track),
  playQueueIndex: (index: number) => dispatchCoreCommand('playQueueIndex', index),
  removeFromQueue: (index: number) => dispatchCoreCommand('removeFromQueue', index),
  moveInQueue: (from: number, to: number) => dispatchCoreCommand('moveInQueue', from, to),
  clearQueue: () => dispatchCoreCommand('clearQueue'),
  undoClearQueue: () => dispatchCoreCommand('undoClearQueue'),
  toggleLike: (track: CoreCommandMap['toggleLike'][0]) => dispatchCoreCommand('toggleLike', track),
  toggleCollect: (route: Route) => dispatchCoreCommand('toggleCollect', route),
  loadMoreComments: () => dispatchCoreCommand('loadMoreComments'),
  toggleCommentLike: (commentId: string) => dispatchCoreCommand('toggleCommentLike', commentId),
  toggleTranslation: () => dispatchCoreCommand('toggleTranslation'),
  toggleRomaji: () => dispatchCoreCommand('toggleRomaji'),
  adjustLyricOffset: (deltaMs: number) => dispatchCoreCommand('adjustLyricOffset', deltaMs),
  setQuality: (quality: CoreCommandMap['setQuality'][0]) => dispatchCoreCommand('setQuality', quality),
  setSpeed: (speed: number) => dispatchCoreCommand('setSpeed', speed),
  setSleepMinutes: (minutes: number) => dispatchCoreCommand('setSleepMinutes', minutes),
  sleepAfterTrack: () => dispatchCoreCommand('sleepAfterTrack'),
  suggest: (keyword: string) => dispatchCoreCommand('suggest', keyword),
  playWhenReady: (route: Route) => dispatchCoreCommand('playWhenReady', route),
  postComment: (content: string) => dispatchCoreCommand('postComment', content),
  addToPlaylist: (playlistId: string, track: CoreCommandMap['addToPlaylist'][1]) =>
    dispatchCoreCommand('addToPlaylist', playlistId, track),
  removeFromPlaylist: (provider: string, playlistId: string, trackId: string) =>
    dispatchCoreCommand('removeFromPlaylist', provider, playlistId, trackId),
  createPlaylist: (provider: string, name: string, track: CoreCommandMap['createPlaylist'][2]) =>
    dispatchCoreCommand('createPlaylist', provider, name, track),
  createHybrid: (name: string, track: CoreCommandMap['createHybrid'][1]) =>
    dispatchCoreCommand('createHybrid', name, track),
  addToHybrid: (id: string, track: CoreCommandMap['addToHybrid'][1]) =>
    dispatchCoreCommand('addToHybrid', id, track),
  removeFromHybrid: (id: string, track: CoreCommandMap['removeFromHybrid'][1]) =>
    dispatchCoreCommand('removeFromHybrid', id, track),
  renamePlaylist: (route: Route, name: string) => dispatchCoreCommand('renamePlaylist', route, name),
  deletePlaylist: (route: Route) => dispatchCoreCommand('deletePlaylist', route),
  importEq: (text: string) => dispatchCoreCommand('importEq', text),
  setEqPerDevice: (on: boolean) => dispatchCoreCommand('setEqPerDevice', on),
  setPreferLocal: (on: boolean) => dispatchCoreCommand('setPreferLocal', on),
  playOnline: () => dispatchCoreCommand('playOnline'),
  scanLoudness: () => dispatchCoreCommand('scanLoudness'),
  clearRecent: () => dispatchCoreCommand('clearRecent'),
  setMotion: (on: boolean) => dispatchCoreCommand('setMotion', on),
  setVisualEffects: (on: boolean) => dispatchCoreCommand('setVisualEffects', on),
  setAutoplay: (on: boolean) => dispatchCoreCommand('setAutoplay', on),
  setCrossfadeMs: (ms: number) => dispatchCoreCommand('setCrossfadeMs', ms),
  setLoudness: (loudness: CoreCommandMap['setLoudness'][0]) => dispatchCoreCommand('setLoudness', loudness),
  setEqEnabled: (on: boolean) => dispatchCoreCommand('setEqEnabled', on),
  setEqPreamp: (db: number) => dispatchCoreCommand('setEqPreamp', db),
  setEqBand: (index: number, db: number) => dispatchCoreCommand('setEqBand', index, db),
  applyEqPreset: (id: string) => dispatchCoreCommand('applyEqPreset', id),
  setExclusive: (on: boolean) => dispatchCoreCommand('setExclusive', on),
  switchProfile: (provider: string, id: string) => dispatchCoreCommand('switchProfile', provider, id),
  removeProfile: (provider: string, id: string) => dispatchCoreCommand('removeProfile', provider, id),
  setLocalFolders: (folders: string[]) => dispatchCoreCommand('setLocalFolders', folders),
  rescanLocal: () => dispatchCoreCommand('rescanLocal'),
  setCacheLimitMb: (mb: number) => dispatchCoreCommand('setCacheLimitMb', mb),
  clearCache: () => dispatchCoreCommand('clearCache'),
  checkUpdate: () => dispatchCoreCommand('checkUpdate'),
  downloadUpdate: () => dispatchCoreCommand('downloadUpdate'),
  setNightlyUpdates: (on: boolean) => dispatchCoreCommand('setNightlyUpdates', on),
  setAutoCheckUpdates: (on: boolean) => dispatchCoreCommand('setAutoCheckUpdates', on),
  setAutoDownloadUpdates: (on: boolean) => dispatchCoreCommand('setAutoDownloadUpdates', on),
  setPluginEnabled: (id: string, on: boolean) => dispatchCoreCommand('setPluginEnabled', id, on),
  removePlugin: (id: string, withData: boolean) => dispatchCoreCommand('removePlugin', id, withData),
  restorePlugin: (id: string) => dispatchCoreCommand('restorePlugin', id),
  findPlugin: (from: string, updateOf: string | null) => dispatchCoreCommand('findPlugin', from, updateOf),
  pluginSearchSeen: () => dispatchCoreCommand('pluginSearchSeen'),
  installPlugin: () => dispatchCoreCommand('installPlugin'),
};

/** Removes a cached page immediately (for example after deleting a playlist). */
export function evictPage(route: Route): void {
  const key = routeKey(route);
  const prev = useCoreStore.getState().pages;
  if (!prev.has(key)) return;
  const next = new Map(prev);
  next.delete(key);
  useCoreStore.setState({ pages: next });
}

/** A finger is on the way to the page with this cover. Lives in Layer 2 so native/parts stays pure Layer 1. */
export const prepareCoverForPage = (url: string | null | undefined, round = false) => {
  if (url) prepareCover(url, round, currentCore('settings')?.visualEffects === false ? null : PAGE_CRYSTAL);
};

export const currentCore = <K extends keyof CoreStates>(name: K): CoreStoreState[K] =>
  useCoreStore.getState()[name];

export const useMotion = () => useCoreStore((s) => s.settings?.motion !== false);
export const useVisualEffects = () => useCoreStore((s) => s.settings?.visualEffects !== false);
export const useLiked = (likeKey: string) => useCoreStore((s) => s.liked.has(likeKey));

export const useSource = () =>
  useCoreStore((s) => {
    const key = s.source;
    return s.accounts?.find(({ provider }) => provider === key);
  });

/** The platform to sign in to after a failure on `provider`'s page, if that is what is missing. */
export const useSignInTo = (provider?: string | null) =>
  useCoreStore((s) => {
    const target = provider ?? s.source;
    const account = s.accounts?.find((a) => a.provider === target);
    return account && (!account.user || account.expired) ? account.provider : null;
  });

export const useAccountName = (provider: string) =>
  useCoreStore((s) => s.accounts?.find((a) => a.provider === provider)?.name ?? provider);

/** Test-only helper to reset bridge module state cleanly between unit tests. */
export function __resetCoreBridgeForTests() {
  bridgeSubscription?.remove();
  bridgeSubscription = null;
  starting = null;
  started = false;
  waiting = [];
  useCoreStore.setState({
    look: initialLook(),
    pages: new Map<string, Page>(),
    liked: new Set<string>(),
    searchCache: {},
    player: undefined,
    queue: undefined,
    home: undefined,
    libraries: undefined,
    charts: undefined,
    chapters: undefined,
    search: undefined,
    suggestions: undefined,
    comments: undefined,
    accounts: undefined,
    source: undefined,
    local: undefined,
    settings: undefined,
    lyricOffset: undefined,
    lyrics: undefined,
    hasLyrics: undefined,
    update: undefined,
    plugins: undefined,
  });
}
