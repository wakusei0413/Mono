import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { StyleSheet, View } from 'react-native';
import { SafeAreaInsetsContext, SafeAreaProvider, useSafeAreaFrame, useSafeAreaInsets } from 'react-native-safe-area-context';
import {
  ScreenStack,
  ScreenStackHeaderSearchBarView,
  ScreenStackItem,
  SearchBar,
  Tabs,
  type HeaderBarButtonItem,
  type HeaderBarButtonItemSubmenu,
  type SearchBarCommands,
} from 'react-native-screens';
import { SYMBOLS } from '../components/symbols';
import { BarOf, type BarWish } from '../components/TopBar';
import type { BarItem, BarSearch } from '../components/topBarProps';
import { ChartsScreen, HomeScreen } from '../features/home';
import { LibraryScreen, MineScreen } from '../features/library';
import { DockedPlayer } from '../features/player/DockedPlayer';
import { PluginsScreen } from '../features/plugins';
import { SearchScreen } from '../features/search';
import { SettingsScreen } from '../features/settings';
import { TrackPageScreen } from '../features/tracks';
import { Arrival } from '../hooks/useArrival';
import { Front } from '../hooks/useFront';
import { PageRoom, usePageRoom, type Room } from '../hooks/useWide';
import { core } from '../store/coreStore';
import { nav, routeOf, useNavStore, type Entry, type Tab } from '../store/navStore';
import { useTheme } from '../theme';
import { TABS, useTabsAhead } from './tabs';

/** Below the last row, above what the system's bars cover. */
const END = 20;
/** Height of the navigation bar without its large title. */
const NAV_BAR = 54;

const symbol = (name: string) => ({ type: 'sfSymbol' as const, name });

/** The system asks for a second one, for beside a tab bar that got small; ours never does, and the player has its gestures only once. */
const accessory = (environment: 'regular' | 'inline') => (environment === 'regular' ? <DockedPlayer /> : null);

/**
 * The tabs and their pages in the system's own controllers: its tab bar, which is a sidebar on an iPad, its
 * navigation bars with their titles and buttons, its transitions and gestures. Only what a page holds is Mono's.
 */
export function Shell(_: { keyboardOpen?: boolean; keyboardInset?: number }) {
  const theme = useTheme();
  const tab = useNavStore((s) => s.tab);
  const visited = useNavStore((s) => s.visitedTabs);
  const ahead = useTabsAhead();
  const route = useNavStore(routeOf);
  /** The state of the system's controller that this side knows of. */
  const [known, setKnown] = useState(0);

  useEffect(() => {
    if (route) core.open(route);
  }, [route]);

  return (
    <Tabs.Host
      navStateRequest={{ selectedScreenKey: tab, baseProvenance: known }}
      onTabSelected={({ nativeEvent: { selectedScreenKey, provenance, actionOrigin, isRepeated } }) => {
        setKnown(provenance);
        if (actionOrigin === 'programmatic-js') return;
        const to = selectedScreenKey as Tab;
        const { tab: now, stacks } = useNavStore.getState();
        // At its first page the system scrolls to the top by itself.
        if (!isRepeated ? to !== now : stacks[to].length > 0) nav.select(to);
      }}
      colorScheme={theme.dark ? 'dark' : 'light'}
      nativeContainerStyle={{ backgroundColor: theme.sheet }}
      ios={{
        tabBarControllerMode: 'tabSidebar',
        tabBarSidebarPreferredPlacement: 'sidebar',
        tabBarMinimizeBehavior: 'never',
        tabBarTintColor: theme.accent,
        bottomAccessory: accessory,
      }}
    >
      {TABS.map(({ tab: name, icon, filled, label }) => (
        <Tabs.Screen
          key={name}
          screenKey={name}
          title={label}
          specialEffects={POP_HERE}
          ios={{
            icon: symbol(SYMBOLS[icon]),
            selectedIcon: symbol(SYMBOLS[filled]),
            overrideScrollViewContentInsetAdjustmentBehavior: false,
          }}
        >
          {(visited.includes(name) || ahead.includes(name)) && <TabStack name={name} shown={name === tab} />}
        </Tabs.Screen>
      ))}
    </Tabs.Host>
  );
}

/** The pages are taken off here, and the system follows. */
const POP_HERE = { repeatedTabSelection: { popToRoot: false, scrollToTop: true } };

/** A tab's own page and those opened from it. */
function TabStack({ name, shown }: { name: Tab; shown: boolean }) {
  const stack = useNavStore((s) => s.stacks[name]);
  const settings = useOpenedHere('settings', shown);
  const plugins = useOpenedHere('plugins', shown);
  const over = settings || plugins;
  return (
    <ScreenStack style={styles.fill}>
      <Page id={name} front={shown && !stack.length && !over}>
        {name === 'Home' ? (
          <HomeScreen bottom={END} />
        ) : name === 'Search' ? (
          <SearchScreen bottom={END} front={shown && !stack.length} />
        ) : name === 'Library' ? (
          <LibraryScreen bottom={END} />
        ) : (
          <MineScreen bottom={END} />
        )}
      </Page>
      {stack.map((entry, at) => {
        const front = shown && !over && at === stack.length - 1;
        return (
          <Page key={entry.key} id={String(entry.key)} front={front} onGone={(count) => leave(name, entry.key, count)}>
            <Arrival>{entry.route.type === 'Charts' ? <ChartsScreen bottom={END} /> : <Songs entry={entry} front={front} />}</Arrival>
          </Page>
        );
      })}
      {settings && (
        <Page key="settings" id="settings" front={shown && !plugins} onGone={() => nav.settings(false)}>
          <SettingsScreen />
        </Page>
      )}
      {plugins && (
        <Page key="plugins" id="plugins" front={shown} onGone={() => nav.plugins(false)}>
          <PluginsScreen />
        </Page>
      )}
    </ScreenStack>
  );
}

/** Settings belong to the tab in which they were opened, also when another one is shown. */
function useOpenedHere(what: 'settings' | 'plugins', shown: boolean): boolean {
  const open = useNavStore((s) => s[what]);
  const [here, setHere] = useState(false);
  const [was, setWas] = useState(open);
  if (open !== was) {
    setWas(open);
    setHere(open && shown);
  }
  return open && here;
}

/** The system has taken pages away: this one, and with a long press on the back button those before it. */
function leave(tab: Tab, key: number, count: number) {
  const { stacks } = useNavStore.getState();
  const at = stacks[tab].findIndex((entry) => entry.key === key);
  if (at < 0) return;
  useNavStore.setState({ stacks: { ...stacks, [tab]: stacks[tab].slice(0, Math.max(0, at + 1 - count)) } });
}

/** Its picture lies below the bar, so it makes room for the bars itself. */
function Songs({ entry, front }: { entry: Entry; front: boolean }) {
  const { bottom } = usePageRoom();
  return <TrackPageScreen entry={entry} bottom={bottom + END} front={front} />;
}

const NO_BAR: BarWish = { title: '', large: false, items: [] };

function Page({ id, front, onGone, children }: { id: string; front: boolean; onGone?: (count: number) => void; children: ReactNode }) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const [wish, setWish] = useState(NO_BAR);
  return (
    <ScreenStackItem
      screenId={id}
      activityState={2}
      style={StyleSheet.absoluteFill}
      contentStyle={{ backgroundColor: theme.sheet }}
      onDismissed={({ nativeEvent: { dismissCount } }) => onGone?.(dismissCount)}
      headerConfig={{
        title: wish.title,
        largeTitle: wish.large,
        translucent: true,
        // Clear, for the system to blur what scrolls below it.
        backgroundColor: 'transparent',
        largeTitleBackgroundColor: 'transparent',
        hideShadow: true,
        largeTitleHideShadow: true,
        color: theme.foreground,
        titleColor: theme.foreground,
        largeTitleColor: theme.foreground,
        backButtonDisplayMode: 'minimal',
        headerRightBarButtonItems: wish.items.map(buttonOf),
        experimental_userInterfaceStyle: theme.dark ? 'dark' : 'light',
        children: wish.search && (
          <ScreenStackHeaderSearchBarView>
            <Field search={wish.search} />
          </ScreenStackHeaderSearchBarView>
        ),
      }}
    >
      <SafeAreaProvider>
        <Inside large={wish.large} status={top}>
          <BarOf.Provider value={setWish}>
            <Front.Provider value={front}>{children}</Front.Provider>
          </BarOf.Provider>
        </Inside>
      </SafeAreaProvider>
    </ScreenStackItem>
  );
}

/** Keeps a page out from under the sidebar, and tells it what room it has. */
function Inside({ large, status, children }: { large: boolean; status: number; children: ReactNode }) {
  const frame = useSafeAreaFrame();
  const { top, left, right, bottom } = useSafeAreaInsets();
  const width = frame.width - left - right;
  // A large title is part of the bar while it shows, and a new number in every frame that it moves.
  const bar = large ? Math.min(top, status + NAV_BAR) : top;
  const room = useMemo((): Room => ({ width, beside: left > 0, bottom }), [width, left, bottom]);
  const insets = useMemo(() => ({ top: bar, left: 0, right: 0, bottom: 0 }), [bar]);
  return (
    <SafeAreaInsetsContext.Provider value={insets}>
      <PageRoom.Provider value={room}>
        <View collapsable={false} style={[styles.fill, { paddingLeft: left, paddingRight: right }]}>
          {children}
        </View>
      </PageRoom.Provider>
    </SafeAreaInsetsContext.Provider>
  );
}

function buttonOf({ icon, label, onPress, menu }: BarItem): HeaderBarButtonItem {
  const look = { icon: symbol(SYMBOLS[icon]), accessibilityLabel: label };
  if (!menu) return { ...look, type: 'button', onPress: onPress ?? (() => {}) };
  const groups = menu.groups.filter((group) => group.length > 0);
  return {
    ...look,
    type: 'menu',
    menu: {
      title: menu.title,
      items: groups.map(
        (group): HeaderBarButtonItemSubmenu => ({
          type: 'submenu',
          displayInline: true,
          items: group.map(({ icon: sign, text, destructive, run }) => ({ type: 'action', title: text, icon: symbol(SYMBOLS[sign]), destructive, onPress: run })),
        }),
      ),
    },
  };
}

/** The system's search field keeps its text itself; it is only told of what was not typed. */
function Field({ search: { value, hint, onOpen, onChange, onClose, onSubmit } }: { search: BarSearch }) {
  const theme = useTheme();
  const bar = useRef<SearchBarCommands>(null);
  const typed = useRef('');
  useEffect(() => {
    if (value === typed.current) return;
    typed.current = value;
    bar.current?.setText(value);
  }, [value]);
  const change = useCallback(
    (text: string) => {
      if (text === typed.current) return;
      typed.current = text;
      onChange(text);
    },
    [onChange],
  );
  return (
    <SearchBar
      ref={bar}
      placement={onSubmit ? 'automatic' : 'integratedButton'}
      hideWhenScrolling={false}
      obscureBackground={false}
      autoCapitalize="none"
      placeholder={hint}
      tintColor={theme.accent}
      onFocus={onOpen}
      onChangeText={(e) => change(e.nativeEvent.text)}
      onSearchButtonPress={(e) => onSubmit?.(e.nativeEvent.text)}
      onCancelButtonPress={() => {
        typed.current = '';
        onClose();
      }}
    />
  );
}

const styles = StyleSheet.create({ fill: { flex: 1 } });
