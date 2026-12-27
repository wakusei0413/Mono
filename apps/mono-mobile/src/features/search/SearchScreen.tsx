import { memo, useCallback, useEffect, useRef, useState } from 'react';
import { Keyboard, Platform, StyleSheet, useWindowDimensions, View } from 'react-native';
import PagerView from 'react-native-pager-view';
import Animated, {
  Extrapolation,
  interpolate,
  useAnimatedReaction,
  useAnimatedStyle,
  useSharedValue,
  withTiming,
  type SharedValue,
} from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Connected, SearchField } from '../../components/Primitives';
import { navOnTop } from '../../components/navPlace';
import { useCollapse } from '../../components/TopBar';
import { t } from '../../i18n';
import { Level, useBack } from '../../store/backManager';
import { core, useCoreStore, useSignInTo } from '../../store/coreStore';
import { nav, useNavStore } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { SearchState, SearchTab } from '../../types/core';
import { SearchResults } from './SearchResults';
import { SuggestionsList } from './SuggestionsList';

const TABS: { key: SearchTab; label: string }[] = [
  { key: 'TRACKS', label: t('songs') },
  { key: 'PLAYLISTS', label: t('playlists') },
  { key: 'ALBUMS', label: t('albums') },
  { key: 'ARTISTS', label: t('artists') },
];

/** Apple's segments let through what is below them. */
const SOLID = Platform.OS === 'ios';
/** Height of the large title, which scrolls away from above the field. */
const TITLE = 54;

/** How far the list in sight is scrolled is what the header follows. */
function useFollowed(header: SharedValue<number>, shown: boolean) {
  const { y, Scroll } = useCollapse();
  useAnimatedReaction(
    () => y.get(),
    (now, before) => {
      if (shown && before !== null && now !== before) header.set(now);
    },
    [shown],
  );
  useEffect(() => {
    if (shown) header.set(withTiming(y.get(), { duration: 160 }));
  }, [shown, header, y]);
  return Scroll;
}

export const SearchScreen = memo(function SearchScreen({ bottom, front }: { bottom: number; front: boolean }) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const keyword = useNavStore((s) => s.search?.keyword ?? null);
  const [query, setQuery] = useState(keyword ?? '');
  const [typing, setTyping] = useState(false);
  const search = useCoreStore((s) => s.search);
  const searchCache = useCoreStore((s) => s.searchCache);
  const signIn = useSignInTo(search?.source);

  const stop = useCallback(() => {
    Keyboard.dismiss();
    setTyping(false);
  }, []);

  useBack(Level.Screen, front && typing, stop);
  // From one platform's results back to all of them.
  useBack(Level.Screen, front && !typing && keyword !== null && !!search?.source, () => core.setSearchSource(null));

  const submit = useCallback(
    (text: string) => {
      const word = text.trim();
      if (!word) return;
      stop();
      setQuery(word);
      nav.search(word);
    },
    [stop],
  );

  const handleQueryChange = useCallback(
    (next: string) => {
      setQuery(next);
      // Clearing the search field while viewing results switches back to suggestions / hot searches.
      if (next === '' && keyword !== null) setTyping(true);
    },
    [keyword],
  );

  const state = search?.keyword === keyword ? search : null;
  const again = useCallback(() => {
    if (keyword) core.open({ type: 'Search', keyword });
  }, [keyword]);

  const suggesting = keyword === null || typing;
  const y = useSharedValue(0);
  const [head, setHead] = useState(top + 130);

  // Another search starts at its top.
  useEffect(() => {
    y.set(0);
  }, [y, keyword, suggesting, state?.source]);

  // The platform's own pager: a swipe changes the tab as a tap on it does.
  const [tab, setTab] = useState<SearchTab>(state?.tab ?? 'TRACKS');
  const pager = useRef<PagerView>(null);
  const at = TABS.findIndex((entry) => entry.key === tab);

  const show = useCallback(
    (next: SearchTab) => {
      if (next === tab) return;
      setTab(next);
      core.setSearchTab(next);
    },
    [tab],
  );

  // Where a tap sent the pager. What it passes on the way is not a choice of the user's.
  const sent = useRef<number | null>(null);
  const tap = useCallback(
    (next: SearchTab) => {
      const to = TABS.findIndex((entry) => entry.key === next);
      if (to === at || to < 0) return;
      sent.current = to;
      // Past a neighbour the pages between would only flash by.
      if (Math.abs(to - at) > 1) pager.current?.setPageWithoutAnimation(to);
      else pager.current?.setPage(to);
      show(next);
    },
    [at, show],
  );

  const settled = useCallback(
    (to: number) => {
      const target = TABS[to];
      if (!target) return;
      if (sent.current === null) show(target.key);
      else if (sent.current === to) sent.current = null;
    },
    [show],
  );

  const held = useCallback(
    (key: SearchTab) => {
      if (state && state.tab === key) return state;
      const last = searchCache[key];
      return last && last.keyword === keyword && (!state || last.source === state.source) ? last : null;
    },
    [state, searchCache, keyword],
  );

  // Beside the tabs at the top of a tablet the title has a place where it can stay.
  const { width } = useWindowDimensions();
  const stays = navOnTop(width);
  const rise = useAnimatedStyle(() => ({
    transform: [{ translateY: stays ? 0 : -interpolate(y.get(), [0, TITLE], [0, TITLE], Extrapolation.CLAMP) }],
  }));
  const gone = useAnimatedStyle(() => ({
    opacity: stays ? 1 : interpolate(y.get(), [0, TITLE * 0.7], [1, 0], Extrapolation.CLAMP),
  }));

  return (
    <View style={{ flex: 1, backgroundColor: theme.sheet }}>
      {/* Keep PagerView mounted while typing over existing results so Back preserves all 4 tab scroll positions. */}
      {keyword !== null && (
        <View
          pointerEvents={suggesting ? 'none' : 'auto'}
          importantForAccessibility={suggesting ? 'no-hide-descendants' : 'auto'}
          style={[StyleSheet.absoluteFill, { opacity: suggesting ? 0 : 1 }]}
        >
          <PagerView
            ref={pager}
            style={{ flex: 1 }}
            initialPage={at}
            offscreenPageLimit={TABS.length - 1}
            onPageSelected={(e) => settled(e.nativeEvent.position)}
            onPageScrollStateChanged={(e) => {
              if (e.nativeEvent.pageScrollState === 'dragging') sent.current = null;
            }}
          >
            {TABS.map(({ key }) => (
              <View key={key} collapsable={false}>
                <SearchTabPage
                  state={held(key)}
                  shown={!suggesting && key === tab}
                  bottom={bottom}
                  signIn={signIn}
                  again={again}
                  head={head}
                  header={y}
                />
              </View>
            ))}
          </PagerView>
        </View>
      )}
      {suggesting && <SuggestionsPage query={query} bottom={bottom} onPick={submit} head={head} header={y} />}
      {/* Floats over the results, which fade out under it. */}
      <Animated.View
        pointerEvents="box-none"
        onLayout={(e) => setHead(e.nativeEvent.layout.height)}
        style={[
          {
            position: 'absolute',
            left: 0,
            right: 0,
            top: 0,
            paddingTop: top,
            paddingBottom: 14,
            experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet} 0%, ${SOLID ? `${theme.sheet} 88%` : `${theme.sheet}f2 60%, ${theme.sheet}c0 86%`}, ${theme.sheet}00 100%)`,
          },
          rise,
        ]}
      >
        <Animated.Text style={[{ height: TITLE, color: theme.foreground, fontSize: 32, lineHeight: 40, fontWeight: '700', paddingHorizontal: 20, paddingTop: 14 }, gone]}>
          {t('search')}
        </Animated.Text>
        <View style={[styles.middle, { flexDirection: 'row', paddingHorizontal: 16, paddingTop: 10, paddingBottom: 4 }]}>
          <SearchField
            value={query}
            onChange={handleQueryChange}
            hint={t('search_hint')}
            onFocus={() => setTyping(true)}
            onSubmitEditing={() => submit(query)}
            submitBehavior="submit"
          />
        </View>
        {!suggesting && (
          <View style={[styles.middle, { paddingTop: 10 }]}>
            <Connected fill style={{ marginHorizontal: 16 }} choices={TABS} selected={tab} onSelect={tap} />
          </View>
        )}
      </Animated.View>
    </View>
  );
});

const SearchTabPage = memo(function SearchTabPage({
  header,
  shown,
  ...rest
}: {
  header: SharedValue<number>;
  shown: boolean;
  state: SearchState | null;
  bottom: number;
  signIn: string | null;
  again: () => void;
  head: number;
}) {
  const Scroll = useFollowed(header, shown);
  return <SearchResults {...rest} shown={shown} Scroll={Scroll} />;
});

function SuggestionsPage({
  header,
  query,
  bottom,
  onPick,
  head,
}: {
  header: SharedValue<number>;
  query: string;
  bottom: number;
  onPick: (text: string) => void;
  head: number;
}) {
  const Scroll = useFollowed(header, true);
  return <SuggestionsList query={query} bottom={bottom} onPick={onPick} head={head} Scroll={Scroll} />;
}

const styles = StyleSheet.create({ middle: { width: '100%', maxWidth: 592, alignSelf: 'center' } });
