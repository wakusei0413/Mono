import type { ReactNode } from 'react';
import { create } from 'zustand';
import type { Route } from '../types/core';
import { routeKey } from '../utils/route';

export type Tab = 'Home' | 'Search' | 'Library' | 'Mine';
/** A page above a tab's own screen; `ranked` numbers its songs. */
export type Entry = { route: Route; ranked: boolean; key: number; preview?: Preview };
/** What is known of a page before it is loaded, so that it can open with its head. */
export type Preview = { title: string; coverUrl: string | null };
/** A sheet or dialog above everything. */
export type Layer = { key: number; render: (close: () => void) => ReactNode };
export type Snack = { key: number; text: string; action?: { label?: string; run: () => void } };

export type NavState = {
  tab: Tab;
  visitedTabs: Tab[];
  stacks: Record<Tab, Entry[]>;
  search: (Route & { type: 'Search' }) | null;
  libraryTab: number | null;
  settings: boolean;
  /** The plugin manager, above the settings. */
  plugins: boolean;
  layers: Layer[];
  snack: Snack | null;
  /** The now-playing page is open. */
  playing: boolean;
};

let keys = 0;

const HOME: Route = { type: 'Home' };
const LIBRARY: Route = { type: 'Library' };

const collapseListeners = new Set<() => void>();
const reselectListeners = new Map<Tab, Set<() => void>>();

/** Subscribes a player collapse callback and returns an unsubscribe function. */
export function subscribeCollapsePlayer(listener: () => void): () => void {
  collapseListeners.add(listener);
  return () => {
    collapseListeners.delete(listener);
  };
}

/** Subscribes to tapping the already-active tab while at its root screen. */
export function subscribeTabReselect(tab: Tab, listener: () => void): () => void {
  let listeners = reselectListeners.get(tab);
  if (!listeners) {
    listeners = new Set();
    reselectListeners.set(tab, listeners);
  }
  listeners.add(listener);
  return () => {
    listeners?.delete(listener);
  };
}

function requestCollapsePlayer() {
  collapseListeners.forEach((listener) => listener());
}

const initialState = (): NavState => ({
  tab: 'Home',
  visitedTabs: ['Home'],
  stacks: { Home: [], Search: [], Library: [], Mine: [] },
  search: null,
  libraryTab: null,
  settings: false,
  plugins: false,
  layers: [],
  snack: null,
  playing: false,
});

export const useNavStore = create<NavState>()(() => initialState());

/** The page the core should load and keep current: the same object as long as it is the same page. */
export const routeOf = ({ tab, stacks, search }: NavState): Route | null =>
  stacks[tab].at(-1)?.route ?? (tab === 'Home' ? HOME : tab === 'Library' || tab === 'Mine' ? LIBRARY : search);

export const nav = {
  playing: (playing: boolean) => useNavStore.setState({ playing }),
  select(tab: Tab) {
    const state = useNavStore.getState();
    if (tab === state.tab) {
      if (state.stacks[tab].length === 0) {
        reselectListeners.get(tab)?.forEach((listener) => listener());
        return;
      }
      useNavStore.setState({ stacks: { ...state.stacks, [tab]: [] } });
    } else {
      const visitedTabs = state.visitedTabs.includes(tab) ? state.visitedTabs : [...state.visitedTabs, tab];
      useNavStore.setState({ tab, visitedTabs });
    }
  },
  setLibraryTab(libraryTab: number | null) {
    useNavStore.setState({ libraryTab });
  },
  openLibraryTab(libraryTab: number) {
    requestCollapsePlayer();
    const state = useNavStore.getState();
    const visitedTabs: Tab[] = state.visitedTabs.includes('Library')
      ? state.visitedTabs
      : [...state.visitedTabs, 'Library'];
    useNavStore.setState({
      tab: 'Library',
      visitedTabs,
      libraryTab,
      settings: false,
      plugins: false,
      stacks: { ...state.stacks, Library: [] },
    });
  },
  open(route: Route, ranked = false, preview?: Preview) {
    requestCollapsePlayer();
    const state = useNavStore.getState();
    const stack = state.stacks[state.tab];
    const top = stack.at(-1);
    if (top && routeKey(top.route) === routeKey(route)) {
      if (state.settings || state.plugins) useNavStore.setState({ settings: false, plugins: false });
      return;
    }
    useNavStore.setState({
      settings: false,
      plugins: false,
      stacks: { ...state.stacks, [state.tab]: [...stack, { route, ranked, key: ++keys, preview: preview && { title: preview.title, coverUrl: preview.coverUrl } }] },
    });
  },
  back() {
    const state = useNavStore.getState();
    const stack = state.stacks[state.tab];
    if (stack.length === 0) return;
    useNavStore.setState({ stacks: { ...state.stacks, [state.tab]: stack.slice(0, -1) } });
  },
  search: (keyword: string) => useNavStore.setState({ search: { type: 'Search', keyword } }),
  settings: (settings: boolean) => useNavStore.setState({ settings }),
  plugins: (plugins: boolean) => useNavStore.setState({ plugins }),
  present(render: Layer['render']) {
    const key = ++keys;
    useNavStore.setState((state) => ({ layers: [...state.layers, { key, render }] }));
    return key;
  },
  dismiss(key: number) {
    useNavStore.setState((state) => ({ layers: state.layers.filter((layer) => layer.key !== key) }));
  },
  /** Tells what happened and offers to take it back, or whatever else `label` says. */
  tell(text: string, run?: () => void, label?: string) {
    useNavStore.setState({ snack: { key: ++keys, text, action: run && { label, run } } });
  },
  untell(key: number) {
    const current = useNavStore.getState().snack;
    if (current?.key === key) useNavStore.setState({ snack: null });
  },
};

/** Test-only reset helper. */
export function __resetNavStoreForTests() {
  keys = 0;
  collapseListeners.clear();
  reselectListeners.clear();
  useNavStore.setState(initialState());
}
