import { startTransition, useEffect, useMemo, useState, type ReactNode } from 'react';
import { Platform, StyleSheet, useWindowDimensions, View } from 'react-native';
import { GestureDetector, usePanGesture } from 'react-native-gesture-handler';
import Animated, { FadeInDown, FadeOutDown, useAnimatedStyle, useSharedValue, withDelay, withSpring, withTiming } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { scheduleOnRN } from 'react-native-worklets';
import { navPlace } from '../components/navPlace';
import { SIDE_BAR, SideBar } from '../components/SideBar';
import { NavBar, SnackCard, type OwnIcon } from '../components/Primitives';
import { SwipeBack, type Pull } from '../components/SwipeBack';
import { BAR } from '../components/TopBar';
import { ChartsScreen, HomeScreen } from '../features/home';
import { LibraryScreen, MineScreen } from '../features/library';
import { SearchScreen } from '../features/search';
import { TrackPageScreen } from '../features/tracks';
import { Arrival } from '../hooks/useArrival';
import { Front } from '../hooks/useFront';
import { PageRoom, usePageRoom, WIDE, type Room } from '../hooks/useWide';
import { pageMotion } from '../hooks/useOwnTouch';
import { t } from '../i18n';
import { Level, useBack } from '../store/backManager';
import { core } from '../store/coreStore';
import { nav, routeOf, useNavStore, type Entry, type Snack, type Tab } from '../store/navStore';
import { useTheme } from '../theme';
import { spring, tuning } from '../tuning';
import { project, rubber } from '../utils/fluid';
import { whenIdle } from '../utils/idle';

/** The bar at the top of a tablet: the system stands it at the top of this room, in its middle. */
const NAV_ON_TOP = { width: 560, height: 64 };

const TABS: { tab: Tab; icon: OwnIcon; filled: OwnIcon; label: string }[] = [
  { tab: 'Home', icon: 'house', filled: 'house_filled', label: t('home') },
  { tab: 'Search', icon: 'search', filled: 'search_filled', label: t('search') },
  { tab: 'Library', icon: 'library', filled: 'library_filled', label: t('library') },
  { tab: 'Mine', icon: 'user', filled: 'user_filled', label: t('mine') },
];

/** Made ahead of the first tap on them, as that shows what the core has already loaded; the search is light and asks the network. */
const AHEAD: Tab[] = ['Library', 'Mine'];
/** By then the home page stands (ms). */
const AHEAD_AFTER = 2500;

/** Mounts the heavy tabs one after the other while nothing else is going on, in parts that a touch interrupts. */
function useTabsAhead(): Tab[] {
  const [ahead, setAhead] = useState(0);
  useEffect(() => {
    if (ahead >= AHEAD.length) return;
    return whenIdle(() => startTransition(() => setAhead(ahead + 1)), ahead === 0 ? AHEAD_AFTER : 500);
  }, [ahead]);
  return AHEAD.slice(0, ahead);
}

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

  const { width: screen, height } = useWindowDimensions();
  const place = navPlace(screen, height);
  const beside = place === 'side' ? SIDE_BAR : 0;
  const width = screen - beside;
  const room = useMemo((): Room => ({ width, tabs: place === 'top', beside: place === 'side' }), [width, place]);
  const navRoom = place === 'bottom' ? tuning.nav : 0;
  const resting = insets.bottom + navRoom + tuning.mini + 20;
  // Only what is in front makes room for the keyboard: the rest would lay out all its rows again, unseen.
  const front = keyboardOpen ? keyboardInset + 16 : resting;

  const bar = { tabs: TABS, selected: TABS.findIndex((entry) => entry.tab === tab), onSelect: (at: number) => nav.select(TABS[at].tab) };

  // The page below the one a finger pulls away comes along.
  const part = useSharedValue(0);
  const on = useSharedValue(false);
  const pull = useMemo((): Pull => ({ part, on }), [part, on]);
  useEffect(() => {
    // Not before the page that is left is in sight for good.
    on.set(false);
  }, [stacks, on]);

  return (
    // Isolated, or the `zIndex` of the tabs would lift them above the player and the sheets.
    <View style={{ flex: 1, backgroundColor: theme.sheet, isolation: 'isolate' }}>
      {place === 'side' && <SideBar {...bar} />}
      <PageRoom.Provider value={room}>
      <View style={[StyleSheet.absoluteFill, { left: beside, overflow: 'hidden' }]}>
      {TABS.map(({ tab: name }) => {
        if (!visitedTabs.includes(name) && !ahead.includes(name)) return null;
        const stack = stacks[name];
        const shown = name === tab;
        const bottom = shown && !stack.length ? front : resting;
        return (
          <TabView key={name} shown={shown}>
            <Screen covered={stack.length > 0} below={shown && stack.length === 1} front={shown && !covered && !stack.length} pull={pull} first>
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
              <Screen
                key={entry.key}
                covered={at < stack.length - 1}
                below={shown && at === stack.length - 2}
                front={shown && !covered && at === stack.length - 1}
                pull={pull}
              >
                <PageView entry={entry} bottom={shown && at === stack.length - 1 ? front : resting} front={shown && !covered && at === stack.length - 1} />
              </Screen>
            ))}
          </TabView>
        );
      })}
      </View>
      </PageRoom.Provider>
      {place === 'top' && (
        <NavBar style={[styles.navOnTop, { top: insets.top + (BAR - 44) / 2, left: (width - NAV_ON_TOP.width) / 2 }]} {...bar} />
      )}
      {!keyboardOpen && place === 'bottom' && (
        <View
          pointerEvents="box-none"
          style={[styles.bottom, { zIndex: 2, height: insets.bottom + tuning.nav + tuning.mini + 8 }]}
        >
          {/* Apple's bar is of glass, which shows what is below it. */}
          {Platform.OS !== 'ios' && (
            <View
              pointerEvents="none"
              style={[
                StyleSheet.absoluteFill,
                { experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet}00, ${theme.sheet} 40%)` },
              ]}
            />
          )}
          <NavBar
            style={[styles.nav, { bottom: insets.bottom }]}
            {...bar}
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
function Screen({
  covered,
  below,
  front,
  first,
  pull,
  children,
}: {
  covered: boolean;
  /** It comes to light when the page in front is pulled away. */
  below: boolean;
  front: boolean;
  first?: boolean;
  pull: Pull;
  children: ReactNode;
}) {
  const theme = useTheme();
  const { width } = usePageRoom();
  const motion = useMemo(() => pageMotion(width), [width]);
  const visibility = useSharedValue(1);

  useEffect(() => {
    visibility.set(covered ? withDelay(400, withTiming(0, { duration: 0 })) : 1);
  }, [covered, visibility]);

  const hiddenStyle = useAnimatedStyle(() => {
    const seen = below && pull.on.get();
    return {
      opacity: seen ? 1 : visibility.get(),
      transform: [{ translateX: seen ? (pull.part.get() - 1) * width * tuning.page.under : 0 }],
    };
  });
  const page = <Animated.View style={[{ flex: 1, backgroundColor: theme.sheet }, hiddenStyle]}>{first ? children : <Arrival>{children}</Arrival>}</Animated.View>;

  return (
    <Animated.View
      {...(first ? {} : motion)}
      pointerEvents={covered ? 'none' : 'auto'}
      importantForAccessibility={covered ? 'no-hide-descendants' : 'auto'}
      style={StyleSheet.absoluteFill}
    >
      <Front.Provider value={front}>
        {first ? (
          page
        ) : (
          <SwipeBack enabled={front} pull={pull} onBack={nav.back}>
            {page}
          </SwipeBack>
        )}
      </Front.Provider>
    </Animated.View>
  );
}

/** Width of a message on a tablet. */
const SNACK = 480;

/** What is above every page: sheets, dialogs, menus. */
export function Layers() {
  const layers = useNavStore((s) => s.layers);
  return layers.map(({ key, render }) => (
    <View key={key} style={StyleSheet.absoluteFill} pointerEvents="box-none">
      {render(() => nav.dismiss(key))}
    </View>
  ));
}

export function Snackbar({ keyboardOpen = false, keyboardInset = 0 }: { keyboardOpen?: boolean; keyboardInset?: number }) {
  const insets = useSafeAreaInsets();
  const { width, height } = useWindowDimensions();
  const place = navPlace(width, height);
  const left = place === 'side' ? SIDE_BAR : 0;
  const snack = useNavStore((s) => s.snack);

  useEffect(() => {
    if (!snack) return;
    const timer = setTimeout(() => nav.untell(snack.key), snack.action ? 10000 : 4000);
    return () => clearTimeout(timer);
  }, [snack]);

  if (!snack) return null;
  const bottom = keyboardOpen ? keyboardInset + 16 : insets.bottom + (place === 'bottom' ? tuning.nav : 0) + tuning.mini + 16;
  return (
    <Animated.View key={snack.key} entering={FadeInDown.duration(180)} exiting={FadeOutDown.duration(160)} style={[styles.snack, { bottom }, width >= WIDE && { left: left + (width - left - SNACK) / 2, right: undefined, width: SNACK }]}>
      <Dismissable snack={snack} />
    </Animated.View>
  );
}

/** Leaves the way it came when it is pushed down. */
function Dismissable({ snack }: { snack: Snack }) {
  const y = useSharedValue(0);
  const { untell } = nav;
  const push = usePanGesture({
    activeOffsetY: [-8, 8],
    failOffsetX: [-24, 24],
    onUpdate: (e) => {
      'worklet';
      y.set(e.translationY > 0 ? e.translationY : rubber(e.translationY, 40));
    },
    onDeactivate: (e) => {
      'worklet';
      if (e.translationY + project(e.velocityY) > 48) {
        y.set(withSpring(120, spring(e.velocityY)));
        scheduleOnRN(untell, snack.key);
      } else {
        y.set(withSpring(0, spring(e.velocityY)));
      }
    },
  });
  const pushed = useAnimatedStyle(() => ({ transform: [{ translateY: y.get() }] }));
  return (
    <GestureDetector gesture={push}>
      <Animated.View style={pushed}>
        <SnackCard
          text={snack.text}
          action={snack.action && (snack.action.label ?? t('undo'))}
          onAction={() => {
            nav.untell(snack.key);
            snack.action?.run();
          }}
        />
      </Animated.View>
    </GestureDetector>
  );
}

const styles = StyleSheet.create({
  bottom: { position: 'absolute', left: 0, right: 0, bottom: 0 },
  nav: { position: 'absolute', left: 16, right: 16, height: tuning.nav },
  navOnTop: { position: 'absolute', zIndex: 2, ...NAV_ON_TOP },
  snack: { position: 'absolute', left: 12, right: 12 },
});
