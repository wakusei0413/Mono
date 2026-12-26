import { useEffect, useRef, useSyncExternalStore, type ReactNode } from 'react';
import { BackHandler } from 'react-native';
import { routeKey, type Route } from './core';

export type Tab = 'Home' | 'Search' | 'Library';
/** A page above a tab's own screen; `ranked` numbers its songs. */
export type Entry = { route: Route; ranked: boolean; key: number };
/** A sheet or dialog above everything. */
type Layer = { key: number; render: (close: () => void) => ReactNode };
type Snack = { key: number; text: string; undo?: () => void };
type State = {
  tab: Tab; stacks: Record<Tab, Entry[]>; search: Route & { type: 'Search' } | null; settings: boolean; layers: Layer[]; snack: Snack | null;
  /** The now-playing page is open. */
  playing: boolean;
};

let state: State = { tab: 'Home', stacks: { Home: [], Search: [], Library: [] }, search: null, settings: false, layers: [], snack: null, playing: false };
let keys = 0;
const listeners = new Set<() => void>();
const set = (change: Partial<State>) => {
  state = { ...state, ...change };
  listeners.forEach((notify) => notify());
};
const subscribe = (notify: () => void) => {
  listeners.add(notify);
  return () => { listeners.delete(notify); };
};

export const useNav = <T>(part: (state: State) => T): T => useSyncExternalStore(subscribe, () => part(state));

const HOME: Route = { type: 'Home' };
const LIBRARY: Route = { type: 'Library' };

/** The page the core should load and keep current: the same object as long as it is the same page. */
export const routeOf = ({ tab, stacks, search }: State): Route | null =>
  stacks[tab].at(-1)?.route ?? (tab === 'Home' ? HOME : tab === 'Library' ? LIBRARY : search);

/** Set by the player, which gives way to an opened page. */
let collapsePlayer = () => {};

export const nav = {
  onCollapse: (collapse: () => void) => { collapsePlayer = collapse; },
  playing: (playing: boolean) => set({ playing }),
  select(tab: Tab) {
    if (tab === state.tab) set({ stacks: { ...state.stacks, [tab]: [] } });
    else set({ tab });
  },
  open(route: Route, ranked = false) {
    collapsePlayer();
    const stack = state.stacks[state.tab];
    const top = stack.at(-1);
    if (top && routeKey(top.route) === routeKey(route)) return;
    set({ stacks: { ...state.stacks, [state.tab]: [...stack, { route, ranked, key: ++keys }] } });
  },
  back: () => set({ stacks: { ...state.stacks, [state.tab]: state.stacks[state.tab].slice(0, -1) } }),
  search: (keyword: string) => set({ search: { type: 'Search', keyword } }),
  settings: (settings: boolean) => set({ settings }),
  present(render: Layer['render']) {
    const key = ++keys;
    set({ layers: [...state.layers, { key, render }] });
  },
  dismiss: (key: number) => set({ layers: state.layers.filter((layer) => layer.key !== key) }),
  /** Tells what happened and, with `undo`, offers to take it back. */
  tell: (text: string, undo?: () => void) => set({ snack: { key: ++keys, text, undo } }),
  untell: (key: number) => { if (state.snack?.key === key) set({ snack: null }); },
};

// Back goes to the topmost of what is open, however late the others were drawn again.
export const Level = { Page: 0, Screen: 1, Player: 2, Settings: 3, Layer: 4 };
const backs: { level: number; run: () => void }[] = [];
BackHandler.addEventListener('hardwareBackPress', () => {
  const top = backs.reduce<(typeof backs)[number] | null>((best, back) => (!best || back.level >= best.level ? back : best), null);
  top?.run();
  return top !== null;
});

export function useBack(level: number, enabled: boolean, run: () => void) {
  const latest = useRef(run);
  useEffect(() => { latest.current = run; });
  useEffect(() => {
    if (!enabled) return;
    const back = { level, run: () => latest.current() };
    backs.push(back);
    return () => { backs.splice(backs.indexOf(back), 1); };
  }, [level, enabled]);
}
