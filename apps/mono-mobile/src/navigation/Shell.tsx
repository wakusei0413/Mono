import { useEffect, useMemo, type ReactNode } from 'react';
import { StyleSheet, useWindowDimensions, View } from 'react-native';
import Animated, { useAnimatedStyle, useSharedValue, withDelay, withTiming } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { NavBar } from '../components/Primitives';
import { ChartsScreen, HomeScreen } from '../features/home';
import { LibraryScreen, MineScreen } from '../features/library';
import { SearchScreen } from '../features/search';
import { TrackPageScreen } from '../features/tracks';
import { Arrival } from '../hooks/useArrival';
import { pageMotion } from '../hooks/useOwnTouch';
import { Level, useBack } from '../store/backManager';
import { core } from '../store/coreStore';
import { nav, routeOf, useNavStore, type Entry } from '../store/navStore';
import { useTheme } from '../theme';
import { tuning } from '../tuning';
import { TABS, useTabsAhead } from './tabs';

/** The four tabs, each with its own pages above it, and the bar that switches them. */
export function Shell({ keyboardOpen = false, keyboardInset = 0 }: { keyboardOpen?: boolean; keyboardInset?: number }) {
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  const tab = useNavStore((s) => s.tab);
  const visitedTabs = useNavStore((s) => s.visitedTabs);
  const ahead = useTabsAhead();
  const stacks = useNavStore((s) => s.stacks);
  const route = useNavStore(routeOf);
  const covered = useNavStore((s) => s.settings || s.plugins);

  useEffect(() => {
    if (route) core.open(route);
  }, [route]);

  useBack(Level.Page, stacks[tab].length > 0 || tab !== 'Home', () => (stacks[tab].length ? nav.back() : nav.select('Home')));

  const resting = insets.bottom + tuning.nav + tuning.mini + 20;
  // Only what is in front makes room for the keyboard: the rest would lay out all its rows again, unseen.
  const front = keyboardOpen ? keyboardInset + 16 : resting;

  return (
    // Isolated, or the `zIndex` of the tabs would lift them above the player and the sheets.
    <View style={{ flex: 1, backgroundColor: theme.sheet, isolation: 'isolate' }}>
      {TABS.map(({ tab: name }) => {
        if (!visitedTabs.includes(name) && !ahead.includes(name)) return null;
        const stack = stacks[name];
        const shown = name === tab;
        const bottom = shown && !stack.length ? front : resting;
        return (
          <TabView key={name} shown={shown}>
            <Screen covered={stack.length > 0} first>
              {name === 'Home' ? (
                <HomeScreen bottom={bottom} />
              ) : name === 'Search' ? (
                <SearchScreen bottom={bottom} front={shown && !stack.length} />
              ) : name === 'Library' ? (
                <LibraryScreen bottom={bottom} />
              ) : (
                <MineScreen bottom={bottom} />
              )}
            </Screen>
            {stack.map((entry, at) => (
              <Screen key={entry.key} covered={at < stack.length - 1}>
                <PageView entry={entry} bottom={shown && at === stack.length - 1 ? front : resting} front={shown && !covered && at === stack.length - 1} />
              </Screen>
            ))}
          </TabView>
        );
      })}
      {!keyboardOpen && (
        <View
          pointerEvents="box-none"
          style={[styles.bottom, { zIndex: 2, height: insets.bottom + tuning.nav + tuning.mini + 8 }]}
        >
          <View
            pointerEvents="none"
            style={[StyleSheet.absoluteFill, { experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet}00, ${theme.sheet} 40%)` }]}
          />
          <NavBar
            style={[styles.nav, { bottom: insets.bottom }]}
            tabs={TABS}
            selected={TABS.findIndex((entry) => entry.tab === tab)}
            onSelect={(at) => nav.select(TABS[at].tab)}
          />
        </View>
      )}
    </View>
  );
}

function PageView({ entry, bottom, front }: { entry: Entry; bottom: number; front: boolean }) {
  return entry.route.type === 'Charts' ? (
    <ChartsScreen bottom={bottom} />
  ) : (
    <TrackPageScreen entry={entry} bottom={bottom} front={front} />
  );
}

/** Stays as it was while another tab is shown: invisible, which costs no new layout to undo. */
function TabView({ shown, children }: { shown: boolean; children: ReactNode }) {
  const seen = useSharedValue(shown ? 1 : 0);
  useEffect(() => {
    seen.set(shown ? withTiming(1, { duration: tuning.page.fade }) : 0);
  }, [shown, seen]);
  const fade = useAnimatedStyle(() => ({ opacity: seen.get() }));
  return (
    <Animated.View
      pointerEvents={shown ? 'auto' : 'none'}
      importantForAccessibility={shown ? 'auto' : 'no-hide-descendants'}
      style={[StyleSheet.absoluteFill, { zIndex: shown ? 1 : 0 }, fade]}
    >
      {children}
    </Animated.View>
  );
}

/** Slides in over the page before it, which then stops being drawn on the UI thread after transition. */
function Screen({ covered, first, children }: { covered: boolean; first?: boolean; children: ReactNode }) {
  const theme = useTheme();
  const { width } = useWindowDimensions();
  const motion = useMemo(() => pageMotion(width), [width]);
  const visibility = useSharedValue(1);

  useEffect(() => {
    visibility.set(covered ? withDelay(400, withTiming(0, { duration: 0 })) : 1);
  }, [covered, visibility]);

  const hiddenStyle = useAnimatedStyle(() => ({ opacity: visibility.get() }));

  return (
    <Animated.View
      {...(first ? {} : motion)}
      pointerEvents={covered ? 'none' : 'auto'}
      importantForAccessibility={covered ? 'no-hide-descendants' : 'auto'}
      style={StyleSheet.absoluteFill}
    >
      <Animated.View style={[{ flex: 1, backgroundColor: theme.sheet }, hiddenStyle]}>{first ? children : <Arrival>{children}</Arrival>}</Animated.View>
    </Animated.View>
  );
}

const styles = StyleSheet.create({
  bottom: { position: 'absolute', left: 0, right: 0, bottom: 0 },
  nav: { position: 'absolute', left: 16, right: 16, height: tuning.nav },
});
