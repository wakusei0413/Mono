import { useEffect, useState, type ReactNode } from 'react';
import { StyleSheet, useWindowDimensions, View } from 'react-native';
import Animated, { FadeInDown, FadeOut, useAnimatedStyle, useSharedValue, withTiming } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { call, useCore } from './core';
import { Charts, Home } from './Home';
import { Library } from './Library';
import { pageMotion } from './motion';
import { Level, nav, routeOf, useBack, useNav, type Entry, type Tab } from './nav';
import { Search } from './Search';
import { t } from './text';
import { useTheme } from './theme';
import { TrackPage } from './TrackPage';
import { tuning } from './tuning';
import { NavBar, SnackCard, type OwnIcon } from './widgets';

const TABS: { tab: Tab; icon: OwnIcon; filled: OwnIcon; label: string }[] = [
  { tab: 'Home', icon: 'house', filled: 'house_filled', label: t('home') },
  { tab: 'Search', icon: 'search', filled: 'search_filled', label: t('search') },
  { tab: 'Library', icon: 'library', filled: 'library_filled', label: t('library') },
];

/** The three tabs, each with its own pages above it, and the bar that switches them. */
export function Shell() {
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  const tab = useNav((state) => state.tab);
  const stacks = useNav((state) => state.stacks);
  const route = useNav(routeOf);
  const covered = useNav((state) => state.settings);
  const playing = useCore('player', (player) => !!player?.track);
  const [visited, setVisited] = useState<Tab[]>([tab]);
  if (!visited.includes(tab)) setVisited([...visited, tab]);
  // The other tabs are built while nothing else happens, so that the first visit is as quick as the next.
  useEffect(() => {
    const next = TABS.find((entry) => !visited.includes(entry.tab));
    if (!next) return;
    const timer = setTimeout(() => setVisited([...visited, next.tab]), 1500);
    return () => clearTimeout(timer);
  }, [visited]);
  useEffect(() => { if (route) call('open', route); }, [route]);
  useBack(Level.Page, stacks[tab].length > 0 || tab !== 'Home', () => (stacks[tab].length ? nav.back() : nav.select('Home')));
  const bottom = insets.bottom + tuning.nav + (playing ? tuning.mini + 20 : 12);
  return (
    // Isolated, or the `zIndex` of the tabs would lift them above the player and the sheets.
    <View style={{ flex: 1, backgroundColor: theme.sheet, isolation: 'isolate' }}>
      {visited.map((name) => {
        const stack = stacks[name];
        const shown = name === tab;
        return (
          <TabView key={name} shown={shown}>
            <Screen covered={stack.length > 0} first>
              {name === 'Home' ? <Home bottom={bottom} /> : name === 'Search' ? <Search bottom={bottom} front={shown && !stack.length} /> : <Library bottom={bottom} />}
            </Screen>
            {stack.map((entry, at) => (
              <Screen key={entry.key} covered={at < stack.length - 1}>
                <PageView entry={entry} bottom={bottom} front={shown && !covered && at === stack.length - 1} />
              </Screen>
            ))}
          </TabView>
        );
      })}
      <View pointerEvents="box-none" style={[styles.bottom, { zIndex: 2 }, { height: insets.bottom + tuning.nav + (playing ? tuning.mini + 8 : 0) }]}>
        <View pointerEvents="none" style={[StyleSheet.absoluteFill, { experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet}00, ${theme.sheet} 40%)` }]} />
        <NavBar style={[styles.nav, { bottom: insets.bottom }]} tabs={TABS} selected={TABS.findIndex((entry) => entry.tab === tab)} onSelect={(at) => nav.select(TABS[at].tab)} />
      </View>
    </View>
  );
}

function PageView({ entry, bottom, front }: { entry: Entry; bottom: number; front: boolean }) {
  return entry.route.type === 'Charts' ? <Charts bottom={bottom} /> : <TrackPage entry={entry} bottom={bottom} front={front} />;
}

/** Stays as it was while another tab is shown: invisible, which costs no new layout to undo. */
function TabView({ shown, children }: { shown: boolean; children: ReactNode }) {
  const seen = useSharedValue(shown ? 1 : 0);
  useEffect(() => { seen.value = shown ? withTiming(1, { duration: tuning.page.fade }) : 0; }, [shown, seen]);
  const fade = useAnimatedStyle(() => ({ opacity: seen.value }));
  return (
    <Animated.View pointerEvents={shown ? 'auto' : 'none'} importantForAccessibility={shown ? 'auto' : 'no-hide-descendants'} style={[StyleSheet.absoluteFill, { zIndex: shown ? 1 : 0 }, fade]}>
      {children}
    </Animated.View>
  );
}

/** Slides in over the page before it, which then stops being drawn. */
function Screen({ covered, first, children }: { covered: boolean; first?: boolean; children: ReactNode }) {
  const theme = useTheme();
  const { width } = useWindowDimensions();
  const [hidden, setHidden] = useState(false);
  useEffect(() => {
    if (!covered) return;
    const timer = setTimeout(() => setHidden(true), 400);
    return () => { clearTimeout(timer); setHidden(false); };
  }, [covered]);
  return (
    <Animated.View {...(first ? {} : pageMotion(width))} pointerEvents={covered ? 'none' : 'auto'} importantForAccessibility={covered ? 'no-hide-descendants' : 'auto'} style={StyleSheet.absoluteFill}>
      <View style={{ flex: 1, backgroundColor: theme.sheet, opacity: covered && hidden ? 0 : 1 }}>{children}</View>
    </Animated.View>
  );
}

/** What is above every page: sheets, dialogs, menus. */
export function Layers() {
  const layers = useNav((state) => state.layers);
  return layers.map(({ key, render }) => (
    <View key={key} style={StyleSheet.absoluteFill} pointerEvents="box-none">{render(() => nav.dismiss(key))}</View>
  ));
}

export function Snackbar() {
  const insets = useSafeAreaInsets();
  const snack = useNav((state) => state.snack);
  useEffect(() => {
    if (!snack) return;
    const timer = setTimeout(() => nav.untell(snack.key), snack.undo ? 10000 : 4000);
    return () => clearTimeout(timer);
  }, [snack]);
  if (!snack) return null;
  return (
    <Animated.View key={snack.key} entering={FadeInDown.duration(180)} exiting={FadeOut.duration(140)} style={[styles.snack, { bottom: insets.bottom + tuning.nav + tuning.mini + 16 }]}>
      <SnackCard text={snack.text} action={snack.undo && t('undo')} onAction={() => { nav.untell(snack.key); snack.undo?.(); }} />
    </Animated.View>
  );
}

const styles = StyleSheet.create({
  bottom: { position: 'absolute', left: 0, right: 0, bottom: 0 },
  nav: { position: 'absolute', left: 36, right: 36, height: tuning.nav },
  snack: { position: 'absolute', left: 12, right: 12 },
});
