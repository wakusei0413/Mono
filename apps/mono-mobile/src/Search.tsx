import { FlashList } from '@shopify/flash-list';
import { memo, useCallback, useEffect, useRef, useState } from 'react';
import { FlatList, Keyboard, Pressable, Text, View, type ScrollViewProps } from 'react-native';
import PagerView from 'react-native-pager-view';
import Animated, { Extrapolation, interpolate, useAnimatedReaction, useAnimatedStyle, useSharedValue, withTiming, type SharedValue } from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { useSignInTo } from './accounts';
import { call, useCore, type Card, type SearchSection, type SearchTab, type States, type Track } from './core';
import { CardRow, CoverPair, paired, type Pair } from './Items';
import { Level, nav, useBack, useNav } from './nav';
import { t } from './text';
import { useTheme } from './theme';
import { useCollapse } from './TopBar';
import { TrackRow } from './TrackRow';
import { brandIcon, Connected, Hint, Icon, Loading, SearchField, SectionTitle, Spinner, TextButton, Verify } from './widgets';

const TABS: { key: SearchTab; label: string }[] = [
  { key: 'TRACKS', label: t('songs') }, { key: 'PLAYLISTS', label: t('playlists') }, { key: 'ALBUMS', label: t('albums') }, { key: 'ARTISTS', label: t('artists') },
];

/** Height of the large title, which scrolls away from above the field. */
const TITLE = 54;

/** Lists scroll under the floating header: they start below it. */
type Below = { head: number; Scroll: (props: ScrollViewProps) => React.JSX.Element };

/** How far the list in sight is scrolled is what the header follows. */
function useFollowed(header: SharedValue<number>, shown: boolean) {
  const { y, Scroll } = useCollapse();
  useAnimatedReaction(() => y.value, (now, before) => { if (shown && before !== null && now !== before) header.value = now; }, [shown]);
  useEffect(() => { if (shown) header.value = withTiming(y.value, { duration: 160 }); }, [shown, header, y]);
  return Scroll;
}

export const Search = memo(function Search({ bottom, front }: { bottom: number; front: boolean }) {
  const theme = useTheme();
  const { top } = useSafeAreaInsets();
  const keyword = useNav((state) => state.search?.keyword ?? null);
  const [query, setQuery] = useState(keyword ?? '');
  const [typing, setTyping] = useState(false);
  const search = useCore('search');
  const signIn = useSignInTo(search?.source);
  const stop = () => {
    Keyboard.dismiss();
    setTyping(false);
  };
  useBack(Level.Screen, front && typing, stop);
  // From one platform's results back to all of them.
  useBack(Level.Screen, front && !typing && keyword !== null && !!search?.source, () => call('setSearchSource', null));
  const submit = (text: string) => {
    const word = text.trim();
    if (!word) return;
    stop();
    setQuery(word);
    nav.search(word);
  };
  const state = search?.keyword === keyword ? search : null;
  const again = () => call('open', { type: 'Search', keyword });
  const suggesting = keyword === null || typing;
  const y = useSharedValue(0);
  const [head, setHead] = useState(top + 130);
  // Another search starts at its top.
  useEffect(() => { y.value = 0; }, [y, keyword, suggesting, state?.source]);
  // The platform's own pager: a swipe changes the tab as a tap on it does.
  const [tab, setTab] = useState<SearchTab>(state?.tab ?? 'TRACKS');
  const pager = useRef<PagerView>(null);
  const at = TABS.findIndex((entry) => entry.key === tab);
  const show = (next: SearchTab) => {
    if (next === tab) return;
    setTab(next);
    call('setSearchTab', next);
  };
  // Where a tap sent the pager. What it passes on the way is not a choice of the user's.
  const sent = useRef<number | null>(null);
  const tap = (next: SearchTab) => {
    const to = TABS.findIndex((entry) => entry.key === next);
    if (to === at) return;
    sent.current = to;
    // Past a neighbour the pages between would only flash by.
    if (Math.abs(to - at) > 1) pager.current?.setPageWithoutAnimation(to);
    else pager.current?.setPage(to);
    show(next);
  };
  const settled = (to: number) => {
    if (sent.current === null) show(TABS[to].key);
    else if (sent.current === to) sent.current = null;
  };
  // The core only holds the tab that is open: the others keep what they showed last.
  const seen = useRef<Partial<Record<SearchTab, NonNullable<States['search']>>>>({});
  if (state) seen.current[state.tab] = state;
  const held = (key: SearchTab) => {
    const last = seen.current[key];
    return last && last.keyword === keyword && (!state || last.source === state.source) ? last : null;
  };
  const rise = useAnimatedStyle(() => ({ transform: [{ translateY: -interpolate(y.value, [0, TITLE], [0, TITLE], Extrapolation.CLAMP) }] }));
  const gone = useAnimatedStyle(() => ({ opacity: interpolate(y.value, [0, TITLE * 0.7], [1, 0], Extrapolation.CLAMP) }));
  return (
    <View style={{ flex: 1, backgroundColor: theme.sheet }}>
      {suggesting ? <Suggestions query={query} bottom={bottom} onPick={submit} head={head} header={y} /> : (
        <PagerView ref={pager} style={{ flex: 1 }} initialPage={at} offscreenPageLimit={TABS.length - 1} onPageSelected={(e) => settled(e.nativeEvent.position)}
          onPageScrollStateChanged={(e) => { if (e.nativeEvent.pageScrollState === 'dragging') sent.current = null; }}
        >
          {TABS.map(({ key }) => (
            <View key={key} collapsable={false}>
              <Page state={held(key)} shown={key === tab} bottom={bottom} signIn={signIn} again={again} head={head} header={y} />
            </View>
          ))}
        </PagerView>
      )}
      {/* Floats over the results, which fade out under it. */}
      <Animated.View
        pointerEvents="box-none" onLayout={(e) => setHead(e.nativeEvent.layout.height)}
        style={[{ position: 'absolute', left: 0, right: 0, top: 0, paddingTop: top, paddingBottom: 14, experimental_backgroundImage: `linear-gradient(to bottom, ${theme.sheet} 0%, ${theme.sheet}f2 60%, ${theme.sheet}c0 86%, ${theme.sheet}00 100%)` }, rise]}
      >
        <Animated.Text style={[{ height: TITLE, color: theme.foreground, fontSize: 32, lineHeight: 40, fontWeight: '700', paddingHorizontal: 20, paddingTop: 14 }, gone]}>{t('search')}</Animated.Text>
        <View style={{ flexDirection: 'row', paddingHorizontal: 16, paddingTop: 10, paddingBottom: 4 }}>
          <SearchField value={query} onChange={setQuery} hint={t('search_hint')} onFocus={() => setTyping(true)} onSubmitEditing={() => submit(query)} submitBehavior="submit" />
        </View>
        {!suggesting && (
          <View style={{ paddingTop: 10 }}>
            <Connected fill style={{ marginHorizontal: 16 }} choices={TABS} selected={tab} onSelect={tap} />
          </View>
        )}
      </Animated.View>
    </View>
  );
});

function Page({ header, shown, ...rest }: Omit<Below, 'Scroll'> & { header: SharedValue<number>; shown: boolean; state: NonNullable<States['search']> | null; bottom: number; signIn: string | null; again: () => void }) {
  const Scroll = useFollowed(header, shown);
  return <Found {...rest} shown={shown} Scroll={Scroll} />;
}

function Found({ state, shown, bottom, signIn, again, head, Scroll }: Below & { state: NonNullable<States['search']> | null; shown: boolean; bottom: number; signIn: string | null; again: () => void }) {
  const clear = (part: React.ReactNode) => <View style={{ flex: 1, paddingTop: head }}>{part}</View>;
  if (!state || state.sections.every(({ status }) => status.type === 'Loading')) return clear(<Loading retry={again} />);
  if (state.sections.every((section) => section.status.type === 'Ready' && empty(section))) return clear(<Hint title={t('search_no_results')} detail={state.keyword} />);
  const only = state.source !== null && state.sections.length === 1 ? state.sections[0] : null;
  if (only?.status.type === 'Failed') return clear(<Loading status={only.status} provider={signIn} retry={again} />);
  return <Results key={`${state.keyword} ${state.source} ${state.tab}`} state={state} only={only} shown={shown} bottom={bottom} again={again} head={head} Scroll={Scroll} />;
}

const empty = ({ tracks, cards }: SearchSection) => tracks.length === 0 && cards.length === 0;

type Item = { section: SearchSection; kind: 'head' | 'note' } | { track: Track; key: string } | { card: Card; key: string } | (Pair & { key: string });

/** The results of one platform, or the first of every platform, each under its name: they are never mixed. */
function Results({ state, only, shown, bottom, again, head, Scroll }: Below & { state: NonNullable<States['search']>; only: SearchSection | null; shown: boolean; bottom: number; again: () => void }) {
  const theme = useTheme();
  const { keyword } = state;
  const play = useCallback((track: Track) => call('playSearchResult', keyword, track), [keyword]);
  // Artists stay rows; albums and playlists are covers.
  const covers = state.tab === 'PLAYLISTS' || state.tab === 'ALBUMS';
  const sections = only ? [only] : state.sections;
  // Nothing is shown below a platform that is still searching: results arriving later would push it down.
  const waiting = sections.findIndex(({ status }) => status.type === 'Loading');
  const items = (waiting < 0 ? sections : sections.slice(0, waiting + 1)).flatMap((section): Item[] => {
    if (section.status.type === 'Ready' && empty(section)) return [];
    return [
      { section, kind: 'head' } as const,
      ...(section.status.type === 'Ready' ? [] : [{ section, kind: 'note' } as const]),
      // Later pages of results can repeat a song.
      ...section.tracks.map((track, at) => ({ track, key: `${section.provider} ${at} ${track.id}` })),
      ...(covers
        ? paired(section.cards).map(({ pair }, at) => ({ pair, key: `${section.provider} pair ${at} ${pair[0].id}` }))
        : section.cards.map((card, at) => ({ card, key: `${section.provider} card ${at} ${card.id}` }))),
    ];
  });
  return (
    <FlashList
      data={items} renderScrollComponent={Scroll} maintainVisibleContentPosition={{ disabled: true }} keyboardShouldPersistTaps="handled" contentContainerStyle={{ paddingTop: head, paddingBottom: bottom }}
      keyExtractor={(item) => ('kind' in item ? `${item.section.provider} ${item.kind}` : item.key)}
      getItemType={(item) => ('kind' in item ? item.kind : 'track' in item ? 'track' : 'pair' in item ? 'pair' : 'card')}
      onEndReachedThreshold={1} onEndReached={() => { if (shown && only?.canLoadMore && !only.loadingMore) call('loadMoreSearch'); }}
      ListFooterComponent={only?.loadingMore ? <Spinner size={24} style={{ padding: 16 }} /> : null}
      renderItem={({ item }) => {
        if ('track' in item) return <TrackRow track={item.track} onPlay={play} />;
        if ('pair' in item) return <CoverPair pair={item.pair} />;
        if ('card' in item) return <CardRow card={item.card} />;
        const { provider, name, status, canLoadMore } = item.section;
        if (item.kind === 'head') {
          return (
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, height: 48, paddingLeft: 16, paddingRight: 4 }}>
              <Icon name={brandIcon(provider)} size={18} color={theme.accent} />
              <Text style={{ flex: 1, color: theme.foreground, fontSize: 17, fontWeight: '700' }}>{name}</Text>
              {only ? <TextButton text={t('all_sources')} onPress={() => call('setSearchSource', null)} />
                : canLoadMore && <TextButton text={t('show_all')} onPress={() => call('setSearchSource', provider)} />}
            </View>
          );
        }
        if (status.type !== 'Failed') return <Spinner size={24} style={{ padding: 16 }} />;
        return (
          <View style={{ flexDirection: 'row', alignItems: 'center', paddingLeft: 16, paddingRight: 4 }}>
            <Text numberOfLines={2} style={{ flex: 1, color: theme.muted, fontSize: 13 }}>{status.error}</Text>
            <Verify status={status} retry={again} />
            <TextButton text={t('retry')} onPress={again} />
          </View>
        );
      }}
    />
  );
}

/** Hot searches, or completions of what is being typed. */
function Suggestions({ query, bottom, onPick, head, header }: Omit<Below, 'Scroll'> & { header: SharedValue<number>; query: string; bottom: number; onPick: (text: string) => void }) {
  const Scroll = useFollowed(header, true);
  const theme = useTheme();
  const typed = query.trim();
  const suggestions = useCore('suggestions');
  useEffect(() => {
    const timer = setTimeout(() => call('suggest', typed), typed ? 180 : 0);
    return () => clearTimeout(timer);
  }, [typed]);
  const hot = !typed && suggestions?.keyword === '';
  // Until the answer to the last letter arrives the previous one stays.
  const items = !typed && !hot ? [] : suggestions?.items ?? [];
  return (
    <FlatList
      data={items} renderScrollComponent={Scroll} keyExtractor={(text, at) => `${at} ${text}`} keyboardShouldPersistTaps="handled" contentContainerStyle={{ paddingTop: head, paddingBottom: bottom }}
      ListHeaderComponent={hot && items.length ? <View style={{ paddingHorizontal: 20, paddingVertical: 8 }}><SectionTitle text={t('hot_searches')} /></View> : undefined}
      renderItem={({ item, index }) => (
        <Pressable android_ripple={{ color: `${theme.foreground}1f` }} onPress={() => onPick(item)} style={{ flexDirection: 'row', alignItems: 'center', gap: 14, paddingHorizontal: 20, paddingVertical: 12 }}>
          {hot ? <Text style={{ width: 24, color: index < 3 ? theme.accent : theme.muted, fontSize: 16, fontWeight: '700' }}>{index + 1}</Text> : <Icon name="search" size={17} color={theme.muted} />}
          <Text numberOfLines={1} style={{ flex: 1, color: theme.foreground, fontSize: 16 }}>{item}</Text>
        </Pressable>
      )}
    />
  );
}
