import { beforeEach, describe, expect, it, vi } from 'vitest';
import { __clearBackHandlersForTests, attachBackHandler, handleBackPress, Level, registerBack } from '../store/backManager';
import { __resetCoreBridgeForTests, core, evictPage, initCoreBridge, KEPT_PAGES, useCoreStore } from '../store/coreStore';
import {
  __resetNavStoreForTests,
  nav,
  routeOf,
  subscribeCollapsePlayer,
  subscribeTabReselect,
  useNavStore,
} from '../store/navStore';
import type { Page, SearchState } from '../types/core';
import { routeKey } from '../utils/route';

const mocks = vi.hoisted(() => {
  const palette = {
    dark: true,
    heart: '#ff0000',
    accent: '#ff0000',
    onAccent: '#ffffff',
    chosen: '#ffffff',
    onChosen: '#000000',
    indicator: '#333333',
    onIndicator: '#ffffff',
    canvas: '#000000',
    elevated: '#111111',
    surface: '#222222',
    border: '#333333',
    foreground: '#ffffff',
    muted: '#888888',
    controlRadius: 8,
    coverRadius: 10,
  };
  return {
    mockPalette: palette,
    mockStateListeners: new Map(),
    mockStart: vi.fn(),
    mockCall: vi.fn(),
    mockBackAdd: vi.fn(),
  };
});

vi.mock('../native/module', () => ({
  native: {
    start: () => mocks.mockStart(),
    call: (name: string, args: string) => mocks.mockCall(name, args),
    look: () => ({
      appearance: 'Dark',
      wallpaper: false,
      wallpaperSupported: false,
      light: mocks.mockPalette,
      dark: mocks.mockPalette,
    }),
    addListener: (event: string, listener: (e: { name: string; value: unknown }) => void) => {
      const list = (mocks.mockStateListeners.get(event) as ((e: { name: string; value: unknown }) => void)[] | undefined) ?? [];
      list.push(listener);
      mocks.mockStateListeners.set(event, list);
      return {
        remove: () => {
          const idx = list.indexOf(listener);
          if (idx !== -1) list.splice(idx, 1);
        },
      };
    },
  },
  prepareCover: vi.fn(),
}));

vi.mock('../native/parts', () => ({
  PAGE_CRYSTAL: 214,
}));

vi.mock('react-native', () => ({
  BackHandler: {
    addEventListener: () => mocks.mockBackAdd(),
  },
}));

const emitState = (name: string, value: unknown) => {
  const list = (mocks.mockStateListeners.get('state') as ((e: { name: string; value: unknown }) => void)[] | undefined) ?? [];
  for (const listener of list) {
    listener({ name, value });
  }
};

const makePage = (id: string): Page => ({
  route: { type: 'Playlist', provider: 'netease', id },
  status: { type: 'Ready' },
  title: `P${id}`,
  subtitle: '',
  coverUrl: null,
  tracks: [],
  collected: null,
  owned: true,
  editable: true,
  notes: [],
  albums: [],
  loadingMore: false,
  canLoadMore: false,
});

const makeSearch = (keyword: string, source: string | null, tab: SearchState['tab']): SearchState => ({
  keyword,
  source,
  tab,
  sections: [],
});

describe('coreStore', () => {
  beforeEach(() => {
    mocks.mockStateListeners.clear();
    mocks.mockStart.mockReset();
    mocks.mockCall.mockReset();
    __resetCoreBridgeForTests();
  });

  it('queues commands before start, flushes after start, and recovers from rejected start()', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    mocks.mockStart.mockRejectedValueOnce(new Error('boot fail'));
    mocks.mockStart.mockResolvedValueOnce(undefined);

    const cleanup = initCoreBridge();
    core.play();
    await Promise.resolve();
    await Promise.resolve();
    expect(mocks.mockCall).not.toHaveBeenCalled();

    // Retry on subsequent command succeeds and flushes both commands in order.
    core.pause();
    await Promise.resolve();
    await Promise.resolve();
    expect(mocks.mockCall).toHaveBeenNthCalledWith(1, 'play', '[]');
    expect(mocks.mockCall).toHaveBeenNthCalledWith(2, 'pause', '[]');

    cleanup();
    warn.mockRestore();
  });

  it('keeps at most KEPT_PAGES in LRU order and supports evictPage()', async () => {
    mocks.mockStart.mockResolvedValue(undefined);
    const cleanup = initCoreBridge();
    await Promise.resolve();

    emitState(
      'pages',
      Array.from({ length: KEPT_PAGES + 2 }, (_, i) => makePage(String(i))),
    );
    const afterCap = useCoreStore.getState().pages;
    expect(afterCap.size).toBe(KEPT_PAGES);
    expect(afterCap.has(routeKey(makePage('0').route))).toBe(false);
    expect(afterCap.has(routeKey(makePage('1').route))).toBe(false);
    expect(afterCap.has(routeKey(makePage(String(KEPT_PAGES + 1)).route))).toBe(true);

    evictPage(makePage('5').route);
    expect(useCoreStore.getState().pages.has(routeKey(makePage('5').route))).toBe(false);
    cleanup();
  });

  it('keeps the identity of what did not change and tells nobody when nothing did', async () => {
    mocks.mockStart.mockResolvedValue(undefined);
    const cleanup = initCoreBridge();
    await Promise.resolve();
    const track = { provider: 'netease', id: '1', name: 'A', artistList: [] } as unknown as Page['tracks'][number];
    const page = (loadingMore: boolean) => ({ ...makePage('1'), tracks: [{ ...track }], loadingMore });
    const key = routeKey(makePage('1').route);

    emitState('pages', [page(false)]);
    const before = useCoreStore.getState().pages.get(key)!;
    emitState('pages', [page(true)]);
    const after = useCoreStore.getState().pages.get(key)!;
    expect(after.loadingMore).toBe(true);
    expect(after.tracks).toBe(before.tracks);

    emitState('queue', { tracks: [{ ...track }], index: 0 });
    emitState('liked', ['a']);
    const told = vi.fn();
    const stop = useCoreStore.subscribe(told);
    emitState('queue', { tracks: [{ ...track }], index: 0 });
    emitState('liked', ['a']);
    expect(told).not.toHaveBeenCalled();
    emitState('hasLyrics', null);
    expect(told).toHaveBeenCalledTimes(1);
    stop();
    cleanup();
  });

  it('caches search results per tab and clears cache when keyword or source changes', async () => {
    mocks.mockStart.mockResolvedValue(undefined);
    const cleanup = initCoreBridge();
    await Promise.resolve();

    const tracks = makeSearch('jay', null, 'TRACKS');
    const albums = makeSearch('jay', null, 'ALBUMS');
    emitState('search', tracks);
    emitState('search', albums);
    expect(useCoreStore.getState().searchCache).toEqual({ TRACKS: tracks, ALBUMS: albums });

    // Switching source clears old cache cleanly.
    const oneSource = makeSearch('jay', 'netease', 'TRACKS');
    emitState('search', oneSource);
    expect(useCoreStore.getState().searchCache).toEqual({ TRACKS: oneSource });

    // Switching keyword clears old cache cleanly.
    const nextKeyword = makeSearch('eason', 'netease', 'PLAYLISTS');
    emitState('search', nextKeyword);
    expect(useCoreStore.getState().searchCache).toEqual({ PLAYLISTS: nextKeyword });

    emitState('search', null);
    expect(useCoreStore.getState().searchCache).toEqual({});
    cleanup();
  });

  it('attaches state listener before native.start() when a command fires before initCoreBridge()', async () => {
    mocks.mockStart.mockImplementationOnce(() => {
      emitState('home', {
        platforms: ['netease'],
        loading: false,
        daily: [{ provider: 'netease', tracks: [] }],
        items: [],
        loadingMore: false,
        canLoadMore: false,
        failed: [],
      });
      return Promise.resolve();
    });

    core.open({ type: 'Home' });
    const cleanup = initCoreBridge();
    await Promise.resolve();
    await Promise.resolve();

    expect(mocks.mockStart).toHaveBeenCalledTimes(1);
    expect(useCoreStore.getState().home?.daily).toEqual([{ provider: 'netease', tracks: [] }]);
    expect(mocks.mockCall).toHaveBeenCalledWith('open', '[{"type":"Home"}]');

    cleanup();
  });
});

describe('navStore', () => {
  beforeEach(() => __resetNavStoreForTests());

  it('manages tabs, visitedTabs, deduplicated stacks, collapse listener, settings close on open, and snackbars', () => {
    const collapsed = vi.fn();
    const unsub = subscribeCollapsePlayer(collapsed);

    expect(routeOf(useNavStore.getState())).toEqual({ type: 'Home' });
    expect(useNavStore.getState().visitedTabs).toEqual(['Home']);

    nav.select('Search');
    expect(useNavStore.getState().visitedTabs).toEqual(['Home', 'Search']);
    nav.select('Home');
    expect(useNavStore.getState().visitedTabs).toEqual(['Home', 'Search']);

    nav.settings(true);
    const playlistRoute = { type: 'Playlist', provider: 'netease', id: '9' } as const;
    nav.open(playlistRoute);
    expect(collapsed).toHaveBeenCalledTimes(1);
    expect(useNavStore.getState().settings).toBe(false);
    expect(useNavStore.getState().stacks.Home).toHaveLength(1);
    expect(routeOf(useNavStore.getState())).toEqual(playlistRoute);

    // Opening the same top route collapses & closes settings without pushing duplicate stack entry.
    nav.settings(true);
    nav.open(playlistRoute);
    expect(useNavStore.getState().settings).toBe(false);
    expect(useNavStore.getState().stacks.Home).toHaveLength(1);

    // Selecting the active tab pops stack back to root.
    const reselected = vi.fn();
    const unReselect = subscribeTabReselect('Home', reselected);
    nav.select('Home');
    expect(useNavStore.getState().stacks.Home).toHaveLength(0);
    expect(reselected).not.toHaveBeenCalled();

    // Selecting the already-active tab at root notifies scroll-to-top listeners.
    nav.select('Home');
    expect(reselected).toHaveBeenCalledTimes(1);
    unReselect();
    nav.select('Home');
    expect(reselected).toHaveBeenCalledTimes(1);

    // Mine tab shares Library core route while keeping an independent stack.
    nav.select('Mine');
    expect(useNavStore.getState().tab).toBe('Mine');
    expect(routeOf(useNavStore.getState())).toEqual({ type: 'Library' });
    nav.open(playlistRoute);
    expect(useNavStore.getState().stacks.Mine).toHaveLength(1);

    // Jumping to a Library sub-tab switches to Library, resets its stack, and preserves Mine's stack.
    nav.select('Library');
    nav.open(playlistRoute);
    expect(useNavStore.getState().stacks.Library).toHaveLength(1);
    nav.openLibraryTab(2);
    expect(useNavStore.getState().tab).toBe('Library');
    expect(useNavStore.getState().libraryTab).toBe(2);
    expect(useNavStore.getState().stacks.Library).toHaveLength(0);
    expect(useNavStore.getState().stacks.Mine).toHaveLength(1);

    // Snackbar tell / untell only clears matching key.
    nav.tell('first');
    const firstKey = useNavStore.getState().snack!.key;
    nav.tell('second');
    nav.untell(firstKey);
    expect(useNavStore.getState().snack?.text).toBe('second');
    nav.untell(useNavStore.getState().snack!.key);
    expect(useNavStore.getState().snack).toBeNull();

    unsub();
  });
});

describe('backManager', () => {
  beforeEach(() => {
    mocks.mockBackAdd.mockReset().mockReturnValue({ remove: vi.fn() });
    __clearBackHandlersForTests();
  });

  it('routes back press to highest level handler and ignores double unregister', () => {
    const page = vi.fn();
    const layer = vi.fn();
    const unPage = registerBack(Level.Page, page);
    const unLayer = registerBack(Level.Layer, layer);

    expect(handleBackPress()).toBe(true);
    expect(layer).toHaveBeenCalledTimes(1);
    expect(page).not.toHaveBeenCalled();

    // Double unregister must NOT splice another unrelated entry from the array.
    unLayer();
    unLayer();

    expect(handleBackPress()).toBe(true);
    expect(page).toHaveBeenCalledTimes(1);

    unPage();
    expect(handleBackPress()).toBe(false);

    const detach = attachBackHandler();
    expect(mocks.mockBackAdd).toHaveBeenCalledTimes(1);
    detach();
  });
});
